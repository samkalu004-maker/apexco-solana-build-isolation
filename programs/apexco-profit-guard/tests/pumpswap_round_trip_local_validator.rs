use anchor_lang::{
    solana_program::{
        account_info::AccountInfo,
        entrypoint::ProgramResult,
        instruction, msg,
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
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Mutex,
};

use apexco_profit_guard::{
    ASSOCIATED_TOKEN_PROGRAM_ID, PUMP_FEES_CONFIG_DISCRIMINATOR, PUMP_FEES_PROGRAM_ID,
    PUMP_SWAP_BUY_EXACT_QUOTE_IN_V2_DISCRIMINATOR, PUMP_SWAP_GLOBAL_CONFIG_DISCRIMINATOR,
    PUMP_SWAP_POOL_DISCRIMINATOR, PUMP_SWAP_PROGRAM_ID, PUMP_SWAP_SELL_V2_DISCRIMINATOR,
    WRAPPED_SOL_MINT,
};

#[test]
fn pumpswap_v2_discriminators_match_the_pinned_upstream_idl() {
    assert_eq!(
        PUMP_SWAP_BUY_EXACT_QUOTE_IN_V2_DISCRIMINATOR,
        [194, 171, 28, 70, 104, 77, 91, 47]
    );
    assert_eq!(
        PUMP_SWAP_SELL_V2_DISCRIMINATOR,
        [93, 246, 130, 60, 231, 233, 64, 178]
    );
}

static FAIL_SECOND_PUMPSWAP_CPI: AtomicBool = AtomicBool::new(false);
static LAST_PUMPSWAP_SELL_INPUT: AtomicU64 = AtomicU64::new(0);
static LOCAL_VALIDATOR_TEST_LOCK: Mutex<()> = Mutex::new(());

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

fn pool_signer_seeds(
    pool: &AccountInfo,
) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>), ProgramError> {
    let data = pool.try_borrow_data()?;
    if data.len() < 107 {
        return Err(ProgramError::InvalidAccountData);
    }
    Ok((
        data[9..11].to_vec(),
        data[11..43].to_vec(),
        data[43..75].to_vec(),
        data[75..107].to_vec(),
        vec![data[8]],
    ))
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

fn mock_pumpswap(_program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    if data.len() != 24 || accounts.len() < 17 {
        return Err(ProgramError::InvalidInstructionData);
    }
    const BUY_EXACT_QUOTE_IN_V2: [u8; 8] = [194, 171, 28, 70, 104, 77, 91, 47];
    const SELL_V2: [u8; 8] = [93, 246, 130, 60, 231, 233, 64, 178];
    let amount_in = u64::from_le_bytes(data[8..16].try_into().unwrap());
    let amount_out = u64::from_le_bytes(data[16..24].try_into().unwrap());
    if data[..8] == BUY_EXACT_QUOTE_IN_V2 {
        msg!(
            "PumpSwap mock BUY amount_in={} amount_out={}",
            amount_in,
            amount_out
        );
        for (index, account) in accounts.iter().enumerate().take(17) {
            msg!("PumpSwap mock account[{}]={}", index, account.key);
        }
        let before_user_base = {
            let data = accounts[5].try_borrow_data()?;
            u64::from_le_bytes(data[64..72].try_into().unwrap())
        };
        let before_pool_base = {
            let data = accounts[7].try_borrow_data()?;
            u64::from_le_bytes(data[64..72].try_into().unwrap())
        };
        msg!(
            "PumpSwap mock balances before user_base={} pool_base={}",
            before_user_base,
            before_pool_base
        );
        token_transfer(
            &accounts[6],
            &accounts[8],
            &accounts[1],
            &accounts[9],
            amount_in,
            None,
        )?;
        let (index, creator, base_mint, quote_mint, bump) = pool_signer_seeds(&accounts[0])?;
        let pool_seeds: &[&[u8]] = &[b"pool", &index, &creator, &base_mint, &quote_mint, &bump];
        token_transfer(
            &accounts[7],
            &accounts[5],
            &accounts[0],
            &accounts[9],
            amount_out,
            Some(pool_seeds),
        )?;
        let after_user_base = {
            let data = accounts[5].try_borrow_data()?;
            u64::from_le_bytes(data[64..72].try_into().unwrap())
        };
        msg!("PumpSwap mock user_base after={}", after_user_base);
        Ok(())
    } else if data[..8] == SELL_V2 {
        LAST_PUMPSWAP_SELL_INPUT.store(amount_in, Ordering::SeqCst);
        if FAIL_SECOND_PUMPSWAP_CPI.swap(false, Ordering::SeqCst) {
            return Err(ProgramError::Custom(77));
        }
        token_transfer(
            &accounts[5],
            &accounts[7],
            &accounts[1],
            &accounts[9],
            amount_in,
            None,
        )?;
        let (index, creator, base_mint, quote_mint, bump) = pool_signer_seeds(&accounts[0])?;
        let pool_seeds: &[&[u8]] = &[b"pool", &index, &creator, &base_mint, &quote_mint, &bump];
        token_transfer(
            &accounts[8],
            &accounts[6],
            &accounts[0],
            &accounts[9],
            amount_out,
            Some(pool_seeds),
        )
    } else {
        Err(ProgramError::InvalidInstructionData)
    }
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

struct Fixtures {
    authority: Keypair,
    buyback_ata: Pubkey,
    intermediate_mint: Pubkey,
    wsol_user: Pubkey,
    intermediate_user: Pubkey,
    pool_a: Pubkey,
    pool_b: Pubkey,
    pool_a_base_vault: Pubkey,
    pool_a_quote_vault: Pubkey,
    pool_b_base_vault: Pubkey,
    pool_b_quote_vault: Pubkey,
}

fn add_pumpswap_pool(
    test: &mut ProgramTest,
    creator: Pubkey,
    index: u16,
    base_mint: Pubkey,
    quote_mint: Pubkey,
    base_reserve: u64,
    quote_reserve: u64,
) -> (Pubkey, Pubkey, Pubkey) {
    let index_seed = index.to_le_bytes();
    let (pool, bump) = Pubkey::find_program_address(
        &[
            b"pool",
            &index_seed,
            creator.as_ref(),
            base_mint.as_ref(),
            quote_mint.as_ref(),
        ],
        &PUMP_SWAP_PROGRAM_ID,
    );
    let base_vault = Pubkey::new_unique();
    let quote_vault = Pubkey::new_unique();
    let mut data = vec![0u8; 287];
    data[..8].copy_from_slice(&PUMP_SWAP_POOL_DISCRIMINATOR);
    data[8] = bump;
    data[9..11].copy_from_slice(&index.to_le_bytes());
    write_key(&mut data, 11, creator);
    write_key(&mut data, 43, base_mint);
    write_key(&mut data, 75, quote_mint);
    write_key(&mut data, 139, base_vault);
    write_key(&mut data, 171, quote_vault);
    data[243] = 0; // not Mayhem
    data[244] = 0; // not cashback
    data[245..261].copy_from_slice(&0i128.to_le_bytes());
    data[261..269].copy_from_slice(&0u64.to_le_bytes());
    data[270] = 0; // not holder rewards
    test.add_account(pool, raw_account(PUMP_SWAP_PROGRAM_ID, data));
    test.add_account(base_vault, token_account(base_mint, pool, base_reserve));
    test.add_account(quote_vault, token_account(quote_mint, pool, quote_reserve));
    (pool, base_vault, quote_vault)
}

async fn setup() -> (ProgramTestContext, Fixtures) {
    setup_with_intermediate_balance(0).await
}

async fn setup_with_intermediate_balance(
    initial_intermediate_balance: u64,
) -> (ProgramTestContext, Fixtures) {
    setup_with_liquidity(initial_intermediate_balance, 10_000).await
}

async fn setup_with_pool_b_quote_reserve(
    pool_b_quote_reserve: u64,
) -> (ProgramTestContext, Fixtures) {
    setup_with_liquidity(0, pool_b_quote_reserve).await
}

async fn setup_with_liquidity(
    initial_intermediate_balance: u64,
    pool_b_quote_reserve: u64,
) -> (ProgramTestContext, Fixtures) {
    let mut test = ProgramTest::new(
        "apexco_profit_guard",
        apexco_profit_guard::ID,
        processor!(anchor_entrypoint_for_program_test),
    );
    test.add_program(
        "pump_swap_mock",
        PUMP_SWAP_PROGRAM_ID,
        processor!(mock_pumpswap),
    );
    test.add_program("spl_token", spl_token::ID, processor!(mock_token_program));

    let authority = Keypair::new();
    let payer = authority.pubkey();
    test.add_account(payer, raw_account(system_program::ID, vec![]));
    let intermediate_mint = Pubkey::new_unique();
    let wsol_user = Pubkey::new_unique();
    let intermediate_user = Pubkey::new_unique();
    test.add_account(WRAPPED_SOL_MINT, mint_account(payer));
    test.add_account(intermediate_mint, mint_account(payer));
    test.add_account(wsol_user, token_account(WRAPPED_SOL_MINT, payer, 1_000));
    test.add_account(
        intermediate_user,
        token_account(intermediate_mint, payer, initial_intermediate_balance),
    );

    let (pool_a, pool_a_base_vault, pool_a_quote_vault) = add_pumpswap_pool(
        &mut test,
        Pubkey::new_unique(),
        1,
        intermediate_mint,
        WRAPPED_SOL_MINT,
        10_000,
        10_000,
    );
    let (pool_b, pool_b_base_vault, pool_b_quote_vault) = add_pumpswap_pool(
        &mut test,
        Pubkey::new_unique(),
        2,
        intermediate_mint,
        WRAPPED_SOL_MINT,
        10_000,
        pool_b_quote_reserve,
    );

    let global_config = Pubkey::find_program_address(&[b"global_config"], &PUMP_SWAP_PROGRAM_ID).0;
    let mut global_data = vec![0u8; 949];
    global_data[..8].copy_from_slice(&PUMP_SWAP_GLOBAL_CONFIG_DISCRIMINATOR);
    let buyback_wallet = Pubkey::new_unique();
    write_key(&mut global_data, 643, buyback_wallet);
    test.add_account(
        global_config,
        raw_account(PUMP_SWAP_PROGRAM_ID, global_data),
    );

    let buyback_ata = Pubkey::find_program_address(
        &[
            buyback_wallet.as_ref(),
            spl_token::ID.as_ref(),
            WRAPPED_SOL_MINT.as_ref(),
        ],
        &ASSOCIATED_TOKEN_PROGRAM_ID,
    )
    .0;
    test.add_account(
        buyback_ata,
        token_account(WRAPPED_SOL_MINT, buyback_wallet, 0),
    );

    let (fee_config, fee_config_bump) = Pubkey::find_program_address(
        &[b"fee_config", PUMP_SWAP_PROGRAM_ID.as_ref()],
        &PUMP_FEES_PROGRAM_ID,
    );
    // FeeConfig: discriminator + bump + admin + flat fees + one regular and
    // one stable FeeTier (40 bytes each), matching the current Pump Fees IDL.
    let mut fee_data = vec![0u8; 153];
    fee_data[..8].copy_from_slice(&PUMP_FEES_CONFIG_DISCRIMINATOR);
    fee_data[8] = fee_config_bump;
    fee_data[65..69].copy_from_slice(&1u32.to_le_bytes());
    fee_data[109..113].copy_from_slice(&1u32.to_le_bytes());
    test.add_account(fee_config, raw_account(PUMP_FEES_PROGRAM_ID, fee_data));

    let user_volume = Pubkey::find_program_address(
        &[b"user_volume_accumulator", payer.as_ref()],
        &PUMP_SWAP_PROGRAM_ID,
    )
    .0;
    let mut user_volume_data = vec![0u8; 90];
    user_volume_data[..8].copy_from_slice(&[86, 255, 112, 14, 102, 53, 154, 250]);
    write_key(&mut user_volume_data, 8, payer);
    test.add_account(
        user_volume,
        raw_account(PUMP_SWAP_PROGRAM_ID, user_volume_data),
    );
    let event_authority =
        Pubkey::find_program_address(&[b"__event_authority"], &PUMP_SWAP_PROGRAM_ID).0;
    test.add_account(event_authority, raw_account(system_program::ID, vec![]));

    let context = test.start_with_context().await;
    let fixtures = Fixtures {
        authority,
        buyback_ata,
        intermediate_mint,
        wsol_user,
        intermediate_user,
        pool_a,
        pool_b,
        pool_a_base_vault,
        pool_a_quote_vault,
        pool_b_base_vault,
        pool_b_quote_vault,
    };
    (context, fixtures)
}

fn round_trip_instruction(
    fixtures: &Fixtures,
) -> anchor_lang::solana_program::instruction::Instruction {
    let payer = fixtures.authority.pubkey();
    let global_config = Pubkey::find_program_address(&[b"global_config"], &PUMP_SWAP_PROGRAM_ID).0;
    let user_volume = Pubkey::find_program_address(
        &[b"user_volume_accumulator", payer.as_ref()],
        &PUMP_SWAP_PROGRAM_ID,
    )
    .0;
    let fee_config = Pubkey::find_program_address(
        &[b"fee_config", PUMP_SWAP_PROGRAM_ID.as_ref()],
        &PUMP_FEES_PROGRAM_ID,
    )
    .0;
    let event_authority =
        Pubkey::find_program_address(&[b"__event_authority"], &PUMP_SWAP_PROGRAM_ID).0;
    let accounts = apexco_profit_guard::accounts::GuardedPumpSwapRoundTrip {
        payer,
        wsol_token_account: fixtures.wsol_user,
        intermediate_token_account: fixtures.intermediate_user,
        wsol_mint: WRAPPED_SOL_MINT,
        intermediate_mint: fixtures.intermediate_mint,
        token_program: spl_token::ID,
        system_program: system_program::ID,
        global_config,
        user_volume_accumulator: user_volume,
        fee_config,
        buyback_fee_recipient: fixtures.buyback_ata,
        event_authority,
        pump_swap_program: PUMP_SWAP_PROGRAM_ID,
        pool_a_state: fixtures.pool_a,
        pool_a_base_vault: fixtures.pool_a_base_vault,
        pool_a_quote_vault: fixtures.pool_a_quote_vault,
        pool_b_state: fixtures.pool_b,
        pool_b_base_vault: fixtures.pool_b_base_vault,
        pool_b_quote_vault: fixtures.pool_b_quote_vault,
    };
    let data = apexco_profit_guard::instruction::GuardedPumpswapRoundTrip {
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

async fn token_amount(context: &mut ProgramTestContext, address: Pubkey) -> u64 {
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

async fn send_round_trip(
    context: &mut ProgramTestContext,
    fixtures: &Fixtures,
    fail_second: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    FAIL_SECOND_PUMPSWAP_CPI.store(fail_second, Ordering::SeqCst);
    LAST_PUMPSWAP_SELL_INPUT.store(0, Ordering::SeqCst);
    let ix = round_trip_instruction(fixtures);
    let blockhash = context.banks_client.get_latest_blockhash().await.unwrap();
    let tx = Transaction::new_signed_with_payer(
        &[ix],
        Some(&context.payer.pubkey()),
        &[&context.payer, &fixtures.authority],
        blockhash,
    );
    let result = context.banks_client.process_transaction(tx).await;
    FAIL_SECOND_PUMPSWAP_CPI.store(false, Ordering::SeqCst);
    result?;
    Ok(())
}

#[tokio::test]
async fn local_validator_executes_pumpswap_round_trip_with_balance_delta_guard() {
    let _guard = LOCAL_VALIDATOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup().await;
    send_round_trip(&mut context, &fixtures, false)
        .await
        .unwrap();
    assert_eq!(token_amount(&mut context, fixtures.wsol_user).await, 1_010);
    assert_eq!(
        token_amount(&mut context, fixtures.intermediate_user).await,
        0
    );
}

#[tokio::test]
async fn local_validator_sell_spends_only_first_leg_delta_and_preserves_existing_tokens() {
    let _guard = LOCAL_VALIDATOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup_with_intermediate_balance(55).await;
    send_round_trip(&mut context, &fixtures, false)
        .await
        .unwrap();
    assert_eq!(LAST_PUMPSWAP_SELL_INPUT.load(Ordering::SeqCst), 120);
    assert_eq!(
        token_amount(&mut context, fixtures.intermediate_user).await,
        55
    );
    assert_eq!(token_amount(&mut context, fixtures.wsol_user).await, 1_010);
}

#[tokio::test]
async fn local_validator_rolls_back_pumpswap_buy_when_second_sell_cpi_fails() {
    let _guard = LOCAL_VALIDATOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup().await;
    assert!(send_round_trip(&mut context, &fixtures, true)
        .await
        .is_err());
    assert_eq!(token_amount(&mut context, fixtures.wsol_user).await, 1_000);
    assert_eq!(
        token_amount(&mut context, fixtures.intermediate_user).await,
        0
    );
}

#[tokio::test]
async fn local_validator_rolls_back_both_pumpswap_legs_when_net_profit_floor_fails() {
    let _guard = LOCAL_VALIDATOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup().await;
    let mut ix = round_trip_instruction(&fixtures);
    // Args are Borsh-encoded after the 8-byte Anchor discriminator:
    // amount_in, min_intermediate_out, min_return, then min_net_profit.
    ix.data[32..40].copy_from_slice(&20u64.to_le_bytes());
    let blockhash = context.banks_client.get_latest_blockhash().await.unwrap();
    let tx = Transaction::new_signed_with_payer(
        &[ix],
        Some(&context.payer.pubkey()),
        &[&context.payer, &fixtures.authority],
        blockhash,
    );
    assert!(context.banks_client.process_transaction(tx).await.is_err());
    assert_eq!(token_amount(&mut context, fixtures.wsol_user).await, 1_000);
    assert_eq!(
        token_amount(&mut context, fixtures.intermediate_user).await,
        0
    );
}

async fn submit_custom_instruction(
    context: &mut ProgramTestContext,
    fixtures: &Fixtures,
    ix: anchor_lang::solana_program::instruction::Instruction,
) -> Result<(), Box<dyn std::error::Error>> {
    let blockhash = context.banks_client.get_latest_blockhash().await.unwrap();
    let tx = Transaction::new_signed_with_payer(
        &[ix],
        Some(&context.payer.pubkey()),
        &[&context.payer, &fixtures.authority],
        blockhash,
    );
    context.banks_client.process_transaction(tx).await?;
    Ok(())
}

#[tokio::test]
async fn local_validator_reverts_buy_when_second_pool_has_insufficient_quote_liquidity() {
    let _guard = LOCAL_VALIDATOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Pool B's quote vault cannot fund the second-leg WSOL output.
    let (mut context, fixtures) = setup_with_pool_b_quote_reserve(0).await;
    assert!(send_round_trip(&mut context, &fixtures, false)
        .await
        .is_err());
    assert_eq!(token_amount(&mut context, fixtures.wsol_user).await, 1_000);
    assert_eq!(
        token_amount(&mut context, fixtures.intermediate_user).await,
        0
    );
}

#[tokio::test]
async fn local_validator_rejects_pool_a_vault_from_another_pool() {
    let _guard = LOCAL_VALIDATOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup().await;
    let mut ix = round_trip_instruction(&fixtures);
    // Account order: payer, user accounts, shared config, then pool A state/base/quote vault.
    ix.accounts[14].pubkey = fixtures.pool_b_base_vault;
    assert!(submit_custom_instruction(&mut context, &fixtures, ix)
        .await
        .is_err());
    assert_eq!(token_amount(&mut context, fixtures.wsol_user).await, 1_000);
    assert_eq!(
        token_amount(&mut context, fixtures.intermediate_user).await,
        0
    );
}

#[tokio::test]
async fn local_validator_rejects_wrong_intermediate_mint() {
    let _guard = LOCAL_VALIDATOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup().await;
    let mut ix = round_trip_instruction(&fixtures);
    // Intermediate mint is account index 4; substituting WSOL violates the distinct-mint guard.
    ix.accounts[4].pubkey = WRAPPED_SOL_MINT;
    assert!(submit_custom_instruction(&mut context, &fixtures, ix)
        .await
        .is_err());
    assert_eq!(token_amount(&mut context, fixtures.wsol_user).await, 1_000);
    assert_eq!(
        token_amount(&mut context, fixtures.intermediate_user).await,
        0
    );
}

#[tokio::test]
async fn local_validator_rejects_forged_global_config_account() {
    let _guard = LOCAL_VALIDATOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup().await;
    let mut ix = round_trip_instruction(&fixtures);
    // GlobalConfig is a PDA owned by PumpSwap; an arbitrary account must not pass.
    ix.accounts[7].pubkey = Pubkey::new_unique();
    assert!(submit_custom_instruction(&mut context, &fixtures, ix)
        .await
        .is_err());
    assert_eq!(token_amount(&mut context, fixtures.wsol_user).await, 1_000);
    assert_eq!(
        token_amount(&mut context, fixtures.intermediate_user).await,
        0
    );
}

#[tokio::test]
async fn local_validator_reverts_when_first_leg_has_insufficient_user_liquidity() {
    let _guard = LOCAL_VALIDATOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut context, fixtures) = setup().await;
    let mut ix = round_trip_instruction(&fixtures);
    // The WSOL user account holds 1,000 units; request more than that.
    ix.data[8..16].copy_from_slice(&2_000u64.to_le_bytes());
    assert!(submit_custom_instruction(&mut context, &fixtures, ix)
        .await
        .is_err());
    assert_eq!(token_amount(&mut context, fixtures.wsol_user).await, 1_000);
    assert_eq!(
        token_amount(&mut context, fixtures.intermediate_user).await,
        0
    );
}
