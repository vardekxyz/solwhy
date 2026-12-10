# solwhy

Why did my Solana transaction fail?

`solwhy` takes a transaction signature, or an unsigned transaction you are about to send, and tells you:
- which instruction failed, and in which program (including deep inside a CPI)
- the decoded error name and message, not `custom program error: 0x1771`
- what kind of failure it is: slippage, out of compute, missing account, stale blockhash, and so on
- what to change

It is a single Rust binary. It needs nothing but an RPC endpoint, and it has a stable JSON output for bots and agents.

A real failed swap from mainnet:

```
$ solwhy <signature>
✗ SLIPPAGE LIMIT HIT  41BZ…BpFr · slot 479516387 · v1

  Instruction #0 (Jupiter Aggregator v6) failed: SlippageToleranceExceeded: Slippage tolerance exceeded (custom error 6001 / 0x1771)
  class: slippage · decoded by catalog:jupiter-v6.toml

  Fix
  The price moved past your minimum output between quote and execution. Re-quote and
  resend, widen slippage, or add a priority fee so the transaction lands sooner after the
  quote.

  Call trace
  #0  Jupiter Aggregator v6                              115,605 CU  failed  ← origin
    └─  9H6t…q6Rp                                         58,538 CU  ok
      └─  Token-2022                                       3,290 CU  ok
    └─  Orca Whirlpool                                    43,918 CU  ok
      └─  SPL Token                                          105 CU  ok

  compute 115,605 / 140,144 CU · fee 0.000010 SOL
```

Ran out of compute? `--resim` re-runs the transaction against current state with the maximum limit and measures what it needs:

```
$ solwhy sim tx.b64 --resim
✗ RAN OUT OF COMPUTE UNITS  simulation · legacy

  Instruction #1 (Memo) failed: ProgramFailedToComplete: out of compute units (exceeded CUs meter at BPF instruction)
  ...
  Re-simulation (current state, fresh blockhash)
  as-is: fails: Instruction #1 (Memo) failed: ...
  with 1,400,000 CU: succeeds, used 37,055 CU
  set the compute-unit limit to 43,000 (SetComputeUnitLimit)
```

## Install

```
cargo install solwhy
```

Needs Rust 1.85 or newer. Prebuilt binaries for macOS, Linux and Windows are also on [Releases](https://github.com/vardekxyz/solwhy/releases). Each comes with a SHA-256 checksum and a GitHub build-provenance attestation:

```
gh attestation verify solwhy-v0.3.0-<target>.tar.gz --repo vardekxyz/solwhy
```

The library is [`solwhy-core`](https://crates.io/crates/solwhy-core) if you want to embed the explainer.

## Usage

```
solwhy <signature>                 explain a landed transaction
solwhy <signature> --resim         ...and re-simulate it against current state
solwhy sim <tx|file|->             simulate a legacy, v0 or v1 transaction (base64/base58) and explain it
solwhy sim <tx> --resim            ...and measure the compute it really needs
solwhy file <getTransaction.json>  explain a saved RPC response, offline
solwhy batch [<list>|-]            explain signatures in order as JSON Lines
solwhy jito status <bundle-id>     read Jito's in-flight and landed bundle status
solwhy jito import <file|->        explain saved Jito evidence offline
solwhy mcp                         run as an MCP server for coding agents
solwhy err <program> <code>        look up an error code (decimal or 0x hex)
solwhy catalog gen <program>       build a catalog from a program's on-chain IDL
solwhy catalog gen --idl <file>    build a catalog from local IDL JSON, offline
solwhy catalog lint [dir]          validate catalog files
solwhy catalog list                list programs with built-in catalogs
```

Flags can go before or after the subcommand. Output flags: `--json` (schema `solwhy.report.v1`), `--md` (for pasting into issues), `--full-trace`, `--no-color`.

RPC: `--rpc <url|mainnet|devnet|localhost>`, else `$SOLANA_RPC_URL`, else the Solana CLI config, else public mainnet-beta. Only the scheme and host of the URL are ever printed, so API keys in the URL stay out of output.

Exit codes: `0` the transaction succeeded, `10` it failed and was explained, `11` it failed and the cause is unknown, `12` the signature is not on chain at that RPC (it never landed, or has not yet), `2` usage or RPC error. With `--json`, errors print a `solwhy.error.v1` object on stdout instead of a report. A bot can branch on these without parsing output. `solwhy err` exits `11` when the code is not found, and `solwhy catalog lint` exits `1` when a catalog is invalid.

## Batch diagnostics

```sh
solwhy batch signatures.txt --summary > results.jsonl 2> summary.json
solwhy batch --files --summary < saved-response-paths.txt > results.jsonl 2> summary.json
```

Supply one signature or saved `getTransaction` JSON path per line. Use `-` or omit the input to read stdin. Blank lines are skipped, duplicates are processed in order, and saved paths resolve relative to the working directory. Signature mode looks up each transaction sequentially. File mode runs offline. Both accept repeatable `--catalog <dir>` flags.

Each stdout line is a `solwhy.batch.item.v1` object with the input, its original line number, an outcome (`success`, `explained`, `unknown`, `unavailable`, or `error`), and either a report or a structured error. Batch continues after per-item errors and exits `2` if any input or RPC call errors while fetching a transaction. An unavailable transaction has its own outcome, even when its status probe fails. A completed batch with only reports and unavailable transactions exits `0`.

`--summary` writes one `solwhy.batch.summary.v1` object to stderr with the total number of inputs and counts by outcome, failure class, and originating program ID. Program counts use the top-level program when no CPI origin is available and omit failures with no identified program.

[Generate and load a private catalog](docs/private-catalogs.md) to decode custom errors from your own programs.

## Jito bundles

```sh
solwhy jito status "$BUNDLE_ID"
solwhy jito import evidence.json --catalog bot-catalogs
```

Bundle status shows what Jito observed. To diagnose a rejection or an execution
failure, import a captured submit response, Searcher result, or bundle simulation.
See the [Jito evidence format](docs/jito.md).

## How decoding works

Failures bubble up: when a DEX called through Jupiter fails, every frame above it prints `failed` too. solwhy parses the runtime log into a call tree and starts from the first failing frame, where the error actually happened. Then it tries, in order:

1. **Runtime errors.** Names like `BlockhashNotFound`, `InsufficientFundsForFee` and `ComputationalBudgetExceeded`, with plain-language meanings.
2. **Anchor error logs.** Anchor programs print `AnchorError … Error Code: X. Error Message: Y`, which needs no IDL.
3. **Built-in catalogs.** One TOML file per program in [`catalog/`](catalog/), each generated from upstream source or the on-chain IDL and listing that source.
4. **The program's on-chain IDL.** Fetched live from Program Metadata (`ProgM6JC…`) or the legacy Anchor IDL account.
5. **Anchor framework codes (100-5999).** Applied only when the program is known to use Anchor. Otherwise they appear as a hedged note.
6. **The program's own log text.** Used when it reads as a sentence; hex dumps and `key=value` lines don't count.

If none of these work, the class is `unknown` and confidence is low. solwhy doesn't guess.

Built-in catalogs:
- System
- SPL Token, Token-2022, Associated Token Account
- Anchor framework
- Jupiter v6, DCA, Limit Order v2, Perpetuals
- Raydium AMM v4, CLMM, CPMM, LaunchLab
- Orca Whirlpool
- Meteora DLMM, DAMM v1, DAMM v2, Dynamic Bonding Curve
- Pump.fun, PumpSwap, Pump fees
- Lifinity v2, OpenBook v2
- Kamino Lend, marginfi v2
- Marinade, Squads v4, Metaplex Bubblegum

## Use it from an agent

`solwhy mcp` runs a [Model Context Protocol](https://modelcontextprotocol.io) server on stdio with three read-only tools: `explain_transaction`, `simulate_transaction` and `lookup_error`. To add it to Claude Code:

```
claude mcp add solwhy -- solwhy mcp --rpc mainnet
```

Other MCP clients take the same command (`solwhy mcp`, plus any flags). The RPC endpoint is fixed when the server starts, so a tool call can't redirect it.

[`skills/solwhy/SKILL.md`](skills/solwhy/SKILL.md) is an agent skill that tells a coding agent when to call solwhy and what to do with each failure class. Copy or link the folder into your agent's skills directory.

## Accuracy

`tests/fixtures/cases/` holds 114 real failed mainnet transactions, one per distinct failure pattern, recorded from the RPC. They were labeled in a separate pass that never saw the classifier code (`tests/fixtures/labels.toml`). CI explains all of them offline and fails if accuracy drops below 90%, or if any labeled-known failure comes back `unknown`.

Current result: **114/114**. The classifier was tuned while looking at these cases, so treat this as a regression test, not a held-out accuracy score. Expect fresh failures to score lower.

A caveat on what that number means:
- Of all 331 failed transactions collected while building the corpus, 41% decode offline.
- Almost all the rest come from private MEV and arbitrage bot programs. These have custom error codes, no IDL, and logs that are hex dumps, so no tool can decode them. solwhy reports them as `unknown`.
- For failures in public programs (DEXs, aggregators, lending, token programs), decoding is close to complete.

A held-out check, run on 2026-12-10 against 80 fresh failures that were not in the corpus: the latest failed transactions touching Jupiter, Pump.fun, PumpSwap, Raydium, Meteora, Orca and the Token program. solwhy explained 39 of them, and all 39 failed inside a public program: slippage on Jupiter, Pump.fun, PumpSwap and Meteora, plus two Pump.fun overflows. The other 41 failed inside 14 private programs with no IDL, catalog entry or decodable log, and solwhy reported every one as `unknown` rather than guessing. To rerun it: `python3 scripts/fresh-sample.py target/release/solwhy` (public RPC, takes a few minutes, results vary with what is failing on chain at the time).

## Limits

- **Re-simulation runs against current state.** If balances, pools or oracles changed since the transaction landed, the re-run can fail or succeed for a different reason than the original. solwhy reports both runs so you can see the difference.
- **Truncated logs:** when the node truncates logs, decoding falls back to the error code alone.
- **Programs whose IDL changed after an upgrade:** older transactions are decoded against the current IDL.

## Library

`solwhy-core` is the same engine without the CLI. See the [offline embedding guide](docs/embedding.md) to reuse transaction data or simulation results you already have.


## Contributing

The most useful contribution is a catalog for a program that isn't covered yet. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT or Apache-2.0, at your option.
