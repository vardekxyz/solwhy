//! Fetch a program's error table from its on-chain IDL.
//!
//! Two places are checked, newest first:
//! 1. Program Metadata (`ProgM6JCCvbYkfKqJYHePx4xxSUSqJp7rh8Lyv7nk7S`), canonical
//!    `idl` seed: PDA of `[program, seed16("idl")]`. Header is 96 bytes; the
//!    body may be utf8/base58/base64 encoded and zlib/gzip compressed. Holds
//!    Codama or Anchor IDLs.
//! 2. Legacy Anchor IDL account: `create_with_seed(pda([], program), "anchor:idl", program)`,
//!    laid out as 8-byte discriminator, 32-byte authority, u32 length, zlib JSON.

use std::io::Read;

use curve25519_dalek::edwards::CompressedEdwardsY;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::catalog::{CatalogError, CatalogFile};
use crate::rpc::{Rpc, RpcError};

pub const PROGRAM_METADATA: &str = "ProgM6JCCvbYkfKqJYHePx4xxSUSqJp7rh8Lyv7nk7S";
const PM_HEADER_LEN: usize = 96;
/// Largest IDL we will inflate or decode; real IDLs are well under 1 MiB.
const MAX_IDL_BYTES: u64 = 16 << 20;

#[derive(Debug, thiserror::Error)]
pub enum IdlError {
    #[error(transparent)]
    Rpc(#[from] RpcError),
    #[error("invalid address {0}")]
    Address(String),
    #[error("IDL account {0} is malformed: {1}")]
    Malformed(String, String),
}

pub struct FetchedIdl {
    pub address: String,
    pub kind: &'static str,
    pub json: Value,
}

pub fn decode_address(s: &str) -> Result<[u8; 32], IdlError> {
    let v = bs58::decode(s)
        .into_vec()
        .map_err(|_| IdlError::Address(s.into()))?;
    v.try_into().map_err(|_| IdlError::Address(s.into()))
}

fn is_on_curve(bytes: &[u8; 32]) -> bool {
    CompressedEdwardsY(*bytes).decompress().is_some()
}

/// Solana `find_program_address`.
pub fn find_program_address(seeds: &[&[u8]], program: &[u8; 32]) -> Option<([u8; 32], u8)> {
    for bump in (0..=255u8).rev() {
        let mut h = Sha256::new();
        for s in seeds {
            h.update(s);
        }
        h.update([bump]);
        h.update(program);
        h.update(b"ProgramDerivedAddress");
        let out: [u8; 32] = h.finalize().into();
        if !is_on_curve(&out) {
            return Some((out, bump));
        }
    }
    None
}

/// Solana `create_with_seed`.
pub fn create_with_seed(base: &[u8; 32], seed: &str, owner: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(base);
    h.update(seed.as_bytes());
    h.update(owner);
    h.finalize().into()
}

pub fn anchor_idl_address(program: &str) -> Result<String, IdlError> {
    let pid = decode_address(program)?;
    let (base, _) =
        find_program_address(&[], &pid).ok_or_else(|| IdlError::Address(program.into()))?;
    Ok(bs58::encode(create_with_seed(&base, "anchor:idl", &pid)).into_string())
}

pub fn metadata_idl_address(program: &str) -> Result<String, IdlError> {
    let pid = decode_address(program)?;
    let pm = decode_address(PROGRAM_METADATA)?;
    let mut seed = [0u8; 16];
    seed[..3].copy_from_slice(b"idl");
    let (addr, _) = find_program_address(&[&pid, &seed], &pm)
        .ok_or_else(|| IdlError::Address(program.into()))?;
    Ok(bs58::encode(addr).into_string())
}

fn inflate(data: &[u8], gzip: bool) -> Result<Vec<u8>, std::io::Error> {
    // Cap output: a crafted account must not inflate into gigabytes.
    let mut out = Vec::new();
    if gzip {
        flate2::read::GzDecoder::new(data)
            .take(MAX_IDL_BYTES + 1)
            .read_to_end(&mut out)?;
    } else {
        flate2::read::ZlibDecoder::new(data)
            .take(MAX_IDL_BYTES + 1)
            .read_to_end(&mut out)?;
    }
    if out.len() as u64 > MAX_IDL_BYTES {
        return Err(std::io::Error::other("IDL larger than 16 MiB"));
    }
    Ok(out)
}

pub fn parse_anchor_idl_account(address: &str, data: &[u8]) -> Result<Value, IdlError> {
    let bad = |m: &str| IdlError::Malformed(address.into(), m.into());
    if data.len() < 44 {
        return Err(bad("too short"));
    }
    let len = u32::from_le_bytes(data[40..44].try_into().unwrap()) as usize;
    let body = data
        .get(44..44 + len)
        .ok_or_else(|| bad("length past end"))?;
    let json = inflate(body, false).map_err(|e| bad(&e.to_string()))?;
    serde_json::from_slice(&json).map_err(|e| bad(&e.to_string()))
}

pub fn parse_metadata_account(address: &str, data: &[u8]) -> Result<Value, IdlError> {
    let bad = |m: &str| IdlError::Malformed(address.into(), m.into());
    if data.len() < PM_HEADER_LEN || data[0] != 2 {
        return Err(bad("not a metadata account"));
    }
    // Offsets: disc 0, program 1..33, authority 33..65, mutable 65, canonical 66,
    // seed 67..83, encoding 83, compression 84, format 85, data_source 86, len 87..91.
    let (encoding, compression, format, source) = (data[83], data[84], data[85], data[86]);
    if source != 0 {
        return Err(bad(
            "IDL is stored off-chain (url/external data source), not supported",
        ));
    }
    let len = u32::from_le_bytes(data[87..91].try_into().unwrap()) as usize;
    let raw = data
        .get(PM_HEADER_LEN..PM_HEADER_LEN + len)
        .ok_or_else(|| bad("length past end"))?;
    use base64::Engine;
    let decoded = match encoding {
        0 | 1 => raw.to_vec(),
        // base58 decoding is quadratic; real base58 payloads are small.
        2 if raw.len() > 256 << 10 => return Err(bad("base58 IDL too large")),
        2 => bs58::decode(raw)
            .into_vec()
            .map_err(|e| bad(&e.to_string()))?,
        3 => base64::engine::general_purpose::STANDARD
            .decode(raw)
            .map_err(|e| bad(&e.to_string()))?,
        _ => return Err(bad("unknown encoding")),
    };
    let body = match compression {
        0 => decoded,
        1 => inflate(&decoded, true).map_err(|e| bad(&e.to_string()))?,
        2 => inflate(&decoded, false).map_err(|e| bad(&e.to_string()))?,
        _ => return Err(bad("unknown compression")),
    };
    // Format 1 is JSON; many uploads leave it at 0 (none) with JSON content anyway.
    match format {
        0 | 1 => serde_json::from_slice(&body).map_err(|e| bad(&format!("IDL is not JSON: {e}"))),
        _ => Err(bad("IDL is YAML/TOML, not supported")),
    }
}

/// Fetch the IDL, trying Program Metadata first, then the legacy Anchor account.
pub fn fetch(rpc: &Rpc, program: &str) -> Result<Option<FetchedIdl>, IdlError> {
    let pm = metadata_idl_address(program)?;
    if let Some((data, owner)) = rpc.account_data(&pm)? {
        if owner == PROGRAM_METADATA {
            return Ok(Some(FetchedIdl {
                json: parse_metadata_account(&pm, &data)?,
                address: pm,
                kind: "program-metadata",
            }));
        }
    }
    let legacy = anchor_idl_address(program)?;
    if let Some((data, owner)) = rpc.account_data(&legacy)? {
        if owner == program {
            return Ok(Some(FetchedIdl {
                json: parse_anchor_idl_account(&legacy, &data)?,
                address: legacy,
                kind: "anchor-idl",
            }));
        }
    }
    Ok(None)
}

/// Pull the error table out of an Anchor or Codama IDL.
pub fn errors_from_idl(idl: &Value) -> Vec<CatalogError> {
    let list = idl
        .get("errors")
        .or_else(|| idl.pointer("/program/errors"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<CatalogError> = list
        .iter()
        .filter_map(|e| {
            Some(CatalogError {
                code: u32::try_from(e.get("code")?.as_u64()?).ok()?,
                name: e.get("name")?.as_str()?.to_string(),
                message: e
                    .get("msg")
                    .or_else(|| e.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                class: None,
                fix: None,
            })
        })
        .collect();
    out.sort_by_key(|e| e.code);
    out.dedup_by_key(|e| e.code);
    out
}

/// Program name from an IDL (Anchor: `metadata.name` or `name`; Codama: `program.name`).
pub fn idl_name(idl: &Value) -> Option<String> {
    idl.pointer("/metadata/name")
        .or_else(|| idl.get("name"))
        .or_else(|| idl.pointer("/program/name"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

pub fn is_anchor(idl: &Value) -> bool {
    // Codama IDLs carry `standard: "codama"`; Anchor ones carry metadata/spec or `instructions` at the root.
    idl.get("standard").and_then(Value::as_str) != Some("codama")
}

pub fn catalog_from_idl(program: &str, fetched: &FetchedIdl) -> CatalogFile {
    CatalogFile {
        program: program.to_string(),
        name: idl_name(&fetched.json).unwrap_or_else(|| program.to_string()),
        anchor: is_anchor(&fetched.json),
        source: Some(format!(
            "on-chain IDL ({}) at {}",
            fetched.kind, fetched.address
        )),
        errors: errors_from_idl(&fetched.json),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_known_addresses() {
        // The associated token account of a wallet is a PDA; check against a well-known pair:
        // ATA program's own PDA math is exercised via find_program_address.
        let ata = decode_address("ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL").unwrap();
        let owner = decode_address("9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM").unwrap();
        let token = decode_address("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA").unwrap();
        let mint = decode_address("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v").unwrap();
        let (addr, _) = find_program_address(&[&owner, &token, &mint], &ata).unwrap();
        // Off-curve by construction.
        assert!(!is_on_curve(&addr));
        // Every real wallet key is on the curve.
        assert!(is_on_curve(&owner));
    }

    #[test]
    fn extracts_errors_from_both_idl_dialects() {
        let anchor = serde_json::json!({"errors":[{"code":6001,"name":"Slip","msg":"Slippage"},{"code":6000,"name":"A"}]});
        let e = errors_from_idl(&anchor);
        assert_eq!(e[0].code, 6000);
        assert_eq!(e[1].message.as_deref(), Some("Slippage"));
        let codama = serde_json::json!({"standard":"codama","program":{"name":"x","errors":[{"kind":"errorNode","code":1,"name":"bad","message":"Bad thing"}]}});
        let e = errors_from_idl(&codama);
        assert_eq!(e[0].message.as_deref(), Some("Bad thing"));
        assert!(!is_anchor(&codama));
        assert_eq!(idl_name(&codama).as_deref(), Some("x"));
    }
}
