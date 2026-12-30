# solwhy review rules

- Trace the original failing instruction through nested CPI frames. Decode custom errors against the failing program and preserve unknowns when logs or catalogs are ambiguous.
- Preserve versioned JSON, documented exit codes and ordered batch output including duplicate inputs. Keep diagnostics off machine-readable stdout.
- Keep saved transaction analysis and fixture tests offline. Simulation must never sign or submit a transaction. Redact RPC credentials from diagnostics.
- Keep decoding reusable in solwhy-core. Require provenance for catalog entries, catalog lint and regression coverage for classification changes. Preserve the supported Rust floor and multi-platform release attestations.
