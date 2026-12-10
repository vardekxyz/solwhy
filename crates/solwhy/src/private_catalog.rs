//! Conversion of a checked-out program IDL into a local catalog.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::Value;
use solwhy_core::catalog::CatalogFile;
use solwhy_core::idl;

/// Build a catalog from a local JSON IDL without exposing the local path in the
/// generated catalog. An explicit program id wins over an address embedded in
/// the IDL, but a disagreement is rejected instead of silently decoding errors
/// for the wrong program.
pub fn from_idl(path: &Path, explicit_program: Option<&str>) -> Result<CatalogFile> {
    let body = std::fs::read_to_string(path)
        .with_context(|| format!("reading local IDL {}", path.display()))?;
    let idl: Value = serde_json::from_str(&body)
        .with_context(|| format!("parsing local IDL {}", path.display()))?;
    validate_errors(&idl)?;

    let embedded_program = idl
        .get("address")
        .or_else(|| idl.pointer("/metadata/address"))
        .or_else(|| idl.pointer("/program/address"))
        .and_then(Value::as_str);
    let program = match (explicit_program, embedded_program) {
        (Some(explicit), Some(embedded)) if explicit != embedded => {
            bail!("--program {explicit} does not match the IDL address {embedded}")
        }
        (Some(explicit), _) => explicit,
        (None, Some(embedded)) => embedded,
        (None, None) => bail!("local IDL has no program address; pass --program <PROGRAM_ID>"),
    };
    idl::decode_address(program).map_err(|_| anyhow::anyhow!("invalid program id {program}"))?;

    let name = idl::idl_name(&idl)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| program.to_owned());
    let errors = idl::errors_from_idl(&idl);
    Ok(CatalogFile {
        program: program.to_string(),
        name,
        anchor: idl::is_anchor(&idl),
        source: Some("local IDL".to_string()),
        errors,
    })
}

fn validate_errors(idl: &Value) -> Result<()> {
    let errors = idl
        .get("errors")
        .or_else(|| idl.pointer("/program/errors"))
        .context("local IDL has no errors array")?
        .as_array()
        .context("local IDL errors must be an array")?;
    if errors.is_empty() {
        bail!("local IDL has no errors")
    }
    let mut codes = HashSet::new();
    for (index, error) in errors.iter().enumerate() {
        let code = error
            .get("code")
            .and_then(Value::as_u64)
            .and_then(|code| u32::try_from(code).ok())
            .with_context(|| format!("local IDL error {index} has no u32 code"))?;
        error
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .with_context(|| format!("local IDL error {index} has no name"))?;
        if !codes.insert(code) {
            bail!("local IDL has duplicate error code {code}")
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = "Fg6PaFpoGXkYsidMpWTK6W2BeZ7FEfcYkg476zPFsLnS";

    #[test]
    fn local_idl_uses_embedded_address_without_leaking_path() {
        let idl = serde_json::json!({
            "address": PROGRAM,
            "name": "private_bot",
            "errors": [{"code": 6000, "name": "StaleSlot", "msg": "old slot"}]
        });
        let path =
            std::env::temp_dir().join(format!("solwhy-private-idl-{}.json", std::process::id()));
        std::fs::write(&path, idl.to_string()).unwrap();
        let catalog = from_idl(&path, None).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(catalog.program, PROGRAM);
        assert_eq!(catalog.source.as_deref(), Some("local IDL"));
        assert_eq!(catalog.errors[0].name, "StaleSlot");
    }

    #[test]
    fn local_idl_rejects_mismatched_program() {
        let idl = serde_json::json!({
            "address": PROGRAM,
            "name": "private_bot",
            "errors": [{"code": 1, "name": "Abort"}]
        });
        let path = std::env::temp_dir().join(format!(
            "solwhy-private-idl-mismatch-{}.json",
            std::process::id()
        ));
        std::fs::write(&path, idl.to_string()).unwrap();
        let error =
            from_idl(&path, Some("BPFLoaderUpgradeab1e11111111111111111111111")).unwrap_err();
        let _ = std::fs::remove_file(&path);
        assert!(error.to_string().contains("does not match"));
    }
}
