# Embed solwhy in a bot

`solwhy-core` explains results already collected by your bot. It does not need an
RPC connection for this path. Keep one `Catalogs` value and one `Explainer` for
the lifetime of the process, then pass that explainer into each failure handler.

## Landed transaction saved by the bot

Store the `result` of `getTransaction` using `encoding: "json"`. `jsonParsed`
does not retain the instruction indexes that solwhy needs. Pass the stored result
and its signature into `TxInput::from_get_transaction`.

```rust
use solwhy_core::{Explainer, TxInput};

fn explain_saved(
    explainer: &Explainer<'_>,
    signature: &str,
    saved_get_transaction: &serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let input = TxInput::from_get_transaction(signature, saved_get_transaction)
        ?;
    let report = explainer.explain(&input);
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
```

[`offline.rs`](../crates/solwhy-core/examples/offline.rs) is a runnable,
network-free version using a saved response from the test corpus:

```sh
cargo run -p solwhy-core --example offline
```

## Existing `simulateTransaction` result

The simulation result supplies logs, error, and compute consumption. To identify
the failing top-level instruction, retain the serialized transaction and parse it
when the bot builds the transaction. Versioned transactions also need the lookup
table addresses that the bot resolved while compiling it. `from_simulation` is
offline once those values are available.

```rust
use solwhy_core::{Explainer, TxInput};
use solwhy_core::wire;

fn explain_simulation(
    explainer: &Explainer<'_>,
    serialized_transaction: &[u8],
    simulation_value: &serde_json::Value,
    loaded_writable: &[String],
    loaded_readonly: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let parsed = wire::parse(serialized_transaction)?;
    let input = TxInput::from_simulation(
        simulation_value,
        Some(&parsed),
        (loaded_writable, loaded_readonly),
    );
    let report = explainer.explain(&input);
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
```

Pass `None` for the parsed transaction only when it is unavailable. solwhy can
still decode logs and program errors, but it cannot reliably name the top-level
instruction or calculate the transaction's configured compute limit.

## Geyser and other streams

Adapt the stream event into the same two inputs. Build a `getTransaction`-shaped
JSON value containing `transaction.message`, `meta.err`, `meta.logMessages`,
account keys, and loaded addresses, then call `from_get_transaction`. Preserve
the transaction's JSON instruction representation with `programIdIndex` and
numeric `accounts`. A parsed-instruction-only event drops information needed to
map failures through CPI.

For private programs, load the bot's catalog files once with `Catalogs::load_dir`
before constructing the explainer. The [private catalog workflow](private-catalogs.md)
shows how to generate and validate those files.
