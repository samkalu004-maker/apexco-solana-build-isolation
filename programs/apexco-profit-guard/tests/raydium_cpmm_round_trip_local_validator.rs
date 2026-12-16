use anchor_lang::{
    solana_program::{
        account_info::AccountInfo,
        entrypoint::ProgramResult,
        program::{invoke, invoke_signed},
        program_error::ProgramError,
        program_option::COption,
        program_pack::Pack,
        pubkey::Pubkey,
        system_program,
    },
    InstructionData, ToAccountMetas,
};
use solana_program_test::{processor, ProgramTest, ProgramTestContext};
use solana_sdk::{
    account::Account as SolanaAccount,
    signature::{Keypair, Signer},
    transaction::Transaction,
};
use spl_token;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Mutex,
};

use apexco_profit_guard::{
    accounts, instruction, CPMM_POOL_STATE_DISCRIMINATOR, CPMM_POOL_STATE_LEN, RAYDIUM_AUTH_SEED,
    RAYDIUM_CPMM_PROGRAM_ID, WRAPPED_SOL_MINT,
};

const SWAP_BASE_INPUT: [u8; 8] = [0x8f, 0xbe, 0x5a, 0xda, 0xc4, 0x1e, 0x33, 0xde];

static FAIL_SECOND_CPI: AtomicBool = AtomicBool::new(false);
static CPI_COUNT: AtomicUsize = AtomicUsize::new(0);
static SECOND_LEG_INPUT: AtomicU64 = AtomicU64::new(0);
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn raw_account(owner: Pubkey, data: Vec<u8>) -> SolanaAccount {
    SolanaAccount {
        lamports: 1_000_000_000,
        data,
        owner,
        executable: false,
        rent_epoch: 0,
    }
}

fn mint_account(authority: Pubkey) -> SolanaAccount {
    let mint = spl_token::state::Mint {
        mint_authority: COption::Some(authority),
        supply: 1_000_000,
        decimals: 9,
        is_initialized: true,
        freeze_authority: COption::None,
    };
    let mut data = vec![0; spl_token::state::Mint::LEN];
    spl_token::state::Mint::pack(mint, &mut data).unwrap();
    raw_account(spl_token::ID, data)
}

fn token_account(mint: Pubkey, authority: Pubkey, amount: u64) -> SolanaAccount {
    let token = spl_token::state::Account {
        mint,
        owner: authority,
        amount,
        delegate: COption::None,
        state: spl_token::state::AccountState::Initialized,
        is_native: COption::None,
        delegated_amount: 0,
        close_authority: COption::None,
    };
    let mut data = vec![0; spl_token::state::Account::LEN];
    spl_token::state::Account::pack(token, &mut data).unwrap();
    raw_account(spl_token::ID, data)
}

fn write_key(data: &mut [u8], offset: usize, key: Pubkey) {
    data[offset..offset + 32].copy_from_slice(key.as_ref());
}

fn token_transfer<'info>(
    source: &AccountInfo<'info>,
    destination: &AccountInfo<'info>,
    authority: &AccountInfo<'info>,
    token_program: &AccountInfo<'info>,
    amount: u64,
    signer_seeds: Option<&[&[u8]]>,
) -> ProgramResult {
    let transfer = spl_token::instruction::transfer(
        token_program.key,
        source.key,
        destination.key,
        authority.key,
        &[],
        amount,
    )?;
    let infos = [
        source.clone(),
        destination.clone(),
        authority.clone(),
        token_program.clone(),
    ];
    match signer_seeds {
        Some(seeds) => invoke_signed(&transfer, &infos, &[seeds]),
        None => invoke(&transfer, &infos),
    }
}

fn mock_raydium_cpmm(_program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    if data.len() != 24 || data[..8] != SWAP_BASE_INPUT || accounts.len() < 13 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let call = CPI_COUNT.fetch_add(1, Ordering::SeqCst);
    if call == 1 {
        let amount = u64::from_le_bytes(data[8..16].try_into().unwrap());
        SECOND_LEG_INPUT.store(amount, Ordering::SeqCst);
        if FAIL_SECOND_CPI.swap(false, Ordering::SeqCst) {
            return Err(ProgramError::Custom(77));
        }
    }
    let amount_in = u64::from_le_bytes(data[8..16].try_into().unwrap());
    let amount_out = u64::from_le_bytes(data[16..24].try_into().unwrap());
    token_transfer(
        &accounts[4],
        &accounts[6],
        &accounts[0],
        &accounts[8],
        amount_in,
        None,
    )?;
    let (_, authority_bump) =
        Pubkey::find_program_address(&[RAYDIUM_AUTH_SEED.as_bytes()], &RAYDIUM_CPMM_PROGRAM_ID);
    let bump_seed = [authority_bump];
    let authority_seeds: &[&[u8]] = &[RAYDIUM_AUTH_SEED.as_bytes(), &bump_seed];
    token_transfer(
        &accounts[7],
        &accounts[5],
        &accounts[1],
        &accounts[9],
        amount_out,
        Some(authority_seeds),
    )
}

fn mock_token_program(program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    spl_token::processor::Processor::process(program_id, accounts, data)
}

fn anchor_entrypoint_for_program_test<'a, 'b, 'c, 'd>(
    program_id: &'a Pubkey,
    accounts: &'b [AccountInfo<'c>],
    data: &'d [u8],
) -> ProgramResult {
    let program_id: &'static Pubkey = unsafe { std::mem::transmute(program_id) };
    let accounts: &'static [AccountInfo<'static>] = unsafe { std::mem::transmute(accounts) };
    let data: &'static [u8] = unsafe { std::mem::transmute(data) };
    apexco_profit_guard::entry(program_id, accounts, data)
}

#[derive(Clone)]
struct Pool {
    config: Pubkey,
    state: Pubkey,
    base_vault: Pubkey,
    intermediate_vault: Pubkey,
    observation: Pubkey,
}

struct Fixtures {
    authority: Keypair,
    intermediate_mint: Pubkey,
    base_user: Pubkey,
    intermediate_user: Pubkey,
    pool_a: Pool,
    pool_b: Pool,
}

fn add_pool(
    test: &mut ProgramTest,
    authority: Pubkey,
    mint_0: Pubkey,
    mint_1: Pubkey,
    reserve_0: u64,
    reserve_1: u64,
) -> Pool {
    let config = Pubkey::new_unique();
    let observation = Pubkey::new_unique();
    let vault_0 = Pubkey::new_unique();
    let vault_1 = Pubkey::new_unique();
    let (state, bump) = Pubkey::find_program_address(
        &[b"pool", config.as_ref(), mint_0.as_ref(), mint_1.as_ref()],
        &RAYDIUM_CPMM_PROGRAM_ID,
    );
    let mut data = vec![0u8; CPMM_POOL_STATE_LEN];
    data[..8].copy_from_slice(&CPMM_POOL_STATE_DISCRIMINATOR);
    write_key(&mut data, 8, config);
    write_key(&mut data, 72, vault_0);
    write_key(&mut data, 104, vault_1);
    write_key(&mut data, 168, mint_0);
    write_key(&mut data, 200, mint_1);
    write_key(&mut data, 232, spl_token::ID);
    write_key(&mut data, 264, spl_token::ID);
    write_key(&mut data, 296, observation);
    let (_, authority_bump) =
        Pubkey::find_program_address(&[RAYDIUM_AUTH_SEED.as_bytes()], &RAYDIUM_CPMM_PROGRAM_ID);
    data[328] = authority_bump;
    data[329] = 0;
    let _ = bump;
    test.add_account(state, raw_account(RAYDIUM_CPMM_PROGRAM_ID, data));
    test.add_account(config, raw_account(RAYDIUM_CPMM_PROGRAM_ID, vec![0; 236]));
    test.add_account(
        observation,
        raw_account(RAYDIUM_CPMM_PROGRAM_ID, vec![0; 52]),
    );
    test.add_account(vault_0, token_account(mint_0, authority, reserve_0));
    test.add_account(vault_1, token_account(mint_1, authority, reserve_1));
    Pool {
        config,
        state,
        base_vault: vault_0,
        intermediate_vault: vault_1,
        observation,
    }
}

async fn setup(
    initial_intermediate: u64,
    pool_b_base_reserve: u64,
) -> (ProgramTestContext, Fixtures) {
    let mut test = ProgramTest::new(
        "apexco_profit_guard",
        apexco_profit_guard::ID,
        processor!(anchor_entrypoint_for_program_test),
    );
    test.add_program(
        "raydium_cpmm_mock",
        RAYDIUM_CPMM_PROGRAM_ID,
        processor!(mock_raydium_cpmm),
    );
    test.add_program("spl_token", spl_token::ID, processor!(mock_token_program));

    let authority = Keypair::new();
    let payer = authority.pubkey();
    test.add_account(payer, raw_account(system_program::ID, vec![]));
    let (raydium_authority, _) =
        Pubkey::find_program_address(&[RAYDIUM_AUTH_SEED.as_bytes()], &RAYDIUM_CPMM_PROGRAM_ID);
    test.add_account(raydium_authority, raw_account(system_program::ID, vec![]));
    let intermediate_mint = Pubkey::new_unique();
    let base_user = Pubkey::new_unique();
    let intermediate_user = Pubkey::new_unique();
    test.add_account(WRAPPED_SOL_MINT, mint_account(payer));
    test.add_account(intermediate_mint, mint_account(payer));
    test.add_account(base_user, token_account(WRAPPED_SOL_MINT, payer, 1_000));
    test.add_account(
        intermediate_user,
        token_account(intermediate_mint, payer, initial_intermediate),
    );

    // Pool A stores WSOL as token-0 and the intermediate mint as token-1.
    let pool_a = add_pool(
        &mut test,
        raydium_authority,
        WRAPPED_SOL_MINT,
        intermediate_mint,
        10_000,
        10_000,
    );
    // Pool B stores the intermediate mint as token-0 and WSOL as token-1.
    let mut pool_b = add_pool(
        &mut test,
        raydium_authority,
        intermediate_mint,
        WRAPPED_SOL_MINT,
        10_000,
        10_000,
    );
    if pool_b_base_reserve != 10_000 {
        // Replace pool B's WSOL vault with the requested reserve, keeping the pool state link canonical.
        test.add_account(
            pool_b.intermediate_vault,
            token_account(WRAPPED_SOL_MINT, raydium_authority, pool_b_base_reserve),
        );
    }
    let context = test.start_with_context().await;
    (
        context,
        Fixtures {
            authority,
            intermediate_mint,
            base_user,
            intermediate_user,
            pool_a,
            pool_b,
        },
    )
}

fn round_trip_ix(fixtures: &Fixtures) -> anchor_lang::solana_program::instruction::Instruction {
    let payer = fixtures.authority.pubkey();
    let (raydium_authority, _) =
        Pubkey::find_program_address(&[RAYDIUM_AUTH_SEED.as_bytes()], &RAYDIUM_CPMM_PROGRAM_ID);
    let accounts = accounts::GuardedCpmmRoundTrip {
        payer,
        base_token_account: fixtures.base_user,
        intermediate_token_account: fixtures.intermediate_user,
        base_mint: WRAPPED_SOL_MINT,
        intermediate_mint: fixtures.intermediate_mint,
        base_token_program: spl_token::ID,
        intermediate_token_program: spl_token::ID,
        raydium_program: RAYDIUM_CPMM_PROGRAM_ID,
        raydium_authority,
        pool_a_amm_config: fixtures.pool_a.config,
        pool_a_state: fixtures.pool_a.state,
        pool_a_base_vault: fixtures.pool_a.base_vault,
        pool_a_intermediate_vault: fixtures.pool_a.intermediate_vault,
        pool_a_observation: fixtures.pool_a.observation,
        pool_b_amm_config: fixtures.pool_b.config,
        pool_b_state: fixtures.pool_b.state,
        pool_b_intermediate_vault: fixtures.pool_b.base_vault,
        pool_b_base_vault: fixtures.pool_b.intermediate_vault,
        pool_b_observation: fixtures.pool_b.observation,
    };
    let data = instruction::GuardedCpmmRoundTrip {
        amount_in: 100,
        minimum_intermediate_out: 120,
        minimum_return: 110,
        min_net_profit_lamports: 10,
        network_fee_budget_lamports: 0,
        priority_fee_budget_lamports: 0,
        jito_tip_budget_lamports: 0,
    }
    .data();
    anchor_lang::solana_program::instruction::Instruction {
        program_id: apexco_profit_guard::ID,
        accounts: accounts.to_account_metas(None),
        data,
    }
}

async fn amount(context: &mut ProgramTestContext, address: Pubkey) -> u64 {
    let account = context
        .banks_client
        .get_account(address)
        .await
        .unwrap()
        .unwrap();
    spl_token::state::Account::unpack(&account.data)
        .unwrap()
        .amount
}

async fn submit(
    context: &mut ProgramTestContext,
    fixtures: &Fixtures,
    ix: anchor_lang::solana_program::instruction::Instruction,
    fail_second: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    FAIL_SECOND_CPI.store(fail_second, Ordering::SeqCst);
    CPI_COUNT.store(0, Ordering::SeqCst);
    SECOND_LEG_INPUT.store(0, Ordering::SeqCst);
    let blockhash = context.banks_client.get_latest_blockhash().await.unwrap();
    let tx = Transaction::new_signed_with_payer(
        &[ix],
        Some(&context.payer.pubkey()),
        &[&context.payer, &fixtures.authority],
        blockhash,
    );
    let result = context.banks_client.process_transaction(tx).await;
    FAIL_SECOND_CPI.store(false, Ordering::SeqCst);
    result?;
    Ok(())
}

#[tokio::test]
async fn local_validator_executes_cpmm_round_trip_and_restores_intermediate_balance() {
    let _guard = TEST_LOCK.lock().unwrap();
    let (mut context, fixtures) = setup(0, 10_000).await;
    submit(&mut context, &fixtures, round_trip_ix(&fixtures), false)
        .await
        .unwrap();
    assert_eq!(
        CPI_COUNT.load(Ordering::SeqCst),
        2,
        "both swap legs must execute inside the guard instruction"
    );
    assert_eq!(amount(&mut context, fixtures.base_user).await, 1_010);
    assert_eq!(amount(&mut context, fixtures.intermediate_user).await, 0);
}

#[tokio::test]
async fn local_validator_cpmm_second_leg_spends_only_first_leg_delta() {
    let _guard = TEST_LOCK.lock().unwrap();
    let (mut context, fixtures) = setup(55, 10_000).await;
    submit(&mut context, &fixtures, round_trip_ix(&fixtures), false)
        .await
        .unwrap();
    assert_eq!(SECOND_LEG_INPUT.load(Ordering::SeqCst), 120);
    assert_eq!(amount(&mut context, fixtures.intermediate_user).await, 55);
}

#[tokio::test]
async fn local_validator_cpmm_second_leg_failure_rolls_back_first_leg() {
    let _guard = TEST_LOCK.lock().unwrap();
    let (mut context, fixtures) = setup(0, 10_000).await;
    assert!(
        submit(&mut context, &fixtures, round_trip_ix(&fixtures), true)
            .await
            .is_err()
    );
    assert_eq!(amount(&mut context, fixtures.base_user).await, 1_000);
    assert_eq!(amount(&mut context, fixtures.intermediate_user).await, 0);
}

#[tokio::test]
async fn local_validator_cpmm_profit_floor_failure_rolls_back_both_legs() {
    let _guard = TEST_LOCK.lock().unwrap();
    let (mut context, fixtures) = setup(0, 10_000).await;
    let mut ix = round_trip_ix(&fixtures);
    ix.data[32..40].copy_from_slice(&20u64.to_le_bytes());
    assert!(submit(&mut context, &fixtures, ix, false).await.is_err());
    assert_eq!(amount(&mut context, fixtures.base_user).await, 1_000);
    assert_eq!(amount(&mut context, fixtures.intermediate_user).await, 0);
}

fn replace_account_meta(
    ix: &mut anchor_lang::solana_program::instruction::Instruction,
    from: Pubkey,
    to: Pubkey,
) {
    let meta = ix
        .accounts
        .iter_mut()
        .find(|meta| meta.pubkey == from)
        .unwrap();
    meta.pubkey = to;
}

#[tokio::test]
async fn local_validator_cpmm_rejects_pool_b_vault_substitution() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup(0, 10_000).await;
    let mut ix = round_trip_ix(&fixtures);
    // Both accounts are valid WSOL vault accounts with the Raydium authority;
    // only the pool-state-to-vault relationship distinguishes the correct one.
    replace_account_meta(
        &mut ix,
        fixtures.pool_b.intermediate_vault,
        fixtures.pool_a.base_vault,
    );
    assert!(submit(&mut context, &fixtures, ix, false).await.is_err());
    assert_eq!(amount(&mut context, fixtures.base_user).await, 1_000);
    assert_eq!(amount(&mut context, fixtures.intermediate_user).await, 0);
}

#[tokio::test]
async fn local_validator_cpmm_rejects_base_mint_as_intermediate_mint() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup(0, 10_000).await;
    let mut ix = round_trip_ix(&fixtures);
    replace_account_meta(&mut ix, fixtures.intermediate_mint, WRAPPED_SOL_MINT);
    assert!(submit(&mut context, &fixtures, ix, false).await.is_err());
    assert_eq!(amount(&mut context, fixtures.base_user).await, 1_000);
    assert_eq!(amount(&mut context, fixtures.intermediate_user).await, 0);
}

#[tokio::test]
async fn local_validator_cpmm_second_pool_insufficient_liquidity_rolls_back() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Pool B has less WSOL than the mock's required return amount.
    let (mut context, fixtures) = setup(0, 50).await;
    assert!(
        submit(&mut context, &fixtures, round_trip_ix(&fixtures), false)
            .await
            .is_err()
    );
    assert_eq!(amount(&mut context, fixtures.base_user).await, 1_000);
    assert_eq!(amount(&mut context, fixtures.intermediate_user).await, 0);
}
