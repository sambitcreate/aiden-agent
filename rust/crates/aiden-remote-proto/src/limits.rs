//! Protocol constants and limits (`AIDEN_REMOTE_*` in `aiden-remote-protocol.ts`).

/// `AIDEN_REMOTE_PROTOCOL_VERSION`.
pub const PROTOCOL_VERSION: u8 = 1;
/// `AIDEN_REMOTE_CONTRACT_REVISION`.
pub const CONTRACT_REVISION: u32 = 73;
/// `AIDEN_REMOTE_BASE_PATH`.
pub const BASE_PATH: &str = "/api/aiden/v1";
/// `AIDEN_REMOTE_MAX_SSE_FRAME_BYTES`.
pub const MAX_SSE_FRAME_BYTES: usize = 1_048_576;
/// `AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES`.
pub const MAX_JSON_RESPONSE_BYTES: usize = 1_048_576;
/// `AIDEN_REMOTE_MAX_CHAT_MESSAGES`.
pub const MAX_CHAT_MESSAGES: usize = 10_000;
/// `AIDEN_REMOTE_CHAT_SUMMARY_DEFAULT_LIMIT`.
pub const CHAT_SUMMARY_DEFAULT_LIMIT: u32 = 100;
/// `AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT`.
pub const CHAT_SUMMARY_MAX_LIMIT: u32 = 200;
/// `AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH`.
pub const CHAT_SUMMARY_MAX_CURSOR_LENGTH: usize = 512;
/// `AIDEN_REMOTE_ATTENTION_SUMMARY_MAX`.
pub const ATTENTION_SUMMARY_MAX: usize = 200;
/// `AIDEN_REMOTE_MAX_SERVER_FEATURES`.
pub const MAX_SERVER_FEATURES: usize = 32;
/// `AIDEN_REMOTE_MAX_SERVER_FEATURE_LENGTH`.
pub const MAX_SERVER_FEATURE_LENGTH: usize = 64;
/// `AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH`.
pub const MAX_IDENTIFIER_LENGTH: usize = 128;
/// `AIDEN_REMOTE_MAX_ENDPOINT_PORT`.
pub const MAX_ENDPOINT_PORT: u32 = 65_535;
/// `AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES`.
pub const MAX_ENDPOINT_UTF8_BYTES: usize = 2_048;
/// `AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH`.
pub const MAX_JSON_NESTING_DEPTH: usize = 128;
/// `AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS`.
pub const MAX_JSON_OBJECT_KEYS: usize = 16_384;
/// `AIDEN_REMOTE_RUN_INPUT_MAX_TEXT` (Unicode scalars).
pub const RUN_INPUT_MAX_TEXT: usize = 200_000;
/// Event payloads carry at most this many keys.
pub const MAX_EVENT_PAYLOAD_KEYS: usize = 32;
/// `Number.MAX_SAFE_INTEGER`: every sequence and integer on the wire stays at or below it.
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
/// The user message text bound (Unicode scalars).
pub const MAX_MESSAGE_TEXT: usize = 200_000;
/// The visible reasoning bound (UTF-16 units and Unicode scalars).
pub const MAX_REASONING_TEXT: usize = 100_000;
/// The chat title bound (Unicode scalars).
pub const MAX_CHAT_TITLE: usize = 1_024;
