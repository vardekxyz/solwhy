//! solwhy: why did my Solana transaction fail?

mod render;

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use solwhy_core::catalog::{self, Catalogs};
use solwhy_core::classify::Class;
use solwhy_core::report::{Explainer, Report, Status};
use solwhy_core::rpc::Rpc;
use solwhy_core::{TxInput, idl, resim, wire};

const DEFAULT_RPC: &str = "https://api.mainnet-beta.solana.com";

/// Exit codes: 0 succeeded, 10 failed and explained, 11 failed with an unknown cause, 2 usage/RPC error.
#[derive(Parser)]
#[command(name = "solwhy", version, about = "Why did my Solana transaction fail?", long_about = None)]
#[command(args_conflicts_with_subcommands = true, arg_required_else_help = true)]
struct Cli {
    /// Transaction signature to explain.
    signature: Option<String>,

    #[command(flatten)]
    out: Output,

    /// Re-simulate against current state (and with more compute if it ran out).
    #[arg(long)]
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

#[derive(Subcommand)]
enum Cmd {
    /// Simulate a serialized transaction (base64 or base58; file path or `-` for stdin) and explain it.
    Sim {
        input: String,
        #[arg(long)]
        resim: bool,
    },
    /// Explain a saved getTransaction JSON response, offline.
    File { path: PathBuf },
    /// Look up a program's custom error code (decimal or 0x hex).
    Err { program: String, code: String },
    /// Catalog tools.
    #[command(subcommand)]
    Catalog(CatalogCmd),
}

#[derive(Subcommand)]
enum CatalogCmd {
    /// Validate catalog TOML files (defaults to the built-in set).
    Lint { dirs: Vec<PathBuf> },
    /// Generate a catalog from a program's on-chain IDL and print it as TOML.
    Gen { program: String },
    /// List programs with built-in catalogs.
    List,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("solwhy: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn rpc_url(flag: &Option<String>) -> String {
    if let Some(u) = flag.as_ref().filter(|u| !u.is_empty()) {
        return expand_moniker(u);
    }
    let cfg =
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/solana/cli/config.yml"));
    if let Some(text) = cfg.and_then(|p| std::fs::read_to_string(p).ok()) {
        for line in text.lines() {
            if let Some(u) = line.strip_prefix("json_rpc_url:") {
                let u = u.trim().trim_matches(['"', '\'']);
                if !u.is_empty() {
                    return u.to_string();
                }
            }
        }
    }
    DEFAULT_RPC.to_string()
}

fn expand_moniker(u: &str) -> String {
    match u {
        "mainnet" | "mainnet-beta" | "m" => DEFAULT_RPC.into(),
        "devnet" | "d" => "https://api.devnet.solana.com".into(),
        "testnet" | "t" => "https://api.testnet.solana.com".into(),
        "localhost" | "l" => "http://127.0.0.1:8899".into(),
        other => other.into(),
    }
}

fn load_catalogs(dirs: &[PathBuf]) -> Result<Catalogs> {
    let mut c = Catalogs::embedded();
    for d in dirs {
        c.load_dir(d)
            .with_context(|| format!("loading catalogs from {}", d.display()))?;
    }
    Ok(c)
}

fn run(cli: Cli) -> Result<u8> {
    let out = cli.out.clone();
    match cli.cmd {
        None => {
            let sig = cli.signature.context("missing signature")?;
            explain_signature(&sig, cli.resim, &out)
        }
        Some(Cmd::Sim { input, resim }) => explain_sim(&input, resim, &out),
        Some(Cmd::File { path }) => explain_file(&path, &out),
        Some(Cmd::Err { program, code }) => lookup_err(&program, &code, &out),
        Some(Cmd::Catalog(c)) => catalog_cmd(c, &out),
    }
}

fn exit_code(r: &Report) -> u8 {
    match (&r.status, r.failure.as_ref().map(|f| f.class)) {
        (Status::Success, _) => 0,
        (Status::Failed, Some(Class::Unknown)) => 11,
        (Status::Failed, _) => 10,
    }
}

fn idl_lookup(rpc: &Rpc) -> impl Fn(&str) -> Option<catalog::CatalogFile> + '_ {
    move |p: &str| match idl::fetch(rpc, p) {
        Ok(Some(f)) => Some(idl::catalog_from_idl(p, &f)),
        _ => None,
    }
}

fn emit(report: &Report, resim: Option<&resim::Resim>, out: &Output) -> Result<u8> {
    if out.json {
        let mut v = serde_json::to_value(report)?;
        if let Some(r) = resim {
            v["resim"] = serde_json::to_value(r)?;
        }
        println!("{}", serde_json::to_string_pretty(&v)?);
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

fn explain_signature(sig: &str, do_resim: bool, out: &Output) -> Result<u8> {
    if bs58::decode(sig).into_vec().map(|b| b.len()).unwrap_or(0) != 64 {
        bail!("`{sig}` is not a transaction signature (expected 64 bytes of base58)");
    }
    let rpc = Rpc::new(rpc_url(&out.rpc));
    let catalogs = load_catalogs(&out.catalogs)?;
    let lookup = idl_lookup(&rpc);
    let mut ex = Explainer::new(&catalogs);
    if !out.no_idl {
        ex = ex.with_idl(&lookup);
    }
    let v = rpc
        .get_transaction(sig)
        .with_context(|| format!("fetching {sig} from {}", rpc.host()))?;
    let tx = TxInput::from_get_transaction(sig, &v)?;
    let report = ex.explain(&tx);
    let rs = if do_resim {
        let bytes = rpc
            .get_transaction_bytes(sig)
            .context("fetching raw transaction for re-simulation")?;
        Some(resim::resimulate(&rpc, &ex, &bytes).context("re-simulating")?)
    } else {
        None
    };
    emit(&report, rs.as_ref(), out)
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

fn explain_sim(input: &str, do_resim: bool, out: &Output) -> Result<u8> {
    let bytes = wire::decode_text(&read_input(input)?)?;
    let rpc = Rpc::new(rpc_url(&out.rpc));
    let catalogs = load_catalogs(&out.catalogs)?;
    let lookup = idl_lookup(&rpc);
    let mut ex = Explainer::new(&catalogs);
    if !out.no_idl {
        ex = ex.with_idl(&lookup);
    }
    let parsed = wire::parse(&bytes).ok();
    let lookups = match &parsed {
        Some(p) => resim::load_lookups(&rpc, p)?,
        None => Default::default(),
    };
    let (mut report, _) = resim::simulate_and_explain(&rpc, &ex, &bytes, parsed.as_ref(), &lookups)
        .with_context(|| format!("simulating on {}", rpc.host()))?;
    if parsed.is_none() {
        report.notes.push(
            wire::parse(&bytes)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default(),
        );
    }
    let rs = if do_resim && report.status == Status::Failed {
        Some(resim::resimulate(&rpc, &ex, &bytes)?)
    } else {
        None
    };
    emit(&report, rs.as_ref(), out)
}

fn explain_file(path: &PathBuf, out: &Output) -> Result<u8> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path)?).context("parsing JSON")?;
    // Accept a bare getTransaction result, a JSON-RPC envelope, or a solwhy fixture.
    let (tx, sig) = if let Some(t) = v.get("getTransaction") {
        (
            t.clone(),
            v.get("signature")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        )
    } else if let Some(t) = v.get("result") {
        (t.clone(), String::new())
    } else {
        (v.clone(), String::new())
    };
    let sig = if sig.is_empty() {
        tx.pointer("/transaction/signatures/0")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    } else {
        sig
    };
    let catalogs = load_catalogs(&out.catalogs)?;
    let ex = Explainer::new(&catalogs);
    let report = ex.explain(&TxInput::from_get_transaction(&sig, &tx)?);
    emit(&report, None, out)
}

fn parse_code(s: &str) -> Result<u32> {
    let s = s.trim();
    let v = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16),
        None => s.parse(),
    };
    v.with_context(|| format!("`{s}` is not an error code"))
}

fn lookup_err(program: &str, code: &str, out: &Output) -> Result<u8> {
    let code = parse_code(code)?;
    let catalogs = load_catalogs(&out.catalogs)?;
    let program = resolve_program_alias(&catalogs, program);
    let mut hit = catalogs.lookup(&program, code).map(|(e, entry)| {
        (
            e.clone(),
            format!(
                "catalog:{}",
                entry.origin.rsplit('/').next().unwrap_or(&entry.origin)
            ),
        )
    });
    if hit.is_none() && !out.no_idl {
        let rpc = Rpc::new(rpc_url(&out.rpc));
        if let Ok(Some(f)) = idl::fetch(&rpc, &program) {
            let cat = idl::catalog_from_idl(&program, &f);
            hit = cat
                .errors
                .iter()
                .find(|e| e.code == code)
                .cloned()
                .map(|e| (e, format!("idl:{}", f.address)));
        }
    }
    if hit.is_none() && (100..6000).contains(&code) {
        hit = catalogs.anchor_framework(code).map(|(e, _)| {
            (
                e.clone(),
                "anchor-framework (if the program uses Anchor)".into(),
            )
        });
    }
    let name = catalogs.program_name(&program).map(str::to_string);
    if out.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "program": program, "program_name": name, "code": code, "hex": format!("0x{code:x}"),
                "found": hit.is_some(),
                "name": hit.as_ref().map(|h| &h.0.name),
                "message": hit.as_ref().and_then(|h| h.0.message.clone()),
                "class": hit.as_ref().and_then(|h| h.0.class().or_else(|| solwhy_core::classify::class_from_text(&h.0.name, h.0.message.as_deref().unwrap_or("")))).map(|c| c.as_str()),
                "source": hit.as_ref().map(|h| &h.1),
            }))?
        );
    } else {
        match &hit {
            Some((e, src)) => {
                println!(
                    "{} {} (0x{code:x}): {}",
                    name.as_deref().unwrap_or(&program),
                    code,
                    e.name
                );
                if let Some(m) = &e.message {
                    println!("  {m}");
                }
                println!("  source: {src}");
            }
            None => println!(
                "{code} (0x{code:x}) is not in any catalog for {}",
                name.as_deref().unwrap_or(&program)
            ),
        }
    }
    Ok(if hit.is_some() { 0 } else { 11 })
}

/// Accept a catalog file stem (e.g. `spl-token`) or exact name in place of a program id.
fn resolve_program_alias(c: &Catalogs, s: &str) -> String {
    if c.program(s).is_some() {
        return s.to_string();
    }
    let want = s.to_ascii_lowercase();
    c.iter()
        .find(|e| {
            e.origin
                .rsplit('/')
                .next()
                .and_then(|f| f.strip_suffix(".toml"))
                .is_some_and(|f| f == want)
                || e.file.name.to_ascii_lowercase() == want
        })
        .map(|e| e.file.program.clone())
        .unwrap_or_else(|| s.to_string())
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
        CatalogCmd::Gen { program } => {
            let rpc = Rpc::new(rpc_url(&out.rpc));
            let f = idl::fetch(&rpc, &program)?.with_context(|| format!("no on-chain IDL found for {program} (checked Program Metadata and the legacy Anchor IDL account)"))?;
            let cat = idl::catalog_from_idl(&program, &f);
            if cat.errors.is_empty() {
                bail!("the IDL at {} has no errors section", f.address);
            }
            print!("{}", toml::to_string(&cat)?);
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
