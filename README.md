# APEXCO Solana build isolation

This public repository is a temporary, sanitized copy of the APEXCO Solana Rust/Anchor workspace used only to determine whether GitHub-hosted runners can allocate and to expose reproducible compiler/test failures. It is not a deployment repository.

- No production secrets, wallet keypairs, environment files, or deployment credentials are included.
- Anchor provider cluster is set to localnet.
- No deployment or transaction submission steps are present.
- The program ID remains a placeholder; this repository must not be deployed.
- Source snapshot: APEXCO branch `feat/solana-devnet-atomic-simplification`, commit `7c156ec2487511e44d9cae5f4e525a9e17853ee0`.
