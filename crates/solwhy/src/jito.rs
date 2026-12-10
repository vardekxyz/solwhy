//! Read-only Jito diagnostics for a bundle ID or saved evidence.

mod evidence;
mod status;

use std::io;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Subcommand;
use serde_json::Value;

use crate::ops;

#[derive(Subcommand)]
pub enum Command {
    /// Query Jito's in-flight and landed status APIs for a bundle ID.
    Status {
        bundle_id: String,
        /// Full JSON-RPC endpoint supporting both Jito status methods.
        #[arg(long)]
        jito_url: Option<String>,
    },
    /// Explain saved Jito submission, Searcher, and simulation evidence offline.
    Import {
        /// Evidence JSON file, or '-' for stdin.
        path: PathBuf,
    },
}

pub fn run(command: Command, opts: &ops::Opts) -> Result<u8> {
    let report = match command {
        Command::Status {
            bundle_id,
            jito_url,
        } => status::lookup(&bundle_id, jito_url.as_deref())?,
        Command::Import { path } => {
            let input: Value = if path.as_os_str() == "-" {
                serde_json::from_reader(io::stdin().lock())
                    .context("parsing evidence from stdin")?
            } else {
                let file = std::fs::File::open(&path)
                    .with_context(|| format!("opening {}", path.display()))?;
                serde_json::from_reader(io::BufReader::new(file))
                    .with_context(|| format!("parsing evidence from {}", path.display()))?
            };
            let catalogs = ops::load_catalogs(&opts.catalogs)?;
            evidence::explain(&input, &catalogs)?
        }
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(0)
}
