//! Workspace tooling for the Rust port (master plan 7.3, tests.md 3.6).
//!
//! - [`parity`]: the TS-to-Rust test ledger (`rust/parity/`): seed, sync, check, verify, report.
//! - [`runner`]: `xtask test --profile`, nextest when installed, otherwise `cargo test` with the
//!   same binary selection and a JUnit report built from libtest's output.
//! - [`arch`]: the dependency and source rules of master plan 2.1.
//!
//! Nothing here reads the process environment or the clock; paths come from the command line or
//! from this crate's compile-time manifest directory.

#![forbid(unsafe_code)]

pub mod aiden_rules;
pub mod arch;
pub mod hygiene;
pub mod junit;
pub mod ledger;
pub mod model_catalog_check;
pub mod model_snapshot;
pub mod new_feature;
pub mod packaging;
pub mod parity;
pub mod paths;
pub mod runner;
pub mod rust_scan;
pub mod seed;
pub mod ts_titles;
pub mod update_model_capabilities;
