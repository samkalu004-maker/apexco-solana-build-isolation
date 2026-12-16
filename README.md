# APEXCO Solana Profit Guard (isolated)

This Anchor workspace is isolated from the production scanner, worker, exchange
clients, wallet configuration, and execution path. It is not deployed and does
not enable live execution.

## Implemented source scope (not yet release-validated)

- **Raydium CPMM:** guarded exact-input swap and two-pool WSOL -> SPL token ->
  WSOL round trip. Pool owner, discriminator, PDA, config, observation, mint,
  vault and token-program relationships are checked.
- **Raydium CLMM:** guarded SwapV2 CPI adapter and two-pool WSOL round trip.
  It validates pool owner/discriminator, config and observation links, mint
  and vault mapping, pool-state vault authority, and tick-array/optional
  bitmap-extension ownership, discriminator, pool association, PDA and
  direction/order. Current route is classic SPL Token only.
- **Meteora DLMM:** guarded legacy exact-input swap CPI adapter. It validates
  LbPair layout/status/mints/reserves/oracle, token-program flags, bin-array
  ownership/discriminator/pool/PDA/order, bitmap bits and optional bitmap
  extension. Current route is classic SPL Token only.
- **Orca Whirlpool:** guarded legacy exact-input swap CPI adapter. It validates
  Whirlpool layout, mint/vault mapping, canonical oracle PDA and oracle state
  where initialized, plus three fixed-size tick arrays by owner, discriminator,
  pool association, start index and PDA. Dynamic tick arrays are not supported.
- **Meteora <-> Orca:** a mixed-DEX atomic round-trip handler supports both
  Meteora -> Orca and Orca -> Meteora orders. Both pools are checked before
  execution; leg two spends only the measured first-leg intermediate-token
  balance delta. The final WSOL balance is checked against the configured
  profit floor plus caller-supplied network, priority-fee and Jito-tip budgets.
  A failed second CPI or failed final balance floor reverts the transaction.
- **PumpSwap:** a guarded two-pool WSOL -> SPL token -> WSOL round-trip handler
  uses the pinned PumpSwap v2 ABI. It measures the intermediate-token balance
  delta after leg one and uses only that delta in leg two. It rejects
  unsupported cashback/holder-reward pool variants and checks the final WSOL
  balance against the profit floor and caller-supplied cost budgets.
- **Native SOL:** wrap/unwrap handlers use the canonical WSOL mint and an
  existing wallet-owned WSOL account.
- **Local-validator tests:** ProgramTest uses test-only mock token and DEX
  processors to exercise account plumbing, route order and rollback. These
  mocks do not execute the real Raydium, Meteora, Orca or PumpSwap binaries.

## Remaining adapter and integration work

- The on-chain mixed-route dispatcher currently supports **Meteora <-> Orca
  only**. Raydium CPMM, Raydium CLMM and PumpSwap have separate handlers and
  are not yet composable through one common venue dispatcher.
- The off-chain unsigned transaction builder currently has PumpSwap and
  Raydium CLMM-specific builders. A complete, common route builder and
  simulation-verifier coverage for Raydium CPMM, Meteora and Orca are still
  required.
- Pump.fun bonding-curve execution is not implemented as a guarded on-chain
  adapter. It requires separate PDA/layout, Token-2022 and route-sellability
  handling.
- FOMO and GMGN are not currently verified as independent pool programs in
  this workspace. They must not be treated as DEX CPI adapters without an
  authoritative program address, current IDL/account schema and verified
  on-chain pool accounts. If a terminal routes through another DEX/aggregator,
  APEXCO must identify and validate the actual underlying pool program.
- A token name such as Montera is not itself a DEX adapter. Its pool's actual
  owning program determines which adapter is used.
- Meteora reserve token-account authority semantics still require independent
  confirmation against authoritative protocol evidence and a real-program
  simulation. Do not treat Meteora CPI as release-ready until confirmed.
- CLMM and Orca use fixed-size initialized tick arrays; Orca dynamic tick arrays
  are unsupported.
- Newer adapters are classic-SPL-only. Token-2022 pools, transfer hooks and
  transfer-fee accounting are not supported.
- Fee/tip budgets are caller-supplied upper bounds, not runtime-measured costs.
  Rent, account creation, transfer fees and other costs are not fully accounted
  for. The guard is denominated in WSOL lamports and is not a net USD guarantee.
- The mixed dispatcher is a WSOL token-account round trip; wrap/unwrap handlers
  exist separately and are not automatically folded into the same instruction.
- Real-pool integration tests against actual protocol binaries, independent
  layout/IDL review, and fresh successful Rust/Anchor CI are still required.
- The Anchor program ID remains a development placeholder. No Devnet or
  Mainnet deployment has occurred.

## Validation

Run with Anchor CLI 1.2.2 and Solana CLI 4.1.2:

    cargo fmt --all -- --check
    cargo test --workspace
    cargo test --workspace --features devnet
    anchor build -- --features devnet
    anchor build

A passing mock-based ProgramTest suite is not proof that a CPI matches a
currently deployed DEX binary. Do not deploy, fund, merge to production, or
enable live signing until fresh CI passes, protocol account layouts and CPI
ABIs are independently verified, real-program simulations succeed, and
off-chain risk/fee controls are complete. Keep the production Live execution
lock in place.
