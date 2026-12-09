//! Error catalogs: one TOML file per program, mapping custom error codes to
//! names, messages, and (optionally) a failure class and fix.
//!
//! The catalogs in `catalog/` are compiled into the binary. Users can add
//! more at runtime with `Catalogs::load_dir`.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::classify::Class;

/// Pseudo program id for Anchor framework errors (codes 100-5999).
pub const ANCHOR_FRAMEWORK: &str = "anchor-framework";

include!(concat!(env!("OUT_DIR"), "/embedded_catalogs.rs"));

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogFile {
    /// Program id (base58), or `anchor-framework`.
    pub program: String,
    pub name: String,
    /// Built with Anchor: codes 100-5999 are framework errors.
    #[serde(default)]
    pub anchor: bool,
    /// Where the codes came from (IDL, source file URL, docs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub errors: Vec<CatalogError>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CatalogError {
    pub code: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Overrides the name-based class guess. One of the `Class` snake_case names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl CatalogError {
    pub fn class(&self) -> Option<Class> {
        self.class.as_deref().and_then(Class::parse)
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub file: CatalogFile,
    pub origin: String,
}

#[derive(Debug, Clone, Default)]
pub struct Catalogs {
    by_program: HashMap<String, Entry>,
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("{file}: {msg}")]
    Invalid { file: String, msg: String },
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl Catalogs {
    /// Catalogs compiled into the binary.
    pub fn embedded() -> Catalogs {
        let mut c = Catalogs::default();
        for (name, text) in EMBEDDED {
            // Embedded catalogs are linted in tests; a parse failure here is a build bug.
            if let Ok(file) = parse(name, text) {
                c.insert(file, format!("catalog/{name}"));
            }
        }
        c
    }

    /// Add every `*.toml` in a directory; later files override earlier ones per program.
    pub fn load_dir(&mut self, dir: &Path) -> Result<usize, LoadError> {
        let mut paths: Vec<_> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        paths.sort();
        for p in &paths {
            let text = std::fs::read_to_string(p)?;
            let file = parse(&p.display().to_string(), &text)?;
            self.insert(file, p.display().to_string());
        }
        Ok(paths.len())
    }

    pub fn insert(&mut self, file: CatalogFile, origin: String) {
        self.by_program
            .insert(file.program.clone(), Entry { file, origin });
    }

    pub fn program(&self, program: &str) -> Option<&Entry> {
        self.by_program.get(program)
    }

    pub fn program_name(&self, program: &str) -> Option<&str> {
        self.program(program).map(|e| e.file.name.as_str())
    }

    pub fn lookup(&self, program: &str, code: u32) -> Option<(&CatalogError, &Entry)> {
        let e = self.program(program)?;
        e.file
            .errors
            .iter()
            .find(|x| x.code == code)
            .map(|x| (x, e))
    }

    pub fn anchor_framework(&self, code: u32) -> Option<(&CatalogError, &Entry)> {
        self.lookup(ANCHOR_FRAMEWORK, code)
    }

    pub fn len(&self) -> usize {
        self.by_program.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_program.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.by_program.values()
    }
}

/// Parse and validate one catalog file.
pub fn parse(file: &str, text: &str) -> Result<CatalogFile, LoadError> {
    let invalid = |msg: String| LoadError::Invalid {
        file: file.to_string(),
        msg,
    };
    let c: CatalogFile = toml::from_str(text).map_err(|e| invalid(e.to_string()))?;
    if c.program != ANCHOR_FRAMEWORK {
        let bytes = bs58::decode(&c.program)
            .into_vec()
            .map_err(|e| invalid(format!("program: {e}")))?;
        if bytes.len() != 32 {
            return Err(invalid(format!(
                "program: decodes to {} bytes, want 32",
                bytes.len()
            )));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for e in &c.errors {
        if !seen.insert(e.code) {
            return Err(invalid(format!("duplicate code {}", e.code)));
        }
        if e.name.trim().is_empty() {
            return Err(invalid(format!("code {}: empty name", e.code)));
        }
        if let Some(cl) = &e.class {
            if Class::parse(cl).is_none() {
                return Err(invalid(format!("code {}: unknown class `{cl}`", e.code)));
            }
        }
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_embedded_catalog_is_valid() {
        assert!(!EMBEDDED.is_empty());
        for (name, text) in EMBEDDED {
            parse(name, text).unwrap_or_else(|e| panic!("{e}"));
        }
        let c = Catalogs::embedded();
        assert_eq!(
            c.len(),
            EMBEDDED.len(),
            "two catalogs claim the same program"
        );
    }

    #[test]
    fn rejects_bad_catalogs() {
        assert!(parse("x", "program = \"nope\"\nname = \"x\"").is_err());
        let dup = "program = \"11111111111111111111111111111111\"\nname = \"x\"\n[[errors]]\ncode = 1\nname = \"A\"\n[[errors]]\ncode = 1\nname = \"B\"\n";
        assert!(parse("x", dup).is_err());
        let badclass = "program = \"11111111111111111111111111111111\"\nname = \"x\"\n[[errors]]\ncode = 1\nname = \"A\"\nclass = \"nope\"\n";
        assert!(parse("x", badclass).is_err());
    }
}
