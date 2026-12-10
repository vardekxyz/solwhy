//! Decode evidence captured from Jito submission, Searcher events, and bundle
//! simulation. This module is deliberately offline: it never infers an auction
//! outcome from an absent status response.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use solwhy_core::{Catalogs, Explainer, TxInput, errors::TxError};

const INPUT_SCHEMA: &str = "solwhy.jito.evidence.v1";
const OUTPUT_SCHEMA: &str = "solwhy.jito.evidence.report.v1";

/// Explain a captured Jito evidence wrapper without performing any RPC calls.
///
/// The wrapper intentionally permits partial evidence. Each field is rendered
/// independently so a later status or event cannot overwrite an earlier
/// observation from the submit path.
pub(super) fn explain(input: &Value, catalogs: &Catalogs) -> Result<Value> {
    if input.get("schema").and_then(Value::as_str) != Some(INPUT_SCHEMA) {
        bail!("expected `{INPUT_SCHEMA}` evidence wrapper");
    }
    let object = input
        .as_object()
        .context("Jito evidence must be an object")?;
    let bundle_id = optional_string(object.get("bundle_id"), "bundle_id")?;
    let signatures = strings(object.get("signatures"), "signatures")?;
    let submit = object.get("submit").map(explain_submit).transpose()?;
    let events = object
        .get("events")
        .map(explain_events)
        .transpose()?
        .unwrap_or_default();
    let simulation = object
        .get("simulation")
        .map(|value| explain_simulation(value, catalogs, &signatures))
        .transpose()?;
    if submit.is_none() && events.is_empty() && simulation.is_none() {
        bail!("Jito evidence needs a submit response, BundleResult event, or simulation response");
    }
    validate_bundle_scope(bundle_id.as_deref(), submit.as_ref(), &events)?;

    Ok(json!({
        "schema": OUTPUT_SCHEMA,
        "bundle_id": bundle_id,
        "signatures": signatures,
        "submit": submit,
        "events": events,
        "simulation": simulation,
    }))
}

fn optional_string(value: Option<&Value>, name: &str) -> Result<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.is_empty() => Ok(Some(value.clone())),
        _ => bail!("`{name}` must be a non-empty string"),
    }
}

fn strings(value: Option<&Value>, name: &str) -> Result<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let array = value
        .as_array()
        .with_context(|| format!("`{name}` must be an array"))?;
    array
        .iter()
        .map(|value| {
            value
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .with_context(|| format!("`{name}` must contain non-empty strings"))
        })
        .collect()
}

fn explain_submit(value: &Value) -> Result<Value> {
    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        if !error.is_object() || value.get("result").is_some_and(|result| !result.is_null()) {
            bail!("malformed submit JSON-RPC response");
        }
        return Ok(json!({"outcome": "rejected", "error": error}));
    }
    let response = rpc_result(value).unwrap_or(value);
    if let Some(bundle_id) = response.as_str().filter(|id| !id.trim().is_empty()) {
        return Ok(json!({"outcome": "received", "bundle_id": bundle_id}));
    }
    bail!("`submit` must be a JSON-RPC envelope or a bundle id string")
}

fn explain_events(value: &Value) -> Result<Vec<Value>> {
    let events = value.as_array().context("`events` must be an array")?;
    events.iter().map(explain_event).collect()
}

fn explain_event(event: &Value) -> Result<Value> {
    let object = event.as_object().context("each event must be an object")?;
    let bundle_id = optional_string(
        object.get("bundleId").or_else(|| object.get("bundle_id")),
        "event bundle id",
    )?;
    let branches = ["accepted", "rejected", "finalized", "processed", "dropped"];
    let present: Vec<_> = branches
        .iter()
        .filter_map(|key| {
            object
                .get(*key)
                .filter(|value| !value.is_null())
                .map(|value| (*key, value))
        })
        .collect();
    if present.len() != 1 {
        bail!("event must contain exactly one BundleResult outcome");
    }
    let (branch, value) = present[0];
    if !value.is_object() {
        bail!("BundleResult `{branch}` must be an object");
    }
    let result = match branch {
        "accepted" => json!({"outcome": "forwarded", "accepted": value}),
        "finalized" => json!({"outcome": "finalized", "finalized": value}),
        "processed" => json!({"outcome": "processed", "processed": value}),
        "dropped" => {
            let reason = match value.get("reason") {
                Some(raw) => match raw.as_u64() {
                    Some(0) => json!("BlockhashExpired"),
                    Some(1) => json!("PartiallyProcessed"),
                    Some(2) => json!("NotFinalized"),
                    _ => raw.clone(),
                },
                None => Value::Null,
            };
            json!({"outcome": "dropped", "reason": reason, "dropped": value})
        }
        "rejected" => rejection(value)?,
        _ => unreachable!("recognized BundleResult branch"),
    };
    Ok(json!({"bundle_id": bundle_id, "result": result}))
}

fn rejection(value: &Value) -> Result<Value> {
    let rejection = value.as_object().context("`rejected` must be an object")?;
    let fields = [
        ("stateAuctionBidRejected", "state_auction_bid_rejected"),
        ("state_auction_bid_rejected", "state_auction_bid_rejected"),
        ("winningBatchBidRejected", "winning_batch_bid_rejected"),
        ("winning_batch_bid_rejected", "winning_batch_bid_rejected"),
        ("simulationFailure", "simulation_failed"),
        ("simulation_failure", "simulation_failed"),
        ("internalError", "internal_error"),
        ("internal_error", "internal_error"),
        ("droppedBundle", "dropped_before_forwarding"),
        ("dropped_bundle", "dropped_before_forwarding"),
    ];
    let reasons: Vec<_> = fields
        .iter()
        .filter_map(|(field, outcome)| {
            rejection
                .get(*field)
                .filter(|detail| !detail.is_null())
                .map(|detail| (*outcome, detail))
        })
        .collect();
    if reasons.len() != 1 || !reasons[0].1.is_object() {
        bail!("`rejected` must contain exactly one recognized rejection reason");
    }
    Ok(json!({"outcome": reasons[0].0, "detail": reasons[0].1}))
}

fn explain_simulation(value: &Value, catalogs: &Catalogs, signatures: &[String]) -> Result<Value> {
    if let Some(error) = value.get("error") {
        return Ok(
            json!({"summary": {"outcome": "rpc_error", "error": error}, "transaction_reports": []}),
        );
    }
    let simulation = rpc_result(value).unwrap_or(value);
    let simulation = simulation.get("value").unwrap_or(simulation);
    let object = simulation
        .as_object()
        .context("`simulation` must be an object")?;
    let summary = object.get("summary").context("simulation has no summary")?;
    let summary = simulation_summary(summary)?;
    let explainer = Explainer::new(catalogs);
    let reports = object
        .get("transactionResults")
        .or_else(|| object.get("transaction_results"))
        .map(|value| explain_transaction_results(value, &explainer, signatures))
        .transpose()?
        .unwrap_or_default();
    Ok(json!({"summary": summary, "transaction_reports": reports}))
}

fn simulation_summary(value: &Value) -> Result<Value> {
    if value == "succeeded"
        || value == "Succeeded"
        || value.get("succeeded").is_some()
        || value.get("Succeeded").is_some()
    {
        return Ok(json!({"outcome": "succeeded"}));
    }
    let failed = value
        .get("failed")
        .or_else(|| value.get("Failed"))
        .unwrap_or(value);
    if let Some(error) = failed.get("error") {
        let signature = failed
            .get("txSignature")
            .or_else(|| failed.get("tx_signature"));
        return Ok(json!({
            "outcome": "failed",
            "offending_signature": signature,
            "error": error,
        }));
    }
    bail!("simulation summary is neither succeeded nor failed")
}

fn explain_transaction_results(
    value: &Value,
    explainer: &Explainer<'_>,
    signatures: &[String],
) -> Result<Vec<Value>> {
    let results = value
        .as_array()
        .context("`transactionResults` must be an array")?;
    let mut reports = Vec::with_capacity(results.len());
    for (index, result) in results.iter().enumerate() {
        let signature = signatures.get(index);
        // `err` is the execution observation. It must be present even for
        // a successful simulation (`err: null`). An omitted field occurs
        // in partial/provider-specific responses and is not success.
        if result.get("err").is_none() {
            reports.push(json!({
                    "signature": signature,
                    "observation": "transaction_result_has_no_err",
                    "report": Value::Null,
            }));
            continue;
        }
        if !result["err"].is_null() && TxError::from_json(&result["err"]).is_none() {
            reports.push(json!({
                "signature": signature,
                "observation": "unrecognized_execution_error",
                "error": result["err"],
                "report": Value::Null,
            }));
            continue;
        }
        let input = TxInput::from_simulation(result, None, (&[], &[]));
        reports.push(json!({
                "signature": signature,
                "observation": "execution_result",
                "report": serde_json::to_value(explainer.explain(&input))?,
        }));
    }
    Ok(reports)
}

fn rpc_result(value: &Value) -> Option<&Value> {
    value.get("result")
}

fn validate_bundle_scope(
    expected: Option<&str>,
    submit: Option<&Value>,
    events: &[Value],
) -> Result<()> {
    let mut ids: Vec<&str> = expected.into_iter().collect();
    if let Some(id) = submit
        .and_then(|value| value.get("bundle_id"))
        .and_then(Value::as_str)
    {
        ids.push(id);
    }
    for event in events {
        if let Some(id) = event.get("bundle_id").and_then(Value::as_str) {
            ids.push(id);
        }
    }
    if let Some(first) = ids.first() {
        if ids.iter().any(|id| *id != *first) {
            bail!("Jito evidence contains observations for different bundle ids");
        }
    }
    Ok(())
}
