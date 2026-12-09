//! Re-simulate a transaction against current chain state: does it still fail,
//! and if it ran out of compute, how much does it actually need?

use serde::Serialize;
use serde_json::Value;

use crate::classify::Class;
use crate::report::{Explainer, Report, Status};
use crate::rpc::{Rpc, RpcError};
use crate::tx::{MAX_CU, TxInput};
use crate::wire::{self, ParsedTx};

#[derive(Debug, Clone, Serialize)]
pub struct ResimRun {
    pub cu_limit: Option<u64>,
    pub status: Status,
    pub class: Option<Class>,
    pub summary: Option<String>,
    pub consumed: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Resim {
    /// The same message, fresh blockhash, current state.
    pub as_is: ResimRun,
    /// With the compute-unit limit raised to the maximum (only after a compute failure).
    pub raised_cu: Option<ResimRun>,
    /// Measured need plus 15% headroom.
    pub suggested_cu_limit: Option<u64>,
    pub notes: Vec<String>,
}

/// Resolve v0 address lookup tables to (writable, readonly) keys.
pub fn load_lookups(rpc: &Rpc, parsed: &ParsedTx) -> Result<(Vec<String>, Vec<String>), RpcError> {
    let (mut w, mut r) = (Vec::new(), Vec::new());
    for l in &parsed.lookups {
        let data = rpc.account_data(&l.table)?.map(|d| d.0).unwrap_or_default();
        w.extend(wire::resolve_lookup(&data, &l.writable).unwrap_or_default());
        r.extend(wire::resolve_lookup(&data, &l.readonly).unwrap_or_default());
    }
    Ok((w, r))
}

/// Simulate raw bytes and explain the result.
pub fn simulate_and_explain(
    rpc: &Rpc,
    explainer: &Explainer,
    bytes: &[u8],
    parsed: Option<&ParsedTx>,
    lookups: &(Vec<String>, Vec<String>),
) -> Result<(Report, Value), RpcError> {
    let sim = rpc.simulate(bytes)?;
    let tx = TxInput::from_simulation(&sim, parsed, (&lookups.0, &lookups.1));
    Ok((explainer.explain(&tx), sim))
}

fn run(report: &Report, cu_limit: Option<u64>) -> ResimRun {
    ResimRun {
        cu_limit,
        status: report.status,
        class: report.failure.as_ref().map(|f| f.class),
        summary: report.failure.as_ref().map(|f| f.summary.clone()),
        consumed: report.compute.consumed,
    }
}

pub fn resimulate(rpc: &Rpc, explainer: &Explainer, bytes: &[u8]) -> Result<Resim, RpcError> {
    let mut notes = Vec::new();
    let parsed = match wire::parse(bytes) {
        Ok(p) => Some(p),
        Err(e) => {
            notes.push(e.to_string());
            None
        }
    };
    let lookups = match &parsed {
        Some(p) => load_lookups(rpc, p)?,
        None => Default::default(),
    };
    let (first, _) = simulate_and_explain(rpc, explainer, bytes, parsed.as_ref(), &lookups)?;
    let as_is = run(
        &first,
        parsed.as_ref().and_then(|p| p.cu_limit.map(|c| c.1)),
    );

    let mut raised_cu = None;
    let mut suggested = None;
    if as_is.class == Some(Class::ComputeExhausted) {
        match parsed.as_ref().and_then(|p| wire::with_cu_limit(bytes, p, MAX_CU as u32)) {
            Some(patched) => {
                let (second, _) = simulate_and_explain(rpc, explainer, &patched, parsed.as_ref(), &lookups)?;
                let r = run(&second, Some(MAX_CU));
                if r.status == Status::Success {
                    suggested = r.consumed.map(|c| ((c as f64 * 1.15) as u64).div_ceil(1000) * 1000).map(|c| c.min(MAX_CU));
                }
                raised_cu = Some(r);
            }
            None => notes.push(
                "Could not raise the limit for re-simulation: the transaction has no SetComputeUnitLimit instruction to rewrite (or its version is not decoded). Add one and simulate again.".into(),
            ),
        }
    }
    Ok(Resim {
        as_is,
        raised_cu,
        suggested_cu_limit: suggested,
        notes,
    })
}
