//! Behavior ported from `main/services/app-proposals/*.test.ts` and
//! `main/handlers/app-proposals.test.ts`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod handlers;
mod safe_aiden_path;
mod service;
mod shared;
mod store;
mod web_search_policy;
