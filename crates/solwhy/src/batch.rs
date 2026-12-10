use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Args;
use serde_json::{Value, json};
use solwhy_core::report::{Explainer, Report};
use solwhy_core::rpc::Rpc;

use crate::ops::{self, NotOnChain, Opts};

#[derive(Args)]
pub struct Batch {
    /// File listing signatures or saved response paths, one per line. Use '-' for stdin.
    #[arg(default_value = "-")]
    input: PathBuf,
    /// Read saved getTransaction JSON paths instead of signatures. Runs offline.
    #[arg(long)]
    files: bool,
    /// Write aggregate counts as a JSON object to stderr.
    #[arg(long)]
    summary: bool,
}

#[derive(Default)]
struct Counts {
    total: usize,
    outcomes: BTreeMap<&'static str, usize>,
    classes: BTreeMap<&'static str, usize>,
    programs: BTreeMap<String, usize>,
}

pub fn run(args: Batch, opts: &Opts) -> Result<u8> {
    let catalogs = ops::load_catalogs(&opts.catalogs)?;
    let rpc = (!args.files).then(|| Rpc::new(ops::rpc_url(&opts.rpc)));
    let lookup = rpc.as_ref().map(ops::idl_lookup);
    let offline = Explainer::new(&catalogs);

    let stdin = io::stdin();
    let reader: Box<dyn BufRead> = if args.input.as_os_str() == "-" {
        Box::new(stdin.lock())
    } else {
        Box::new(BufReader::new(
            File::open(&args.input).with_context(|| format!("opening {}", args.input.display()))?,
        ))
    };
    let mut output = io::stdout().lock();
    let mut counts = Counts::default();
    let mut had_error = false;
    for (index, line) in reader.lines().enumerate() {
        let line = line.context("reading batch input")?;
        let input = line.trim();
        if input.is_empty() {
            continue;
        }
        let result = match &rpc {
            Some(rpc) => ops::fetch_signature(input, rpc).map(|tx| {
                // Keep per-report IDL state local. The shared lookup caches
                // successful responses and misses, and retries RPC errors.
                let mut explainer = Explainer::new(&catalogs);
                if let Some(lookup) = lookup.as_ref().filter(|_| !opts.no_idl) {
                    explainer = explainer.with_idl(lookup);
                }
                explainer.explain(&tx)
            }),
            None => explain_file(input, &offline),
        };
        let (outcome, report, error) = match result {
            Ok(report) => {
                let outcome = match ops::exit_code(&report) {
                    0 => "success",
                    11 => "unknown",
                    _ => "explained",
                };
                if let Some(failure) = report.failure.as_ref().filter(|_| args.summary) {
                    *counts.classes.entry(failure.class.as_str()).or_default() += 1;
                    if let Some(program) = failure.origin.as_ref().or(failure.program.as_ref()) {
                        *counts.programs.entry(program.id.clone()).or_default() += 1;
                    }
                }
                (outcome, ops::report_json(&report, None)?, Value::Null)
            }
            Err(error) => {
                let missing = error.downcast_ref::<NotOnChain>();
                let outcome = if missing.is_some() {
                    "unavailable"
                } else {
                    had_error = true;
                    "error"
                };
                (outcome, Value::Null, ops::error_json(&error))
            }
        };
        counts.total += 1;
        *counts.outcomes.entry(outcome).or_default() += 1;
        writeln!(
            output,
            "{}",
            json!({
                "schema": "solwhy.batch.item.v1",
                "line": index + 1,
                "input": input,
                "outcome": outcome,
                "report": report,
                "error": error,
            })
        )?;
        output.flush()?;
    }
    if args.summary {
        writeln!(
            io::stderr().lock(),
            "{}",
            json!({
                "schema": "solwhy.batch.summary.v1",
                "total": counts.total,
                "outcomes": counts.outcomes,
                "classes": counts.classes,
                "programs": counts.programs,
            })
        )?;
    }
    Ok(if had_error { 2 } else { 0 })
}

fn explain_file(path: &str, explainer: &Explainer<'_>) -> Result<Report> {
    let file = File::open(path).with_context(|| format!("opening {path}"))?;
    let value = serde_json::from_reader(BufReader::new(file)).context("parsing JSON")?;
    ops::explain_saved(&value, explainer)
}
