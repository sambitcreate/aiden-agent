//! Headless peer-host client, pairing, discovery, trust/route management,
//! feed caching, live run subscriptions, intent storage, and project cloning.
//!
//! 1:1 Rust port of Aiden's `main/services/peer-*.ts` and
//! `renderer/shared/peer-*.ts` modules.

#![forbid(unsafe_code)]
#![allow(
    clippy::result_large_err,
    reason = "PeerTransportError / PeerRegistryError / HostChatControlError are public TS-parity error payloads"
)]

pub(crate) fn system_now_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

pub mod bonjour_browse;
pub mod bootstrap;
pub mod bot_session_compat;
pub mod bot_sessions;
pub mod discovery;
pub mod event_loop_stall;
pub mod failure_diagnostics;
pub mod feed_cache;
pub mod get_etag_cache;
pub mod handlers;
pub mod hosts;
pub mod intent_store;
pub mod lan_addresses;
pub mod manager;
mod manager_support;
pub mod operation;
pub mod pairing;
pub mod pairing_client;
pub mod project_clone;
pub mod registry;
pub mod route_policy;
pub mod routes;
pub mod run_subscriptions;
pub mod sse;
pub mod storage;
pub mod stream_liveness;
pub mod transport;
pub mod transport_codec;
pub mod types;

pub use bonjour_browse::{
    PEER_BONJOUR_SERVICE_TYPE, create_loopback_test_browse, create_mdns_peer_bonjour_browse,
    loopback_test_service_type, peer_bonjour_service,
};
pub use bootstrap::{
    PeerBootstrapClient, PeerBootstrapFactory, PeerBootstrapMode, PeerBootstrapOptions, PeerBootstrapRequest,
    PeerBootstrapTransport, create_peer_bootstrap_transport,
};
pub use bot_session_compat::{
    PeerBotSessionFrame, parse_peer_bot_session_event, peer_bot_session_compat, peer_bot_session_page_compat,
    peer_bot_session_page_cursor,
};
pub use bot_sessions::{
    BotSessionRequestFn, PEER_BOT_SESSION_CHANNEL, PeerBotSessionConnection, PeerBotSessionStreamState,
    PeerBotSessionStreams, PeerBotSessionStreamsOptions, PeerBotSessionSubscription,
};
pub use discovery::{
    MAX_LAN_CANDIDATES, MAX_TAILSCALE_CANDIDATES, PEER_BROWSE_SETTLE_MS, PEER_PROBE_CONCURRENCY, PEER_PROBE_TIMEOUT_MS,
    PEER_TAILSCALE_STATUS_MAX_BYTES, PeerBonjourBrowse, PeerBonjourService, PeerDiscovery, PeerDiscoveryOptions,
    PeerPairingTarget, TailscaleRunError, TailscaleRunner, TailscaleStatusReadFailure,
    create_peer_discovery_tailscale_runner, lan_endpoints, normalize_dns_name, parse_tailscale_peer_names,
};
pub use failure_diagnostics::{
    PeerHostFailure, PeerHostFailureDiagnostic, PeerHostFailureFn, PeerHostFailurePhase, PeerHostRouteSummary,
};
pub use feed_cache::{
    PEER_FEED_MAX_BOTS, PEER_FEED_MAX_CHATS, PEER_FEED_MAX_RUNS, PEER_FEED_MAX_WORKSPACES, PeerHostFeedCache,
};
pub use get_etag_cache::{
    PEER_GET_CACHE_MAX_BYTES_PER_HOST, PEER_GET_CACHE_MAX_ENTRIES_PER_HOST, PeerGetEtagCache, PeerGetEtagCacheEntry,
    PeerGetEtagCacheOptions,
};
pub use handlers::{
    PeerCloneCaller, PeerDocumentOwner, PeerHostLiveHandlers, PeerIntentHandlers, PeerPairingDiscovery,
    PeerPairingHandlers, PeerPairingRegistry, PeerProjectCloneHandlers, PeerProjectCloneSource, ReconnectRepairedFn,
    peer_setup_address, workspace_clone_id,
};
pub use intent_store::{
    BoundIntent, CHAT_INTENT_RETRY_WINDOW_MS, PeerIdentityLookup, PeerIntentStorage, PeerIntentStore,
    chat_intent_retry_allowed, parse_saved_chat_intent, saved_operation,
};
pub use lan_addresses::{
    LookupAddress, LookupError, LookupFn, LookupOptions, MAX_PEER_LAN_ADDRESSES, PeerLanAddresses, is_ipv4,
    is_local_mdns_hostname, system_lookup,
};
pub use manager::{
    PEER_BACKOFF_JITTER, PEER_BACKOFF_STEPS_MS, PEER_FEED_BACKOFF_STEPS_MS, PEER_FEED_RETRY_LIMIT,
    PEER_HOST_FEED_CHANNEL, PEER_HOST_STATE_CHANNEL, PEER_RECYCLE_RECONNECT_JITTER_MS, PEER_RUN_FRAME_CHANNEL,
    PEER_STABLE_MS, PEER_WAKE_COALESCE_MS, PeerBroadcastFn, PeerHostManager, PeerHostManagerOptions,
    PeerManagerRegistry, peer_backoff_delay, peer_feed_backoff_delay, peer_jitter_delay, peer_network_fingerprint,
    peer_recycle_reconnect_delay,
};
pub use manager_support::default_random as peer_default_random;
pub use operation::{
    PEER_BINARY_OPERATIONS, PEER_BOT_SESSION_MUTATIONS, PEER_CHAT_MUTATIONS, PEER_RUN_OPERATIONS,
    encode_attachment_name, host_query_value, peer_operation_request, peer_operation_result, peer_raw_upload_request,
    validate_peer_response,
};
pub use pairing::{
    PEER_MAX_CAPABILITIES, PeerPairing, PeerPairingRequestGrant, assert_peer_pairing_expiry, decrypt_peer_pairing,
    open_peer_pairing_request_grant, parse_peer_pairing, peer_display_name, peer_record, peer_strings, peer_text,
};
pub use pairing_client::{
    PeerPairingOutcomeError, PeerPairingRequestInput, SleepFn, peer_pairing_failure, request_peer_pairing,
};
pub use project_clone::{
    PeerProjectFileIdentity, PeerProjectGit, PeerProjectRootIdentity, PeerProjectSourceService, ProjectWorkspaceRecord,
    SystemPeerProjectGit, WorkspaceLookup, assert_peer_project_root, capture_peer_project_root,
    create_peer_project_file, primary_remote_url, read_peer_project_file, repository_name_from_url,
};
pub use registry::{
    NEGOTIATED_GRANTS, PEER_MAX_SERVER_FEATURES, PEER_STREAMS_PER_HOST, PEER_STREAMS_TOTAL, PEER_UNARY_PER_HOST,
    PEER_UNARY_TOTAL, PeerClient, PeerClientFactory, PeerHostRegistry, PeerHostRegistryOptions, PeerHostStorage,
    PeerPairingOptions, PeerPlatform, PeerRegistryError, PeerRegistryRequestOptions, PeerRegistryResponse,
    PeerRelayTarget, PeerRequestPartition, PeerSetupCodeInput, StoredPeerHost, is_retryable_peer_lan_trust,
    parse_stored_peer_hosts, validate_stored_peer_hosts,
};
pub use route_policy::{
    PEER_ROUTE_CHECK_FLOOR_MS, PEER_ROUTE_CHECK_INITIAL_MS, PEER_ROUTE_CHECK_MAX_MS, PEER_ROUTE_SWITCH_COOLDOWN_MS,
    PeerRoutePolicy,
};
pub use routes::{
    NetworkInterfaceAddress, PeerRoute, PeerRouteKind, PeerRouteOrigin, parse_peer_routes,
    peer_lan_interface_addresses, peer_route, peer_route_id, private_peer_address,
};
pub use run_subscriptions::{
    AcquiredRunStream, PEER_LIVE_RUNS_PER_HOST, PEER_LIVE_STREAMS_TOTAL, PEER_RUN_BUFFER_BYTES, PEER_RUN_BUFFER_EVENTS,
    PEER_RUN_EVICT_MS, PeerRunLimitError, PeerRunStream, PeerRunSubscriptions, PeerRunTimers, RunTranscriptCheckpoint,
    TokioRunTimers, peer_run_key, peer_run_target,
};
pub use sse::{PeerSseFrame, parse_peer_sse_frame, parse_peer_stream_envelope};
pub use storage::{EncryptedPeerHostStorage, PeerCredentialCipher, PeerEncryptedDocument, PeerEncryptedDocumentStore};
pub use stream_liveness::{
    PEER_STREAM_LIVENESS_LAN_GRACE_MS, PEER_STREAM_LIVENESS_TAILSCALE_GRACE_MS, PeerStreamLiveness,
    PeerStreamLivenessEntry, peer_stream_liveness_grace_ms,
};
pub use transport::{
    DEADLINE_MS, MAX_ERROR_BYTES, MAX_FRAME_BYTES, MAX_JSON_BYTES, MAX_PEER_BINARY_BYTES, MAX_PEER_TIMEOUT_MS,
    MAX_PEER_UPLOAD_BYTES, PEER_STREAM_SESSION_MS, PeerBinary, PeerEventFrames, PeerIdentityErrorSource, PeerRawBody,
    PeerRemoteError, PeerRequest, PeerStreamEnd, PeerStreamEndReason, PeerTransport, PeerTransportError,
    PeerTransportErrorCode, PeerTrust, is_peer_identity_tls_code, parse_peer_error_envelope, peer_connection_failure,
    peer_request_url, peer_spki_fingerprint, peer_status_error, validate_aiden_remote_endpoint, validate_peer_trust,
};
pub use transport_codec::{PeerJsonResponse, parse_response_etag};
pub use types::{
    HostResource, LOCAL_HOST_ID, MAX_PEER_HOSTS, PEER_PROJECT_CLONE_FEATURE, PEER_PROJECT_CLONE_TIMEOUT_MS,
    PEER_PROJECT_FILE_MAX_BYTES, PEER_PROJECT_FILES_MAX_BYTES, PEER_PROJECT_FILES_MAX_COUNT, PeerBlockedReason,
    PeerConnectionFailure, PeerConnectionState, PeerDiscoveredDevice, PeerDiscoveryState,
    PeerDiscoveryTailscaleWarning, PeerFeedState, PeerHostFeedChange, PeerHostFeedMessage, PeerHostFeedSnapshot,
    PeerHostRouteView, PeerHostStatus, PeerHostView, PeerOperationError, PeerOperationErrorDetails,
    PeerOperationOutcome, PeerPairingFailure, PeerPairingProgress, PeerPairingResult, PeerProjectCloneRequest,
    PeerProjectFile, PeerProjectFileInfo, PeerProjectSource, PeerRunEvent, PeerRunFrameMessage, PeerRunState,
    PeerRunStreamState, PeerRunSubscription, PeerRunTarget, PeerSupervisorState, host_identifier, host_resource_key,
    is_peer_project_environment_file, mint_peer_idempotency_key, parse_peer_project_clone, peer_pairing_attempt_id,
};
