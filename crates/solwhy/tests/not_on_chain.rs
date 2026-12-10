//! A signature the node has no transaction for: exit 12, a fix, and a JSON
//! error object. Uses a loopback mock RPC, so no network.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::thread;

use serde_json::{Value, json};

const SIG: &str =
    "5m2ZU9mE8Xk5YhDjkip1y5cinueczs1UB41H7pUhdfvByqyjxyuzEciFKFKPCttPTKF56uBvXAsmjpMbMuLLwaqh";

/// Serve JSON-RPC on 127.0.0.1: `getTransaction` returns null, and
/// `getSignatureStatuses` returns `status` as value[0], or a JSON-RPC error
/// when `status` is `None`.
fn mock_rpc(status: Option<Value>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { return };
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; len];
            if r.read_exact(&mut body).is_err() {
                continue;
            }
            let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let out = match (req["method"].as_str(), &status) {
                (Some("getSignatureStatuses"), Some(st)) => {
                    json!({"jsonrpc": "2.0", "id": req["id"],
                    "result": {"context": {"slot": 1}, "value": [st]}})
                }
                (Some("getSignatureStatuses"), None) => json!({"jsonrpc": "2.0", "id": req["id"],
                    "error": {"code": -32000, "message": "status lookup unavailable"}}),
                _ => json!({"jsonrpc": "2.0", "id": req["id"], "result": null}),
            }
            .to_string();
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                out.len(),
                out
            );
        }
    });
    url
}

fn run(url: &str, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args([SIG, "--rpc", url, "--no-idl"])
        .args(extra)
        .env_remove("SOLANA_RPC_URL")
        .output()
        .unwrap()
}

#[test]
fn unseen_signature_exits_12_with_a_fix() {
    let o = run(&mock_rpc(Some(Value::Null)), &[]);
    assert_eq!(o.status.code(), Some(12));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("is not on chain at http://127.0.0.1"), "{err}");
    assert!(err.contains("fresh blockhash"), "{err}");
    assert!(o.stdout.is_empty());
}

#[test]
fn unseen_signature_json_is_a_structured_error() {
    let o = run(&mock_rpc(Some(Value::Null)), &["--json"]);
    assert_eq!(o.status.code(), Some(12));
    let v: Value = serde_json::from_slice(&o.stdout).expect("stdout is JSON");
    assert_eq!(v["schema"], "solwhy.error.v1");
    assert_eq!(v["error"]["kind"], "not_on_chain");
    assert_eq!(v["error"]["signature"], SIG);
    assert_eq!(v["error"]["status"], Value::Null);
    assert!(v["error"]["fix"].as_str().unwrap().contains("blockhash"));
}

#[test]
fn seen_but_unavailable_signature_says_retry() {
    let o = run(
        &mock_rpc(Some(
            json!({"confirmationStatus": "processed", "err": null, "slot": 1}),
        )),
        &["--json"],
    );
    assert_eq!(o.status.code(), Some(12));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["error"]["kind"], "not_yet_available");
    assert_eq!(v["error"]["status"], "processed");
    assert!(v["error"]["fix"].as_str().unwrap().contains("Retry"));
}

#[test]
fn bad_input_json_error_exits_2() {
    let o = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args(["notasig", "--json"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["schema"], "solwhy.error.v1");
    assert_eq!(v["error"]["kind"], "error");
}

#[test]
fn finalized_but_unserved_points_at_history() {
    let o = run(
        &mock_rpc(Some(
            json!({"confirmationStatus": "finalized", "err": null, "slot": 1}),
        )),
        &["--json"],
    );
    assert_eq!(o.status.code(), Some(12));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["error"]["kind"], "not_served");
    assert_eq!(v["error"]["status"], "finalized");
    let fix = v["error"]["fix"].as_str().unwrap();
    assert!(fix.contains("full transaction history"), "{fix}");
    assert!(!fix.contains("few seconds"), "{fix}");
}

#[test]
fn failed_status_check_does_not_claim_it_never_landed() {
    let o = run(&mock_rpc(None), &["--json"]);
    assert_eq!(o.status.code(), Some(12));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["error"]["kind"], "not_found");
    assert_eq!(v["error"]["status"], Value::Null);
    assert!(v["error"]["fix"].as_str().unwrap().contains("cannot tell"));
}

#[test]
fn usage_errors_are_json_with_json_flag() {
    let o = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args(["--json", "--bogus"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&o.stdout).expect("stdout is JSON");
    assert_eq!(v["error"]["kind"], "usage");
    assert!(v["error"]["message"].as_str().unwrap().contains("--bogus"));
    // Without --json, clap's plain usage text on stderr is unchanged.
    let o = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .arg("--bogus")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.is_empty());
    // --help still prints help and exits 0, even with --json.
    let o = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args(["--json", "--help"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&o.stdout).contains("Usage"));
}

#[test]
fn batch_signature_counts_unavailable_and_keeps_streaming() {
    let url = mock_rpc(Some(Value::Null));
    let mut child = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args(["batch", "-", "--summary", "--no-idl", "--rpc", &url])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{SIG}\n{SIG}").unwrap();
    let o = child.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(0));
    let rows = String::from_utf8(o.stdout).unwrap();
    let items: Vec<Value> = rows
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(items.len(), 2);
    for (index, item) in items.iter().enumerate() {
        assert_eq!(item["line"], index + 1);
        assert_eq!(item["input"], SIG);
        assert_eq!(item["outcome"], "unavailable");
        assert_eq!(item["error"]["error"]["kind"], "not_on_chain");
    }
    let summary: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(summary["outcomes"], json!({"unavailable": 2}));
    assert_eq!(summary["classes"], json!({}));
}
