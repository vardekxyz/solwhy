//! Minimal blocking JSON-RPC client. No Solana SDK dependency.

use std::time::Duration;

use serde_json::{Value, json};

#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("rpc transport error ({host}): {msg}")]
    Transport { host: String, msg: String },
    #[error("rpc error {code}: {message}")]
    Rpc { code: i64, message: String },
    #[error(
        "transaction {0} not found (wrong cluster, too old for this node, or not yet confirmed)"
    )]
    NotFound(String),
    #[error("unexpected rpc response: {0}")]
    Shape(String),
}

pub struct Rpc {
    url: String,
    agent: ureq::Agent,
}

/// Show only scheme and host: RPC URLs often carry API keys in the path or query.
pub fn mask_url(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = host.rsplit('@').next().unwrap_or(host);
    if scheme.is_empty() {
        host.to_string()
    } else {
        format!("{scheme}://{host}")
    }
}

impl Rpc {
    pub fn new(url: impl Into<String>) -> Rpc {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        Rpc {
            url: url.into(),
            agent,
        }
    }

    pub fn host(&self) -> String {
        mask_url(&self.url)
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        if !(self.url.starts_with("https://") || self.url.starts_with("http://")) {
            return Err(RpcError::Transport {
                host: self.host(),
                msg: "RPC URL must start with http:// or https://".into(),
            });
        }
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut last = String::new();
        for attempt in 0..4u32 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(500 * 2u64.pow(attempt)));
            }
            let resp = self
                .agent
                .post(&self.url)
                .header("content-type", "application/json")
                .send_json(&body);
            let mut resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    // Transport errors can echo the full URL (and any API key in it).
                    last = e.to_string().replace(&self.url, &self.host());
                    continue;
                }
            };
            let status = resp.status().as_u16();
            if status == 429 || status >= 500 {
                last = format!("HTTP {status}");
                continue;
            }
            let v: Value = resp
                .body_mut()
                .with_config()
                .limit(64 << 20)
                .read_json()
                .map_err(|e| RpcError::Transport {
                    host: self.host(),
                    msg: format!("HTTP {status}: {e}"),
                })?;
            if let Some(err) = v.get("error") {
                return Err(RpcError::Rpc {
                    code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
            return v
                .get("result")
                .cloned()
                .ok_or_else(|| RpcError::Shape("no result".into()));
        }
        Err(RpcError::Transport {
            host: self.host(),
            msg: last,
        })
    }

    /// `getTransaction` in `json` encoding: the node resolves lookup tables and
    /// normalizes every message version (legacy, v0, v1) to the same shape.
    pub fn get_transaction(&self, signature: &str) -> Result<Value, RpcError> {
        let cfg = json!({"encoding": "json", "maxSupportedTransactionVersion": 1, "commitment": "confirmed"});
        let v = self.call("getTransaction", json!([signature, cfg]))?;
        if v.is_null() {
            Err(RpcError::NotFound(signature.to_string()))
        } else {
            Ok(v)
        }
    }

    /// `getSignatureStatuses` with history search: the confirmation status the
    /// node knows for a signature (`processed`, `confirmed`, `finalized`), or
    /// `None` when the node has never seen it.
    pub fn signature_status(&self, signature: &str) -> Result<Option<String>, RpcError> {
        let v = self.call(
            "getSignatureStatuses",
            json!([[signature], {"searchTransactionHistory": true}]),
        )?;
        let st = v
            .get("value")
            .and_then(|a| a.get(0))
            .ok_or_else(|| RpcError::Shape("getSignatureStatuses without value[0]".into()))?;
        if st.is_null() {
            return Ok(None);
        }
        Ok(Some(
            st.get("confirmationStatus")
                .and_then(Value::as_str)
                .unwrap_or("processed")
                .to_string(),
        ))
    }

    /// Raw wire bytes of a landed transaction (for re-simulation).
    pub fn get_transaction_bytes(&self, signature: &str) -> Result<Vec<u8>, RpcError> {
        let cfg = json!({"encoding": "base64", "maxSupportedTransactionVersion": 1, "commitment": "confirmed"});
        let v = self.call("getTransaction", json!([signature, cfg]))?;
        let b64 = v
            .pointer("/transaction/0")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::Shape("transaction bytes missing".into()))?;
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| RpcError::Shape(e.to_string()))
    }

    /// Simulate without signature checks against the latest blockhash.
    pub fn simulate(&self, tx: &[u8]) -> Result<Value, RpcError> {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(tx);
        let cfg = json!({
            "encoding": "base64",
            "sigVerify": false,
            "replaceRecentBlockhash": true,
            "innerInstructions": true,
            "commitment": "processed",
        });
        let v = self.call("simulateTransaction", json!([b64, cfg]))?;
        v.get("value")
            .cloned()
            .ok_or_else(|| RpcError::Shape("simulate: no value".into()))
    }

    /// Account data, or `None` if the account does not exist.
    pub fn account_data(&self, address: &str) -> Result<Option<(Vec<u8>, String)>, RpcError> {
        let v = self.call(
            "getAccountInfo",
            json!([address, {"encoding": "base64", "commitment": "confirmed"}]),
        )?;
        let Some(val) = v.get("value").filter(|x| !x.is_null()) else {
            return Ok(None);
        };
        let owner = val
            .get("owner")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let b64 = val
            .pointer("/data/0")
            .and_then(Value::as_str)
            .unwrap_or_default();
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| RpcError::Shape(e.to_string()))?;
        Ok(Some((data, owner)))
    }
}

#[cfg(test)]
mod tests {
    use super::mask_url;

    #[test]
    fn masks_keys_in_path_query_and_userinfo() {
        assert_eq!(
            mask_url("https://mainnet.helius-rpc.com/?api-key=SECRET"),
            "https://mainnet.helius-rpc.com"
        );
        assert_eq!(
            mask_url("https://x.quiknode.pro/SECRET/"),
            "https://x.quiknode.pro"
        );
        assert_eq!(
            mask_url("https://user:pw@rpc.example.com/path"),
            "https://rpc.example.com"
        );
        assert_eq!(mask_url("http://127.0.0.1:8899"), "http://127.0.0.1:8899");
        assert_eq!(
            mask_url("https://rpc.example.com#SECRET"),
            "https://rpc.example.com"
        );
    }
}
