//! Host-owned App Proposal cards (main #1129, Remote revision 75).
//!
//! An agent tool proposes a change to Aiden itself; the host stores it without secrets, pins it by
//! the SHA-256 of its canonical JSON, and applies it only when the person approves that exact
//! digest. Secrets typed on a card go straight to the commit handler and are scrubbed from every
//! message that comes back.
//!
//! - [`kinds`] — the 20 kinds, statuses, card fields and message references;
//! - [`canonical`] — canonical JSON and the digest;
//! - [`credentials`] — addresses with credentials in them, and secret scrubbing;
//! - [`service`] / [`store`] — cards, one-shot commits and `app-proposals.json`;
//! - [`ownership`] — which chat may show and answer a card;
//! - [`web_search_policy`] — which search changes a phone may never approve;
//! - [`safe_path`] — symlink-safe writes under `.aiden/`.

#![forbid(unsafe_code)]

pub mod canonical;
pub mod credentials;
pub mod kinds;
pub mod ownership;
pub mod safe_path;
pub mod service;
pub mod store;
pub mod web_search_policy;

pub use canonical::{canonical_json, compute_proposal_digest, provider_edit_digest};
pub use credentials::{
    Secrets, UrlInspection, inspect_url_for_credentials, is_wire_safe_secret_key, looks_like_secret_value,
    parse_secrets, scrub_secret_values,
};
pub use kinds::{
    DetailRow, MAX_PROPOSALS_PER_MESSAGE, ProposalKind, ProposalRef, ProposalStatus, ProposalView, ScopeOption,
    SecretField, parse_proposal_refs, wire,
};
pub use ownership::{belongs_to_bot, message_references_proposal, owned_proposal, persisted_workspace_id};
pub use safe_path::resolve_safe_aiden_file_path;
pub use service::{
    AppProposalService, CommitContext, CommitHandler, CommitResult, CreateProposal, CreatedProposal, Decision,
    IsCurrent, NoProposalEvents, OWNER_GONE, ProposalChanged, ProposalError, ProposalErrorKind, ProposalEvents,
    RespondOptions, ScopeInput, StoredAppProposal, StoredScopeOption, is_remotely_eligible,
};
pub use store::{APP_PROPOSALS_FILE, FileProposalStore, ProposalStore};
pub use web_search_policy::{active_web_search_route_uses_custom_endpoint, web_search_proposal_uses_custom_endpoint};
