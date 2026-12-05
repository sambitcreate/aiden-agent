//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod support;

mod public_only_fetch;
mod transcript_image_fetch;
mod web_fetch_transport;
mod web_page_text;
mod web_search_core;
mod web_search_exa_core;
mod web_search_provider_registry_core;
