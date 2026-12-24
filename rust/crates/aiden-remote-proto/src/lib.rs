//! Remote API wire contract: DTOs (optional fields are omitted, never `null`), capability and
//! feature tokens, the error and SSE envelopes, the route table, the strict JSON reader and
//! `iso_millis`.
//!
//! Ports the v0.1 slice of `main/services/aiden-remote-protocol.ts` and `main/shared/strict-json.ts`
//! against `protocol/aiden-remote/v1` (contract revision 76):
//! - [`tokens`]: [`Capability`], [`FeatureToken`], [`ErrorCode`], [`EventType`] and the
//!   forbidden wire keys, generated from the TS module (`tokens.mjs`).
//! - [`routes`]: every OpenAPI operation with its router label, grants and feature, generated
//!   from `openapi.json` (`routes.mjs`), plus template matching.
//! - [`strict_json`]: `scanStrictJson` (duplicate keys, depth, key count, lone surrogates,
//!   non-finite numbers) and `parseAidenRemoteJson`.
//! - [`sse`]: stream events, `parseAidenSseFrames`, `reconcileAidenSseFrames` and the encoder.
//! - [`dto`]: health, server, pairing, device, chat summaries, chat, messages window, turn
//!   start, stream status/approval/input, approval respond, workspaces, models, usage, errors.
//! - [`contract`]: the v0.1 sections of `parseAidenRemoteContractFixture`.
//! - [`push`]: a phone's push registration and Live Activity token (revision 76).
//! - [`endpoint`]: the canonical `https://<authority>/api/aiden/v1` grammar.
//! - [`time`]: strict RFC 3339 and `iso_millis` (`Date.prototype.toISOString`).
//! - [`text`]: UTF-16 and Unicode-scalar length bounds.
//!
//! Tier 3 headless crate owned by `w1-remote-foundation` (master plan section 2.2).

#![forbid(unsafe_code)]

pub mod agent_roster;
pub mod agent_slider;
pub mod approval_card;
pub mod background_jobs;
pub mod bot;
pub mod contract;
pub mod contract_fixture;
pub mod dto;
pub mod endpoint;
mod error;
pub mod fixture;
pub mod fork;
pub mod host_feed_fixture;
pub mod limits;
pub mod live_voice;
pub mod mobile_simulators;
pub mod pairing_requests_fixture;
pub mod phone_direction;
pub mod private_fields;
pub mod progress;
pub mod push;
pub mod routes;
pub mod run_events;
pub mod seamless_sync;
pub mod sse;
pub mod strict_json;
pub mod text;
pub mod time;
pub mod tokens;
pub mod voice_input;

pub use error::ProtoError;
pub use limits::*;
pub use routes::{Method, ROUTE_TEMPLATES, ROUTES, RouteLabel, RouteMatch, RouteSpec, match_route};
pub use tokens::{Capability, ErrorCode, EventType, FORBIDDEN_WIRE_KEYS, FeatureToken};
