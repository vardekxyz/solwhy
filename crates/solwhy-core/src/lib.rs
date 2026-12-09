//! Explain why a Solana transaction failed.
//!
//! ```no_run
//! use solwhy_core::{Catalogs, Explainer, TxInput, rpc::Rpc};
//! let rpc = Rpc::new("https://api.mainnet-beta.solana.com");
//! let sig = "...";
//! let tx = TxInput::from_get_transaction(sig, &rpc.get_transaction(sig).unwrap()).unwrap();
//! let catalogs = Catalogs::embedded();
//! let report = Explainer::new(&catalogs).explain(&tx);
//! println!("{}", serde_json::to_string_pretty(&report).unwrap());
//! ```

pub mod catalog;
pub mod classify;
pub mod errors;
pub mod idl;
pub mod logs;
pub mod report;
pub mod resim;
pub mod rpc;
pub mod tx;
pub mod wire;

pub use catalog::Catalogs;
pub use classify::Class;
pub use report::{Explainer, Report};
pub use tx::TxInput;
