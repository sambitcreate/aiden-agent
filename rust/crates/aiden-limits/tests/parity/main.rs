//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

mod spending;
mod spending_core;
mod spending_dispatch_ledger;
mod spending_service;
mod usage_limit_core;
mod usage_limits;
mod usage_store_core;
