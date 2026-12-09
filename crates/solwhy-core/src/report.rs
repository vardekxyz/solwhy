//! Turn a normalized transaction into a report: where it failed, what the
//! error means, what class of problem it is, and what to do.

use std::cell::RefCell;
use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

use crate::catalog::{CatalogFile, Catalogs};
use crate::classify::{Class, class_from_text};
use crate::errors::{IxError, TxError, builtin_info};
use crate::logs::{Outcome, Trace};
use crate::tx::{LimitSource, MAX_CU, TxInput};

pub const SCHEMA: &str = "solwhy.report.v1";

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Success,
    Failed,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ProgramRef {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct DecodedError {
    pub raw: Value,
    pub code: Option<u32>,
    pub hex: Option<String>,
    pub name: Option<String>,
    pub message: Option<String>,
    /// What produced the name: `anchor-log`, `catalog:<file>`, `idl`, `anchor-framework`, `runtime`.
    pub decoded_by: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Failure {
    pub class: Class,
    pub title: String,
    pub summary: String,
    pub fix: String,
    pub confidence: Confidence,
    pub instruction_index: Option<usize>,
    /// Program of the failing top-level instruction.
    pub program: Option<ProgramRef>,
    /// Program where the error originated (may be a CPI callee).
    pub origin: Option<ProgramRef>,
    pub origin_depth: Option<u32>,
    pub error: DecodedError,
    /// Last lines the originating program logged before failing.
    pub program_logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Compute {
    pub consumed: Option<u64>,
    pub limit: Option<u64>,
    pub limit_source: Option<LimitSource>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TraceNode {
    pub instruction: usize,
    pub depth: u32,
    pub program: ProgramRef,
    pub consumed: Option<u64>,
    pub outcome: Outcome,
    pub origin: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SolChange {
    pub account: String,
    pub fee_payer: bool,
    pub delta_lamports: i128,
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenChange {
    pub account: String,
    pub owner: Option<String>,
    pub mint: String,
    pub delta: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub status: Status,
    pub signature: Option<String>,
    pub slot: Option<u64>,
    pub simulated: bool,
    pub version: Option<String>,
    pub failure: Option<Failure>,
    pub compute: Compute,
    pub fee_lamports: Option<u64>,
    pub trace: Vec<TraceNode>,
    pub logs_truncated: bool,
    pub sol_changes: Vec<SolChange>,
    pub token_changes: Vec<TokenChange>,
    pub notes: Vec<String>,
}

/// Looks up a program's error table on demand (e.g. from its on-chain IDL).
pub type IdlLookup<'a> = &'a dyn Fn(&str) -> Option<CatalogFile>;

pub struct Explainer<'a> {
    pub catalogs: &'a Catalogs,
    pub idl: Option<IdlLookup<'a>>,
    idl_cache: RefCell<HashMap<String, Option<CatalogFile>>>,
}

/// Parsed `AnchorError ... Error Code: X. Error Number: N. Error Message: M.` log line.
#[derive(Debug, Clone, PartialEq)]
pub struct AnchorLog {
    pub name: String,
    pub number: Option<u32>,
    pub message: Option<String>,
}

pub fn parse_anchor_log(line: &str) -> Option<AnchorLog> {
    let i = line.find("AnchorError")?;
    let rest = &line[i..];
    let name = rest
        .split("Error Code: ")
        .nth(1)?
        .split('.')
        .next()?
        .trim()
        .to_string();
    let number = rest
        .split("Error Number: ")
        .nth(1)
        .and_then(|s| s.split('.').next())
        .and_then(|s| s.trim().parse().ok());
    let message = rest
        .split("Error Message: ")
        .nth(1)
        .map(|s| s.trim().trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty());
    Some(AnchorLog {
        name,
        number,
        message,
    })
}

/// The last `Program log:` line that reads as a sentence: at least two plain
/// alphabetic words of 3+ letters, ignoring `key=value` dumps, hex, and the
/// Anchor `Instruction: X` banner.
pub fn readable_log(logs: &[String]) -> Option<String> {
    logs.iter().rev().take(4).find_map(|l| {
        let text = l.strip_prefix("Program log: ")?.trim();
        if text.starts_with("Instruction:") || text.starts_with("0x") {
            return None;
        }
        let words = text
            .split_whitespace()
            .filter(|w| {
                let w = w.trim_matches(|c: char| ",.:;!?()".contains(c));
                w.len() >= 3 && w.chars().all(|c| c.is_ascii_alphabetic())
            })
            .count();
        (words >= 2).then(|| text.chars().take(200).collect())
    })
}

/// `Transfer: insufficient lamports 100, need 200` (System program).
fn parse_lamport_shortfall(logs: &[String]) -> Option<(u64, u64)> {
    logs.iter().find_map(|l| {
        let r = l.split("insufficient lamports ").nth(1)?;
        let (have, need) = r.split_once(", need ")?;
        Some((
            have.trim().parse().ok()?,
            need.trim().trim_end_matches('.').parse().ok()?,
        ))
    })
}

fn fmt_sol(lamports: u64) -> String {
    format!("{:.9} SOL", lamports as f64 / 1e9)
}

fn fmt_amount(raw: i128, decimals: u8) -> String {
    // decimals is a u8 from chain data; 10^39 overflows u128.
    if decimals == 0 || decimals > 38 {
        return raw.to_string();
    }
    let sign = if raw < 0 { "-" } else { "" };
    let a = raw.unsigned_abs();
    let d = 10u128.pow(decimals as u32);
    let frac = format!("{:0width$}", a % d, width = decimals as usize);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        format!("{sign}{}", a / d)
    } else {
        format!("{sign}{}.{frac}", a / d)
    }
}

impl<'a> Explainer<'a> {
    pub fn new(catalogs: &'a Catalogs) -> Self {
        Explainer {
            catalogs,
            idl: None,
            idl_cache: RefCell::new(HashMap::new()),
        }
    }

    pub fn with_idl(mut self, idl: IdlLookup<'a>) -> Self {
        self.idl = Some(idl);
        self
    }

    fn idl_catalog(&self, program: &str) -> Option<CatalogFile> {
        let f = self.idl?;
        self.idl_cache
            .borrow_mut()
            .entry(program.to_string())
            .or_insert_with(|| f(program))
            .clone()
    }

    pub fn program_ref(&self, id: &str) -> ProgramRef {
        let name = self
            .catalogs
            .program_name(id)
            .map(str::to_string)
            .or_else(|| {
                self.idl_cache
                    .borrow()
                    .get(id)
                    .and_then(|c| c.as_ref().map(|c| c.name.clone()))
            });
        ProgramRef {
            id: id.to_string(),
            name,
        }
    }

    pub fn explain(&self, tx: &TxInput) -> Report {
        let mut trace = Trace::parse(&tx.logs);
        if !tx.instructions.is_empty() {
            let programs: Vec<Option<String>> =
                tx.instructions.iter().map(|i| i.program.clone()).collect();
            trace.remap_instructions(&programs);
        }
        let err = TxError::from_json(&tx.err);
        let mut notes = Vec::new();
        if trace.truncated {
            notes.push(
                "Logs were truncated by the node; the decode relies on the error code alone."
                    .to_string(),
            );
        }

        let failure = err
            .as_ref()
            .map(|e| self.failure(tx, &trace, e, &mut notes));

        let trace_nodes = trace
            .frames
            .iter()
            .enumerate()
            .map(|(i, f)| TraceNode {
                instruction: f.top_index,
                depth: f.depth,
                program: self.program_ref(&f.program),
                consumed: f.consumed,
                outcome: f.outcome.clone(),
                origin: trace.origin == Some(i),
            })
            .collect();

        let (slot, signature) = match &tx.source {
            crate::tx::Source::Landed {
                signature, slot, ..
            } => (*slot, Some(signature.clone())),
            crate::tx::Source::Simulated => (None, None),
        };

        Report {
            schema: SCHEMA,
            status: if err.is_some() {
                Status::Failed
            } else {
                Status::Success
            },
            signature,
            slot,
            simulated: matches!(tx.source, crate::tx::Source::Simulated),
            version: tx.version.clone(),
            failure,
            compute: Compute {
                consumed: tx.cu_consumed,
                limit: tx.cu_limit.map(|l| l.0),
                limit_source: tx.cu_limit.map(|l| l.1),
            },
            fee_lamports: tx.fee,
            trace: trace_nodes,
            logs_truncated: trace.truncated,
            sol_changes: sol_changes(tx),
            token_changes: token_changes(tx),
            notes,
        }
    }

    fn failure(
        &self,
        tx: &TxInput,
        trace: &Trace,
        err: &TxError,
        notes: &mut Vec<String>,
    ) -> Failure {
        let ix_index = err.instruction_index();
        let top_program = ix_index
            .and_then(|i| tx.instructions.get(i))
            .and_then(|ix| ix.program.clone())
            .or_else(|| {
                // No message (simulation of an undecodable version): use the trace.
                ix_index.and_then(|i| {
                    trace
                        .frames
                        .iter()
                        .find(|f| f.depth == 1 && f.top_index == i)
                        .map(|f| f.program.clone())
                })
            });
        // The origin frame must belong to the failing instruction; otherwise we
        // cannot tell which program raised the error.
        let origin_frame = trace
            .origin
            .map(|i| &trace.frames[i])
            .filter(|f| ix_index.is_none_or(|ix| f.top_index == ix));
        let origin_known = origin_frame.is_some();
        let origin_program = origin_frame
            .map(|f| f.program.clone())
            .or_else(|| top_program.clone());
        let origin_logs: Vec<String> = if origin_known {
            trace.origin_logs().to_vec()
        } else {
            Vec::new()
        };
        let failed_reason = match origin_frame.map(|f| &f.outcome) {
            Some(Outcome::Failed(r)) => Some(r.clone()),
            _ => None,
        };

        let mut decoded = DecodedError {
            raw: tx.err.clone(),
            ..Default::default()
        };
        let mut class: Option<Class> = None;
        let mut confidence = Confidence::High;
        let mut fix_override: Option<String> = None;

        match err {
            TxError::Transaction { name, .. } => {
                decoded.name = Some(name.clone());
                if let Some(info) = builtin_info(name) {
                    decoded.message = Some(info.message.to_string());
                    decoded.decoded_by = Some("runtime".into());
                    class = Some(info.class);
                }
            }
            TxError::Instruction {
                error: IxError::Builtin { name, .. },
                ..
            } => {
                decoded.name = Some(name.clone());
                if let Some(info) = builtin_info(name) {
                    decoded.message = Some(info.message.to_string());
                    decoded.decoded_by = Some("runtime".into());
                    class = Some(info.class);
                }
            }
            TxError::Instruction {
                error: IxError::Custom { code },
                ..
            } => {
                decoded.code = Some(*code);
                decoded.hex = Some(format!("0x{code:x}"));
                let program = origin_program.as_deref().unwrap_or_default();
                let anchor_log = origin_logs.iter().rev().find_map(|l| parse_anchor_log(l));

                if let Some(a) = anchor_log
                    .as_ref()
                    .filter(|a| a.number.is_none_or(|n| n == *code))
                {
                    decoded.name = Some(a.name.clone());
                    decoded.message = a.message.clone();
                    decoded.decoded_by = Some("anchor-log".into());
                }
                if let Some((e, entry)) = self.catalogs.lookup(program, *code) {
                    if decoded.name.is_none() {
                        decoded.name = Some(e.name.clone());
                        decoded.message = e.message.clone();
                        decoded.decoded_by = Some(format!(
                            "catalog:{}",
                            entry.origin.rsplit('/').next().unwrap_or(&entry.origin)
                        ));
                    }
                    class = e.class();
                    fix_override = e.fix.clone();
                }
                if decoded.name.is_none() && !program.is_empty() {
                    if let Some(cat) = self.idl_catalog(program) {
                        if let Some(e) = cat.errors.iter().find(|e| e.code == *code) {
                            decoded.name = Some(e.name.clone());
                            decoded.message = e.message.clone();
                            decoded.decoded_by = Some("idl".into());
                        }
                    }
                }
                if (100..6000).contains(code) {
                    if let Some((e, _)) = self.catalogs.anchor_framework(*code) {
                        if decoded.name.is_none() {
                            let known_anchor = self
                                .catalogs
                                .program(program)
                                .is_some_and(|p| p.file.anchor)
                                || self
                                    .idl_cache
                                    .borrow()
                                    .get(program)
                                    .and_then(|c| c.as_ref())
                                    .is_some_and(|c| c.anchor)
                                || origin_logs.iter().any(|l| l.contains("AnchorError"));
                            if known_anchor {
                                decoded.name = Some(e.name.clone());
                                decoded.message = e.message.clone();
                                decoded.decoded_by = Some("anchor-framework".into());
                            } else {
                                // Not verified to be an Anchor program: offer the meaning, do not assert it.
                                notes.push(format!(
                                    "If this program is built with Anchor, code {code} is {}: {}.",
                                    e.name,
                                    e.message.as_deref().unwrap_or("")
                                ));
                            }
                        }
                        // Framework errors carry a class; use it when the name matches.
                        if class.is_none() && decoded.name.as_deref() == Some(e.name.as_str()) {
                            class = e.class();
                        }
                    }
                }
            }
        }

        if !origin_known && decoded.code.is_some() && decoded.name.is_some() {
            confidence = Confidence::Low;
            notes.push(
                "The logs do not show which program raised this code (truncated or missing); it was decoded against the failing instruction's top-level program, which may be wrong if the error came from a CPI callee.".into(),
            );
        }

        // Undecoded custom code, but the program explained itself in words: surface that.
        if decoded.name.is_none() && decoded.code.is_some() {
            if let Some(msg) = readable_log(&origin_logs) {
                decoded.message = Some(msg);
                decoded.decoded_by = Some("program-log".into());
                confidence = Confidence::Medium;
            }
        }

        // Compute exhaustion shows up as a failed-frame reason or a builtin name.
        let reason_lc = failed_reason
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_custom = matches!(
            err,
            TxError::Instruction {
                error: IxError::Custom { .. },
                ..
            }
        );
        if !is_custom
            && (reason_lc.contains("exceeded cus meter")
                || reason_lc.contains("computational budget exceeded"))
        {
            class = Some(Class::ComputeExhausted);
            // The runtime's generic name (e.g. ProgramFailedToComplete) hides the cause; say it.
            decoded.message = failed_reason
                .as_ref()
                .map(|r| format!("out of compute units ({r})"));
        }

        if class.is_none() || class == Some(Class::ProgramError) {
            if let Some(name) = &decoded.name {
                if let Some(c) =
                    class_from_text(name, decoded.message.as_deref().unwrap_or_default())
                {
                    class = Some(c);
                }
            }
        }
        if class.is_none()
            || (class == Some(Class::ProgramError)
                && decoded.decoded_by.as_deref() == Some("runtime"))
        {
            // Fall back to what the program said in its logs.
            let text = origin_logs
                .iter()
                .rev()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            if let Some(c) = class_from_text("", &text) {
                class = Some(c);
                if decoded.name.is_none() {
                    confidence = Confidence::Medium;
                    notes.push("Classified from the program's log text; the error code itself is not in any catalog.".into());
                }
            }
        }
        let class = match class {
            Some(c) => c,
            None if decoded.name.is_some()
                || decoded.decoded_by.as_deref() == Some("program-log") =>
            {
                Class::ProgramError
            }
            None => {
                confidence = Confidence::Low;
                Class::Unknown
            }
        };

        let top_ref = top_program.as_deref().map(|p| self.program_ref(p));
        let origin_ref = origin_program.as_deref().map(|p| self.program_ref(p));
        let summary = summarize(
            ix_index,
            top_ref.as_ref(),
            origin_ref.as_ref(),
            origin_frame.map(|f| f.depth),
            &decoded,
            failed_reason.as_deref(),
        );
        let fix = fix_override
            .or_else(|| fee_payer_fix(err.name()).map(str::to_string))
            .unwrap_or_else(|| specific_fix(class, tx, trace, &origin_logs));

        let program_logs = origin_logs
            .iter()
            .filter(|l| l.starts_with("Program log:") || !l.starts_with("Program "))
            .rev()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

        Failure {
            class,
            title: class.title().to_string(),
            summary,
            fix,
            confidence,
            instruction_index: ix_index,
            program: top_ref,
            origin: origin_ref,
            origin_depth: origin_frame.map(|f| f.depth),
            error: decoded,
            program_logs,
        }
    }
}

fn name_of(p: &ProgramRef) -> String {
    p.name.clone().unwrap_or_else(|| short(&p.id))
}

pub fn short(id: &str) -> String {
    if id.len() > 12 {
        format!("{}…{}", &id[..4], &id[id.len() - 4..])
    } else {
        id.to_string()
    }
}

fn summarize(
    ix: Option<usize>,
    top: Option<&ProgramRef>,
    origin: Option<&ProgramRef>,
    depth: Option<u32>,
    d: &DecodedError,
    reason: Option<&str>,
) -> String {
    let mut s = String::new();
    match (ix, top) {
        (Some(i), Some(t)) => s.push_str(&format!("Instruction #{i} ({})", name_of(t))),
        (Some(i), None) => s.push_str(&format!("Instruction #{i}")),
        _ => s.push_str("The transaction"),
    }
    s.push_str(" failed");
    if let (Some(o), Some(t)) = (origin, top) {
        if o.id != t.id || depth.is_some_and(|d| d > 1) {
            s.push_str(&format!(
                " inside {} (CPI depth {})",
                name_of(o),
                depth.unwrap_or(1)
            ));
        }
    }
    s.push_str(": ");
    match (&d.name, &d.message) {
        (Some(n), Some(m)) => s.push_str(&format!("{n}: {m}")),
        (Some(n), None) => s.push_str(n),
        (None, _) => s.push_str(reason.unwrap_or("undecoded error")),
    }
    if let (Some(c), Some(h)) = (d.code, &d.hex) {
        s.push_str(&format!(" (custom error {c} / {h})"));
    }
    s
}

/// Runtime errors about the fee payer need fee-payer advice, not their class's generic text.
fn fee_payer_fix(name: &str) -> Option<&'static str> {
    Some(match name {
        "InvalidAccountForFee" => {
            "The fee payer must be a writable, system-owned account with SOL. Check it is the first signer and that it exists on this cluster (a new wallet has no account until it receives SOL)."
        }
        "AccountNotFound" => {
            "The fee payer (or another account the transaction must load) does not exist on this cluster. Fund the fee payer with SOL first, and check you are on the right cluster."
        }
        "InsufficientFundsForFee" => {
            "The fee payer does not hold enough SOL for the fee (base fee plus priority fee). Top it up or lower the priority fee."
        }
        _ => return None,
    })
}

fn specific_fix(class: Class, tx: &TxInput, trace: &Trace, origin_logs: &[String]) -> String {
    let base = class.fix();
    match class {
        Class::ComputeExhausted => {
            let used = tx.cu_consumed.or(trace.top_level_consumed());
            match (used, tx.cu_limit) {
                (Some(u), Some((l, src))) => {
                    let src = match src {
                        LimitSource::TransactionConfig if l == 0 => {
                            "the v1 transaction config sets no limit, which means 0"
                        }
                        LimitSource::TransactionConfig => "set in the transaction config",
                        LimitSource::Instruction => "set by SetComputeUnitLimit",
                        LimitSource::Default => "the runtime default; no limit was set",
                        LimitSource::Logs => "read from logs",
                    };
                    let knob = if tx.version.as_deref() == Some("1") {
                        "the compute-unit limit in the v1 transaction config (v1 ignores SetComputeUnitLimit)"
                    } else {
                        "SetComputeUnitLimit"
                    };
                    // When the limit was tiny, a 1.5x bump is useless; probe at least 200k.
                    let next = (((l as f64 * 1.5) as u64).max(200_000)).div_ceil(10_000) * 10_000;
                    format!(
                        "Used {u} CU against a limit of {l} ({src}), so the real need is above {l}. Re-simulate with a higher limit (try {}) to measure it, then set {knob} ~15% above the measured value (max 1,400,000). `solwhy <sig> --resim` or `solwhy sim <tx> --resim` does this for you.",
                        next.min(MAX_CU)
                    )
                }
                _ => base.to_string(),
            }
        }
        Class::InsufficientFunds => match parse_lamport_shortfall(origin_logs) {
            Some((have, need)) => format!(
                "The account had {} but needed {} (short by {}). {base}",
                fmt_sol(have),
                fmt_sol(need),
                fmt_sol(need.saturating_sub(have))
            ),
            None => base.to_string(),
        },
        // Without logs the base advice ("the logs are the best clue") points at nothing.
        Class::Unknown if origin_logs.is_empty() => "No catalog, IDL, or log line decodes this error, and no program logs were recorded for the failing instruction. Programs with no published IDL, often private trading bots, fail like this. If it is your program, look the code up in its source; if it is a public program, add its errors to a catalog (see CONTRIBUTING.md).".to_string(),
        _ => base.to_string(),
    }
}

fn sol_changes(tx: &TxInput) -> Vec<SolChange> {
    tx.pre_balances
        .iter()
        .zip(&tx.post_balances)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .filter_map(|(i, (a, b))| {
            Some(SolChange {
                account: tx.account_keys.get(i)?.clone(),
                fee_payer: i == 0,
                delta_lamports: *b as i128 - *a as i128,
            })
        })
        .collect()
}

fn token_changes(tx: &TxInput) -> Vec<TokenChange> {
    let mut out = Vec::new();
    let pre: HashMap<usize, &crate::tx::TokenBalance> = tx
        .pre_token_balances
        .iter()
        .map(|t| (t.account_index, t))
        .collect();
    let post: HashMap<usize, &crate::tx::TokenBalance> = tx
        .post_token_balances
        .iter()
        .map(|t| (t.account_index, t))
        .collect();
    let mut idx: Vec<usize> = pre.keys().chain(post.keys()).copied().collect();
    idx.sort_unstable();
    idx.dedup();
    for i in idx {
        let a = pre
            .get(&i)
            .and_then(|t| t.amount.parse::<i128>().ok())
            .unwrap_or(0);
        let b = post
            .get(&i)
            .and_then(|t| t.amount.parse::<i128>().ok())
            .unwrap_or(0);
        if a == b {
            continue;
        }
        let t = post.get(&i).or(pre.get(&i)).unwrap();
        out.push(TokenChange {
            account: tx
                .account_keys
                .get(i)
                .cloned()
                .unwrap_or_else(|| format!("#{i}")),
            owner: t.owner.clone(),
            mint: t.mint.clone(),
            delta: fmt_amount(b - a, t.decimals),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_anchor_error_lines() {
        let l = "Program log: AnchorError thrown in programs/pump/src/sell_v2.rs:382. Error Code: TooLittleSolReceived. Error Number: 6003. Error Message: slippage: Too little SOL received to sell the given amount of tokens..";
        let a = parse_anchor_log(l).unwrap();
        assert_eq!(a.name, "TooLittleSolReceived");
        assert_eq!(a.number, Some(6003));
        assert!(a.message.unwrap().starts_with("slippage: Too little SOL"));
        let b = parse_anchor_log("Program log: AnchorError occurred. Error Code: NotEnoughTickArrayAccount. Error Number: 6023. Error Message: Not enough tick array account.").unwrap();
        assert_eq!(b.number, Some(6023));
        assert_eq!(b.message.as_deref(), Some("Not enough tick array account"));
        assert!(parse_anchor_log("Program log: hello").is_none());
    }

    #[test]
    fn readable_logs_only() {
        let l = |s: &str| vec![format!("Program log: {s}")];
        assert_eq!(
            readable_log(&l("No profitable buy/sell pair was found")).as_deref(),
            Some("No profitable buy/sell pair was found")
        );
        assert_eq!(
            readable_log(&l("slip_pre dir=1 fv=61193848 pool=61215990 edge_raw=361")),
            None
        );
        assert_eq!(readable_log(&l("0x4152425f4e4f4f50, 0xa, 0x1")), None);
        assert_eq!(readable_log(&l("Instruction: Route")), None);
        assert_eq!(readable_log(&l("13")), None);
    }

    #[test]
    fn shortfall_and_amount_formatting() {
        let l = vec!["Transfer: insufficient lamports 1000, need 2500".to_string()];
        assert_eq!(parse_lamport_shortfall(&l), Some((1000, 2500)));
        assert_eq!(fmt_amount(-1_500_000, 6), "-1.5");
        assert_eq!(fmt_amount(42, 0), "42");
        assert_eq!(fmt_amount(1_000_000, 6), "1");
        assert_eq!(fmt_amount(5, 200), "5");
    }
}
