# Changelog

## Unreleased

- `solwhy err` accepts looser program names: `token`, `SPL_Token` and `spl token` all resolve to SPL Token.

## 0.1.1

- 12 more error catalogs from on-chain IDLs: Jupiter DCA, Limit Order v2 and Perpetuals; Raydium LaunchLab; Meteora DAMM v1 and Dynamic Bonding Curve; Pump fees; Lifinity v2; OpenBook v2; Marinade; Squads v4; Metaplex Bubblegum. 37 programs in total.
- Classification: a wrong authority, admin or signer account is now `constraint_mismatch`; `missing_signature` needs the error to say a signature is missing. `stale_oracle` now covers only freshness, confidence and price-validity errors.
- `solwhy mcp` caches on-chain IDL lookups for the life of the server, so repeat lookups skip the RPC.

## 0.1.0

First release.

- `solwhy <signature>` explains a landed transaction: the failing instruction and program (even inside a CPI chain), the decoded error, a failure class, and a fix.
- `solwhy sim` simulates a serialized legacy, v0 or v1 transaction and explains the result. `--resim` re-runs a compute failure at the maximum limit and suggests a limit, adding a SetComputeUnitLimit instruction or setting the v1 transaction config as needed.
- `solwhy err` names a program error code. `solwhy file` explains a saved RPC response offline.
- `solwhy mcp` is an MCP server on stdio with `explain_transaction`, `simulate_transaction` and `lookup_error`.
- Error catalogs for 37 programs, generated from upstream source or on-chain IDLs, plus on-chain IDL lookup (Program Metadata and legacy Anchor) for programs without one.
- JSON output (`solwhy.report.v1`), Markdown output, and exit codes a script can branch on.
- 114 labeled mainnet failures run offline in CI as a regression suite; all 114 classify as labeled.
