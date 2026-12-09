# Changelog

## 0.1.0

First release.

- `solwhy <signature>` explains a landed transaction: the failing instruction and program (even inside a CPI chain), the decoded error, a failure class, and a fix.
- `solwhy sim` simulates a serialized legacy, v0 or v1 transaction and explains the result. `--resim` re-runs a compute failure at the maximum limit and suggests a limit, adding a SetComputeUnitLimit instruction or setting the v1 transaction config as needed.
- `solwhy err` names a program error code. `solwhy file` explains a saved RPC response offline.
- `solwhy mcp` is an MCP server on stdio with `explain_transaction`, `simulate_transaction` and `lookup_error`.
- Error catalogs for 25 programs, generated from upstream source or on-chain IDLs, plus on-chain IDL lookup (Program Metadata and legacy Anchor) for programs without one.
- JSON output (`solwhy.report.v1`), Markdown output, and exit codes a script can branch on.
- 114 labeled mainnet failures run offline in CI as a regression suite; all 114 classify as labeled.
