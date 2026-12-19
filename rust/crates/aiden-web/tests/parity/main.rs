//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod support;
mod web_search_adapters_support;

mod bounded_body;
mod public_only_fetch;
mod transcript_image_fetch;
mod web_fetch_transport;
mod web_page_text;
mod web_search_auth_reuse;
mod web_search_core;
mod web_search_credential_core;
mod web_search_exa_core;
mod web_search_key_pool_core;
mod web_search_provider_registry;
mod web_search_provider_registry_core;
mod web_search_rollout;
mod web_search_service;
mod web_search_wave1_adapters;
mod web_search_wave1_ai;
mod web_search_wave2_batch_a;
mod web_search_wave2_batch_b;
mod web_search_wave4_batch_a;
mod web_search_wave4_batch_b;
