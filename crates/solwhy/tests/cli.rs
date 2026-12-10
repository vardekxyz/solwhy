//! Offline end-to-end tests for the `solwhy` binary.
//!
//! Each test runs the real binary. Nothing here needs the network: commands that
//! could fetch an IDL get `--no-idl`, and the input-validation cases fail before
//! any RPC call. Exit codes: 0 succeeded, 10 failed and explained, 11 failed with
//! an unknown cause (or lookup not found), 12 not on chain, 2 usage, input or
//! RPC error.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

const CASES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/cases");
const LABELS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/labels.toml"
);
const BUILTIN_CATALOG_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../solwhy-core/catalog");
const SPL_TOKEN_CATALOG: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../solwhy-core/catalog/spl-token.toml"
);

fn solwhy(args: &[&str]) -> Output {
    solwhy_with_env(args, &[])
}

fn solwhy_with_env(args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_solwhy"));
    cmd.args(args)
        .env_remove("SOLANA_RPC_URL")
        .env_remove("NO_COLOR");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().expect("spawn solwhy")
}

fn code(o: &Output) -> i32 {
    o.status.code().expect("solwhy exited by signal")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn json_out(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", text(&o.stdout)))
}

fn fixture_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(CASES)
        .expect("read cases dir")
        .map(|e| e.expect("dir entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    paths
}

fn sig_of(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .expect("utf-8 fixture name")
        .to_string()
}

/// The one fixture whose signature starts with `prefix`. Prefixes keep this file free of full signatures.
fn fixture_by_prefix(prefix: &str) -> PathBuf {
    let hits: Vec<PathBuf> = fixture_paths()
        .into_iter()
        .filter(|p| sig_of(p).starts_with(prefix))
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "fixture prefix {prefix} should match exactly one case"
    );
    hits.into_iter().next().unwrap()
}

/// Slippage: Jupiter v6 6001 SlippageToleranceExceeded (labels: slippage).
fn slippage_fixture() -> PathBuf {
    fixture_by_prefix("23mfx")
}

/// Custom code 100 from a program with no catalog entry (labels: unknown).
fn unknown_fixture() -> PathBuf {
    fixture_by_prefix("21UHAA")
}

/// Program logs `seq 371230 <= stored 371231` (labels: already_processed).
fn replay_fixture() -> PathBuf {
    fixture_by_prefix("5Bmhx")
}

fn read_fixture(path: &Path) -> Value {
    let body = fs::read_to_string(path).expect("read fixture");
    serde_json::from_str(&body).expect("fixture is JSON")
}

fn spl_token_program_id() -> String {
    let text = fs::read_to_string(SPL_TOKEN_CATALOG).expect("read spl-token catalog");
    text.lines()
        .find_map(|l| l.strip_prefix("program = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .expect("program line in spl-token catalog")
        .to_string()
}

/// `[cases.SIG]` headers and their `class = "..."` lines, in file order.
fn load_labels() -> Vec<(String, String)> {
    let text = fs::read_to_string(LABELS).expect("read labels.toml");
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(sig) = line
            .strip_prefix("[cases.")
            .and_then(|s| s.strip_suffix(']'))
        {
            out.push((sig.to_string(), String::new()));
        } else if let Some(v) = line.strip_prefix("class = ") {
            let last = out
                .last_mut()
                .expect("class line before any [cases.*] header");
            last.1 = v.trim_matches('"').to_string();
        }
    }
    out
}

/// Scratch directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("solwhy-cli-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("create temp dir");
        TempDir(p)
    }

    fn path(&self) -> String {
        self.0.to_str().expect("utf-8 temp path").to_string()
    }

    fn file(&self, name: &str, body: &str) -> String {
        let p = self.0.join(name);
        fs::write(&p, body).expect("write temp file");
        p.to_str().expect("utf-8 temp path").to_string()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mcp_session(lines: &[&str]) -> (Vec<Value>, i32) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args(["mcp", "--no-idl"])
        .env_remove("SOLANA_RPC_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn solwhy mcp");
    {
        let mut stdin = child.stdin.take().expect("child stdin");
        for line in lines {
            writeln!(stdin, "{line}").expect("write request");
        }
    }
    let out = child.wait_with_output().expect("wait for solwhy mcp");
    let replies = text(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("reply is not JSON ({e}): {l}")))
        .collect();
    (replies, code(&out))
}

fn reply(replies: &[Value], id: u64) -> &Value {
    replies
        .iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("no reply for id {id}: {replies:?}"))
}

const INIT: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
const TOOLS_LIST: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
const LOOKUP_JUPITER: &str = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"lookup_error","arguments":{"program":"jupiter-v6","code":"0x1771"}}}"#;
const BAD_SIG_CALL: &str = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"explain_transaction","arguments":{"signature":"nope"}}}"#;

// ---------------------------------------------------------------- file: explain offline

#[test]
fn file_slippage_fixture_exits_10_with_class_slippage() {
    let fx = slippage_fixture();
    let p = fx.to_str().unwrap();
    let o = solwhy(&["file", p, "--json", "--no-idl"]);
    assert_eq!(code(&o), 10);
    let v = json_out(&o);
    assert_eq!(v["schema"], "solwhy.report.v1");
    assert_eq!(v["status"], "failed");
    assert_eq!(v["signature"], sig_of(&fx));
    assert_eq!(v["failure"]["class"], "slippage");
}

#[test]
fn file_unknown_cause_fixture_exits_11() {
    let fx = unknown_fixture();
    let o = solwhy(&["file", fx.to_str().unwrap(), "--json", "--no-idl"]);
    assert_eq!(code(&o), 11);
    let v = json_out(&o);
    assert_eq!(v["status"], "failed");
    assert_eq!(v["failure"]["class"], "unknown");
}

#[test]
fn file_successful_transaction_exits_0() {
    // Clear meta.err on a real fixture so the transaction reads as landed.
    let mut tx = read_fixture(&slippage_fixture());
    tx["getTransaction"]["meta"]["err"] = Value::Null;
    let dir = TempDir::new("success");
    let p = dir.file("success.json", &tx.to_string());
    let o = solwhy(&["file", &p, "--json", "--no-idl"]);
    assert_eq!(code(&o), 0);
    let v = json_out(&o);
    assert_eq!(v["status"], "success");
    assert!(
        v["failure"].is_null(),
        "a successful tx has no failure: {v}"
    );
}

#[test]
fn file_accepts_bare_json_rpc_envelope() {
    let fx = slippage_fixture();
    let envelope = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": read_fixture(&fx)["getTransaction"].clone(),
    });
    let dir = TempDir::new("envelope");
    let p = dir.file("envelope.json", &envelope.to_string());
    let o = solwhy(&["file", &p, "--json", "--no-idl"]);
    assert_eq!(code(&o), 10);
    let v = json_out(&o);
    assert_eq!(v["failure"]["class"], "slippage");
    assert_eq!(
        v["signature"],
        sig_of(&fx),
        "signature comes from transaction.signatures[0]"
    );
}

#[test]
fn file_missing_path_exits_2() {
    let o = solwhy(&["file", "/nonexistent/solwhy-test/missing.json", "--no-idl"]);
    assert_eq!(code(&o), 2);
    assert!(
        text(&o.stderr).starts_with("solwhy:"),
        "stderr: {}",
        text(&o.stderr)
    );
}

#[test]
fn file_rejects_non_json_exits_2() {
    let dir = TempDir::new("not-json");
    let p = dir.file("bad.json", "this is not json");
    let o = solwhy(&["file", &p, "--no-idl"]);
    assert_eq!(code(&o), 2);
    assert!(
        text(&o.stderr).contains("parsing JSON"),
        "stderr: {}",
        text(&o.stderr)
    );
}

#[test]
fn file_markdown_output_starts_with_heading() {
    let fx = unknown_fixture();
    let o = solwhy(&["file", fx.to_str().unwrap(), "--md", "--no-idl"]);
    assert_eq!(code(&o), 11);
    assert!(
        text(&o.stdout).starts_with("### "),
        "stdout: {}",
        text(&o.stdout)
    );
}

#[test]
fn file_human_output_names_the_class() {
    let fx = slippage_fixture();
    let o = solwhy(&["file", fx.to_str().unwrap(), "--no-idl"]);
    assert_eq!(code(&o), 10);
    assert!(
        text(&o.stdout).contains("class: slippage"),
        "stdout: {}",
        text(&o.stdout)
    );
}

// ---------------------------------------------------------------- global flags

#[test]
fn json_flag_before_subcommand_matches_flag_after() {
    let fx = slippage_fixture();
    let p = fx.to_str().unwrap();
    let before = solwhy(&["--json", "file", p, "--no-idl"]);
    let after = solwhy(&["file", p, "--json", "--no-idl"]);
    assert_eq!(code(&before), 10);
    assert_eq!(code(&after), 10);
    assert_eq!(json_out(&before), json_out(&after));
}

#[test]
fn md_flag_before_subcommand_matches_flag_after() {
    let fx = unknown_fixture();
    let p = fx.to_str().unwrap();
    let before = solwhy(&["--md", "file", p, "--no-idl"]);
    let after = solwhy(&["file", p, "--md", "--no-idl"]);
    assert_eq!(code(&before), 11);
    assert_eq!(code(&after), 11);
    assert_eq!(before.stdout, after.stdout);
}

#[test]
fn json_and_md_together_are_a_usage_error() {
    let fx = slippage_fixture();
    let o = solwhy(&["file", fx.to_str().unwrap(), "--json", "--md", "--no-idl"]);
    assert_eq!(code(&o), 2);
    // --json is on the command line, so the usage error comes back as JSON.
    let v = json_out(&o);
    assert_eq!(v["error"]["kind"], "usage");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot be used with"),
        "{v}"
    );
}

#[test]
fn no_color_flag_after_subcommand_is_accepted() {
    let fx = slippage_fixture();
    let o = solwhy(&["file", fx.to_str().unwrap(), "--no-idl", "--no-color"]);
    assert_eq!(code(&o), 10);
}

// ---------------------------------------------------------------- color

#[test]
fn human_output_has_no_ansi_escapes_when_piped() {
    let fx = slippage_fixture();
    let o = solwhy(&["file", fx.to_str().unwrap(), "--no-idl"]);
    assert_eq!(code(&o), 10);
    assert!(
        !text(&o.stdout).contains("\x1b["),
        "stdout has ANSI escapes"
    );
}

#[test]
fn human_output_has_no_ansi_escapes_with_no_color_env() {
    let fx = slippage_fixture();
    let o = solwhy_with_env(
        &["file", fx.to_str().unwrap(), "--no-idl"],
        &[("NO_COLOR", "1")],
    );
    assert_eq!(code(&o), 10);
    assert!(
        !text(&o.stdout).contains("\x1b["),
        "stdout has ANSI escapes"
    );
}

// ---------------------------------------------------------------- --resim is rejected offline

#[test]
fn resim_with_file_exits_2() {
    let fx = unknown_fixture();
    let o = solwhy(&["file", fx.to_str().unwrap(), "--resim", "--no-idl"]);
    assert_eq!(code(&o), 2);
    assert!(
        text(&o.stderr).contains("--resim"),
        "stderr: {}",
        text(&o.stderr)
    );
}

#[test]
fn resim_with_err_exits_2() {
    let o = solwhy(&["err", "spl-token", "1", "--resim", "--no-idl"]);
    assert_eq!(code(&o), 2);
    assert!(
        text(&o.stderr).contains("--resim"),
        "stderr: {}",
        text(&o.stderr)
    );
}

// ---------------------------------------------------------------- input validation (no network)

#[test]
fn invalid_signature_fails_before_any_rpc_call() {
    // Points at a closed port: a regression that reaches the network would
    // fail with a connection error instead of the validation message.
    let o = solwhy(&["notasignature", "--rpc", "http://127.0.0.1:1"]);
    assert_eq!(code(&o), 2);
    assert!(
        text(&o.stderr).contains("is not a transaction signature"),
        "stderr: {}",
        text(&o.stderr)
    );
}

#[test]
fn sim_missing_file_exits_2_with_no_such_file() {
    let o = solwhy(&["sim", "does-not-exist.b64", "--no-idl"]);
    assert_eq!(code(&o), 2);
    assert!(
        text(&o.stderr).contains("no such file"),
        "stderr: {}",
        text(&o.stderr)
    );
}

// ---------------------------------------------------------------- err lookups

#[test]
fn err_catalog_stem_resolves_code_to_name() {
    let o = solwhy(&["err", "spl-token", "1", "--no-idl"]);
    assert_eq!(code(&o), 0);
    assert!(
        text(&o.stdout).contains("InsufficientFunds"),
        "stdout: {}",
        text(&o.stdout)
    );
}

#[test]
fn err_loose_aliases_resolve_to_the_same_program() {
    for (alias, program) in [
        ("token", "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA"),
        ("SPL_Token", "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA"),
        ("spl token", "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA"),
        ("Jupiter V6", "JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4"),
    ] {
        let v = json_out(&solwhy(&["err", alias, "1", "--json", "--no-idl"]));
        assert_eq!(v["program"], program, "alias {alias}: {v}");
    }
    let v = json_out(&solwhy(&["err", "token", "1", "--json", "--no-idl"]));
    assert_eq!(v["name"], "InsufficientFunds");
    let v = json_out(&solwhy(&["err", "token-2022", "1", "--json", "--no-idl"]));
    assert_eq!(v["program"], "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");
}

#[test]
fn err_json_reports_slippage_name_class_and_source() {
    let o = solwhy(&["err", "jupiter-v6", "6001", "--json", "--no-idl"]);
    assert_eq!(code(&o), 0);
    let v = json_out(&o);
    assert_eq!(v["found"], true);
    assert_eq!(v["name"], "SlippageToleranceExceeded");
    assert_eq!(v["class"], "slippage");
    assert_eq!(v["source"], "catalog:jupiter-v6.toml");
}

#[test]
fn err_hex_code_matches_decimal_code() {
    let dec = json_out(&solwhy(&[
        "err",
        "jupiter-v6",
        "6001",
        "--json",
        "--no-idl",
    ]));
    let hex = json_out(&solwhy(&[
        "err",
        "jupiter-v6",
        "0x1771",
        "--json",
        "--no-idl",
    ]));
    assert_eq!(dec["code"], 6001);
    assert_eq!(hex["code"], 6001);
    assert_eq!(hex["hex"], "0x1771");
    assert_eq!(dec["name"], hex["name"]);
    assert_eq!(dec["class"], hex["class"]);
}

#[test]
fn err_accepts_program_id_in_place_of_stem() {
    let id = spl_token_program_id();
    let o = solwhy(&["err", &id, "1", "--json", "--no-idl"]);
    assert_eq!(code(&o), 0);
    let v = json_out(&o);
    assert_eq!(v["program"], id.as_str());
    assert_eq!(v["name"], "InsufficientFunds");
}

#[test]
fn err_unknown_code_exits_11_with_found_false() {
    let o = solwhy(&["err", "spl-token", "4242", "--json", "--no-idl"]);
    assert_eq!(code(&o), 11);
    let v = json_out(&o);
    assert_eq!(v["found"], false);
    assert!(v["name"].is_null());
}

#[test]
fn err_non_numeric_code_exits_2_before_lookup() {
    let o = solwhy(&["err", "spl-token", "banana", "--no-idl"]);
    assert_eq!(code(&o), 2);
    assert!(
        text(&o.stderr).contains("is not an error code"),
        "stderr: {}",
        text(&o.stderr)
    );
}

// ---------------------------------------------------------------- catalog

#[test]
fn catalog_lint_builtins_exits_0() {
    let o = solwhy(&["catalog", "lint"]);
    assert_eq!(code(&o), 0);
    assert!(
        text(&o.stdout).starts_with("ok:"),
        "stdout: {}",
        text(&o.stdout)
    );
}

#[test]
fn catalog_lint_shipped_directory_exits_0() {
    let o = solwhy(&["catalog", "lint", BUILTIN_CATALOG_DIR]);
    assert_eq!(code(&o), 0);
}

#[test]
fn catalog_lint_bad_program_id_exits_1() {
    let dir = TempDir::new("lint-program");
    dir.file("bad.toml", "program = \"not0base58!\"\nname = \"Bad\"\n");
    let o = solwhy(&["catalog", "lint", &dir.path()]);
    assert_eq!(code(&o), 1);
    assert!(
        text(&o.stderr).contains("program"),
        "stderr: {}",
        text(&o.stderr)
    );
}

#[test]
fn catalog_lint_duplicate_code_exits_1() {
    let dir = TempDir::new("lint-dup");
    let id = spl_token_program_id();
    dir.file(
        "dup.toml",
        &format!(
            "program = \"{id}\"\nname = \"Dup\"\n\
             [[errors]]\ncode = 1\nname = \"A\"\n\
             [[errors]]\ncode = 1\nname = \"B\"\n"
        ),
    );
    let o = solwhy(&["catalog", "lint", &dir.path()]);
    assert_eq!(code(&o), 1);
    assert!(
        text(&o.stderr).contains("duplicate code 1"),
        "stderr: {}",
        text(&o.stderr)
    );
}

#[test]
fn catalog_lint_unknown_class_exits_1() {
    let dir = TempDir::new("lint-class");
    let id = spl_token_program_id();
    dir.file(
        "cls.toml",
        &format!(
            "program = \"{id}\"\nname = \"Cls\"\n\
             [[errors]]\ncode = 1\nname = \"A\"\nclass = \"not_a_class\"\n"
        ),
    );
    let o = solwhy(&["catalog", "lint", &dir.path()]);
    assert_eq!(code(&o), 1);
    assert!(
        text(&o.stderr).contains("unknown class"),
        "stderr: {}",
        text(&o.stderr)
    );
}

#[test]
fn catalog_lint_unknown_field_exits_1() {
    let dir = TempDir::new("lint-field");
    let id = spl_token_program_id();
    dir.file(
        "field.toml",
        &format!("program = \"{id}\"\nname = \"Field\"\nbogus = 1\n"),
    );
    let o = solwhy(&["catalog", "lint", &dir.path()]);
    assert_eq!(code(&o), 1);
    assert!(
        text(&o.stderr).contains("bogus"),
        "stderr: {}",
        text(&o.stderr)
    );
}

#[test]
fn catalog_lint_malformed_toml_exits_1() {
    let dir = TempDir::new("lint-syntax");
    dir.file("syntax.toml", "program = \nname");
    let o = solwhy(&["catalog", "lint", &dir.path()]);
    assert_eq!(code(&o), 1);
    assert!(
        text(&o.stderr).contains("TOML parse error"),
        "stderr: {}",
        text(&o.stderr)
    );
}

#[test]
fn catalog_list_shows_builtin_programs() {
    let o = solwhy(&["catalog", "list"]);
    assert_eq!(code(&o), 0);
    let out = text(&o.stdout);
    assert!(out.contains(&spl_token_program_id()), "stdout: {out}");
    assert!(out.contains("errors"), "stdout: {out}");
}

// ---------------------------------------------------------------- MCP server

#[test]
fn mcp_initialize_echoes_supported_protocol_version() {
    let (replies, _) = mcp_session(&[INIT]);
    let r = reply(&replies, 1);
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(r["result"]["serverInfo"]["name"], "solwhy");
}

#[test]
fn mcp_initialize_unknown_version_gets_newest_supported() {
    let (replies, _) = mcp_session(&[
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
    ]);
    assert_eq!(
        reply(&replies, 1)["result"]["protocolVersion"],
        "2025-11-25"
    );
}

#[test]
fn mcp_initialized_notification_gets_no_reply() {
    let (replies, _) = mcp_session(&[INIT, INITIALIZED]);
    assert_eq!(
        replies.len(),
        1,
        "only the initialize call replies: {replies:?}"
    );
}

#[test]
fn mcp_tools_list_has_three_read_only_tools() {
    let (replies, _) = mcp_session(&[TOOLS_LIST]);
    let tools = reply(&replies, 2)["result"]["tools"]
        .as_array()
        .expect("tools array")
        .clone();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "explain_transaction",
            "lookup_error",
            "simulate_transaction"
        ]
    );
    assert!(
        tools
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );
}

#[test]
fn mcp_lookup_error_names_jupiter_slippage() {
    let (replies, _) = mcp_session(&[LOOKUP_JUPITER]);
    let r = reply(&replies, 3);
    assert_eq!(r["result"]["isError"], false);
    assert_eq!(
        r["result"]["structuredContent"]["name"],
        "SlippageToleranceExceeded"
    );
    assert_eq!(r["result"]["structuredContent"]["class"], "slippage");
    let body = r["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    assert!(
        body.contains("SlippageToleranceExceeded"),
        "content: {body}"
    );
}

#[test]
fn mcp_invalid_signature_is_a_tool_error() {
    let (replies, _) = mcp_session(&[BAD_SIG_CALL]);
    let r = reply(&replies, 4);
    assert_eq!(r["result"]["isError"], true);
    assert!(
        r.get("error").is_none(),
        "tool failures are results, not protocol errors"
    );
}

#[test]
fn mcp_garbage_line_is_parse_error_32700() {
    let (replies, _) = mcp_session(&["this is not json"]);
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert!(replies[0]["id"].is_null());
}

#[test]
fn mcp_exits_0_when_stdin_closes() {
    let (replies, code) = mcp_session(&[]);
    assert!(replies.is_empty());
    assert_eq!(code, 0);
}

#[test]
fn mcp_full_session_through_the_binary() {
    let (replies, code) = mcp_session(&[
        INIT,
        INITIALIZED,
        TOOLS_LIST,
        LOOKUP_JUPITER,
        BAD_SIG_CALL,
        "this is not json",
    ]);
    assert_eq!(code, 0, "stdin closed, so exit 0");
    assert_eq!(replies.len(), 5, "notification gets no reply: {replies:?}");
    assert_eq!(
        reply(&replies, 1)["result"]["protocolVersion"],
        "2025-06-18"
    );
    assert_eq!(
        reply(&replies, 2)["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(reply(&replies, 3)["result"]["isError"], false);
    assert_eq!(reply(&replies, 4)["result"]["isError"], true);
    assert_eq!(
        replies.iter().find(|r| r["id"].is_null()).unwrap()["error"]["code"],
        -32700
    );
}

// ---------------------------------------------------------------- sweep over every fixture

#[test]
fn file_json_sweep_exit_code_and_schema_are_consistent() {
    let paths = fixture_paths();
    assert_eq!(
        paths.len(),
        load_labels().len(),
        "fixtures and labels.toml cover the same cases"
    );
    assert!(
        paths.len() >= 100,
        "expected the full digest, found {}",
        paths.len()
    );

    let mut problems = Vec::new();
    for path in &paths {
        let sig = sig_of(path);
        let o = solwhy(&["file", path.to_str().unwrap(), "--json", "--no-idl"]);
        let got = code(&o);
        let v: Value = match serde_json::from_slice(&o.stdout) {
            Ok(v) => v,
            Err(e) => {
                problems.push(format!("{sig}: stdout is not JSON ({e})"));
                continue;
            }
        };
        if v["schema"] != "solwhy.report.v1" {
            problems.push(format!("{sig}: schema is {}", v["schema"]));
        }
        if v["signature"] != sig.as_str() {
            problems.push(format!("{sig}: signature is {}", v["signature"]));
        }
        let status = v["status"].as_str().unwrap_or("");
        let class = v["failure"]["class"].as_str();
        let want = if status == "success" {
            0
        } else if class == Some("unknown") {
            11
        } else {
            10
        };
        if status == "failed" && class.is_none() {
            problems.push(format!("{sig}: failed without failure.class"));
        }
        if got != want {
            problems.push(format!(
                "{sig}: exit {got}, JSON says status={status} class={class:?}, want {want}"
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "{} problems:\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn file_json_sweep_classes_match_labels() {
    let mut mismatches = Vec::new();
    for (sig, want) in load_labels() {
        let path = fixture_by_prefix(&sig[..5]);
        let o = solwhy(&["file", path.to_str().unwrap(), "--json", "--no-idl"]);
        let v = json_out(&o);
        let got = v["failure"]["class"].as_str().unwrap_or("none").to_string();
        if got != want {
            mismatches.push(format!("{sig}: got {got}, want {want}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn replay_sequence_log_is_classified_already_processed() {
    let fx = replay_fixture();
    let o = solwhy(&["file", fx.to_str().unwrap(), "--json", "--no-idl"]);
    assert_eq!(code(&o), 10);
    assert_eq!(json_out(&o)["failure"]["class"], "already_processed");
}

#[test]
fn unknown_failure_without_logs_says_so() {
    let path = format!(
        "{CASES}/21UHAA9nSHDFwPHnLrzToRMJ4zZFgSzhghofaXCTfqnbBHhDmMMPPg7Vtwr9m2yz5PPSgKqmio8YPHzqqwSutxNu.json"
    );
    let o = solwhy(&["file", &path, "--json", "--no-idl"]);
    assert_eq!(code(&o), 11);
    let v = json_out(&o);
    assert_eq!(v["failure"]["class"], "unknown");
    let fix = v["failure"]["fix"].as_str().unwrap();
    assert!(fix.contains("no program logs were recorded"), "{fix}");
    assert!(!fix.contains("logs are the best clue"), "{fix}");
}

fn catalog_dir(files: &[(&str, &str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "solwhy-alias-{}-{}",
        std::process::id(),
        files.iter().map(|f| f.0).collect::<Vec<_>>().join("_")
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for (stem, program, name) in files {
        fs::write(
            dir.join(format!("{stem}.toml")),
            format!(
                "program = \"{program}\"\nname = \"{name}\"\nsource = \"test\"\n\n[[errors]]\ncode = 1\nname = \"Custom{stem}\"\nmessage = \"test\"\n"
            ),
        )
        .unwrap();
    }
    dir
}

#[test]
fn err_alias_prefers_an_exact_user_catalog_match() {
    let pid = "Fg6PaFpoGXkYsidMpWTK6W2BeZ7FEfcYkg476zPFsLnS";
    let dir = catalog_dir(&[("token", pid, "My Token")]);
    for _ in 0..5 {
        let v = json_out(&solwhy(&[
            "err",
            "token",
            "1",
            "--json",
            "--no-idl",
            "--catalog",
            dir.to_str().unwrap(),
        ]));
        assert_eq!(v["program"], pid, "{v}");
    }
}

#[test]
fn err_alias_refuses_to_guess_between_two_programs() {
    let dir = catalog_dir(&[
        (
            "dupe-a",
            "Fg6PaFpoGXkYsidMpWTK6W2BeZ7FEfcYkg476zPFsLnS",
            "Same Name",
        ),
        (
            "dupe-b",
            "BPFLoaderUpgradeab1e11111111111111111111111",
            "Same Name",
        ),
    ]);
    let v = json_out(&solwhy(&[
        "err",
        "same name",
        "1",
        "--json",
        "--no-idl",
        "--catalog",
        dir.to_str().unwrap(),
    ]));
    assert_eq!(v["found"], false, "{v}");
}

#[test]
fn catalog_gen_local_idl_writes_a_private_catalog_offline() {
    let dir = TempDir::new("local-idl");
    let idl = dir.file(
        "private.json",
        r#"{
            "address":"Fg6PaFpoGXkYsidMpWTK6W2BeZ7FEfcYkg476zPFsLnS",
            "name":"private_bot",
            "errors":[{"code":6007,"name":"StaleSlot","msg":"old quote slot"}]
        }"#,
    );
    let output = PathBuf::from(&dir.path()).join("private.toml");
    let o = solwhy(&[
        "catalog",
        "gen",
        "--idl",
        &idl,
        "--output",
        output.to_str().unwrap(),
    ]);
    assert_eq!(code(&o), 0, "{}", text(&o.stderr));
    let catalog = fs::read_to_string(&output).unwrap();
    assert!(catalog.contains("name = \"StaleSlot\""));
    assert!(catalog.contains("source = \"local IDL\""));
    assert!(!catalog.contains(&idl));
    let lint = solwhy(&["catalog", "lint", &dir.path()]);
    assert_eq!(code(&lint), 0, "{}", text(&lint.stderr));
}

#[test]
fn catalog_gen_local_idl_requires_a_program_when_idl_omits_one() {
    let dir = TempDir::new("local-idl-no-program");
    let idl = dir.file(
        "private.json",
        r#"{"name":"private_bot","errors":[{"code":7,"name":"Abort"}]}"#,
    );
    let o = solwhy(&["catalog", "gen", "--idl", &idl]);
    assert_eq!(code(&o), 2);
    assert!(text(&o.stderr).contains("has no program address"));
}

#[test]
fn batch_files_stream_results_and_summarize_origin() {
    let slippage = slippage_fixture();
    let unknown = unknown_fixture();
    let mut child = Command::new(env!("CARGO_BIN_EXE_solwhy"))
        .args([
            "batch",
            "--files",
            "--summary",
            "--rpc",
            "http://127.0.0.1:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "{}\n\nmissing.json\n{}\n{}",
        slippage.display(),
        unknown.display(),
        slippage.display(),
    )
    .unwrap();
    let o = child.wait_with_output().unwrap();
    assert_eq!(code(&o), 2);
    let items: Vec<Value> = text(&o.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(items.len(), 4);
    assert_eq!(items[0]["schema"], "solwhy.batch.item.v1");
    assert_eq!(items[0]["line"], 1);
    assert_eq!(items[0]["outcome"], "explained");
    assert_eq!(items[0]["report"]["failure"]["class"], "slippage");
    assert_eq!(items[1]["line"], 3);
    assert_eq!(items[1]["outcome"], "error");
    assert_eq!(items[1]["error"]["schema"], "solwhy.error.v1");
    assert_eq!(items[2]["outcome"], "unknown");
    assert_eq!(items[3]["report"], items[0]["report"]);
    let summary: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(summary["schema"], "solwhy.batch.summary.v1");
    assert_eq!(summary["total"], 4);
    assert_eq!(
        summary["outcomes"],
        json!({"error": 1, "unknown": 1, "explained": 2})
    );
    assert_eq!(summary["classes"], json!({"unknown": 1, "slippage": 2}));
    let origin = items[0]["report"]["failure"]["origin"]["id"]
        .as_str()
        .unwrap();
    assert_eq!(summary["programs"][origin], 2);
}
