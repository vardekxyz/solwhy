//! solwhy: why did my Solana transaction fail?

mod batch;
mod jito;
mod mcp;
mod ops;
mod private_catalog;
mod render;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use serde_json::Value;
use solwhy_core::catalog;
use solwhy_core::idl;
use solwhy_core::report::Report;
use solwhy_core::resim::Resim;
use solwhy_core::rpc::Rpc;

use ops::{exit_code, load_catalogs, rpc_url};

/// Exit codes: 0 succeeded, 10 failed and explained, 11 failed with an unknown cause, 12 not on chain, 2 usage/RPC error.
#[derive(Parser)]
#[command(name = "solwhy", version, about = "Why did my Solana transaction fail?", long_about = None)]
#[command(arg_required_else_help = true, subcommand_precedence_over_arg = true)]
struct Cli {
    /// Transaction signature to explain.
    signature: Option<String>,

    #[command(flatten)]
    out: Output,

    /// Re-simulate against current state (and with more compute if it ran out).
    #[arg(long, global = true)]
    resim: bool,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Args, Clone)]
struct Output {
    /// RPC endpoint. Falls back to $SOLANA_RPC_URL, then the Solana CLI config, then mainnet-beta.
    #[arg(long, global = true, env = "SOLANA_RPC_URL", hide_env_values = true)]
    rpc: Option<String>,
    /// Machine-readable JSON (schema solwhy.report.v1).
    #[arg(long, global = true, conflicts_with = "md")]
    json: bool,
    /// Markdown, for pasting into an issue or chat.
    #[arg(long, global = true)]
    md: bool,
    /// Do not fetch on-chain IDLs to decode unknown error codes.
    #[arg(long, global = true)]
    no_idl: bool,
    /// Extra catalog directory (repeatable); entries override built-ins.
    #[arg(long = "catalog", global = true, value_name = "DIR")]
    catalogs: Vec<PathBuf>,
    /// Show every frame of the call trace.
    #[arg(long, global = true)]
    full_trace: bool,
    /// Disable colors.
    #[arg(long, global = true)]
    no_color: bool,
}

impl Output {
    fn opts(&self) -> ops::Opts {
        ops::Opts {
            rpc: self.rpc.clone(),
            no_idl: self.no_idl,
            catalogs: self.catalogs.clone(),
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Simulate a serialized transaction (base64 or base58; file path or `-` for stdin) and explain it.
    Sim { input: String },
    /// Run as an MCP server on stdio, so coding agents can call solwhy as a tool.
    Mcp,
    /// Explain a saved getTransaction JSON response, offline.
    File { path: PathBuf },
    /// Look up a program's custom error code (decimal or 0x hex).
    Err { program: String, code: String },
    /// Explain signatures or saved responses in input order as JSON Lines.
    Batch(batch::Batch),
    /// Look up Jito bundle status or explain captured evidence.
    #[command(subcommand)]
    Jito(jito::Command),
    /// Catalog tools.
    #[command(subcommand)]
    Catalog(CatalogCmd),
}

#[derive(Subcommand)]
enum CatalogCmd {
    /// Validate catalog TOML files (defaults to the built-in set).
    Lint { dirs: Vec<PathBuf> },
    /// Generate a TOML catalog from an on-chain or local IDL.
    Gen {
        /// Program address for an on-chain lookup.
        #[arg(required_unless_present = "idl", conflicts_with = "idl")]
        program: Option<String>,
        /// Read this IDL JSON file offline.
        #[arg(long)]
        idl: Option<PathBuf>,
        /// Program address for a local IDL, if missing from the JSON.
        #[arg(long = "program", requires = "idl")]
        program_id: Option<String>,
        /// Write to a new file instead of stdout.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// List programs with built-in catalogs.
    List,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind::{DisplayHelp, DisplayVersion};
            // Keep --help and --version (and plain-text usage errors) as clap
            // prints them; with --json, usage errors become a JSON object too.
            let json = std::env::args_os().any(|a| a == "--json");
            if !json || matches!(e.kind(), DisplayHelp | DisplayVersion) {
                e.exit();
            }
            let msg = e.render().to_string();
            println!(
                "{}",
                serde_json::json!({"schema": "solwhy.error.v1", "error": {"kind": "usage", "message": msg.trim()}})
            );
            return ExitCode::from(2);
        }
    };
    let json = cli.out.json;
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            let missing = e.downcast_ref::<ops::NotOnChain>();
            if json {
                println!("{}", ops::error_json(&e));
            } else {
                eprintln!("solwhy: {e:#}");
            }
            ExitCode::from(if missing.is_some() { 12 } else { 2 })
        }
    }
}

fn run(cli: Cli) -> Result<u8> {
    let out = cli.out.clone();
    let o = out.opts();
    match cli.cmd {
        None => {
            let sig = cli.signature.context("missing signature")?;
            let (r, rs) = ops::explain_signature(&sig, cli.resim, &o)?;
            emit(&r, rs.as_ref(), &out)
        }
        Some(Cmd::Sim { input }) => {
            let (r, rs) = ops::explain_sim(&read_input(&input)?, cli.resim, &o)?;
            emit(&r, rs.as_ref(), &out)
        }
        Some(Cmd::Mcp) => mcp::serve(&o),
        Some(_) if cli.resim => {
            bail!("--resim works with a signature or `sim`, not with this command")
        }
        Some(Cmd::Batch(args)) => {
            if out.md {
                bail!("batch always writes JSON Lines");
            }
            batch::run(args, &o)
        }
        Some(Cmd::Jito(command)) => {
            if out.md {
                bail!("jito commands write JSON");
            }
            jito::run(command, &o)
        }
        Some(Cmd::File { path }) => {
            let v: Value =
                serde_json::from_str(&std::fs::read_to_string(&path)?).context("parsing JSON")?;
            emit(&ops::explain_json(&v, &o)?, None, &out)
        }
        Some(Cmd::Err { program, code }) => lookup_err(&program, &code, &out),
        Some(Cmd::Catalog(c)) => catalog_cmd(c, &out),
    }
}

fn lookup_err(program: &str, code: &str, out: &Output) -> Result<u8> {
    let v = ops::lookup_err(program, code, &out.opts())?;
    let found = v["found"].as_bool().unwrap_or(false);
    if out.json {
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        let s = |k: &str| v[k].as_str().map(render::clean);
        let who = s("program_name").or(s("program")).unwrap_or_default();
        let code = &v["code"];
        let hex = s("hex").unwrap_or_default();
        if found {
            println!("{who} {code} ({hex}): {}", s("name").unwrap_or_default());
            if let Some(m) = s("message") {
                println!("  {m}");
            }
            if let Some(f) = s("fix") {
                println!("  fix: {f}");
            }
            println!("  source: {}", s("source").unwrap_or_default());
        } else {
            println!("{code} ({hex}) is not in any catalog for {who}");
        }
    }
    Ok(if found { 0 } else { 11 })
}

fn emit(report: &Report, resim: Option<&Resim>, out: &Output) -> Result<u8> {
    if out.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&ops::report_json(report, resim)?)?
        );
    } else if out.md {
        print!("{}", render::markdown(report, resim));
    } else {
        let color = !out.no_color
            && std::env::var_os("NO_COLOR").is_none()
            && std::io::IsTerminal::is_terminal(&std::io::stdout());
        print!("{}", render::human(report, resim, color, out.full_trace));
    }
    Ok(exit_code(report))
}

fn read_input(input: &str) -> Result<String> {
    if input == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(s);
    }
    let p = std::path::Path::new(input);
    if p.is_file() {
        return Ok(std::fs::read_to_string(p)?);
    }
    // The smallest serialized transaction is ~134 bytes (~180 base64 chars), so
    // anything this short was meant as a file name.
    if input.trim().len() < 150 {
        bail!("no such file: {input}");
    }
    Ok(input.to_string())
}

fn catalog_cmd(c: CatalogCmd, out: &Output) -> Result<u8> {
    match c {
        CatalogCmd::Lint { dirs } => {
            if dirs.is_empty() {
                let mut n = 0;
                for (name, text) in catalog::EMBEDDED {
                    catalog::parse(name, text)?;
                    n += 1;
                }
                println!("ok: {n} built-in catalogs");
                return Ok(0);
            }
            let mut bad = 0;
            let mut programs = std::collections::HashMap::new();
            for d in dirs {
                let mut paths: Vec<_> = std::fs::read_dir(&d)?
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|x| x == "toml"))
                    .collect();
                paths.sort();
                for p in paths {
                    match catalog::parse(&p.display().to_string(), &std::fs::read_to_string(&p)?) {
                        Ok(f) => {
                            if let Some(prev) = programs.insert(f.program.clone(), p.clone()) {
                                eprintln!(
                                    "error: {} and {} both claim program {}",
                                    prev.display(),
                                    p.display(),
                                    f.program
                                );
                                bad += 1;
                            } else {
                                println!("ok    {} ({} errors)", p.display(), f.errors.len());
                            }
                        }
                        Err(e) => {
                            eprintln!("error: {e}");
                            bad += 1;
                        }
                    }
                }
            }
            Ok(if bad == 0 { 0 } else { 1 })
        }
        CatalogCmd::Gen {
            program,
            idl: path,
            program_id,
            output,
        } => {
            let cat = if let Some(path) = path {
                private_catalog::from_idl(&path, program_id.as_deref())?
            } else {
                let program = program.context("missing program address")?;
                let rpc = Rpc::new(rpc_url(&out.rpc));
                let f = idl::fetch(&rpc, &program)?.with_context(|| format!("no on-chain IDL found for {program} (checked Program Metadata and the legacy Anchor IDL account)"))?;
                let cat = idl::catalog_from_idl(&program, &f);
                if cat.errors.is_empty() {
                    bail!("the IDL at {} has no errors section", f.address);
                }
                cat
            };
            let text = toml::to_string(&cat)?;
            if let Some(output) = output {
                std::fs::File::create_new(&output)
                    .with_context(|| format!("creating {}", output.display()))?
                    .write_all(text.as_bytes())?;
            } else {
                print!("{text}");
            }
            Ok(0)
        }
        CatalogCmd::List => {
            let catalogs = load_catalogs(&out.catalogs)?;
            let mut rows: Vec<_> = catalogs
                .iter()
                .map(|e| {
                    (
                        e.file.name.clone(),
                        e.file.program.clone(),
                        e.file.errors.len(),
                    )
                })
                .collect();
            rows.sort();
            for (name, program, n) in rows {
                println!("{name:<34} {program:<44} {n:>4} errors");
            }
            Ok(0)
        }
    }
}
