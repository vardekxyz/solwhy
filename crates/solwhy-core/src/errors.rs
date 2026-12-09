//! Runtime-level transaction and instruction errors, as the RPC serializes them.
//!
//! Shapes seen on the wire:
//! `"BlockhashNotFound"`, `{"InstructionError":[3,{"Custom":6001}]}`,
//! `{"InstructionError":[3,"InvalidArgument"]}`,
//! `{"InstructionError":[1,{"BorshIoError":"..."}]}`,
//! `{"InsufficientFundsForRent":{"account_index":2}}`, `{"DuplicateInstruction":0}`.

use serde::Serialize;
use serde_json::Value;

use crate::classify::Class;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TxError {
    Instruction { index: usize, error: IxError },
    Transaction { name: String, detail: Option<Value> },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IxError {
    Custom { code: u32 },
    Builtin { name: String, detail: Option<Value> },
}

impl TxError {
    pub fn from_json(v: &Value) -> Option<TxError> {
        match v {
            Value::Null => None,
            Value::String(s) => Some(TxError::Transaction {
                name: s.clone(),
                detail: None,
            }),
            Value::Object(map) => {
                let (name, inner) = map.iter().next()?;
                if name == "InstructionError" {
                    let arr = inner.as_array()?;
                    let index = arr.first()?.as_u64()? as usize;
                    let e = arr.get(1)?;
                    let error = match e {
                        Value::String(s) => IxError::Builtin {
                            name: s.clone(),
                            detail: None,
                        },
                        Value::Object(m) => {
                            let (n, d) = m.iter().next()?;
                            if n == "Custom" {
                                IxError::Custom {
                                    code: d.as_u64()? as u32,
                                }
                            } else {
                                IxError::Builtin {
                                    name: n.clone(),
                                    detail: Some(d.clone()),
                                }
                            }
                        }
                        _ => return None,
                    };
                    Some(TxError::Instruction { index, error })
                } else {
                    Some(TxError::Transaction {
                        name: name.clone(),
                        detail: Some(inner.clone()),
                    })
                }
            }
            _ => None,
        }
    }

    pub fn instruction_index(&self) -> Option<usize> {
        match self {
            TxError::Instruction { index, .. } => Some(*index),
            TxError::Transaction { .. } => None,
        }
    }

    pub fn custom_code(&self) -> Option<u32> {
        match self {
            TxError::Instruction {
                error: IxError::Custom { code },
                ..
            } => Some(*code),
            _ => None,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            TxError::Instruction {
                error: IxError::Custom { .. },
                ..
            } => "Custom",
            TxError::Instruction {
                error: IxError::Builtin { name, .. },
                ..
            } => name,
            TxError::Transaction { name, .. } => name,
        }
    }
}

pub struct BuiltinInfo {
    pub message: &'static str,
    pub class: Class,
}

/// Plain-language meaning of runtime error names (both transaction-level and
/// instruction-level). Unlisted names fall through as `Class::ProgramError`.
pub fn builtin_info(name: &str) -> Option<BuiltinInfo> {
    use Class::*;
    let (message, class) = match name {
        // Transaction-level
        "AccountInUse" => (
            "An account the transaction writes is locked by another transaction in the same batch",
            AccountInUse,
        ),
        "AccountLoadedTwice" => (
            "The same account appears twice in the account list",
            AccountLoadedTwice,
        ),
        "AccountNotFound" => (
            "The fee payer (or another required account) does not exist on chain",
            InsufficientFunds,
        ),
        "ProgramAccountNotFound" => ("An invoked program account does not exist", ProgramNotFound),
        "InsufficientFundsForFee" => (
            "The fee payer cannot cover the transaction fee",
            InsufficientFunds,
        ),
        "InvalidAccountForFee" => (
            "The fee payer cannot pay fees (not system-owned or not writable)",
            ConstraintMismatch,
        ),
        "AlreadyProcessed" => ("This exact transaction already landed", AlreadyProcessed),
        "BlockhashNotFound" => (
            "The recent blockhash expired or was never seen by this node",
            BlockhashExpired,
        ),
        "CallChainTooDeep" => ("Cross-program invocations nested too deeply", ProgramError),
        "MissingSignatureForFee" => ("The fee payer did not sign", MissingSignature),
        "InvalidAccountIndex" => (
            "An instruction references an account index that does not exist",
            MalformedTransaction,
        ),
        "SignatureFailure" => (
            "A signature does not verify against the message",
            MissingSignature,
        ),
        "InvalidProgramForExecution" => (
            "The invoked account is not an executable program",
            ProgramNotFound,
        ),
        "SanitizeFailure" => (
            "The transaction failed basic structural checks",
            MalformedTransaction,
        ),
        "ClusterMaintenance" => (
            "The cluster rejected transactions during maintenance",
            NetworkRejected,
        ),
        "WouldExceedMaxBlockCostLimit"
        | "WouldExceedMaxAccountCostLimit"
        | "WouldExceedAccountDataBlockLimit"
        | "WouldExceedMaxVoteCostLimit"
        | "WouldExceedAccountDataTotalLimit" => (
            "The block (or a hot account in it) was full; the leader could not fit the transaction",
            NetworkRejected,
        ),
        "UnsupportedVersion" => (
            "The node does not support this transaction version",
            MalformedTransaction,
        ),
        "InvalidWritableAccount" => (
            "A read-only account (such as a program or sysvar) was marked writable",
            ConstraintMismatch,
        ),
        "TooManyAccountLocks" => (
            "The transaction locks more accounts than allowed",
            MalformedTransaction,
        ),
        "AddressLookupTableNotFound" => (
            "A referenced address lookup table does not exist",
            AccountNotInitialized,
        ),
        "InvalidAddressLookupTableOwner"
        | "InvalidAddressLookupTableData"
        | "InvalidAddressLookupTableIndex" => (
            "An address lookup table reference is invalid (wrong owner, bad data, or out-of-range index)",
            MalformedTransaction,
        ),
        "InvalidRentPayingAccount" | "InsufficientFundsForRent" => (
            "An account would be left below the rent-exempt minimum",
            RentExemption,
        ),
        "DuplicateInstruction" => (
            "A compute-budget instruction appears more than once",
            MalformedTransaction,
        ),
        "MaxLoadedAccountsDataSizeExceeded" => (
            "Loaded account data exceeds the transaction's loaded-data limit",
            ComputeExhausted,
        ),
        "InvalidLoadedAccountsDataSizeLimit" => (
            "The requested loaded-accounts data size limit is invalid",
            MalformedTransaction,
        ),
        "ProgramExecutionTemporarilyRestricted" => (
            "Execution of this program is temporarily restricted",
            NetworkRejected,
        ),
        "UnbalancedTransaction" => (
            "Lamports were created or destroyed: total balance changed",
            ProgramError,
        ),
        "ProgramCacheHitMaxLimit" => ("The program cache was full; retry", NetworkRejected),
        "CommitCancelled" => ("The commit was cancelled; retry", NetworkRejected),
        // Instruction-level
        "GenericError" => ("The program returned a generic error", ProgramError),
        "InvalidArgument" => (
            "The program rejected an argument (often a wrong account passed in an argument slot)",
            ProgramError,
        ),
        "InvalidInstructionData" => (
            "The program could not decode the instruction data",
            MalformedTransaction,
        ),
        "InvalidAccountData" => (
            "An account's data is not what the program expected (wrong account or wrong type)",
            ConstraintMismatch,
        ),
        "AccountDataTooSmall" => (
            "An account's data is too small for the operation",
            ConstraintMismatch,
        ),
        "InsufficientFunds" => (
            "An account does not hold enough lamports or tokens",
            InsufficientFunds,
        ),
        "IncorrectProgramId" => (
            "An account is owned by, or names, a different program than expected",
            ConstraintMismatch,
        ),
        "MissingRequiredSignature" => ("A required signer did not sign", MissingSignature),
        "AccountAlreadyInitialized" => (
            "Tried to initialize an account that already exists",
            AlreadyInitialized,
        ),
        "UninitializedAccount" => (
            "An account the program needs has not been initialized",
            AccountNotInitialized,
        ),
        "UnbalancedInstruction" => (
            "The instruction changed the total lamport balance",
            ProgramError,
        ),
        "ModifiedProgramId"
        | "ExternalAccountLamportSpend"
        | "ReadonlyLamportChange"
        | "ReadonlyDataModified"
        | "ExecutableModified"
        | "RentEpochModified"
        | "ExecutableDataModified"
        | "ExecutableLamportChange"
        | "PrivilegeEscalation" => (
            "The program tried to modify an account it is not allowed to",
            ConstraintMismatch,
        ),
        "DuplicateAccountIndex" | "DuplicateAccountOutOfSync" => (
            "An account was passed twice in conflicting roles",
            ConstraintMismatch,
        ),
        "NotEnoughAccountKeys" | "MissingAccount" => (
            "The instruction was given fewer accounts than it needs",
            MalformedTransaction,
        ),
        "AccountDataSizeChanged" | "InvalidRealloc" => (
            "An account was resized in a way that is not allowed",
            ProgramError,
        ),
        "AccountNotExecutable" | "UnsupportedProgramId" => {
            ("The invoked account is not a program", ProgramNotFound)
        }
        "AccountBorrowFailed" | "AccountBorrowOutstanding" => (
            "The program borrowed account data twice (program bug)",
            ProgramError,
        ),
        "CallDepth" => ("Cross-program invocation depth exceeded", ProgramError),
        "ReentrancyNotAllowed" => (
            "A program re-entered itself through CPI, which is not allowed",
            ProgramError,
        ),
        "MaxSeedLengthExceeded" | "InvalidSeeds" => {
            ("PDA seeds are invalid or do not match", ConstraintMismatch)
        }
        "ComputationalBudgetExceeded" => {
            ("The transaction ran out of compute units", ComputeExhausted)
        }
        "ProgramEnvironmentSetupFailure" | "ProgramFailedToComplete" | "ProgramFailedToCompile" => {
            ("The program aborted or could not be loaded", ProgramError)
        }
        "Immutable" | "IncorrectAuthority" => (
            "The signer is not the account's authority",
            ConstraintMismatch,
        ),
        "BorshIoError" => (
            "Account or instruction data failed to (de)serialize",
            MalformedTransaction,
        ),
        "AccountNotRentExempt" => ("An account is below the rent-exempt minimum", RentExemption),
        "InvalidAccountOwner" | "IllegalOwner" => (
            "An account is owned by the wrong program",
            ConstraintMismatch,
        ),
        "ArithmeticOverflow" => ("Arithmetic overflowed inside the program", MathOverflow),
        "UnsupportedSysvar" => (
            "The program asked for a sysvar the runtime does not provide",
            ProgramError,
        ),
        "MaxAccountsDataAllocationsExceeded"
        | "MaxAccountsExceeded"
        | "MaxInstructionTraceLengthExceeded" => (
            "A runtime limit on accounts or instruction trace length was exceeded",
            ComputeExhausted,
        ),
        "BuiltinProgramsMustConsumeComputeUnits" => (
            "A builtin program did not consume compute units",
            ProgramError,
        ),
        _ => return None,
    };
    Some(BuiltinInfo { message, class })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_every_wire_shape() {
        assert_eq!(
            TxError::from_json(&json!({"InstructionError":[3,{"Custom":6001}]})),
            Some(TxError::Instruction {
                index: 3,
                error: IxError::Custom { code: 6001 }
            })
        );
        assert_eq!(
            TxError::from_json(&json!({"InstructionError":[4,"InvalidArgument"]}))
                .unwrap()
                .name(),
            "InvalidArgument"
        );
        let b = TxError::from_json(&json!({"InstructionError":[1,{"BorshIoError":"Unknown"}]}))
            .unwrap();
        assert_eq!(b.name(), "BorshIoError");
        assert_eq!(
            TxError::from_json(&json!("BlockhashNotFound"))
                .unwrap()
                .name(),
            "BlockhashNotFound"
        );
        let r =
            TxError::from_json(&json!({"InsufficientFundsForRent":{"account_index":2}})).unwrap();
        assert_eq!(r.name(), "InsufficientFundsForRent");
        assert_eq!(r.instruction_index(), None);
        assert_eq!(TxError::from_json(&Value::Null), None);
    }
}
