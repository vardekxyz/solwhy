# Private program catalogs

solwhy ships catalogs for public programs. Give it a local catalog for every
private program whose custom errors your bot needs to decode. Catalog files stay
outside the binary and can be deployed with the bot.

## Generate from a local IDL

```sh
mkdir -p bot-catalogs
solwhy catalog gen --idl target/idl/bot.json --output bot-catalogs/bot.toml
solwhy catalog lint bot-catalogs
```

Add `--program "$PROGRAM_ID"` if the IDL omits its deployed address. An explicit
address must agree with any address in the IDL. Omit `--output` to print TOML to
stdout. The command accepts local Anchor or Codama IDLs and runs without RPC.

## Generate a catalog from a Rust error enum

`scripts/rust_enum_to_catalog.py` turns a Rust enum into solwhy's TOML format.
Run it during the program build or release process and check the output into the
bot repository.

```sh
mkdir -p bot-catalogs
python3 scripts/rust_enum_to_catalog.py \
  path/to/program/src/error.rs BotError \
  --program "$PROGRAM_ID" \
  --name 'My Market Maker' --anchor --offset 6000 \
  --output bot-catalogs/my-market-maker.toml
solwhy catalog lint bot-catalogs
```

Set `PROGRAM_ID` to the deployed program address. The example uses Anchor's
default custom-error offset. Use the offset from your program, or omit
`--anchor --offset 6000` for a native enum whose discriminants are the runtime
codes. The converter handles simple sequential variants and decimal or hex
literal discriminants. Check the generated codes against the deployed program
whenever the enum changes.

## Attach the catalog

The CLI accepts one or more directories. Local entries override built-ins.

```sh
solwhy file failed.json --catalog bot-catalogs --json
solwhy err "$PROGRAM_ID" 6000 --catalog bot-catalogs
```

An embedded bot loads the directory once before making its long-lived explainer:

```rust
use solwhy_core::{Catalogs, Explainer};

let mut catalogs = Catalogs::embedded();
catalogs.load_dir(std::path::Path::new("bot-catalogs"))?;
let explainer = Explainer::new(&catalogs);
```

`catalog lint` checks TOML and rejects duplicate program IDs within the supplied
directories. Keep the catalog with the program revision that produced it. Error
codes from a different deployed revision can decode to the wrong variant.
