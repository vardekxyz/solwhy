# Contributing

## Add a catalog for a program

A catalog is one TOML file in `catalog/` that maps a program's custom error codes to names and messages:

```toml
program = "JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4"
name = "Jupiter Aggregator v6"
anchor = true                      # built with Anchor: codes 100-5999 are framework errors
source = "on-chain IDL (anchor-idl) at C88X..."   # required in review: where the codes came from

[[errors]]
code = 6001
name = "SlippageToleranceExceeded"
message = "Slippage tolerance exceeded"
# optional:
# class = "slippage"               # override the name-based class guess
# fix = "Re-quote and resend."     # override the class's generic advice
```

Never type codes from memory. Generate them from a source:

- **The program has an on-chain IDL** (most Anchor programs):
  `solwhy catalog gen <program-id> > catalog/<name>.toml`, then set a readable `name`.
- **Native program with a Rust error enum:**
  `python3 scripts/rust_enum_to_catalog.py error.rs MyError --program <id> --name "My Program" --source <url> > catalog/<name>.toml`.
  Use `--offset 6000` for Anchor `#[error_code]` enums.

Valid `class` values: `compute_exhausted`, `slippage`, `insufficient_funds`, `account_not_initialized`, `already_initialized`, `constraint_mismatch`, `missing_signature`, `blockhash_expired`, `account_in_use`, `account_loaded_twice`, `rent_exemption`, `stale_oracle`, `math_overflow`, `already_processed`, `malformed_transaction`, `program_not_found`, `network_rejected`, `program_error`.

Before opening a PR:

```
solwhy catalog lint catalog/
cargo test
```

## Add test cases

`scripts/collect_fixtures.py` records real failed transactions into `tests/fixtures/raw/` (git-ignored). To add one to the committed corpus:
1. Copy it into `tests/fixtures/cases/`.
2. Add a label to `tests/fixtures/labels.toml`. Write it from the evidence (logs, catalog), not from solwhy's output.
3. Run `cargo insta review` to accept the snapshot change.

## Code

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` must pass.
- Tests run offline; don't add network calls to the test suite.
