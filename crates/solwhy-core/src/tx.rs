//! A normalized view of a transaction outcome, built from either a landed
//! transaction (`getTransaction`, json encoding) or a simulation result.

use serde::Serialize;
use serde_json::Value;

use crate::wire::ParsedTx;

pub const COMPUTE_BUDGET: &str = "ComputeBudget111111111111111111111111111111";
pub const MAX_CU: u64 = 1_400_000;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Landed {
        signature: String,
        slot: Option<u64>,
        block_time: Option<i64>,
    },
    Simulated,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopIx {
    pub program: Option<String>,
    pub accounts: Vec<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenBalance {
    pub account_index: usize,
    pub mint: String,
    pub owner: Option<String>,
    pub amount: String,
    pub decimals: u8,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LimitSource {
    /// v1 transaction config field.
    TransactionConfig,
    /// SetComputeUnitLimit instruction.
    Instruction,
    /// Not set; runtime default (estimated).
    Default,
    /// Read from the first frame's "consumed X of Y" log line.
    Logs,
}

#[derive(Debug, Clone, Serialize)]
pub struct TxInput {
    pub source: Source,
    pub version: Option<String>,
    /// Static keys, then loaded writable, then loaded readonly (runtime order).
    pub account_keys: Vec<String>,
    pub num_signers: Option<usize>,
    pub instructions: Vec<TopIx>,
    pub logs: Vec<String>,
    pub err: Value,
    pub cu_consumed: Option<u64>,
    pub cu_limit: Option<(u64, LimitSource)>,
    pub fee: Option<u64>,
    pub pre_balances: Vec<u64>,
    pub post_balances: Vec<u64>,
    pub pre_token_balances: Vec<TokenBalance>,
    pub post_token_balances: Vec<TokenBalance>,
}

#[derive(Debug, thiserror::Error)]
#[error("unexpected transaction shape: {0}")]
pub struct ShapeError(pub String);

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn u64s(v: Option<&Value>) -> Vec<u64> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default()
}

fn token_balances(v: Option<&Value>) -> Vec<TokenBalance> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|t| {
                    Some(TokenBalance {
                        account_index: t.get("accountIndex")?.as_u64()? as usize,
                        mint: t.get("mint")?.as_str()?.to_string(),
                        owner: t.get("owner").and_then(Value::as_str).map(str::to_string),
                        amount: t.pointer("/uiTokenAmount/amount")?.as_str()?.to_string(),
                        decimals: t.pointer("/uiTokenAmount/decimals")?.as_u64()? as u8,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Read `SetComputeUnitLimit` (discriminator 2, u32 LE) from a compute-budget instruction.
pub fn cu_limit_from_ix_data(data: &[u8]) -> Option<u64> {
    if data.len() >= 5 && data[0] == 2 {
        Some(u32::from_le_bytes(data[1..5].try_into().ok()?) as u64)
    } else {
        None
    }
}

/// Runtime default when no limit is set: 200k per non-builtin instruction,
/// 3k per builtin, capped at 1.4M. Approximate: the builtin list here is short.
pub fn default_cu_limit(programs: &[Option<String>]) -> u64 {
    const BUILTINS: &[&str] = &[
        COMPUTE_BUDGET,
        "11111111111111111111111111111111",
        "AddressLookupTab1e1111111111111111111111111",
        "Vote111111111111111111111111111111111111111",
        "Stake11111111111111111111111111111111111111",
        "Config1111111111111111111111111111111111111",
        "BPFLoaderUpgradeab1e11111111111111111111111",
        "Ed25519SigVerify111111111111111111111111111",
        "KeccakSecp256k11111111111111111111111111111",
    ];
    let total: u64 = programs
        .iter()
        .map(|p| match p.as_deref() {
            Some(p) if BUILTINS.contains(&p) => 3_000,
            _ => 200_000,
        })
        .sum();
    total.min(MAX_CU)
}

impl TxInput {
    pub fn from_get_transaction(signature: &str, v: &Value) -> Result<TxInput, ShapeError> {
        let meta = v.get("meta").ok_or_else(|| ShapeError("no meta".into()))?;
        let msg = v
            .pointer("/transaction/message")
            .ok_or_else(|| ShapeError("no message (use json encoding)".into()))?;
        let mut keys = strs(msg.get("accountKeys"));
        if keys.is_empty() {
            return Err(ShapeError(
                "no accountKeys (use json, not jsonParsed, encoding)".into(),
            ));
        }
        keys.extend(strs(meta.pointer("/loadedAddresses/writable")));
        keys.extend(strs(meta.pointer("/loadedAddresses/readonly")));

        let mut instructions = Vec::new();
        let mut cu_from_ix = None;
        for ix in msg
            .get("instructions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let pidx = ix
                .get("programIdIndex")
                .and_then(Value::as_u64)
                .map(|i| i as usize);
            let program = pidx.and_then(|i| keys.get(i).cloned());
            if program.as_deref() == Some(COMPUTE_BUDGET) {
                if let Some(d) = ix
                    .get("data")
                    .and_then(Value::as_str)
                    .and_then(|d| bs58::decode(d).into_vec().ok())
                {
                    cu_from_ix = cu_from_ix.or(cu_limit_from_ix_data(&d));
                }
            }
            let accounts = ix
                .get("accounts")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_u64().map(|i| i as usize))
                        .collect()
                })
                .unwrap_or_default();
            instructions.push(TopIx { program, accounts });
        }

        // v1 carries a transaction config; per SIMD-0385 an unset limit there means 0.
        let v1_config = msg.get("transactionConfig").filter(|c| c.is_object());
        let cu_limit = v1_config
            .map(|c| {
                c.get("computeUnitLimit")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
            })
            .map(|l| (l, LimitSource::TransactionConfig))
            .or(cu_from_ix.map(|l| (l, LimitSource::Instruction)))
            .or_else(|| {
                let progs: Vec<_> = instructions.iter().map(|i| i.program.clone()).collect();
                Some((default_cu_limit(&progs), LimitSource::Default))
            });

        let version = v.get("version").map(|x| match x {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        });

        Ok(TxInput {
            source: Source::Landed {
                signature: signature.to_string(),
                slot: v.get("slot").and_then(Value::as_u64),
                block_time: v.get("blockTime").and_then(Value::as_i64),
            },
            version,
            account_keys: keys,
            num_signers: msg
                .pointer("/header/numRequiredSignatures")
                .and_then(Value::as_u64)
                .map(|n| n as usize),
            instructions,
            logs: strs(meta.get("logMessages")),
            err: meta.get("err").cloned().unwrap_or(Value::Null),
            cu_consumed: meta.get("computeUnitsConsumed").and_then(Value::as_u64),
            cu_limit,
            fee: meta.get("fee").and_then(Value::as_u64),
            pre_balances: u64s(meta.get("preBalances")),
            post_balances: u64s(meta.get("postBalances")),
            pre_token_balances: token_balances(meta.get("preTokenBalances")),
            post_token_balances: token_balances(meta.get("postTokenBalances")),
        })
    }

    /// From a `simulateTransaction` result `value`, plus the parsed wire
    /// transaction when its version is one we can decode.
    pub fn from_simulation(
        sim: &Value,
        parsed: Option<&ParsedTx>,
        loaded: (&[String], &[String]),
    ) -> TxInput {
        let mut keys = parsed.map(|p| p.static_keys.clone()).unwrap_or_default();
        keys.extend(loaded.0.iter().cloned());
        keys.extend(loaded.1.iter().cloned());
        let instructions: Vec<TopIx> = parsed
            .map(|p| {
                p.instructions
                    .iter()
                    .map(|ix| TopIx {
                        program: keys.get(ix.program_index).cloned(),
                        accounts: ix.accounts.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let cu_limit = parsed
            .and_then(|p| {
                p.cu_limit.map(|(l, src)| {
                    (
                        l,
                        match src {
                            crate::wire::CuLimitSource::Instruction => LimitSource::Instruction,
                            crate::wire::CuLimitSource::Config => LimitSource::TransactionConfig,
                        },
                    )
                })
            })
            .or_else(|| {
                parsed.map(|_| {
                    (
                        default_cu_limit(
                            &instructions
                                .iter()
                                .map(|i| i.program.clone())
                                .collect::<Vec<_>>(),
                        ),
                        LimitSource::Default,
                    )
                })
            });
        TxInput {
            source: Source::Simulated,
            version: parsed.map(|p| p.version.clone()),
            account_keys: keys,
            num_signers: parsed.map(|p| p.num_signers),
            instructions,
            logs: strs(sim.get("logs")),
            err: sim.get("err").cloned().unwrap_or(Value::Null),
            cu_consumed: sim.get("unitsConsumed").and_then(Value::as_u64),
            cu_limit,
            fee: sim.get("fee").and_then(Value::as_u64),
            pre_balances: Vec::new(),
            post_balances: Vec::new(),
            pre_token_balances: Vec::new(),
            post_token_balances: Vec::new(),
        }
    }

    pub fn signature(&self) -> Option<&str> {
        match &self.source {
            Source::Landed { signature, .. } => Some(signature),
            Source::Simulated => None,
        }
    }

    pub fn fee_payer(&self) -> Option<&str> {
        self.account_keys.first().map(String::as_str)
    }
}
