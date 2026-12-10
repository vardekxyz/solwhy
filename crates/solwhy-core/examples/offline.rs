//! Explain saved outcomes without an RPC connection.

use serde_json::json;
use solwhy_core::{Catalogs, Explainer, TxInput};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let catalogs = Catalogs::embedded();
    let explainer = Explainer::new(&catalogs);

    let landed = saved_get_transaction();
    let landed_input = TxInput::from_get_transaction("saved-signature", &landed)?;
    println!("saved transaction");
    println!(
        "{}",
        serde_json::to_string_pretty(&explainer.explain(&landed_input))?
    );

    let simulation_input = TxInput::from_simulation(&saved_simulation(), None, (&[], &[]));
    println!("simulation");
    println!(
        "{}",
        serde_json::to_string_pretty(&explainer.explain(&simulation_input))?
    );
    Ok(())
}

fn saved_get_transaction() -> serde_json::Value {
    json!({
        "slot": 1,
        "meta": {
            "err": {"InstructionError": [0, {"Custom": 1}]},
            "logMessages": [
                "Program TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA invoke [1]",
                "Program log: Instruction: Transfer",
                "Program TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA failed: custom program error: 0x1"
            ],
            "computeUnitsConsumed": 500,
            "fee": 5000,
            "preBalances": [10000],
            "postBalances": [5000]
        },
        "transaction": {
            "message": {
                "accountKeys": ["TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA"],
                "header": {"numRequiredSignatures": 1},
                "instructions": [{"programIdIndex": 0, "accounts": [], "data": ""}]
            }
        }
    })
}

fn saved_simulation() -> serde_json::Value {
    json!({
        "err": {"InstructionError": [0, {"Custom": 1}]},
        "logs": [
            "Program TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA invoke [1]",
            "Program log: Instruction: Transfer",
            "Program TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA failed: custom program error: 0x1"
        ],
        "unitsConsumed": 500
    })
}
