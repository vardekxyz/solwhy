//! `solwhy mcp`: a Model Context Protocol server on stdio.
//!
//! Newline-delimited JSON-RPC 2.0. Three read-only tools: explain a landed
//! transaction, simulate-and-explain a serialized one, and look up an error
//! code. The RPC endpoint is fixed when the server starts (flag, env, or
//! Solana CLI config); tool calls cannot redirect it.

use std::io::{BufRead, Read, Write};

use anyhow::Result;
use serde_json::{Value, json};

use crate::ops::{self, Opts};
use crate::render;

/// Newest first. A client asking for one of these gets it echoed back;
/// anything else gets the newest.
const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// Largest accepted serialized-transaction text (v1 transactions are up to 4 KiB raw).
const MAX_TX_TEXT: usize = 64 * 1024;
/// Largest accepted JSON-RPC message line.
const MAX_LINE: usize = 1024 * 1024;

const TOOL_NAMES: &[&str] = &[
    "explain_transaction",
    "simulate_transaction",
    "lookup_error",
];

const INSTRUCTIONS: &str = "solwhy explains why a Solana transaction failed: which instruction and program failed, the decoded error name, a failure class, and a concrete fix. Use explain_transaction for a landed signature, simulate_transaction before sending a transaction you built (pass resim=true to measure the compute it needs), and lookup_error for a bare program error code like 0x1771.";

fn tools() -> Value {
    let ro = json!({ "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true });
    json!([
        {
            "name": "explain_transaction",
            "title": "Explain a Solana transaction",
            "description": "Fetch a landed transaction by signature and explain it: failing instruction and program, decoded error, failure class (slippage, compute_exhausted, insufficient_funds, ...), and a fix. With resim=true, also re-simulate it against current state and measure the compute it needs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "signature": { "type": "string", "description": "Base58 transaction signature." },
                    "resim": { "type": "boolean", "description": "Re-simulate against current state.", "default": false }
                },
                "required": ["signature"],
                "additionalProperties": false
            },
            "annotations": ro
        },
        {
            "name": "simulate_transaction",
            "title": "Simulate and explain a Solana transaction",
            "description": "Simulate a serialized transaction (legacy, v0 or v1; base64 or base58) without sending it, and explain the result. Signatures are not checked and the blockhash is replaced. With resim=true and a compute failure, re-run at the maximum limit and suggest one.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "transaction": { "type": "string", "description": "Serialized transaction, base64 or base58." },
                    "resim": { "type": "boolean", "description": "On failure, re-simulate and measure the compute needed.", "default": false }
                },
                "required": ["transaction"],
                "additionalProperties": false
            },
            "annotations": ro
        },
        {
            "name": "lookup_error",
            "title": "Look up a Solana program error code",
            "description": "Name a program's custom error code (decimal or 0x hex) from built-in catalogs, the program's on-chain IDL, or Anchor framework codes. `program` is a program id or a catalog name such as jupiter-v6 or spl-token.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "program": { "type": "string", "description": "Program id (base58) or catalog name." },
                    "code": { "type": ["string", "integer"], "description": "Error code, e.g. 6001 or \"0x1771\"." }
                },
                "required": ["program", "code"],
                "additionalProperties": false
            },
            "annotations": ro
        }
    ])
}

fn call_tool(name: &str, args: &Value, o: &Opts) -> Result<(String, Value), String> {
    let s = |k: &str| args.get(k).and_then(Value::as_str);
    let resim = args.get("resim").and_then(Value::as_bool).unwrap_or(false);
    let report = |r: Result<(solwhy_core::Report, Option<solwhy_core::resim::Resim>)>| {
        let (r, rs) = r.map_err(|e| format!("{e:#}"))?;
        let v = ops::report_json(&r, rs.as_ref()).map_err(|e| e.to_string())?;
        Ok((render::markdown(&r, rs.as_ref()), v))
    };
    match name {
        "explain_transaction" => {
            let sig = s("signature").ok_or("missing `signature`")?.trim();
            report(ops::explain_signature(sig, resim, o))
        }
        "simulate_transaction" => {
            let tx = s("transaction").ok_or("missing `transaction`")?;
            if tx.len() > MAX_TX_TEXT {
                return Err(format!("`transaction` is over {MAX_TX_TEXT} characters"));
            }
            report(ops::explain_sim(tx, resim, o))
        }
        "lookup_error" => {
            let program = s("program").ok_or("missing `program`")?.trim();
            let code = match args.get("code") {
                Some(Value::String(c)) => c.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => return Err("missing `code`".into()),
            };
            let v = ops::lookup_err(program, &code, o).map_err(|e| format!("{e:#}"))?;
            let text = if v["found"].as_bool() == Some(true) {
                format!(
                    "{} {} ({}): {}{}{}",
                    v["program_name"]
                        .as_str()
                        .or(v["program"].as_str())
                        .unwrap_or(""),
                    v["code"],
                    v["hex"].as_str().unwrap_or(""),
                    v["name"].as_str().unwrap_or(""),
                    v["message"]
                        .as_str()
                        .map(|m| format!(" — {m}"))
                        .unwrap_or_default(),
                    v["source"]
                        .as_str()
                        .map(|m| format!(" [{m}]"))
                        .unwrap_or_default(),
                )
            } else {
                format!(
                    "{} ({}) is not in any catalog or IDL for {}",
                    v["code"],
                    v["hex"].as_str().unwrap_or(""),
                    v["program"].as_str().unwrap_or("")
                )
            };
            Ok((text, v))
        }
        other => Err(format!("unknown tool `{other}`")),
    }
}

fn handle(msg: &Value, o: &Opts) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    // Notifications (no id) never get a response.
    let id = id?;
    let result = match method {
        "initialize" => {
            let want = params.get("protocolVersion").and_then(Value::as_str);
            let version = want
                .filter(|v| PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "solwhy", "title": "solwhy", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call"
            if !TOOL_NAMES.contains(&params.get("name").and_then(Value::as_str).unwrap_or("")) =>
        {
            Err((-32602, "unknown tool".to_string()))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            Ok(match call_tool(name, &args, o) {
                Ok((text, v)) => json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": v,
                    "isError": false
                }),
                // Tool failures are results the model can read, not protocol errors.
                Err(e) => json!({
                    "content": [{ "type": "text", "text": e }],
                    "isError": true
                }),
            })
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, m)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": m } })
        }
    })
}

pub fn serve(o: &Opts) -> Result<u8> {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        // Cap each message; read one byte past the cap to detect an oversized line.
        let n = (&mut stdin)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        let reply = if buf.len() > MAX_LINE && buf.last() != Some(&b'\n') {
            // Discard the rest of the oversized line.
            let mut sink = Vec::new();
            stdin.read_until(b'\n', &mut sink)?;
            Some(
                json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": format!("message over {MAX_LINE} bytes") } }),
            )
        } else {
            let line = String::from_utf8_lossy(&buf);
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(&line) {
                Ok(msg) if msg.is_object() => handle(&msg, o),
                Ok(_) => Some(
                    json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": "expected a JSON-RPC object" } }),
                ),
                Err(e) => Some(
                    json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("parse error: {e}") } }),
                ),
            }
        };
        if let Some(r) = reply {
            serde_json::to_writer(&mut stdout, &r)?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> Opts {
        Opts {
            no_idl: true,
            ..Default::default()
        }
    }

    #[test]
    fn initialize_negotiates_version() {
        let r = handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            &opts(),
        )
        .unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        let r = handle(
            &json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}),
            &opts(),
        )
        .unwrap();
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    #[test]
    fn notifications_get_no_reply_and_unknown_methods_error() {
        assert!(
            handle(
                &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                &opts()
            )
            .is_none()
        );
        let r = handle(&json!({"jsonrpc":"2.0","id":"x","method":"nope"}), &opts()).unwrap();
        assert_eq!(r["error"]["code"], -32601);
        assert_eq!(r["id"], "x");
    }

    #[test]
    fn lists_three_read_only_tools() {
        let r = handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            &opts(),
        )
        .unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 3);
        assert!(
            tools
                .iter()
                .all(|t| t["annotations"]["readOnlyHint"] == true)
        );
    }

    #[test]
    fn lookup_error_tool_works_offline() {
        let r = handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"lookup_error","arguments":{"program":"jupiter-v6","code":"0x1771"}}}),
            &opts(),
        )
        .unwrap();
        assert_eq!(r["result"]["isError"], false);
        assert_eq!(
            r["result"]["structuredContent"]["name"],
            "SlippageToleranceExceeded"
        );
        assert!(
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("SlippageToleranceExceeded")
        );
    }

    #[test]
    fn bad_input_is_a_tool_error_not_a_protocol_error() {
        let r = handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"explain_transaction","arguments":{"signature":"nope"}}}),
            &opts(),
        )
        .unwrap();
        assert_eq!(r["result"]["isError"], true);
        let big = "A".repeat(MAX_TX_TEXT + 1);
        let r = handle(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"simulate_transaction","arguments":{"transaction": big}}}),
            &opts(),
        )
        .unwrap();
        assert_eq!(r["result"]["isError"], true);
    }
}
