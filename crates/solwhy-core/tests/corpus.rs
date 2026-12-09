//! Offline accuracy test over real failed mainnet transactions.
//!
//! `tests/fixtures/cases/*.json` are recorded `getTransaction` responses;
//! `tests/fixtures/labels.toml` holds hand-labeled expected classes, written
//! without looking at the classifier. This test explains every case with the
//! built-in catalogs only (no network, no IDL fetch) and checks:
//! - overall class accuracy >= 90%
//! - no case with a known class is reported as `unknown`
//!
//! It also snapshots a one-line summary per case so decode changes show up in review.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;
use solwhy_core::{Catalogs, Explainer, TxInput};

#[derive(Deserialize)]
struct Labels {
    cases: BTreeMap<String, Label>,
}

#[derive(Deserialize)]
struct Label {
    class: String,
    #[allow(dead_code)]
    why: Option<String>,
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

fn load_cases() -> Vec<(String, serde_json::Value)> {
    let mut out = Vec::new();
    let mut paths: Vec<_> = std::fs::read_dir(fixtures().join("cases"))
        .expect("fixtures/cases")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    for p in paths {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let sig = v["signature"].as_str().unwrap().to_string();
        out.push((sig, v["getTransaction"].clone()));
    }
    out
}

#[test]
fn corpus_accuracy_and_snapshot() {
    let catalogs = Catalogs::embedded();
    let ex = Explainer::new(&catalogs);
    let labels: Option<Labels> = std::fs::read_to_string(fixtures().join("labels.toml"))
        .ok()
        .map(|t| toml::from_str(&t).expect("labels.toml parses"));

    let cases = load_cases();
    assert!(
        cases.len() >= 40,
        "expected at least 40 fixture cases, found {}",
        cases.len()
    );

    let mut summary = String::new();
    let mut correct = 0usize;
    let mut labeled = 0usize;
    let mut misses = Vec::new();
    let mut known_as_unknown = Vec::new();

    for (sig, tx) in &cases {
        let input = TxInput::from_get_transaction(sig, tx).unwrap_or_else(|e| panic!("{sig}: {e}"));
        let r = ex.explain(&input);
        let f = r
            .failure
            .as_ref()
            .unwrap_or_else(|| panic!("{sig}: fixture is not a failure"));
        let got = f.class.as_str();
        summary.push_str(&format!(
            "{} | {:<24} | {:<14} | {}\n",
            &sig[..8],
            got,
            f.error.decoded_by.as_deref().unwrap_or("-"),
            f.error.name.as_deref().unwrap_or("-"),
        ));
        if let Some(l) = labels.as_ref().and_then(|l| l.cases.get(sig)) {
            labeled += 1;
            if l.class == got {
                correct += 1;
            } else {
                misses.push(format!(
                    "{sig}: labeled {} got {got} ({})",
                    l.class, f.summary
                ));
                if got == "unknown" {
                    known_as_unknown.push(sig.clone());
                }
            }
        }
    }

    insta::assert_snapshot!("corpus_summary", summary);

    if let Some(l) = &labels {
        assert_eq!(
            labeled,
            l.cases.len(),
            "labels.toml names a case that is not in fixtures/cases"
        );
        let acc = correct as f64 / labeled as f64;
        eprintln!("corpus accuracy: {correct}/{labeled} = {:.1}%", acc * 100.0);
        for m in &misses {
            eprintln!("  miss: {m}");
        }
        assert!(
            known_as_unknown.is_empty(),
            "known failures reported as unknown: {known_as_unknown:?}"
        );
        assert!(acc >= 0.90, "accuracy {:.1}% below 90%", acc * 100.0);
    }
}
