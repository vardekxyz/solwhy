//! Failure classes: what kind of problem this is and what to do about it.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    ComputeExhausted,
    Slippage,
    InsufficientFunds,
    AccountNotInitialized,
    AlreadyInitialized,
    ConstraintMismatch,
    MissingSignature,
    BlockhashExpired,
    AccountInUse,
    AccountLoadedTwice,
    RentExemption,
    StaleOracle,
    MathOverflow,
    AlreadyProcessed,
    MalformedTransaction,
    ProgramNotFound,
    NetworkRejected,
    /// A decoded, program-specific error that does not fit a general class.
    ProgramError,
    /// Nothing could be decoded.
    Unknown,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::ComputeExhausted => "compute_exhausted",
            Class::Slippage => "slippage",
            Class::InsufficientFunds => "insufficient_funds",
            Class::AccountNotInitialized => "account_not_initialized",
            Class::AlreadyInitialized => "already_initialized",
            Class::ConstraintMismatch => "constraint_mismatch",
            Class::MissingSignature => "missing_signature",
            Class::BlockhashExpired => "blockhash_expired",
            Class::AccountInUse => "account_in_use",
            Class::AccountLoadedTwice => "account_loaded_twice",
            Class::RentExemption => "rent_exemption",
            Class::StaleOracle => "stale_oracle",
            Class::MathOverflow => "math_overflow",
            Class::AlreadyProcessed => "already_processed",
            Class::MalformedTransaction => "malformed_transaction",
            Class::ProgramNotFound => "program_not_found",
            Class::NetworkRejected => "network_rejected",
            Class::ProgramError => "program_error",
            Class::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Class> {
        serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
    }

    pub fn title(self) -> &'static str {
        match self {
            Class::ComputeExhausted => "Ran out of compute units",
            Class::Slippage => "Slippage limit hit",
            Class::InsufficientFunds => "Not enough funds",
            Class::AccountNotInitialized => "Account does not exist or is not initialized",
            Class::AlreadyInitialized => "Account already exists",
            Class::ConstraintMismatch => "Wrong account passed",
            Class::MissingSignature => "Missing or invalid signature",
            Class::BlockhashExpired => "Blockhash expired",
            Class::AccountInUse => "Account locked by another transaction",
            Class::AccountLoadedTwice => "Account listed twice",
            Class::RentExemption => "Rent-exempt minimum not met",
            Class::StaleOracle => "Oracle price stale or invalid",
            Class::MathOverflow => "Arithmetic overflow",
            Class::AlreadyProcessed => "Already processed",
            Class::MalformedTransaction => "Malformed transaction",
            Class::ProgramNotFound => "Program not found",
            Class::NetworkRejected => "Rejected by the network",
            Class::ProgramError => "Program returned an error",
            Class::Unknown => "Unknown failure",
        }
    }

    /// Generic fix advice. The report layer adds specifics (numbers, accounts).
    pub fn fix(self) -> &'static str {
        match self {
            Class::ComputeExhausted => {
                "Raise the compute-unit limit (SetComputeUnitLimit, max 1,400,000). Simulate first to measure what the transaction actually needs, then add ~15% headroom."
            }
            Class::Slippage => {
                "The price moved past your minimum output between quote and execution. Re-quote and resend, widen slippage, or add a priority fee so the transaction lands sooner after the quote."
            }
            Class::InsufficientFunds => {
                "Top up the account that ran short (SOL for fees/rent, or the input token), or reduce the amount."
            }
            Class::AccountNotInitialized => {
                "Create the account first (for token accounts: add a createAssociatedTokenAccountIdempotent instruction), or check you passed the right address."
            }
            Class::AlreadyInitialized => {
                "The account already exists. Skip the init step, or use an idempotent variant (e.g. createAssociatedTokenAccountIdempotent)."
            }
            Class::ConstraintMismatch => {
                "An account in the instruction is not the one the program expects (wrong owner, mint, seeds, or position). Compare the account list against the program's IDL or SDK."
            }
            Class::MissingSignature => {
                "Sign with every required signer (fee payer and any authority) before sending."
            }
            Class::BlockhashExpired => {
                "Fetch a fresh blockhash right before signing and send within ~60 seconds; use a durable nonce if signing is slow."
            }
            Class::AccountInUse => {
                "Another transaction held a write lock on a shared account. Retry; this is transient."
            }
            Class::AccountLoadedTwice => {
                "Remove the duplicate account from the transaction's account list."
            }
            Class::RentExemption => {
                "Fund the account to at least the rent-exempt minimum (getMinimumBalanceForRentExemption), or close it fully instead of leaving dust."
            }
            Class::StaleOracle => {
                "The program's price feed was stale or out of range. Add a price-update instruction (e.g. Pyth pull update) before this one, or retry once the feed refreshes."
            }
            Class::MathOverflow => {
                "An amount is too large or too small for the program's math. Check decimals and amounts (raw units vs UI units)."
            }
            Class::AlreadyProcessed => {
                "This transaction already landed. Check the earlier signature instead of resending."
            }
            Class::MalformedTransaction => {
                "The transaction itself is malformed (bad accounts, data, or version). Rebuild it with the program's SDK."
            }
            Class::ProgramNotFound => {
                "An invoked program does not exist on this cluster. Check the program id and that you are on the right cluster."
            }
            Class::NetworkRejected => {
                "Transient network-side rejection. Retry, ideally with a priority fee."
            }
            Class::ProgramError => {
                "Look up this error in the program's docs or source; the message above is what the program reported."
            }
            Class::Unknown => {
                "No catalog, IDL, or log line decodes this error yet. The program logs are the best clue; if you know what the code means, add it to a catalog (see CONTRIBUTING.md)."
            }
        }
    }
}

/// Guess a class from an error name and message (e.g. Anchor `SlippageToleranceExceeded`).
pub fn class_from_text(name: &str, message: &str) -> Option<Class> {
    let n = normalize(name);
    let m = message.to_ascii_lowercase();
    let both = format!("{n} {m}");
    let has = |needles: &[&str]| needles.iter().any(|k| both.contains(k));

    // Tick arrays and similar "missing/wrong remaining accounts" are account-list problems,
    // usually because the price moved outside the range the route was built for.
    if has(&["tickarray", "tick array"]) {
        return Some(if has(&["notenough", "not enough", "missing"]) {
            Class::MalformedTransaction
        } else {
            Class::ConstraintMismatch
        });
    }
    // Replay / sequence guards ("seq 371230 <= stored 371231"): the same work already ran.
    if has(&["alreadyprocessed", "already processed", "replay"])
        || (m.contains("seq") && m.contains("stored") && m.contains('<'))
    {
        return Some(Class::AlreadyProcessed);
    }
    if has(&[
        "notenoughaccount",
        "not enough account",
        "accountnotenoughkeys",
    ]) {
        return Some(Class::MalformedTransaction);
    }
    if has(&[
        "slippage",
        "minamountout",
        "minimumamountout",
        "toolittle",
        "toomuch",
        "belowmin",
        "outputbelow",
        "amountoutbelow",
        "exceedsmaxin",
        "maxamountin",
        "exceeded desired",
        "minout",
        "lessthanminimum",
        "price limit",
        "pricelimit",
        "sqrtpricelimit",
        "exceedsdesired",
    ]) {
        return Some(Class::Slippage);
    }
    if has(&[
        "exceeded cus meter",
        "computational budget",
        "computebudget",
        "compute budget",
    ]) {
        return Some(Class::ComputeExhausted);
    }
    // "Oracle" alone is often a config or wrong-account error; only freshness,
    // confidence and price-validity failures are a stale oracle.
    if has(&[
        "stale",
        "confidence",
        "pricefeed",
        "pythprice",
        "publishtime",
        "publish time",
        "pricediff",
        "price diff",
        "oracleprice",
        "oracle price",
        "pythstatus",
        "pyth oracle status",
    ]) {
        return Some(Class::StaleOracle);
    }
    if has(&[
        "insufficient",
        "notenough",
        "not enough",
        "insuficient",
        "lowbalance",
        "balancetoolow",
    ]) && !has(&[
        "account keys",
        "accountkeys",
        "tickarray",
        "remaining accounts",
        "remainingaccounts",
    ]) {
        return Some(Class::InsufficientFunds);
    }
    if has(&[
        "overflow",
        "underflow",
        "mathoverflow",
        "math error",
        "matherror",
        "division by zero",
        "divisionbyzero",
    ]) {
        return Some(Class::MathOverflow);
    }
    if has(&[
        "notinitialized",
        "uninitialized",
        "not initialized",
        "accountnotfound",
        "does not exist",
    ]) {
        return Some(Class::AccountNotInitialized);
    }
    if has(&[
        "alreadyinitialized",
        "already initialized",
        "alreadyinuse",
        "already in use",
        "alreadyexists",
        "already exists",
    ]) {
        return Some(Class::AlreadyInitialized);
    }
    if has(&[
        "missingsign",
        "missing sign",
        "mustsign",
        "must sign",
        "must be signed",
        "notsigner",
        "not signer",
        "not a signer",
        "signature",
    ]) {
        return Some(Class::MissingSignature);
    }
    // A wrong authority, admin or signer account is the wrong account, not a missing signature.
    if has(&["unauthorized", "authority", "signer", "admin", "oracle"]) {
        return Some(Class::ConstraintMismatch);
    }
    if has(&[
        "constraint",
        "mismatch",
        "invalidowner",
        "wrongowner",
        "invalidmint",
        "invalidaccount",
        "seeds",
        "owner",
        "incorrect",
        "invalidpool",
        "invalidvault",
    ]) {
        return Some(Class::ConstraintMismatch);
    }
    None
}

fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_authority_is_not_a_missing_signature() {
        let c = |n: &str, m: &str| class_from_text(n, m);
        assert_eq!(
            c(
                "InvalidFreezeAuthority",
                "Pool token mint has a freeze authority"
            ),
            Some(Class::ConstraintMismatch)
        );
        assert_eq!(
            c("Unauthorized", "Wrong user"),
            Some(Class::ConstraintMismatch)
        );
        assert_eq!(
            c(
                "LeafAuthorityMustSign",
                "Tx must be signed by leaf owner or leaf delegate"
            ),
            Some(Class::MissingSignature)
        );
        assert_eq!(
            c("MissingRequiredSignature", ""),
            Some(Class::MissingSignature)
        );
    }

    #[test]
    fn only_freshness_and_price_failures_are_stale_oracle() {
        let c = |n: &str, m: &str| class_from_text(n, m);
        assert_eq!(
            c("OracleStale", "an oracle is stale"),
            Some(Class::StaleOracle)
        );
        assert_eq!(
            c("InvalidPythStatus", "Pyth oracle status is not 'trading'"),
            Some(Class::StaleOracle)
        );
        assert_eq!(
            c(
                "InvalidOracleTypes",
                "Cannot combine two oracles of different providers"
            ),
            Some(Class::ConstraintMismatch)
        );
    }

    #[test]
    fn replay_guards_are_already_processed() {
        assert_eq!(
            class_from_text("", "seq 371230 <= stored 371231"),
            Some(Class::AlreadyProcessed)
        );
        assert_eq!(
            class_from_text("ReplayDetected", ""),
            Some(Class::AlreadyProcessed)
        );
        assert_ne!(
            class_from_text("", "sequence stored ok"),
            Some(Class::AlreadyProcessed)
        );
    }

    #[test]
    fn names_map_to_classes() {
        assert_eq!(
            class_from_text("SlippageToleranceExceeded", ""),
            Some(Class::Slippage)
        );
        assert_eq!(
            class_from_text("TooLittleSolReceived", "slippage: too little SOL received"),
            Some(Class::Slippage)
        );
        assert_eq!(
            class_from_text("BuySlippageBelowMinTokensOut", ""),
            Some(Class::Slippage)
        );
        assert_eq!(
            class_from_text("InsufficientFunds", ""),
            Some(Class::InsufficientFunds)
        );
        assert_eq!(
            class_from_text(
                "NotEnoughTickArrayAccount",
                "Not enough tick array account."
            ),
            Some(Class::MalformedTransaction)
        );
        assert_eq!(
            class_from_text("InvalidFirstTickArrayAccount", ""),
            Some(Class::ConstraintMismatch)
        );
        assert_eq!(
            class_from_text("Overflow", "Overflow."),
            Some(Class::MathOverflow)
        );
        assert_eq!(
            class_from_text("AccountNotInitialized", ""),
            Some(Class::AccountNotInitialized)
        );
        assert_eq!(
            class_from_text("ConstraintSeeds", ""),
            Some(Class::ConstraintMismatch)
        );
        assert_eq!(class_from_text("PriceStale", ""), Some(Class::StaleOracle));
        assert_eq!(
            class_from_text("NonceAlreadyExists", ""),
            Some(Class::AlreadyInitialized)
        );
    }

    #[test]
    fn class_roundtrips_through_str() {
        for c in [Class::Slippage, Class::ComputeExhausted, Class::Unknown] {
            assert_eq!(Class::parse(c.as_str()), Some(c));
        }
    }
}
