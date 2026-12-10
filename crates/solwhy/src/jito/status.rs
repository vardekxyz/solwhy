//! Read-only observations from Jito's bundle-status APIs.

use anyhow::{Result, bail};
use serde_json::{Value, json};
use solwhy_core::rpc::{Rpc, RpcError, mask_url};

const DEFAULT_INFLIGHT: &str =
    "https://mainnet.block-engine.jito.wtf/api/v1/getInflightBundleStatuses";
const DEFAULT_LANDED: &str = "https://mainnet.block-engine.jito.wtf/api/v1/getBundleStatuses";

/// Look up a bundle in Jito's short-lived in-flight index and its landed index.
///
/// A custom endpoint is an RPC endpoint that supports both methods. The public
/// Jito endpoint uses distinct method paths, so it is selected only by default.
pub(super) fn lookup(id: &str, endpoint: Option<&str>) -> Result<Value> {
    if !valid_id(id) {
        bail!("bundle id must be 64 hexadecimal characters or a base58 identifier");
    }
    let (inflight_url, landed_url) = match endpoint {
        Some(url) if url.starts_with("https://") || url.starts_with("http://") => (url, url),
        Some(_) => bail!("--jito-url must start with http:// or https://"),
        None => (DEFAULT_INFLIGHT, DEFAULT_LANDED),
    };
    let inflight_rpc = Rpc::new(inflight_url);
    let landed_rpc = Rpc::new(landed_url);
    let params = json!([[id]]);

    let inflight = match inflight_rpc.call("getInflightBundleStatuses", params.clone()) {
        Ok(result) => observation(id, &result, "inflight"),
        Err(error) => error_observation(&error),
    };
    let landed = match landed_rpc.call("getBundleStatuses", params) {
        Ok(result) => observation(id, &result, "landed"),
        Err(error) => error_observation(&error),
    };

    if inflight["observation"] == "error" && landed["observation"] == "error" {
        bail!(
            "getInflightBundleStatuses failed ({}); getBundleStatuses failed ({})",
            inflight["error"],
            landed["error"]
        );
    }

    Ok(json!({
        "schema": "solwhy.jito.status.v1",
        "bundle_id": id,
        "endpoints": {
            "inflight": mask_url(inflight_url),
            "landed": mask_url(landed_url),
        },
        "inflight": inflight,
        "landed": landed,
    }))
}

fn observation(id: &str, result: &Value, kind: &str) -> Value {
    if result.is_null() {
        return missing(None, kind);
    }
    let context_slot = result.pointer("/context/slot").and_then(Value::as_u64);
    let values = match result.get("value") {
        Some(Value::Null) => return missing(context_slot, kind),
        Some(Value::Array(values)) => values,
        _ => return invalid_response(),
    };
    if values
        .iter()
        .any(|value| !value.is_null() && value.get("bundle_id").and_then(Value::as_str).is_none())
    {
        return invalid_response();
    }
    let record = values.iter().find(|value| value["bundle_id"] == id);
    if let Some(record) = record {
        let valid = if kind == "inflight" {
            record["status"].is_string()
        } else {
            record["slot"].as_u64().is_some()
        };
        if !valid {
            return invalid_response();
        }
    }
    match record {
        Some(record) => json!({
            "observation": "found",
            "context_slot": context_slot,
            "record": record,
        }),
        None => missing(context_slot, kind),
    }
}

fn missing(context_slot: Option<u64>, kind: &str) -> Value {
    json!({
        "observation": if kind == "inflight" { "missing_or_expired" } else { "not_landed_or_missing" },
        "context_slot": context_slot,
    })
}

fn invalid_response() -> Value {
    json!({"observation": "error", "error": {"kind": "invalid_response"}})
}

fn error_observation(error: &RpcError) -> Value {
    let error = match error {
        RpcError::Transport { .. } => json!({"kind": "transport"}),
        RpcError::Rpc { code, .. } => json!({"kind": "rpc", "code": code}),
        RpcError::NotFound(_) => json!({"kind": "not_found"}),
        RpcError::Shape(_) => json!({"kind": "invalid_response"}),
    };
    json!({"observation": "error", "error": error})
}

fn valid_id(id: &str) -> bool {
    if id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return true;
    }
    (16..=512).contains(&id.len()) && bs58::decode(id).into_vec().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "bundle";

    #[test]
    fn finds_only_the_requested_bundle() {
        let result = json!({"context":{"slot": 7}, "value":[
            {"bundle_id":"other", "status":"Landed"},
            {"bundle_id": ID, "status":"Invalid", "landed_slot": null}
        ]});
        let got = observation(ID, &result, "inflight");
        assert_eq!(got["observation"], "found");
        assert_eq!(got["context_slot"], 7);
        assert_eq!(got["record"]["status"], "Invalid");
    }

    #[test]
    fn null_result_is_an_absent_landed_record() {
        let got = observation(ID, &Value::Null, "landed");
        assert_eq!(got["observation"], "not_landed_or_missing");
    }

    #[test]
    fn missing_landed_is_not_reported_as_a_cause() {
        let got = observation(ID, &json!({"context":{"slot": 7}, "value":[]}), "landed");
        assert_eq!(got["observation"], "not_landed_or_missing");
        assert!(got.get("record").is_none());
    }

    #[test]
    fn malformed_response_is_an_error_observation() {
        assert_eq!(
            observation(ID, &json!({"value": {}}), "inflight")["observation"],
            "error"
        );
        assert_eq!(
            observation(ID, &json!({"value": [7]}), "inflight")["error"]["kind"],
            "invalid_response"
        );
    }

    #[test]
    fn accepts_hex_and_base58_bundle_ids() {
        assert!(valid_id(&"a".repeat(64)));
        assert!(valid_id(
            "2id3YC2jK9G5Wo2phDx4gJVAew8DcY5NAojnVuao8rkxwPYPe8cSwE5GzhEgJA2y8fVjDEo6iR6ykBvDxrTQrtpb"
        ));
        assert!(!valid_id("not a bundle id"));
    }
}
