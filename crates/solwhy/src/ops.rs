//! The work behind each command, returning data. The terminal renderer and the
//! MCP server both call these.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use solwhy_core::catalog::{self, Catalogs};
use solwhy_core::classify::{Class, class_from_text};
use solwhy_core::report::{Explainer, Report, Status};
use solwhy_core::resim::{self, Resim};
use solwhy_core::rpc::Rpc;
use solwhy_core::{TxInput, idl, wire};

pub const DEFAULT_RPC: &str = "https://api.mainnet-beta.solana.com";

/// What every network command needs.
#[derive(Clone, Default)]
pub struct Opts {
    pub rpc: Option<String>,
    pub no_idl: bool,
    pub catalogs: Vec<PathBuf>,
}

pub fn rpc_url(flag: &Option<String>) -> String {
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

pub fn expand_moniker(u: &str) -> String {
    match u {
        "mainnet" | "mainnet-beta" | "m" => DEFAULT_RPC.into(),
        "devnet" | "d" => "https://api.devnet.solana.com".into(),
        "testnet" | "t" => "https://api.testnet.solana.com".into(),
        "localhost" | "l" => "http://127.0.0.1:8899".into(),
        other => other.into(),
    }
}

pub fn load_catalogs(dirs: &[PathBuf]) -> Result<Catalogs> {
    let mut c = Catalogs::embedded();
    for d in dirs {
        c.load_dir(d)
            .with_context(|| format!("loading catalogs from {}", d.display()))?;
    }
    Ok(c)
}

pub fn exit_code(r: &Report) -> u8 {
    match (&r.status, r.failure.as_ref().map(|f| f.class)) {
        (Status::Success, _) => 0,
        (Status::Failed, Some(Class::Unknown)) => 11,
        (Status::Failed, _) => 10,
    }
}

/// IDL lookups cached for the life of the process, keyed by RPC host and
/// program. Matters for `solwhy mcp`, which answers many calls; misses are
/// cached too, but RPC errors are not.
static IDL_CACHE: Mutex<BTreeMap<(String, String), Option<catalog::CatalogFile>>> =
    Mutex::new(BTreeMap::new());
const IDL_CACHE_MAX: usize = 512;

fn idl_lookup(rpc: &Rpc) -> impl Fn(&str) -> Option<catalog::CatalogFile> + '_ {
    move |p: &str| {
        let key = (rpc.host(), p.to_string());
        if let Some(hit) = IDL_CACHE.lock().ok().and_then(|c| c.get(&key).cloned()) {
            return hit;
        }
        let found = match idl::fetch(rpc, p) {
            Ok(found) => found.map(|f| idl::catalog_from_idl(p, &f)),
            Err(_) => return None,
        };
        if let Ok(mut c) = IDL_CACHE.lock() {
            if c.len() >= IDL_CACHE_MAX {
                c.clear();
            }
            c.insert(key, found.clone());
        }
        found
    }
}

/// The report as JSON, with the re-simulation attached when there is one.
pub fn report_json(report: &Report, rs: Option<&Resim>) -> Result<Value> {
    let mut v = serde_json::to_value(report)?;
    if let Some(r) = rs {
        v["resim"] = serde_json::to_value(r)?;
    }
    Ok(v)
}

pub fn is_signature(s: &str) -> bool {
    bs58::decode(s).into_vec().map(|b| b.len()).unwrap_or(0) == 64
}

/// Explain a landed transaction by signature.
pub fn explain_signature(sig: &str, do_resim: bool, o: &Opts) -> Result<(Report, Option<Resim>)> {
    if !is_signature(sig) {
        bail!("`{sig}` is not a transaction signature (expected 64 bytes of base58)");
    }
    let rpc = Rpc::new(rpc_url(&o.rpc));
    let catalogs = load_catalogs(&o.catalogs)?;
    let lookup = idl_lookup(&rpc);
    let mut ex = Explainer::new(&catalogs);
    if !o.no_idl {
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
    Ok((report, rs))
}

/// Simulate serialized transaction text (base64 or base58) and explain it.
pub fn explain_sim(text: &str, do_resim: bool, o: &Opts) -> Result<(Report, Option<Resim>)> {
    let bytes = wire::decode_text(text)?;
    let rpc = Rpc::new(rpc_url(&o.rpc));
    let catalogs = load_catalogs(&o.catalogs)?;
    let lookup = idl_lookup(&rpc);
    let mut ex = Explainer::new(&catalogs);
    if !o.no_idl {
        ex = ex.with_idl(&lookup);
    }
    let parsed = wire::parse(&bytes);
    let lookups = match &parsed {
        Ok(p) => resim::load_lookups(&rpc, p)?,
        Err(_) => Default::default(),
    };
    let (mut report, _) =
        resim::simulate_and_explain(&rpc, &ex, &bytes, parsed.as_ref().ok(), &lookups)
            .with_context(|| format!("simulating on {}", rpc.host()))?;
    if let Err(e) = &parsed {
        report
            .notes
            .push(format!("could not decode the transaction locally: {e}"));
    }
    let rs = if do_resim && report.status == Status::Failed {
        Some(resim::resimulate(&rpc, &ex, &bytes)?)
    } else {
        None
    };
    Ok((report, rs))
}

/// Explain a saved getTransaction JSON response, offline.
pub fn explain_json(v: &Value, o: &Opts) -> Result<Report> {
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
    let catalogs = load_catalogs(&o.catalogs)?;
    let ex = Explainer::new(&catalogs);
    Ok(ex.explain(&TxInput::from_get_transaction(&sig, &tx)?))
}

pub fn parse_code(s: &str) -> Result<u32> {
    let s = s.trim();
    let v = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16),
        None => s.parse(),
    };
    v.with_context(|| format!("`{s}` is not an error code"))
}

/// Accept a catalog file stem (e.g. `spl-token`) or exact name in place of a program id.
pub fn resolve_program_alias(c: &Catalogs, s: &str) -> String {
    if c.program(s).is_some() {
        return s.to_string();
    }
    // Compare on letters and digits only, so "spl_token", "SPL Token" and
    // "spl-token" all match, and allow dropping a leading "spl" ("token").
    fn norm(x: &str) -> String {
        x.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|ch| ch.to_ascii_lowercase())
            .collect()
    }
    let want = norm(s);
    if want.is_empty() {
        return s.to_string();
    }
    c.iter()
        .find(|e| {
            let stem = e
                .origin
                .rsplit('/')
                .next()
                .and_then(|f| f.strip_suffix(".toml"))
                .map(norm)
                .unwrap_or_default();
            let name = norm(&e.file.name);
            [&stem, &name]
                .iter()
                .any(|k| **k == want || k.strip_prefix("spl") == Some(want.as_str()))
        })
        .map(|e| e.file.program.clone())
        .unwrap_or_else(|| s.to_string())
}

/// Look up a program's error code: catalogs, then on-chain IDL, then Anchor framework codes.
pub fn lookup_err(program: &str, code: &str, o: &Opts) -> Result<Value> {
    let code = parse_code(code)?;
    let catalogs = load_catalogs(&o.catalogs)?;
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
    if hit.is_none() && !o.no_idl {
        let rpc = Rpc::new(rpc_url(&o.rpc));
        if let Some(cat) = idl_lookup(&rpc)(&program) {
            let at = cat
                .source
                .as_deref()
                .and_then(|s| s.rsplit(" at ").next())
                .unwrap_or("on-chain")
                .to_string();
            hit = cat
                .errors
                .iter()
                .find(|e| e.code == code)
                .cloned()
                .map(|e| (e, format!("idl:{at}")));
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
    Ok(json!({
        "program": program,
        "program_name": name,
        "code": code,
        "hex": format!("0x{code:x}"),
        "found": hit.is_some(),
        "name": hit.as_ref().map(|h| &h.0.name),
        "message": hit.as_ref().and_then(|h| h.0.message.clone()),
        "class": hit.as_ref().and_then(|h| h.0.class().or_else(|| class_from_text(&h.0.name, h.0.message.as_deref().unwrap_or("")))).map(|c| c.as_str()),
        "fix": hit.as_ref().and_then(|h| h.0.fix.clone()),
        "source": hit.as_ref().map(|h| &h.1),
    }))
}
