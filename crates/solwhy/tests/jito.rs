//! End-to-end tests for read-only Jito status and offline evidence imports.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::thread;

use serde_json::{Value, json};

const BUNDLE: &str = "892b79ed49138bfb3aa5441f0df6e06ef34f9ee8f3976c15b323605bae0cf51d";

fn status_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for connection in listener.incoming().take(2) {
            let Ok(mut stream) = connection else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut content_length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; content_length];
            reader.read_exact(&mut body).unwrap();
            let request: Value = serde_json::from_slice(&body).unwrap();
            let result = match request["method"].as_str() {
                Some("getInflightBundleStatuses") => json!({
                    "context": {"slot": 99},
                    "value": [{"bundle_id": BUNDLE, "status": "Failed", "landed_slot": null}]
                }),
                Some("getBundleStatuses") => json!({
                    "context": {"slot": 100},
                    "value": []
                }),
                _ => json!({"context": {"slot": 0}, "value": []}),
            };
            let response =
                json!({"jsonrpc": "2.0", "id": request["id"], "result": result}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(), response
            ).unwrap();
        }
    });
    url
}

#[test]
fn status_preserves_observations_without_inventing_a_cause() {
    let output = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args(["jito", "status", BUNDLE, "--jito-url", &status_server()])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["schema"], "solwhy.jito.status.v1");
    assert_eq!(value["bundle_id"], BUNDLE);
    assert_eq!(value["inflight"]["observation"], "found");
    assert_eq!(value["inflight"]["record"]["status"], "Failed");
    assert_eq!(value["landed"]["observation"], "not_landed_or_missing");
    assert!(value["inflight"].get("reason").is_none());
}

#[test]
fn import_is_offline_and_reports_submit_event_and_simulation_evidence() {
    let evidence = json!({
        "schema": "solwhy.jito.evidence.v1",
        "bundle_id": BUNDLE,
        "signatures": [],
        "submit": {"jsonrpc": "2.0", "id": 1, "result": BUNDLE},
        "events": [
            {"bundleId": BUNDLE, "rejected": {"stateAuctionBidRejected": {"auctionId": "a"}}},
            {"bundleId": BUNDLE, "dropped": {"reason": 0}}
        ],
        "simulation": {"summary": "succeeded", "transactionResults": []}
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args(["jito", "import", "-", "--rpc", "http://127.0.0.1:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    serde_json::to_writer(child.stdin.take().unwrap(), &evidence).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["schema"], "solwhy.jito.evidence.report.v1");
    assert_eq!(value["submit"]["outcome"], "received");
    assert_eq!(
        value["events"][0]["result"]["outcome"],
        "state_auction_bid_rejected"
    );
    assert_eq!(value["events"][1]["result"]["reason"], "BlockhashExpired");
    assert_eq!(value["simulation"]["summary"]["outcome"], "succeeded");
}

#[test]
fn malformed_import_is_a_usage_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args(["jito", "import", "-"])
        .stdin(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("parsing evidence from stdin"), "{stderr}");
}
