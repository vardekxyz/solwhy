//! Decode and re-encode serialized transactions: legacy, v0, and v1 (SIMD-0385).
//!
//! Decoding names the programs and accounts of a transaction that has not
//! landed (for `sim`). Re-encoding lets re-simulation change the compute-unit
//! limit of any transaction, even one without a SetComputeUnitLimit instruction.
//! Signatures are kept as-is; they no longer verify after a change, which is
//! fine for `simulateTransaction` with `sigVerify: false`.
//!
//! Layouts:
//! - legacy: `[sigs: compact][header 3][keys: compact][blockhash 32][ixs: compact]`
//! - v0:     `[sigs: compact] 0x80 [header 3][keys][blockhash][ixs][lookups: compact]`
//! - v1:     `0x81 [header 3][config mask u32 LE][lifetime 32][n_ix u8][n_addr u8]
//!   [addrs][config values 4*popcount][ix headers (u8 prog, u8 n_acc, u16 data_len)]
//!   [ix payloads: accounts ++ data][sigs: 64 * num_required_signatures]`

use serde::Serialize;

use crate::tx::{COMPUTE_BUDGET, cu_limit_from_ix_data};

/// v1 config mask bit for the compute-unit limit (bits 0-1 are the 8-byte priority fee).
const V1_CU_LIMIT_BIT: u32 = 2;
const V1_KNOWN_BITS: u32 = 0b11111;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Version {
    Legacy,
    V0,
    V1,
}

#[derive(Debug, Clone, Serialize)]
pub struct WireIx {
    pub program_index: usize,
    pub accounts: Vec<usize>,
    #[serde(skip)]
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Lookup {
    pub table: String,
    pub writable: Vec<u8>,
    pub readonly: Vec<u8>,
    #[serde(skip)]
    table_bytes: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CuLimitSource {
    /// SetComputeUnitLimit instruction (legacy / v0).
    Instruction,
    /// v1 transaction config.
    Config,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParsedTx {
    pub version: String,
    pub num_signers: usize,
    pub static_keys: Vec<String>,
    pub instructions: Vec<WireIx>,
    pub lookups: Vec<Lookup>,
    /// Requested compute-unit limit, when the transaction sets one.
    pub cu_limit: Option<(u64, CuLimitSource)>,
    #[serde(skip)]
    kind: Version,
    #[serde(skip)]
    header: [u8; 3],
    #[serde(skip)]
    keys: Vec<[u8; 32]>,
    #[serde(skip)]
    blockhash: [u8; 32],
    #[serde(skip)]
    signatures: Vec<[u8; 64]>,
    /// v1 only: config mask and the 4-byte values in ascending bit order.
    #[serde(skip)]
    v1_mask: u32,
    #[serde(skip)]
    v1_values: Vec<[u8; 4]>,
}

#[derive(Debug, thiserror::Error)]
pub enum WireError {
    #[error("transaction is truncated")]
    Truncated,
    #[error("transaction version {0} is not supported")]
    UnsupportedVersion(u8),
    #[error("transaction is malformed: {0}")]
    Malformed(&'static str),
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
        let end = self.i.checked_add(n).ok_or(WireError::Truncated)?;
        let s = self.b.get(self.i..end).ok_or(WireError::Truncated)?;
        self.i = end;
        Ok(s)
    }
    fn arr<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        Ok(self.take(N)?.try_into().unwrap())
    }
    fn u16_le(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    fn u32_le(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_le_bytes(self.arr()?))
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

fn put_compact(out: &mut Vec<u8>, mut v: usize) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn b58(k: &[u8]) -> String {
    bs58::encode(k).into_string()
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
    let plausible = |b: &Vec<u8>| parse(b).is_ok();
    if let Some(b) = b64.as_ref().filter(|b| plausible(b)) {
        return Ok(b.clone());
    }
    if let Some(b) = b58.as_ref().filter(|b| plausible(b)) {
        return Ok(b.clone());
    }
    b64.or(b58).ok_or(WireError::Encoding)
}

pub fn parse(bytes: &[u8]) -> Result<ParsedTx, WireError> {
    match bytes.first() {
        Some(0x81) => parse_v1(bytes),
        Some(_) => parse_legacy_v0(bytes),
        None => Err(WireError::Truncated),
    }
}

fn cu_from_instructions(keys: &[String], ixs: &[WireIx]) -> Option<(u64, CuLimitSource)> {
    ixs.iter()
        .filter(|ix| keys.get(ix.program_index).map(String::as_str) == Some(COMPUTE_BUDGET))
        .find_map(|ix| cu_limit_from_ix_data(&ix.data))
        .map(|l| (l, CuLimitSource::Instruction))
}

fn parse_legacy_v0(bytes: &[u8]) -> Result<ParsedTx, WireError> {
    let mut c = Cur { b: bytes, i: 0 };
    let nsig = c.compact()?;
    if nsig > 127 {
        return Err(WireError::Malformed("too many signatures"));
    }
    let mut signatures = Vec::with_capacity(nsig);
    for _ in 0..nsig {
        signatures.push(c.arr::<64>()?);
    }
    let first = *bytes.get(c.i).ok_or(WireError::Truncated)?;
    let kind = if first & 0x80 != 0 {
        let v = first & 0x7f;
        if v != 0 {
            return Err(WireError::UnsupportedVersion(v));
        }
        c.i += 1;
        Version::V0
    } else {
        Version::Legacy
    };
    let header: [u8; 3] = c.arr()?;
    let nkeys = c.compact()?;
    if nkeys > 256 {
        return Err(WireError::Malformed("more than 256 account keys"));
    }
    let mut keys = Vec::with_capacity(nkeys);
    for _ in 0..nkeys {
        keys.push(c.arr::<32>()?);
    }
    let blockhash = c.arr()?;
    let nix = c.compact()?;
    let mut instructions = Vec::with_capacity(nix.min(256));
    for _ in 0..nix {
        let program_index = c.u8()? as usize;
        let na = c.compact()?;
        let accounts = c.take(na)?.iter().map(|&a| a as usize).collect();
        let nd = c.compact()?;
        let data = c.take(nd)?.to_vec();
        instructions.push(WireIx {
            program_index,
            accounts,
            data,
        });
    }
    let mut lookups = Vec::new();
    if kind == Version::V0 {
        let nl = c.compact()?;
        for _ in 0..nl {
            let table_bytes = c.arr::<32>()?;
            let nw = c.compact()?;
            let writable = c.take(nw)?.to_vec();
            let nr = c.compact()?;
            let readonly = c.take(nr)?.to_vec();
            lookups.push(Lookup {
                table: b58(&table_bytes),
                writable,
                readonly,
                table_bytes,
            });
        }
    }
    let static_keys: Vec<String> = keys.iter().map(|k| b58(k)).collect();
    let cu_limit = cu_from_instructions(&static_keys, &instructions);
    Ok(ParsedTx {
        version: if kind == Version::V0 {
            "0".into()
        } else {
            "legacy".into()
        },
        num_signers: header[0] as usize,
        static_keys,
        instructions,
        lookups,
        cu_limit,
        kind,
        header,
        keys,
        blockhash,
        signatures,
        v1_mask: 0,
        v1_values: Vec::new(),
    })
}

fn parse_v1(bytes: &[u8]) -> Result<ParsedTx, WireError> {
    let mut c = Cur { b: bytes, i: 1 };
    let header: [u8; 3] = c.arr()?;
    let mask = c.u32_le()?;
    if mask & !V1_KNOWN_BITS != 0 {
        return Err(WireError::Malformed("unknown v1 config bits"));
    }
    if (mask & 0b11).count_ones() == 1 {
        return Err(WireError::Malformed(
            "v1 priority fee needs both config bits",
        ));
    }
    let blockhash = c.arr()?;
    let nix = c.u8()? as usize;
    let naddr = c.u8()? as usize;
    let mut keys = Vec::with_capacity(naddr);
    for _ in 0..naddr {
        keys.push(c.arr::<32>()?);
    }
    let mut v1_values = Vec::new();
    for _ in 0..mask.count_ones() {
        v1_values.push(c.arr::<4>()?);
    }
    let mut heads = Vec::with_capacity(nix);
    for _ in 0..nix {
        let prog = c.u8()? as usize;
        let nacc = c.u8()? as usize;
        let ndata = c.u16_le()? as usize;
        heads.push((prog, nacc, ndata));
    }
    let mut instructions = Vec::with_capacity(nix);
    for (program_index, nacc, ndata) in heads {
        let accounts = c.take(nacc)?.iter().map(|&a| a as usize).collect();
        let data = c.take(ndata)?.to_vec();
        instructions.push(WireIx {
            program_index,
            accounts,
            data,
        });
    }
    let mut signatures = Vec::with_capacity(header[0] as usize);
    for _ in 0..header[0] {
        signatures.push(c.arr::<64>()?);
    }
    if c.i != bytes.len() {
        return Err(WireError::Malformed("trailing bytes after v1 signatures"));
    }
    let mut tx = ParsedTx {
        version: "1".into(),
        num_signers: header[0] as usize,
        static_keys: keys.iter().map(|k| b58(k)).collect(),
        instructions,
        lookups: Vec::new(),
        cu_limit: None,
        kind: Version::V1,
        header,
        keys,
        blockhash,
        signatures,
        v1_mask: mask,
        v1_values,
    };
    // Per SIMD-0385 an unset limit means 0, and compute-budget instructions are ignored.
    tx.cu_limit = Some((
        tx.v1_config(V1_CU_LIMIT_BIT).map_or(0, u32::from_le_bytes) as u64,
        CuLimitSource::Config,
    ));
    Ok(tx)
}

impl ParsedTx {
    pub fn kind(&self) -> Version {
        self.kind
    }

    /// The 4-byte value for a v1 config bit, if set.
    fn v1_config(&self, bit: u32) -> Option<[u8; 4]> {
        if self.v1_mask & (1 << bit) == 0 {
            return None;
        }
        let pos = (self.v1_mask & ((1 << bit) - 1)).count_ones() as usize;
        self.v1_values.get(pos).copied()
    }

    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self.kind {
            Version::Legacy | Version::V0 => {
                put_compact(&mut out, self.signatures.len());
                for s in &self.signatures {
                    out.extend_from_slice(s);
                }
                if self.kind == Version::V0 {
                    out.push(0x80);
                }
                out.extend_from_slice(&self.header);
                put_compact(&mut out, self.keys.len());
                for k in &self.keys {
                    out.extend_from_slice(k);
                }
                out.extend_from_slice(&self.blockhash);
                put_compact(&mut out, self.instructions.len());
                for ix in &self.instructions {
                    out.push(ix.program_index as u8);
                    put_compact(&mut out, ix.accounts.len());
                    out.extend(ix.accounts.iter().map(|&a| a as u8));
                    put_compact(&mut out, ix.data.len());
                    out.extend_from_slice(&ix.data);
                }
                if self.kind == Version::V0 {
                    put_compact(&mut out, self.lookups.len());
                    for l in &self.lookups {
                        out.extend_from_slice(&l.table_bytes);
                        put_compact(&mut out, l.writable.len());
                        out.extend_from_slice(&l.writable);
                        put_compact(&mut out, l.readonly.len());
                        out.extend_from_slice(&l.readonly);
                    }
                }
            }
            Version::V1 => {
                out.push(0x81);
                out.extend_from_slice(&self.header);
                out.extend_from_slice(&self.v1_mask.to_le_bytes());
                out.extend_from_slice(&self.blockhash);
                out.push(self.instructions.len() as u8);
                out.push(self.keys.len() as u8);
                for k in &self.keys {
                    out.extend_from_slice(k);
                }
                for v in &self.v1_values {
                    out.extend_from_slice(v);
                }
                for ix in &self.instructions {
                    out.push(ix.program_index as u8);
                    out.push(ix.accounts.len() as u8);
                    out.extend_from_slice(&(ix.data.len() as u16).to_le_bytes());
                }
                for ix in &self.instructions {
                    out.extend(ix.accounts.iter().map(|&a| a as u8));
                    out.extend_from_slice(&ix.data);
                }
                for s in &self.signatures {
                    out.extend_from_slice(s);
                }
            }
        }
        out
    }

    /// The same transaction requesting `limit` compute units.
    ///
    /// - v1: sets the config-mask CU field.
    /// - legacy/v0 with a SetComputeUnitLimit instruction: rewrites it.
    /// - legacy/v0 without one: appends one, adding the Compute Budget program
    ///   as a read-only key if needed (and shifting lookup-table indices in v0).
    ///
    /// Returns `None` when the change cannot be encoded (adding a key would
    /// push an account index past 255).
    pub fn with_cu_limit(&self, limit: u32) -> Option<Vec<u8>> {
        let mut t = self.clone();
        let data = {
            let mut d = vec![2u8];
            d.extend_from_slice(&limit.to_le_bytes());
            d
        };
        match t.kind {
            Version::V1 => {
                // Rebuild the values in ascending bit order with the CU field set.
                let mut fields: Vec<(u32, [u8; 4])> = (0..32)
                    .filter_map(|b| t.v1_config(b).map(|v| (b, v)))
                    .collect();
                fields.retain(|(b, _)| *b != V1_CU_LIMIT_BIT);
                fields.push((V1_CU_LIMIT_BIT, limit.to_le_bytes()));
                fields.sort_by_key(|(b, _)| *b);
                t.v1_mask |= 1 << V1_CU_LIMIT_BIT;
                t.v1_values = fields.into_iter().map(|(_, v)| v).collect();
            }
            Version::Legacy | Version::V0 => {
                let cb_index = t.static_keys.iter().position(|k| k == COMPUTE_BUDGET);
                let existing = t.instructions.iter_mut().find(|ix| {
                    Some(ix.program_index) == cb_index && cu_limit_from_ix_data(&ix.data).is_some()
                });
                match existing {
                    Some(ix) => ix.data = data,
                    None => {
                        let idx = match cb_index {
                            Some(i) => i,
                            None => {
                                // Append as a read-only unsigned key (end of the static list).
                                let old = t.keys.len();
                                let max_index = t
                                    .instructions
                                    .iter()
                                    .flat_map(|ix| ix.accounts.iter().chain([&ix.program_index]))
                                    .copied()
                                    .max()
                                    .unwrap_or(0);
                                let lookup_keys: usize = t
                                    .lookups
                                    .iter()
                                    .map(|l| l.writable.len() + l.readonly.len())
                                    .sum();
                                if old >= 255
                                    || max_index >= 255
                                    || old + lookup_keys >= 256
                                    || t.header[2] == u8::MAX
                                {
                                    return None;
                                }
                                let cb: [u8; 32] = bs58::decode(COMPUTE_BUDGET)
                                    .into_vec()
                                    .expect("const")
                                    .try_into()
                                    .expect("32 bytes");
                                t.keys.push(cb);
                                t.static_keys.push(COMPUTE_BUDGET.to_string());
                                t.header[2] += 1;
                                // Indices >= old pointed at lookup-table keys; they move up by one.
                                for ix in &mut t.instructions {
                                    if ix.program_index >= old {
                                        ix.program_index += 1;
                                    }
                                    for a in &mut ix.accounts {
                                        if *a >= old {
                                            *a += 1;
                                        }
                                    }
                                }
                                old
                            }
                        };
                        t.instructions.push(WireIx {
                            program_index: idx,
                            accounts: Vec::new(),
                            data,
                        });
                    }
                }
            }
        }
        Some(t.serialize())
    }
}

/// Resolve v0 lookups from address-lookup-table account data
/// (56-byte header, then 32-byte addresses).
pub fn resolve_lookup(table_data: &[u8], idx: &[u8]) -> Option<Vec<String>> {
    let addrs = table_data.get(56..)?;
    idx.iter()
        .map(|&i| addrs.get(i as usize * 32..i as usize * 32 + 32).map(b58))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> [u8; 32] {
        [n; 32]
    }

    fn cb() -> Vec<u8> {
        bs58::decode(COMPUTE_BUDGET).into_vec().unwrap()
    }

    /// Legacy tx: 1 sig, keys [payer, ComputeBudget, prog], ixs [SetComputeUnitLimit(5000), prog(accounts [0])].
    fn legacy_tx() -> Vec<u8> {
        let mut b = vec![1u8];
        b.extend([7u8; 64]);
        b.extend([1, 0, 2]);
        b.push(3);
        b.extend(key(7));
        b.extend(cb());
        b.extend(key(9));
        b.extend([5u8; 32]);
        b.push(2);
        b.extend([1, 0, 5, 2]);
        b.extend(5000u32.to_le_bytes());
        b.extend([2, 1, 0, 2, 0xAA, 0xBB]);
        b
    }

    /// v0 tx without compute budget: keys [payer, prog], ix prog(accounts [0, 2]) where 2 is a lookup key.
    fn v0_tx_no_cb() -> Vec<u8> {
        let mut b = vec![1u8];
        b.extend([7u8; 64]);
        b.push(0x80);
        b.extend([1, 0, 1]);
        b.push(2);
        b.extend(key(7));
        b.extend(key(9));
        b.extend([5u8; 32]);
        b.push(1);
        b.extend([1, 2, 0, 2, 1, 0xCC]);
        b.push(1);
        b.extend(key(3));
        b.extend([1, 4, 0]);
        b
    }

    /// v1 tx: mask = priority fee (bits 0,1) only; keys [payer, prog]; one ix.
    fn v1_tx() -> Vec<u8> {
        let mut b = vec![0x81, 1, 0, 1];
        b.extend(0b11u32.to_le_bytes());
        b.extend([5u8; 32]);
        b.push(1);
        b.push(2);
        b.extend(key(7));
        b.extend(key(9));
        b.extend(1000u64.to_le_bytes());
        b.extend([1, 1]);
        b.extend(2u16.to_le_bytes());
        b.extend([0, 0xDE, 0xAD]);
        b.extend([7u8; 64]);
        b
    }

    #[test]
    fn roundtrips_every_version() {
        for tx in [legacy_tx(), v0_tx_no_cb(), v1_tx()] {
            let p = parse(&tx).unwrap();
            assert_eq!(p.serialize(), tx, "version {}", p.version);
        }
    }

    #[test]
    fn legacy_rewrites_existing_cu_instruction() {
        let p = parse(&legacy_tx()).unwrap();
        assert_eq!(p.cu_limit, Some((5000, CuLimitSource::Instruction)));
        let q = parse(&p.with_cu_limit(300_000).unwrap()).unwrap();
        assert_eq!(q.cu_limit, Some((300_000, CuLimitSource::Instruction)));
        assert_eq!(q.instructions.len(), 2);
    }

    #[test]
    fn v0_without_cu_instruction_gets_one_and_lookup_indices_shift() {
        let p = parse(&v0_tx_no_cb()).unwrap();
        assert_eq!(p.cu_limit, None);
        let q = parse(&p.with_cu_limit(1_400_000).unwrap()).unwrap();
        assert_eq!(q.static_keys.len(), 3);
        assert_eq!(q.static_keys[2], COMPUTE_BUDGET);
        assert_eq!(q.header[2], 2);
        // The lookup-table account (old index 2) is now index 3.
        assert_eq!(q.instructions[0].accounts, vec![0, 3]);
        assert_eq!(q.cu_limit, Some((1_400_000, CuLimitSource::Instruction)));
        assert_eq!(q.lookups[0].writable, vec![4]);
    }

    #[test]
    fn v1_parses_config_and_sets_cu_limit() {
        let p = parse(&v1_tx()).unwrap();
        assert_eq!(p.version, "1");
        assert_eq!(p.static_keys.len(), 2);
        assert_eq!(p.instructions[0].data, vec![0xDE, 0xAD]);
        assert_eq!(
            p.cu_limit,
            Some((0, CuLimitSource::Config)),
            "unset v1 limit is 0"
        );
        let q = parse(&p.with_cu_limit(200_000).unwrap()).unwrap();
        assert_eq!(q.cu_limit, Some((200_000, CuLimitSource::Config)));
        assert_eq!(q.v1_mask, 0b111);
        // Priority fee survives, still first.
        assert_eq!(&q.v1_values[0], &1000u64.to_le_bytes()[..4]);
        assert_eq!(q.signatures, p.signatures);
    }

    #[test]
    fn rejects_unknown_versions_and_truncation() {
        let mut tx = legacy_tx();
        tx.insert(65, 0x82);
        assert!(matches!(parse(&tx), Err(WireError::UnsupportedVersion(2))));
        let v1 = v1_tx();
        assert!(matches!(
            parse(&v1[..v1.len() - 10]),
            Err(WireError::Truncated)
        ));
    }

    #[test]
    fn base58_input_is_not_misread_as_base64() {
        let mut t = legacy_tx();
        let mut s = bs58::encode(&t).into_string();
        while s.len() % 4 != 0 {
            t.push(0);
            s = bs58::encode(&t).into_string();
        }
        // Trailing zeros make the legacy parse still succeed (extra bytes ignored).
        assert_eq!(decode_text(&s).unwrap(), t);
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(legacy_tx());
        assert_eq!(decode_text(&b64).unwrap(), legacy_tx());
    }

    #[test]
    fn rejects_half_set_priority_fee_and_trailing_bytes() {
        let mut half = v1_tx();
        half[4] = 0b01;
        assert!(matches!(parse(&half), Err(WireError::Malformed(_))));
        let mut trailing = v1_tx();
        trailing.push(0);
        assert!(matches!(parse(&trailing), Err(WireError::Malformed(_))));
    }

    #[test]
    fn cu_limit_refuses_to_overflow_account_indices() {
        // 255 static keys, no compute-budget key: appending one would need index 255+.
        let mut b = vec![1u8];
        b.extend([7u8; 64]);
        b.extend([1, 0, 0]);
        b.extend([0xff, 0x01]); // compact-u16 255
        for i in 0..255u8 {
            b.extend(key(i));
        }
        b.extend([5u8; 32]);
        b.extend([1, 1, 1, 254, 0]);
        let p = parse(&b).unwrap();
        assert!(p.with_cu_limit(1_400_000).is_none());
    }

    #[test]
    fn compact_u16_roundtrip() {
        for v in [0usize, 1, 127, 128, 300, 16383, 16384, 65535] {
            let mut out = Vec::new();
            put_compact(&mut out, v);
            let mut c = Cur { b: &out, i: 0 };
            assert_eq!(c.compact().unwrap(), v);
        }
    }
}
