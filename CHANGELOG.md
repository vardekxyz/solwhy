# Changelog

## 0.3.0

- `solwhy jito status` reads Jito's recent in-flight and landed bundle status. The report preserves both observations without inferring a rejection reason.
- `solwhy jito import` explains saved submit responses, Searcher result events, and bundle simulations offline. It can use private catalogs to decode structured transaction failures.

## 0.2.0

- `solwhy batch` processes signatures or saved RPC response paths from stdin or a file. It emits one JSON line per input and can summarize outcomes, failure classes, and originating programs.
- `solwhy catalog gen --idl` generates a private catalog from local IDL JSON. The private-catalog guide also covers converting Rust error enums.
- The offline embedding guide and runnable example show how to explain an existing transaction response or simulation result with `solwhy-core`.

## 0.1.2

- A signature the RPC has no transaction for now exits `12`. A `getSignatureStatuses` check separates four cases, each with its own fix: it never landed (dropped, or its blockhash expired), it is only `processed` so far, it landed but this RPC keeps no history that far back, or the status check failed too.
- With `--json`, every error prints a `solwhy.error.v1` object on stdout, argument errors included. `--help` and `--version` are unchanged.
- Unknown failures with no program logs now say so, instead of pointing at logs that don't exist.
- `scripts/fresh-sample.py` reruns the held-out accuracy check from the README.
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
