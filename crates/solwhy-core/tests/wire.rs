//! Real mainnet transactions (legacy, v0, v1) in raw wire form, checked against
//! the RPC's own decoding of the same transactions (`tests/fixtures/cases`).

use std::path::PathBuf;

use base64::Engine;
use solwhy_core::wire;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

#[test]
fn real_transactions_match_rpc_decoding_and_roundtrip() {
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    let cases: Vec<PathBuf> = std::fs::read_dir(fixtures().join("cases"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    for entry in std::fs::read_dir(fixtures().join("wire")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        let (version, sig_prefix) = name.split_once('-').unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(std::fs::read_to_string(&path).unwrap().trim())
            .unwrap();

        let p = wire::parse(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(p.version, version, "{name}");
        assert_eq!(p.serialize(), bytes, "{name}: re-serialization differs");

        // Same transaction as decoded by the RPC (json encoding).
        let case = cases
            .iter()
            .find(|c| {
                c.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(sig_prefix)
            })
            .unwrap_or_else(|| panic!("{name}: no matching case"));
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(case).unwrap()).unwrap();
        let msg = &v["getTransaction"]["transaction"]["message"];
        let keys: Vec<String> = msg["accountKeys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k.as_str().unwrap().to_string())
            .collect();
        assert_eq!(p.static_keys, keys, "{name}: account keys");
        let ixs = msg["instructions"].as_array().unwrap();
        assert_eq!(p.instructions.len(), ixs.len(), "{name}: instruction count");
        for (a, b) in p.instructions.iter().zip(ixs) {
            assert_eq!(
                a.program_index as u64,
                b["programIdIndex"].as_u64().unwrap(),
                "{name}"
            );
            let accs: Vec<usize> = b["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_u64().unwrap() as usize)
                .collect();
            assert_eq!(a.accounts, accs, "{name}");
            assert_eq!(
                bs58::encode(&a.data).into_string(),
                b["data"].as_str().unwrap(),
                "{name}"
            );
        }
        if version == "1" {
            let want = msg["transactionConfig"]["computeUnitLimit"]
                .as_u64()
                .unwrap_or(0);
            assert_eq!(p.cu_limit.map(|c| c.0), Some(want), "{name}: v1 CU limit");
        }

        // Raising the limit always yields a parseable tx with that limit.
        let q = wire::parse(&p.with_cu_limit(1_400_000).expect("encodable"))
            .unwrap_or_else(|e| panic!("{name}: patched: {e}"));
        assert_eq!(
            q.cu_limit.map(|c| c.0),
            Some(1_400_000),
            "{name}: patched limit"
        );
        *seen.entry(version.to_string()).or_default() += 1;
    }
    for v in ["legacy", "0", "1"] {
        assert!(
            seen.get(v).copied().unwrap_or(0) >= 3,
            "need real {v} fixtures: {seen:?}"
        );
    }
}
