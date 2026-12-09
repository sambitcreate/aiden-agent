//! Rebuilding an exception from scratch before it leaves the process
//! (`main/services/analytics/analytics-sanitize.ts`).
//!
//! The message survives only if it is a recognised engine message (anything else could be chat
//! text, which no redactor can spot), each stack frame's file is rewritten to an app-relative
//! virtual path (or `<external>`), and nothing else from the original error is kept.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};

use aiden_json::{JsString, Object, Value};
use fancy_regex::Regex;
use icu_normalizer::ComposingNormalizerBorrowed;
use sha2::{Digest, Sha256};

use crate::diagnostic_contract::sanitize_diagnostic_text;

/// `MAX_EXCEPTION_MESSAGE_LENGTH`.
pub const MAX_EXCEPTION_MESSAGE_LENGTH: usize = 300;
/// `MAX_EXCEPTION_FRAMES`.
pub const MAX_EXCEPTION_FRAMES: usize = 30;
/// `MAX_CAUSE_DEPTH`.
pub const MAX_CAUSE_DEPTH: usize = 3;
/// What replaces every message that is not on the known-engine list.
pub const WITHHELD_MESSAGE: &str = "[message withheld]";

const MAX_RAW_MESSAGE_LENGTH: usize = 2_048;
const MAX_RAW_STACK_LENGTH: usize = 16_384;
const MAX_STACK_LINE_LENGTH: usize = 1_024;
/// No real bundle has a line or column this large; a longer number is text.
const MAX_FRAME_POSITION: i64 = 99_999_999;

const EXTERNAL_FILE: &str = "<external>";
const ANONYMOUS_FILE: &str = "<anonymous>";

/// A name can be set from anything, and text shaped like a class can still say something private,
/// so only these fixed names leave the device: the language's own, Node's and the web platform's.
const KNOWN_ERROR_NAMES: &[&str] = &[
    "AbortError",
    "AggregateError",
    "AssertionError",
    "ConstraintError",
    "DOMException",
    "DataCloneError",
    "DataError",
    "EncodingError",
    "Error",
    "EvalError",
    "HierarchyRequestError",
    "IndexSizeError",
    "InvalidAccessError",
    "InvalidCharacterError",
    "InvalidModificationError",
    "InvalidNodeTypeError",
    "InvalidStateError",
    "NamespaceError",
    "NetworkError",
    "NoModificationAllowedError",
    "NonError",
    "NotAllowedError",
    "NotFoundError",
    "NotReadableError",
    "NotSupportedError",
    "OperationError",
    "PostHogFetchError",
    "QuotaExceededError",
    "RangeError",
    "ReadOnlyError",
    "ReferenceError",
    "SecurityError",
    "SuppressedError",
    "SyntaxError",
    "SystemError",
    "TimeoutError",
    "TransactionInactiveError",
    "TypeError",
    "URIError",
    "URLMismatchError",
    "UnknownError",
    "VersionError",
    "WrongDocumentError",
    "ZodError",
];

/// Node's builtin module names (`builtinModules`, with the `node:` prefix stripped).
const NODE_MODULES: &[&str] = &[
    "_http_agent",
    "_http_client",
    "_http_common",
    "_http_incoming",
    "_http_outgoing",
    "_http_server",
    "_stream_duplex",
    "_stream_passthrough",
    "_stream_readable",
    "_stream_transform",
    "_stream_wrap",
    "_stream_writable",
    "_tls_common",
    "_tls_wrap",
    "assert",
    "assert/strict",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "dns/promises",
    "domain",
    "events",
    "fs",
    "fs/promises",
    "http",
    "http2",
    "https",
    "inspector",
    "inspector/promises",
    "internal",
    "module",
    "net",
    "os",
    "path",
    "path/posix",
    "path/win32",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "readline/promises",
    "repl",
    "sqlite",
    "stream",
    "stream/consumers",
    "stream/promises",
    "stream/web",
    "string_decoder",
    "sys",
    "test",
    "test/reporters",
    "timers",
    "timers/promises",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "util/types",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
];

/// Node's system errors, by libuv's own text.
const FILE_SYSTEM_ERRORS: &[(&str, &str)] = &[
    ("EACCES", "permission denied"),
    ("EADDRINUSE", "address already in use"),
    ("EAGAIN", "resource temporarily unavailable"),
    ("EBADF", "bad file descriptor"),
    ("EBUSY", "resource busy or locked"),
    ("ECANCELED", "operation canceled"),
    ("ECONNREFUSED", "connection refused"),
    ("ECONNRESET", "connection reset by peer"),
    ("EEXIST", "file already exists"),
    ("EINVAL", "invalid argument"),
    ("EIO", "i/o error"),
    ("EISDIR", "illegal operation on a directory"),
    ("ELOOP", "too many symbolic links encountered"),
    ("EMFILE", "too many open files"),
    ("ENFILE", "file table overflow"),
    ("ENOENT", "no such file or directory"),
    ("ENOMEM", "not enough memory"),
    ("ENOSPC", "no space left on device"),
    ("ENOTCONN", "socket is not connected"),
    ("ENOTDIR", "not a directory"),
    ("ENOTEMPTY", "directory not empty"),
    ("EPERM", "operation not permitted"),
    ("EPIPE", "broken pipe"),
    ("EROFS", "read-only file system"),
    ("ETIMEDOUT", "connection timed out"),
    ("EXDEV", "cross-device link not permitted"),
];

const SYSTEM_CALL: &str = "access|chmod|chown|close|copyfile|cp|fstat|fsync|ftruncate|futime|lchown|link|lstat|mkdir|mkdtemp|open|opendir|read|readdir|readlink|realpath|rename|rm|rmdir|scandir|stat|symlink|unlink|utime|write";
const NETWORK_ERROR: &str =
    "EACCES|EADDRINUSE|EAI_AGAIN|ECONNREFUSED|ECONNRESET|EHOSTUNREACH|ENETUNREACH|ENOTFOUND|EPIPE|ETIMEDOUT";

/// The fixed strings this module writes itself must survive being read back.
const OWN_MESSAGES: &[&str] = &[
    "",
    WITHHELD_MESSAGE,
    "[non-string object]",
    "[non-string number]",
    "[non-string boolean]",
    "[non-string bigint]",
    "[non-string symbol]",
    "[non-string function]",
];

/// A sanitized stack frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedFrame {
    /// `app:///<relative path>`, `node:<module>`, `<external>` or `<anonymous>`.
    pub filename: String,
    /// One code identifier, or `?`.
    pub function: String,
    /// The 1-based line, when the frame is in the bundle or Node's own code.
    pub lineno: Option<i64>,
    /// The 1-based column, next to `lineno`.
    pub colno: Option<i64>,
    /// Whether the frame runs code from the app bundle.
    pub in_app: bool,
}

impl SanitizedFrame {
    /// The frame as the pending-crash file and `$exception_list` hold it.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("filename", self.filename.as_str().into());
        o.insert("function", self.function.as_str().into());
        if let Some(lineno) = self.lineno {
            o.insert("lineno", Value::Number(lineno as f64));
        }
        if let Some(colno) = self.colno {
            o.insert("colno", Value::Number(colno as f64));
        }
        o.insert("inApp", self.in_app.into());
        Value::Object(o)
    }
}

/// A sanitized error: the threw error or one of its causes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedError {
    /// A known error type, or `NonError`.
    pub type_name: String,
    /// A kept engine message, a fixed placeholder, or empty.
    pub value: String,
    /// The sanitized frames, innermost first as V8 wrote them.
    pub frames: Vec<SanitizedFrame>,
}

impl SanitizedError {
    /// The error as the pending-crash file and `$exception_list` hold it.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("type", self.type_name.as_str().into());
        o.insert("value", self.value.as_str().into());
        o.insert("frames", Value::Array(self.frames.iter().map(SanitizedFrame::to_value).collect()));
        Value::Object(o)
    }
}

/// The thrown error first, then its `cause` chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedException {
    /// The thrown error first, then its `cause` chain.
    pub errors: Vec<SanitizedError>,
    /// The SHA-256 prefix that groups repeats of one failure.
    pub fingerprint: String,
}

impl SanitizedException {
    /// The exception as `$exception_list` and the pending-crash file hold it.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("errors", Value::Array(self.errors.iter().map(SanitizedError::to_value).collect()));
        o.insert("fingerprint", self.fingerprint.as_str().into());
        Value::Object(o)
    }
}

/// An error as the app can hand it to the sanitizer.
///
/// Rust has no thrown values, so a catch site describes one: the real app passes a panic message
/// and a captured backtrace; the renderer and IPC paths pass the fields a serialized error carries.
#[derive(Debug, Clone)]
pub enum ErrorInput {
    /// An error-shaped value: `name`, `message`, `stack` and an optional `cause`.
    Error {
        /// The error's name, when set.
        name: Option<String>,
        /// The error's message.
        message: String,
        /// The V8 stack.
        stack: Option<String>,
        /// The error's `cause`, for chained failures.
        cause: Option<Arc<ErrorInput>>,
    },
    /// A thrown string, redacted like a message.
    Text(String),
    /// A non-string thrown value: only its type label is kept.
    NonString(&'static str),
    /// An error behind shared ownership, so a `cause` cycle can be built and must terminate.
    Shared(Arc<Mutex<ErrorInput>>),
}

/// A `cause` link while the sanitizer walks a chain.
#[derive(Clone)]
enum CauseRef {
    Owned(Arc<ErrorInput>),
    Shared(Arc<Mutex<ErrorInput>>),
}

impl CauseRef {
    fn key(&self) -> usize {
        match self {
            Self::Owned(value) => Arc::as_ptr(value) as usize,
            Self::Shared(value) => Arc::as_ptr(value) as usize,
        }
    }

    fn with<R>(&self, work: impl FnOnce(&ErrorInput) -> R) -> R {
        match self {
            Self::Owned(value) => work(value),
            Self::Shared(value) => match value.lock() {
                Ok(guard) => work(&guard),
                Err(poisoned) => work(&poisoned.into_inner()),
            },
        }
    }

    fn next(&self) -> Option<CauseRef> {
        self.with(ErrorInput::cause_ref)
    }
}

impl ErrorInput {
    fn cause_ref(&self) -> Option<CauseRef> {
        match self {
            Self::Error { cause: Some(cause), .. } => Some(match cause.as_ref() {
                // A shared cause is keyed by its slot, so a cycle through it is seen.
                Self::Shared(shared) => CauseRef::Shared(Arc::clone(shared)),
                _ => CauseRef::Owned(Arc::clone(cause)),
            }),
            Self::Shared(shared) => match shared.lock() {
                Ok(guard) => guard.cause_ref(),
                Err(poisoned) => poisoned.into_inner().cause_ref(),
            },
            _ => None,
        }
    }

    fn identity(&self) -> usize {
        match self {
            Self::Shared(shared) => Arc::as_ptr(shared) as usize,
            other => other as *const ErrorInput as usize,
        }
    }
}

impl ErrorInput {
    /// An error with a message and no stack (a panic message).
    pub fn message(message: impl Into<String>) -> Self {
        Self::Error { name: None, message: message.into(), stack: None, cause: None }
    }

    /// An error with a name, message, stack and no cause.
    pub fn error(name: &str, message: impl Into<String>, stack: impl Into<String>) -> Self {
        Self::Error { name: Some(name.to_owned()), message: message.into(), stack: Some(stack.into()), cause: None }
    }

    /// The same error with `cause` chained behind it.
    pub fn caused_by(self, cause: ErrorInput) -> Self {
        match self {
            Self::Error { name, message, stack, .. } => {
                Self::Error { name, message, stack, cause: Some(Arc::new(cause)) }
            }
            other => other,
        }
    }
}

/// `SanitizeOptions`.
pub struct SanitizeOptions<'a> {
    /// Absolute paths or URL prefixes of the app bundle.
    pub app_roots: &'a [String],
}

static EMAIL_ADDRESS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}._%+-]+@[\p{L}\p{N}-]+(?:\.[\p{L}\p{N}-]+)*\.[\p{L}]{2,}").ok());
static V8_FRAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*at (?:(.+?) \()?(.+?):([0-9]+):([0-9]+)\)?\s*$").ok());
static V8_LOCATIONLESS_FRAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*at (?:(.+?) \()?(native|<anonymous>)\)?\s*$").ok());
static SAFE_RELATIVE_PATH: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_@+][A-Za-z0-9._@+-]*(?:/[A-Za-z0-9_@+][A-Za-z0-9._@+-]*)*$").ok());
static CODE_FILE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\.(?:[cm]?js|[cm]?ts|[jt]sx|html)$").ok());
static SAFE_FUNCTION_NAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(?=.{1,100}$)[A-Za-z0-9_$.<>]+$").ok());
static FUNCTION_ALIAS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r" \[as [^\]]*\]$").ok());
static SAFE_FILENAME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(?:app:///[A-Za-z0-9_@+][A-Za-z0-9._@+/-]*|node:[a-z_0-9]{1,30}|<external>|<anonymous>)$").ok()
});

/// The system-error alternatives, built in declaration order like the TS module.
static SYSTEM_ERROR: LazyLock<String> = LazyLock::new(|| {
    FILE_SYSTEM_ERRORS.iter().map(|(code, text)| format!("{code}: {text}")).collect::<Vec<_>>().join("|")
});

static KNOWN_ENGINE_MESSAGES: LazyLock<Vec<(Option<Regex>, Option<&'static str>)>> = LazyLock::new(|| {
    const IDENTIFIER: &str = "[A-Za-z_$][A-Za-z0-9_$]{0,63}";
    const VARIABLE: &str = r"(?:\[name\]|[A-Za-z_$][A-Za-z0-9_$]{0,63})";
    let access =
        format!(r"(?:\[name\]|(?:\(intermediate value\)|{IDENTIFIER})(?:\.{IDENTIFIER}|\(\.\.\.\)|\[\.\.\.\])*)");
    let patterns: Vec<(String, Option<&'static str>)> = vec![
        (r"^Cannot (?:read|set) propert(?:y|ies) of (?:undefined|null)$".to_owned(), None),
        (
            format!(
                r"^Cannot (read|set) propert(?:y|ies) of (undefined|null) \((reading|setting) '{VARIABLE}'\)$"
            ),
            Some("Cannot $1 properties of $2 ($3 '[name]')"),
        ),
        (
            format!(
                r"^Cannot destructure property '{VARIABLE}' of '{access}' as it is (undefined|null)\.$"
            ),
            Some("Cannot destructure property '[name]' of '[name]' as it is $1."),
        ),
        (
            format!(
                r"^{access} is not (a function|a constructor|iterable|async iterable|defined)$"
            ),
            Some("[name] is not $1"),
        ),
        (
            r"^(?:undefined|object null) is not iterable \(cannot read property Symbol\(Symbol\.(?:async)?[iI]terator\)\)$"
                .to_owned(),
            None,
        ),
        (
            format!(r"^Cannot access '{VARIABLE}' before initialization$"),
            Some("Cannot access '[name]' before initialization"),
        ),
        (
            format!(r"^Class constructor {VARIABLE} cannot be invoked without 'new'$"),
            Some("Class constructor [name] cannot be invoked without 'new'"),
        ),
        (r"^Assignment to constant variable\.$".to_owned(), None),
        (r"^Maximum call stack size exceeded$".to_owned(), None),
        (r"^Invalid (?:array|string) length$".to_owned(), None),
        (r"^Invalid time value$".to_owned(), None),
        (r"^Array buffer allocation failed$".to_owned(), None),
        (r"^Unexpected end of JSON input$".to_owned(), None),
        (r"^(?:Failed to fetch|Load failed|fetch failed|terminated|socket hang up|other side closed)$".to_owned(), None),
        (r"^(?:The|This) operation was aborted\.?$".to_owned(), None),
        (r"^signal is aborted without reason$".to_owned(), None),
        (r"^Object has been destroyed$".to_owned(), None),
        (r"^Render frame was disposed before WebFrameMain could be accessed$".to_owned(), None),
        (
            r"^ResizeObserver loop (?:limit exceeded|completed with undelivered notifications\.)$".to_owned(),
            None,
        ),
        (r"^Script error\.$".to_owned(), None),
        (
            r"^Minified React error #[0-9]{1,4}; visit \[REDACTED URL\] for the full message or use the non-minified dev environment for full errors and additional helpful warnings\.$"
                .to_owned(),
            None,
        ),
        (
            format!(
                r"^(?:{})(?:, (?:{})(?: '\[REDACTED PATH\]')?(?: -> '\[REDACTED PATH\]')?)?$",
                SYSTEM_ERROR.as_str(),
                SYSTEM_CALL
            ),
            None,
        ),
        (format!(r"^(?:connect|read|write|getaddrinfo|listen) (?:{NETWORK_ERROR})$"), None),
    ];
    patterns.into_iter().map(|(pattern, fixed)| (Regex::new(&pattern).ok(), fixed)).collect()
});

fn normalize_nfkc(value: &str) -> String {
    ComposingNormalizerBorrowed::new_nfkc().normalize(value).into_owned()
}

/// `String.prototype.slice(0, max)` in UTF-16 units.
fn clip_utf16(value: &str, max: usize) -> String {
    let text = JsString::from(value);
    if text.utf16_len() > max {
        JsString::from_utf16(&text.to_utf16()[..max]).as_str().to_owned()
    } else {
        value.to_owned()
    }
}

fn utf16_len(value: &str) -> usize {
    value.chars().map(char::len_utf16).sum()
}

/// Whitespace JavaScript's `trim()` removes.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

fn error_name_is_known(name: &str) -> bool {
    KNOWN_ERROR_NAMES.contains(&name)
}

/// `safeErrorName`.
fn safe_error_name(name: Option<&str>) -> String {
    match name {
        Some(name) if error_name_is_known(name) => name.to_owned(),
        _ => "Error".to_owned(),
    }
}

/// `isSystemErrorCode`.
pub fn is_system_error_code(value: &str) -> bool {
    FILE_SYSTEM_ERRORS.iter().any(|(code, _)| *code == value) || NETWORK_ERROR.split('|').any(|code| code == value)
}

/// Expand `$1`..`$9` in a fixed replacement from the first match.
fn expand_fixed(fixed: &str, caps: &fancy_regex::Captures<'_, str>) -> String {
    let mut out = String::new();
    let mut chars = fixed.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$'
            && let Some(next) = chars.peek().and_then(|c| c.to_digit(10))
        {
            chars.next();
            if let Some(text) = caps.get(next as usize).map(|m| m.as_str()) {
                out.push_str(text);
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// `redactExceptionMessage`: the message survives only if the runtime wrote it.
pub fn redact_exception_message(value: &str) -> String {
    let bounded = clip_utf16(value, MAX_RAW_MESSAGE_LENGTH);
    let bounded = normalize_nfkc(&bounded);
    let bounded = EMAIL_ADDRESS
        .as_ref()
        .and_then(|pattern| pattern.try_replacen(&bounded, 0, "[REDACTED EMAIL]").ok())
        .map(|s| s.into_owned())
        .unwrap_or(bounded);
    let redacted = sanitize_diagnostic_text(&bounded, MAX_EXCEPTION_MESSAGE_LENGTH);
    if OWN_MESSAGES.contains(&redacted.as_str()) {
        return redacted;
    }
    for (pattern, fixed) in KNOWN_ENGINE_MESSAGES.iter() {
        let Some(pattern) = pattern else { continue };
        let Ok(Some(caps)) = pattern.captures(redacted.as_str()) else { continue };
        let Some(fixed) = fixed else { return redacted };
        let Some(m) = caps.get(0) else { continue };
        let replacement = expand_fixed(fixed, &caps);
        return format!("{}{}{}", &redacted[..m.start()], replacement, &redacted[m.end()..]);
    }
    WITHHELD_MESSAGE.to_owned()
}

/// `safeMessage` for a non-error value.
fn safe_message(input: &ErrorInput) -> String {
    match input {
        ErrorInput::Text(text) => redact_exception_message(text),
        ErrorInput::NonString(kind) => format!("[non-string {kind}]"),
        ErrorInput::Error { message, .. } => redact_exception_message(message),
        ErrorInput::Shared(shared) => match shared.lock() {
            Ok(guard) => safe_message(&guard),
            Err(poisoned) => safe_message(&poisoned.into_inner()),
        },
    }
}

fn normalize_root(root: &str) -> String {
    let without_scheme = match root.strip_prefix("file://") {
        Some(rest) => safe_decode(rest),
        None => root.to_owned(),
    };
    let slashed = without_scheme.replace('\\', "/");
    if slashed.ends_with('/') { slashed } else { format!("{slashed}/") }
}

fn safe_decode(value: &str) -> String {
    percent_decode(value)
}

/// `decodeURI`: an invalid escape sequence leaves the input unchanged.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = &bytes[index + 1..index + 3];
            if let Ok(text) = std::str::from_utf8(hex)
                && let Ok(byte) = u8::from_str_radix(text, 16)
            {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| value.to_owned())
}

/// `nodeFrameFile`.
fn node_frame_file(module: &str) -> String {
    let name = module.split('/').next().unwrap_or(module);
    if NODE_MODULES.contains(&name) { format!("node:{name}") } else { EXTERNAL_FILE.to_owned() }
}

/// What a rewritten frame path keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewrittenPath {
    /// The sanitized filename.
    pub filename: String,
    /// Whether the frame runs from the app bundle.
    pub in_app: bool,
}

/// `rewriteFramePath`.
pub fn rewrite_frame_path(location: &str, app_roots: &[String]) -> RewrittenPath {
    if location == "native" || location == ANONYMOUS_FILE {
        return RewrittenPath { filename: ANONYMOUS_FILE.to_owned(), in_app: false };
    }
    if let Some(module) = location.strip_prefix("node:") {
        return RewrittenPath { filename: node_frame_file(module), in_app: false };
    }
    if location.starts_with("internal/") {
        return RewrittenPath { filename: node_frame_file(location), in_app: false };
    }
    let decoded = match location.strip_prefix("file://") {
        Some(rest) => safe_decode(rest),
        None => location.to_owned(),
    };
    let path = decoded.replace('\\', "/");
    let mut relative: Option<String> = None;
    for root in app_roots {
        let normalized = normalize_root(root);
        if normalized.len() > 1 && path.starts_with(&normalized) {
            relative = Some(path[normalized.len()..].to_owned());
            break;
        }
    }
    let relative = relative.map(|r| r.split(['?', '#']).next().unwrap_or("").to_owned());
    let Some(relative) = relative else {
        return RewrittenPath { filename: EXTERNAL_FILE.to_owned(), in_app: false };
    };
    let safe = !relative.is_empty()
        && !relative.contains("..")
        && SAFE_RELATIVE_PATH.as_ref().and_then(|r| r.is_match(&relative).ok()).unwrap_or(false)
        && CODE_FILE.as_ref().and_then(|r| r.is_match(&relative).ok()).unwrap_or(false);
    if !safe {
        return RewrittenPath { filename: EXTERNAL_FILE.to_owned(), in_app: false };
    }
    RewrittenPath {
        filename: format!("app:///{relative}"),
        in_app: !relative.split('/').any(|part| part == "node_modules"),
    }
}

fn is_safe_function_name(value: &str) -> bool {
    SAFE_FUNCTION_NAME.as_ref().and_then(|r| r.is_match(value).ok()).unwrap_or(false)
        && sanitize_diagnostic_text(value, value.len().max(1)) == value
}

fn safe_function_name(value: Option<&str>) -> String {
    let Some(value) = value.filter(|v| !v.is_empty()) else { return "?".to_owned() };
    let trimmed = value.strip_prefix("async ").unwrap_or(value);
    let trimmed = trimmed.strip_prefix("new ").unwrap_or(trimmed);
    let trimmed = FUNCTION_ALIAS
        .as_ref()
        .and_then(|r| r.try_replacen(trimmed, 1, "").ok())
        .map(|s| s.into_owned())
        .unwrap_or_else(|| trimmed.to_owned());
    let trimmed = js_trim(&trimmed);
    if is_safe_function_name(trimmed) { trimmed.to_owned() } else { "?".to_owned() }
}

/// `stackWithoutMessage`: frames are read only from what follows a matching stack header.
fn stack_without_message(stack: &str, message: Option<&str>) -> String {
    let Some(message) = message.filter(|m| !m.is_empty()) else { return stack.to_owned() };
    let Some(header) = stack.find(message) else { return stack.to_owned() };
    if stack[..header].contains('\n') {
        return stack.to_owned();
    }
    stack[header + message.len()..].to_owned()
}

fn valid_position(value: i64) -> bool {
    (0..=MAX_FRAME_POSITION).contains(&value)
}

fn parse_number(text: &str) -> Option<i64> {
    text.parse::<i64>().ok().filter(|n| valid_position(*n))
}

fn locationless_frame() -> SanitizedFrame {
    SanitizedFrame {
        filename: ANONYMOUS_FILE.to_owned(),
        function: "?".to_owned(),
        lineno: None,
        colno: None,
        in_app: false,
    }
}

fn external_frame() -> SanitizedFrame {
    SanitizedFrame {
        filename: EXTERNAL_FILE.to_owned(),
        function: "?".to_owned(),
        lineno: None,
        colno: None,
        in_app: false,
    }
}

/// `parseStackFrames`.
pub fn parse_stack_frames(stack: Option<&str>, app_roots: &[String], message: Option<&str>) -> Vec<SanitizedFrame> {
    let Some(stack) = stack else { return Vec::new() };
    let frames_text = clip_utf16(&stack_without_message(stack, message), MAX_RAW_STACK_LENGTH);
    let mut frames = Vec::new();
    for line in frames_text.split('\n') {
        if frames.len() >= MAX_EXCEPTION_FRAMES {
            break;
        }
        if utf16_len(line) > MAX_STACK_LINE_LENGTH {
            continue;
        }
        let Some(Some(caps)) = V8_FRAME.as_ref().map(|r| r.captures(line).ok().flatten()) else {
            if let Some(Some(_)) = V8_LOCATIONLESS_FRAME.as_ref().map(|r| r.captures(line).ok().flatten()) {
                frames.push(locationless_frame());
            }
            continue;
        };
        let inner = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        // eval frames carry a nested location; only the outer function is useful.
        if inner.contains('(') {
            frames.push(external_frame());
            continue;
        }
        let rewritten = rewrite_frame_path(inner, app_roots);
        let lineno = caps.get(3).and_then(|m| parse_number(m.as_str()));
        let colno = caps.get(4).and_then(|m| parse_number(m.as_str()));
        let (Some(lineno), Some(colno)) = (lineno, colno) else {
            frames.push(external_frame());
            continue;
        };
        if rewritten.filename == EXTERNAL_FILE {
            frames.push(external_frame());
            continue;
        }
        let function = if rewritten.filename.starts_with("app:///") {
            safe_function_name(caps.get(1).map(|m| m.as_str()))
        } else {
            "?".to_owned()
        };
        frames.push(SanitizedFrame {
            filename: rewritten.filename,
            function,
            lineno: Some(lineno),
            colno: Some(colno),
            in_app: rewritten.in_app,
        });
    }
    frames
}

fn sanitize_one(input: &ErrorInput, app_roots: &[String]) -> SanitizedError {
    match input {
        ErrorInput::Error { name, message, stack, .. } => SanitizedError {
            type_name: safe_error_name(name.as_deref()),
            value: redact_exception_message(message),
            frames: parse_stack_frames(stack.as_deref(), app_roots, Some(message)),
        },
        ErrorInput::Text(text) => {
            SanitizedError { type_name: "Error".to_owned(), value: redact_exception_message(text), frames: Vec::new() }
        }
        ErrorInput::NonString(kind) => SanitizedError {
            type_name: "NonError".to_owned(),
            value: safe_message(&ErrorInput::NonString(kind)),
            frames: Vec::new(),
        },
        ErrorInput::Shared(shared) => match shared.lock() {
            Ok(guard) => sanitize_one(&guard, app_roots),
            Err(poisoned) => sanitize_one(&poisoned.into_inner(), app_roots),
        },
    }
}

/// `exceptionFingerprint`: the type and the top three frames group repeats of one failure.
pub fn exception_fingerprint(primary: &SanitizedError) -> String {
    let mut text = primary.type_name.clone();
    for frame in primary.frames.iter().take(3) {
        text.push('\n');
        text.push_str(&frame.filename);
        text.push(':');
        text.push_str(&frame.function);
    }
    let digest = Sha256::digest(text.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    hex[..32].to_owned()
}

/// `sanitizeException`: the thrown error and its cause chain, bounded and fingerprinted.
pub fn sanitize_exception(input: &ErrorInput, app_roots: &[String]) -> SanitizedException {
    let mut errors = vec![sanitize_one(input, app_roots)];
    let mut seen: HashSet<usize> = HashSet::new();
    seen.insert(input.identity());
    let mut current = input.cause_ref();
    while let Some(cause) = current {
        if errors.len() > MAX_CAUSE_DEPTH || !seen.insert(cause.key()) {
            break;
        }
        errors.push(cause.with(|value| sanitize_one(value, app_roots)));
        current = cause.next();
    }
    let fingerprint = exception_fingerprint(&errors[0]);
    SanitizedException { errors, fingerprint }
}

fn record(value: Option<&Value>) -> Option<&Object> {
    value.and_then(Value::as_object)
}

/// `parseSanitizedFrame`: accepts only what the sanitizer could have produced.
pub fn parse_sanitized_frame(raw: Option<&Value>) -> Option<SanitizedFrame> {
    let frame = record(raw)?;
    let filename = frame.get("filename")?.as_str()?;
    if SAFE_FILENAME.as_ref().and_then(|r| r.is_match(filename).ok()) != Some(true) || filename.contains("..") {
        return None;
    }
    let in_bundle = filename.starts_with("app:///");
    let function = frame.get("function")?.as_str()?;
    if function != "?" && !(in_bundle && is_safe_function_name(function)) {
        return None;
    }
    if in_bundle && CODE_FILE.as_ref().and_then(|r| r.is_match(filename).ok()) != Some(true) {
        return None;
    }
    if let Some(module) = filename.strip_prefix("node:")
        && node_frame_file(module) != filename
    {
        return None;
    }
    let in_app = frame.get("inApp")?.as_bool()?;
    let lineno = frame.get("lineno");
    let colno = frame.get("colno");
    let has_position = lineno.is_some() || colno.is_some();
    let position = if has_position {
        let lineno = lineno.and_then(Value::as_i64)?;
        let colno = colno.and_then(Value::as_i64)?;
        if !valid_position(lineno) || !valid_position(colno) {
            return None;
        }
        Some((lineno, colno))
    } else {
        None
    };
    Some(SanitizedFrame {
        filename: filename.to_owned(),
        function: function.to_owned(),
        lineno: position.map(|(lineno, _)| lineno),
        colno: position.map(|(_, colno)| colno),
        in_app,
    })
}

/// `parseSanitizedError`: accepts only what `sanitizeOne` could have produced, and redacts the
/// message again. Only a server's report sets `allow_system_error_code`.
pub fn parse_sanitized_error(raw: Option<&Value>, allow_system_error_code: bool) -> Option<SanitizedError> {
    let error = record(raw)?;
    let type_name = error.get("type")?.as_str()?;
    if !error_name_is_known(type_name) {
        return None;
    }
    let value = error.get("value")?.as_str()?;
    if utf16_len(value) > MAX_EXCEPTION_MESSAGE_LENGTH {
        return None;
    }
    let frames = error.get("frames")?.as_array()?;
    if frames.len() > MAX_EXCEPTION_FRAMES {
        return None;
    }
    let mut parsed = Vec::with_capacity(frames.len());
    for raw_frame in frames {
        parsed.push(parse_sanitized_frame(Some(raw_frame))?);
    }
    let value = if allow_system_error_code && is_system_error_code(value) {
        value.to_owned()
    } else {
        redact_exception_message(value)
    };
    Some(SanitizedError { type_name: type_name.to_owned(), value, frames: parsed })
}

/// Ids that are not in a known, bundled list are reported only as `custom`.
pub fn normalize_known_id(value: Option<&str>, known: &dyn Fn(&str) -> bool) -> String {
    match value {
        Some(value) if known(value) => value.to_owned(),
        _ => "custom".to_owned(),
    }
}

/// `countBucket`.
pub fn count_bucket(count: f64) -> &'static str {
    if !count.is_finite() || count <= 0.0 {
        "0"
    } else if count < 2.0 {
        "1"
    } else if count <= 3.0 {
        "2-3"
    } else if count <= 10.0 {
        "4-10"
    } else {
        "11+"
    }
}

/// `uptimeBucket`.
pub fn uptime_bucket(seconds: f64) -> &'static str {
    if !seconds.is_finite() || seconds < 60.0 {
        "<1m"
    } else if seconds < 600.0 {
        "1-10m"
    } else if seconds < 3_600.0 {
        "10-60m"
    } else {
        "1h+"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_are_coarse() {
        assert_eq!(
            [0.0, 1.0, 2.0, 3.0, 4.0, 10.0, 11.0, f64::NAN].map(count_bucket),
            ["0", "1", "2-3", "2-3", "4-10", "4-10", "11+", "0"]
        );
        assert_eq!(
            [5.0, 60.0, 599.0, 600.0, 3_599.0, 3_600.0].map(uptime_bucket),
            ["<1m", "1-10m", "1-10m", "10-60m", "10-60m", "1h+"]
        );
    }

    #[test]
    fn engine_messages_survive() {
        assert_eq!(
            redact_exception_message("Cannot read properties of undefined (reading 'length')"),
            "Cannot read properties of undefined (reading '[name]')"
        );
        assert_eq!(redact_exception_message("Maximum call stack size exceeded"), "Maximum call stack size exceeded");
        assert_eq!(redact_exception_message("a.b is not a function"), "[name] is not a function");
    }
}
