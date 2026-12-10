---
name: solwhy
description: >-
  Explain why a Solana transaction failed, or will fail, with the solwhy CLI:
  the failing instruction and program, the decoded error name, a failure class
  (slippage, compute_exhausted, insufficient_funds, account_not_initialized,
  constraint_mismatch, blockhash_expired, ...), and a concrete fix. Use when a
  Solana transaction or simulation fails, when logs show "custom program error:
  0x..." or an InstructionError, when someone pastes a failed signature, before
  sending a transaction you built, or to name a program error code. Read-only:
  it never signs or sends.
metadata:
  version: "0.3.0"
---

# solwhy

`solwhy` turns a failed Solana transaction into a diagnosis. It reads the
runtime logs, finds the instruction that actually failed (even deep in a CPI
chain), decodes the error from built-in catalogs, the program's on-chain IDL,
or Anchor error logs, and prints a fix. It never signs or sends anything.

Install: `cargo install solwhy`, or a binary from https://github.com/vardekxyz/solwhy/releases.
Check: `solwhy --version`.

## Which command

| Situation | Command |
|---|---|
| A landed transaction failed and you have its signature | `solwhy <signature> --json` |
| Same, and you want to know if it would work now / how much compute it needs | `solwhy <signature> --resim --json` |
| You built a transaction and have not sent it yet | `solwhy sim <base64-or-base58 \| file \| -> --json` |
| Simulation said "out of compute units" | `solwhy sim <tx> --resim --json` |
| You only have a program id and an error code (e.g. `0x1771`) | `solwhy err <program-id-or-name> <code> --json` |
| You have a saved `getTransaction` JSON response | `solwhy file <path> --json` |

For a list of signatures, run `solwhy batch signatures.txt --summary`. For a
list of saved getTransaction JSON paths, add `--files`. Results are JSON Lines
on stdout and summary counts go to stderr. Batch exits 2 on input or transaction
fetch errors and continues processing subsequent entries.

For a private IDL, run `solwhy catalog gen --idl program.json --output catalog/program.toml`
with an existing output directory. Add `--program <id>` when the address is absent.
Use `solwhy catalog lint catalog` to validate it and `--catalog catalog` when decoding.

For Jito bundles, use `solwhy jito status <bundle-id>` for recent in-flight and
landed observations. Use `solwhy jito import <file|->` to explain captured submit
responses, Searcher events, or bundle simulations offline.

Flags work anywhere on the line. `--rpc <url|mainnet|devnet|localhost>` picks the
cluster (default: `$SOLANA_RPC_URL`, then the Solana CLI config, then mainnet).
`--md` gives Markdown for an issue or chat. `--no-idl` stays offline for decoding.

## Reading the result

Exit code first:

| Exit | Meaning |
|---|---|
| 0 | The transaction succeeded (or `err` found the code). |
| 10 | It failed and solwhy explained it. |
| 11 | It failed and the cause is unknown (or `err` found nothing). |
| 12 | The signature is not on chain at this RPC: it never landed, or not yet. Don't parse a report; follow the fix. |
| 2 | Bad input or RPC error. |

With `--json`, codes 12 and 2 print `{"schema": "solwhy.error.v1", "error": {"kind", "message", ...}}` on stdout. `kind` is one of:

- `not_on_chain`: the node never saw it. It was dropped or its blockhash expired; rebuild with a fresh blockhash and resend.
- `not_yet_available`: seen at `processed` only. Retry in a few seconds.
- `not_served`: it landed, but this RPC keeps no history that far back. Use an RPC with full history.
- `not_found`: the status check failed too, so solwhy can't tell. Retry or switch RPC.
- `usage` or `error`: bad arguments or input, or an RPC failure.

`--json` (schema `solwhy.report.v1`), the fields that matter:

- `failure.class`: the category; branch on this.
- `failure.fix`: the concrete next step, often with numbers (shortfall, compute limit).
- `failure.error.name` / `.message` / `.decoded_by`: what the error is and where the name came from.
- `failure.program`, `failure.instruction_index`, `failure.origin`: where it failed.
- `failure.confidence`: `high`, `medium` or `low`; say so when it is low.
- `resim.as_is.status`, `resim.suggested_cu_limit`: with `--resim`.

## Acting on it

- `slippage`: re-quote and resend; widen slippage only if the user agrees.
- `compute_exhausted`: run with `--resim`, then set the compute-unit limit to
  `resim.suggested_cu_limit` (SetComputeUnitLimit for legacy/v0; the transaction
  config for v1).
- `insufficient_funds`: the fix states the shortfall; fund or reduce the amount.
- `blockhash_expired`: rebuild with a fresh blockhash and resend promptly.
- `account_not_initialized`: usually a missing token account; create the ATA first.
- `unknown`: show `failure.program_logs` and the raw error; do not guess a meaning.

Report the class, the one-line summary, and the fix. Do not claim a cause
solwhy did not give, and do not retry a send on the user's behalf unless they
asked for it.

## As an MCP server

`solwhy mcp` serves the same three operations (`explain_transaction`,
`simulate_transaction`, `lookup_error`) over stdio. Example registration:

```
claude mcp add solwhy -- solwhy mcp --rpc mainnet
```

The RPC endpoint is fixed at startup; tool calls cannot change it.
