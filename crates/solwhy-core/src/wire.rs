//! Decode serialized transactions (legacy and v0) far enough to name the
//! programs and accounts, and to rewrite the compute-unit limit for re-simulation.
//! Other versions are reported as unsupported; the caller then falls back to
//! log-only analysis.

use serde::Serialize;

use crate::tx::{COMPUTE_BUDGET, cu_limit_from_ix_data};

#[derive(Debug, Clone, Serialize)]
pub struct WireIx {
    pub program_index: usize,
    pub accounts: Vec<usize>,
    #[serde(skip)]
    pub data: Vec<u8>,
    #[serde(skip)]
    pub data_offset: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Lookup {
    pub table: String,
    pub writable: Vec<u8>,
    pub readonly: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParsedTx {
    pub version: String,
    pub num_signers: usize,
    pub static_keys: Vec<String>,
    pub instructions: Vec<WireIx>,
    pub lookups: Vec<Lookup>,
    /// (byte offset of the u32 limit within the tx, limit)
    pub cu_limit: Option<(usize, u64)>,
}

#[derive(Debug, thiserror::Error)]
pub enum WireError {
    #[error("transaction is truncated")]
    Truncated,
    #[error("transaction version {0} is not decoded by this build (log-only analysis)")]
    UnsupportedVersion(u8),
    #[error("input is neither base64 nor base58")]
    Encoding,
}

struct Cur<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Cur<'a> {
    fn u8(&mut self) -> Result<u8, WireError> {
        let v = *self.b.get(self.i).ok_or(WireError::Truncated)?;
        self.i += 1;
        Ok(v)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        let s = self.b.get(self.i..self.i + n).ok_or(WireError::Truncated)?;
        self.i += n;
        Ok(s)
    }
    /// Solana short_vec (compact-u16).
    fn compact(&mut self) -> Result<usize, WireError> {
        let mut val = 0usize;
        for shift in [0, 7, 14] {
            let b = self.u8()?;
            val |= ((b & 0x7f) as usize) << shift;
            if b & 0x80 == 0 {
                return Ok(val);
            }
        }
        Err(WireError::Truncated)
    }
}

/// Accept base64 or base58 text (whitespace ignored).
pub fn decode_text(s: &str) -> Result<Vec<u8>, WireError> {
    use base64::Engine;
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    // Every base58 alphabet character is also valid base64, so a base58 string
    // can decode "successfully" as base64 into garbage. Prefer the candidate
    // that parses as a transaction.
    let b64 = base64::engine::general_purpose::STANDARD
        .decode(&s)
        .ok()
        .filter(|b| b.len() > 64);
    let b58 = bs58::decode(&s).into_vec().ok().filter(|b| b.len() > 64);
    let plausible = |b: &Vec<u8>| matches!(parse(b), Ok(_) | Err(WireError::UnsupportedVersion(_)));
    if let Some(b) = b64.as_ref().filter(|b| plausible(b)) {
        return Ok(b.clone());
    }
    if let Some(b) = b58.as_ref().filter(|b| plausible(b)) {
        return Ok(b.clone());
    }
    b64.or(b58).ok_or(WireError::Encoding)
}

pub fn parse(bytes: &[u8]) -> Result<ParsedTx, WireError> {
    let mut c = Cur { b: bytes, i: 0 };
    let nsig = c.compact()?;
    c.take(64 * nsig)?;
    let first = *bytes.get(c.i).ok_or(WireError::Truncated)?;
    let version = if first & 0x80 != 0 {
        let v = first & 0x7f;
        if v != 0 {
            return Err(WireError::UnsupportedVersion(v));
        }
        c.i += 1;
        "0".to_string()
    } else {
        "legacy".to_string()
    };
    let num_signers = c.u8()? as usize;
    c.u8()?;
    c.u8()?;
    let nkeys = c.compact()?;
    let mut static_keys = Vec::with_capacity(nkeys);
    for _ in 0..nkeys {
        static_keys.push(bs58::encode(c.take(32)?).into_string());
    }
    c.take(32)?; // recent blockhash
    let nix = c.compact()?;
    let mut instructions = Vec::with_capacity(nix);
    let mut cu_limit = None;
    for _ in 0..nix {
        let program_index = c.u8()? as usize;
        let na = c.compact()?;
        let accounts = c.take(na)?.iter().map(|&a| a as usize).collect();
        let nd = c.compact()?;
        let data_offset = c.i;
        let data = c.take(nd)?.to_vec();
        if static_keys.get(program_index).map(String::as_str) == Some(COMPUTE_BUDGET)
            && cu_limit.is_none()
        {
            if let Some(l) = cu_limit_from_ix_data(&data) {
                cu_limit = Some((data_offset + 1, l));
            }
        }
        instructions.push(WireIx {
            program_index,
            accounts,
            data,
            data_offset,
        });
    }
    let mut lookups = Vec::new();
    if version == "0" {
        let nl = c.compact()?;
        for _ in 0..nl {
            let table = bs58::encode(c.take(32)?).into_string();
            let nw = c.compact()?;
            let writable = c.take(nw)?.to_vec();
            let nr = c.compact()?;
            let readonly = c.take(nr)?.to_vec();
            lookups.push(Lookup {
                table,
                writable,
                readonly,
            });
        }
    }
    Ok(ParsedTx {
        version,
        num_signers,
        static_keys,
        instructions,
        lookups,
        cu_limit,
    })
}

/// Copy of `bytes` with the SetComputeUnitLimit value replaced. Signatures become
/// invalid, which is fine for `simulateTransaction` with `sigVerify: false`.
pub fn with_cu_limit(bytes: &[u8], parsed: &ParsedTx, limit: u32) -> Option<Vec<u8>> {
    let (off, _) = parsed.cu_limit?;
    let mut out = bytes.to_vec();
    out.get_mut(off..off + 4)?
        .copy_from_slice(&limit.to_le_bytes());
    Some(out)
}

/// Resolve v0 lookups from address-lookup-table account data
/// (56-byte header, then 32-byte addresses).
pub fn resolve_lookup(table_data: &[u8], idx: &[u8]) -> Option<Vec<String>> {
    let addrs = table_data.get(56..)?;
    idx.iter()
        .map(|&i| {
            addrs
                .get(i as usize * 32..i as usize * 32 + 32)
                .map(|k| bs58::encode(k).into_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> [u8; 32] {
        [n; 32]
    }

    /// Build a legacy tx: 1 sig, keys [payer, ComputeBudget, prog], ixs [SetComputeUnitLimit(5000), prog(accounts [0])].
    fn legacy_tx() -> Vec<u8> {
        let cb = bs58::decode(COMPUTE_BUDGET).into_vec().unwrap();
        let mut b = vec![1u8];
        b.extend([0u8; 64]);
        b.extend([1, 0, 2]); // header
        b.push(3);
        b.extend(key(7));
        b.extend(&cb);
        b.extend(key(9));
        b.extend([5u8; 32]); // blockhash
        b.push(2);
        b.extend([1, 0, 5, 2]);
        b.extend(5000u32.to_le_bytes());
        b.extend([2, 1, 0, 2, 0xAA, 0xBB]);
        b
    }

    #[test]
    fn parses_legacy_and_patches_cu_limit() {
        let tx = legacy_tx();
        let p = parse(&tx).unwrap();
        assert_eq!(p.version, "legacy");
        assert_eq!(p.static_keys.len(), 3);
        assert_eq!(p.static_keys[1], COMPUTE_BUDGET);
        assert_eq!(p.instructions[1].data, vec![0xAA, 0xBB]);
        assert_eq!(p.cu_limit.map(|x| x.1), Some(5000));
        let patched = with_cu_limit(&tx, &p, 300_000).unwrap();
        assert_eq!(
            parse(&patched).unwrap().cu_limit.map(|x| x.1),
            Some(300_000)
        );
    }

    #[test]
    fn parses_v0_lookups_and_rejects_other_versions() {
        let mut tx = legacy_tx();
        tx.insert(65, 0x80);
        tx.extend([1]);
        tx.extend(key(3));
        tx.extend([1, 4, 2, 1, 2]);
        let p = parse(&tx).unwrap();
        assert_eq!(p.version, "0");
        assert_eq!(p.lookups[0].writable, vec![4]);
        assert_eq!(p.lookups[0].readonly, vec![1, 2]);
        tx[65] = 0x81;
        assert!(matches!(parse(&tx), Err(WireError::UnsupportedVersion(1))));
    }

    #[test]
    fn base58_input_is_not_misread_as_base64() {
        let mut t = legacy_tx();
        let mut s = bs58::encode(&t).into_string();
        // Grow the tx until its base58 form is also a valid base64 length.
        while s.len() % 4 != 0 {
            t.push(0);
            s = bs58::encode(&t).into_string();
        }
        assert_eq!(decode_text(&s).unwrap(), t);
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(legacy_tx());
        assert_eq!(decode_text(&b64).unwrap(), legacy_tx());
    }

    #[test]
    fn compact_u16_multibyte() {
        let mut c = Cur {
            b: &[0x80, 0x01],
            i: 0,
        };
        assert_eq!(c.compact().unwrap(), 128);
    }
}
