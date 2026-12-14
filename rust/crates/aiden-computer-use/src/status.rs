//! Computer Use readiness & permission probing service (`main/services/computer-use/status-core.ts`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value};
use async_trait::async_trait;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::contract::{CUA_DRIVER_TCC_HOST_BUNDLE_ID, CUA_DRIVER_TOOL_SCHEMA, CUA_DRIVER_VERSION, CuaDriverError};
use crate::driver::{CuaDriverCallOptions, CuaDriverHostLike};
use crate::platform::{ComputerUsePermissions, ComputerUseState, ComputerUseStatus};

const DEFAULT_CACHE_MS: u64 = 10_000;
const PROBE_TIMEOUT_MS: u64 = 20_000;
const SHUTDOWN_GRACE_MS: u64 = 5_000;
const REQUIRED_HEALTH_CHECKS: [&str; 3] = ["binary_version", "platform_supported", "session_active"];

/// Dependencies for [`ComputerUseStatusService`].
#[async_trait]
pub trait ComputerUseStatusDependencies: Send + Sync {
    /// Returns whether Computer Use is currently enabled in persisted settings.
    async fn is_enabled(&self) -> Result<bool, CuaDriverError>;
    /// Constructs a probe-owned driver host.
    async fn create_host(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError>;
    /// Current clock timestamp in milliseconds.
    fn now_ms(&self) -> u64;
}

/// Options for [`ComputerUseStatusService::status`].
#[derive(Debug, Clone, Default)]
pub struct StatusQueryOptions {
    /// Bypass cache.
    pub force: bool,
    /// Caller cancellation token.
    pub cancel: Option<CancellationToken>,
}

/// Options for [`ComputerUseStatusService::request_permissions`].
#[derive(Debug, Clone, Default)]
pub struct RequestPermissionsOptions {
    /// Caller cancellation token.
    pub cancel: Option<CancellationToken>,
}

/// Status returned when Computer Use is disabled.
#[must_use]
pub fn disabled_status() -> ComputerUseStatus {
    ComputerUseStatus {
        enabled: false,
        beta: true,
        state: ComputerUseState::Disabled,
        detail: "Turn on the Computer Use beta to make it available in individual chats.".to_owned(),
        ready: false,
        available: false,
        retryable: false,
        can_request_permissions: false,
        driver_version: None,
        permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
    }
}

/// Maps a [`CuaDriverError`] to a sanitized public [`ComputerUseStatus`] (never leaks diagnostics).
#[must_use]
pub fn fixed_error_status(error: &CuaDriverError) -> ComputerUseStatus {
    match error.code.as_str() {
        "unsupported_platform" => ComputerUseStatus {
            enabled: true,
            beta: true,
            state: ComputerUseState::Unsupported,
            detail: "Aiden Computer Use currently requires macOS 14.4 or newer.".to_owned(),
            ready: false,
            available: false,
            retryable: false,
            can_request_permissions: false,
            driver_version: None,
            permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
        },
        "host_identity_invalid" | "bridge_identity_invalid" => ComputerUseStatus {
            enabled: true,
            beta: true,
            state: ComputerUseState::ProductionBuildRequired,
            detail: "Computer Use requires a signed packaged build of Aiden.".to_owned(),
            ready: false,
            available: false,
            retryable: false,
            can_request_permissions: false,
            driver_version: None,
            permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
        },
        "driver_integrity_failed"
        | "invalid_driver_path"
        | "identity_verification_failed"
        | "incompatible_driver"
        | "invalid_tools" => ComputerUseStatus {
            enabled: true,
            beta: true,
            state: ComputerUseState::Incompatible,
            detail: "The bundled Computer Use helper failed its compatibility or integrity check.".to_owned(),
            ready: false,
            available: false,
            retryable: false,
            can_request_permissions: false,
            driver_version: None,
            permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
        },
        "driver_missing" => ComputerUseStatus {
            enabled: true,
            beta: true,
            state: ComputerUseState::Unavailable,
            detail: "The pinned Computer Use helper is unavailable in this Aiden build.".to_owned(),
            ready: false,
            available: false,
            retryable: false,
            can_request_permissions: false,
            driver_version: None,
            permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
        },
        _ => ComputerUseStatus {
            enabled: true,
            beta: true,
            state: ComputerUseState::Error,
            detail: "Aiden could not check Computer Use readiness. Try again.".to_owned(),
            ready: false,
            available: false,
            retryable: true,
            can_request_permissions: false,
            driver_version: None,
            permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
        },
    }
}

fn is_string_field(block: &Object, key: &str) -> bool {
    block.get(key).is_some_and(|v| v.as_str().is_some())
}

/// One MCP `ContentBlockSchema` entry: text, image, audio, resource link, or embedded resource.
fn is_content_block(value: &Value) -> bool {
    let Some(block) = value.as_object() else {
        return false;
    };
    match block.get("type").and_then(Value::as_str) {
        Some("text") => is_string_field(block, "text"),
        Some("image" | "audio") => is_string_field(block, "data") && is_string_field(block, "mimeType"),
        Some("resource_link") => is_string_field(block, "uri") && is_string_field(block, "name"),
        Some("resource") => block.get("resource").is_some_and(|v| v.as_object().is_some()),
        _ => false,
    }
}

/// `CallToolResultSchema.safeParse`: `content` defaults to `[]` but must hold content blocks when
/// present, `isError` and `_meta` are optional but typed, and `structuredContent` is an optional
/// record.
fn is_call_tool_result(obj: &Object) -> bool {
    obj.get("content").is_none_or(|v| v.as_array().is_some_and(|items| items.iter().all(is_content_block)))
        && obj.get("isError").is_none_or(|v| v.as_bool().is_some())
        && obj.get("_meta").is_none_or(|v| v.as_object().is_some())
        && obj.get("structuredContent").is_none_or(|v| v.as_object().is_some())
}

fn structured_tool_result(value: &Value, tool_name: &str) -> Result<Object, CuaDriverError> {
    let Some(obj) = value.as_object().filter(|obj| is_call_tool_result(obj)) else {
        return Err(CuaDriverError::new(
            "incompatible_driver",
            format!("cua-driver returned an invalid {tool_name} result."),
        ));
    };
    if obj.get("isError").and_then(Value::as_bool) == Some(true) {
        return Err(CuaDriverError::new(
            "incompatible_driver",
            format!("cua-driver returned an invalid {tool_name} result."),
        ));
    }
    let Some(structured) = obj.get("structuredContent").and_then(Value::as_object) else {
        return Err(CuaDriverError::new(
            "incompatible_driver",
            format!("cua-driver returned no structured {tool_name} result."),
        ));
    };
    Ok(structured.clone())
}

fn readiness_status(health: &Object, permissions: &Object) -> Result<ComputerUseStatus, CuaDriverError> {
    let mut health_by_name = BTreeMap::new();
    if let Some(checks) = health.get("checks").and_then(Value::as_array) {
        for item in checks {
            if let Some(rec) = item.as_object()
                && let (Some(name), Some(status)) =
                    (rec.get("name").and_then(Value::as_str), rec.get("status").and_then(Value::as_str))
            {
                health_by_name.insert(name, status);
            }
        }
    }
    if health.get("overall").and_then(Value::as_str) != Some("ok")
        || health.get("platform").and_then(Value::as_str) != Some("darwin")
        || health.get("schema_version").and_then(Value::as_str) != Some(CUA_DRIVER_TOOL_SCHEMA)
        || health.get("driver_version").and_then(Value::as_str) != Some(CUA_DRIVER_VERSION)
        || REQUIRED_HEALTH_CHECKS.iter().any(|name| health_by_name.get(name) != Some(&"pass"))
    {
        return Err(CuaDriverError::new(
            "incompatible_driver",
            "cua-driver health did not match Aiden's pinned contract.",
        ));
    }

    let accessibility = permissions.get("accessibility").and_then(Value::as_bool);
    let screen_preflight = permissions.get("screen_recording").and_then(Value::as_bool);
    let capturable_val = permissions.get("screen_recording_capturable");
    let capturable_valid = matches!(capturable_val, Some(Value::Null | Value::Bool(_)));
    let source = permissions.get("source").and_then(Value::as_object);
    let (Some(accessibility), Some(screen_preflight), Some(source)) = (accessibility, screen_preflight, source) else {
        return Err(CuaDriverError::new("incompatible_driver", "cua-driver returned an invalid permission report."));
    };
    if !capturable_valid
        || source.get("attribution").and_then(Value::as_str) != Some("host")
        || source.get("embedded").and_then(Value::as_bool) != Some(true)
        || source.get("host_bundle_id").and_then(Value::as_str) != Some(CUA_DRIVER_TCC_HOST_BUNDLE_ID)
        || source.get("disclaim_env").and_then(Value::as_bool) != Some(false)
    {
        return Err(CuaDriverError::new("incompatible_driver", "cua-driver returned an invalid permission report."));
    }
    let capturable = capturable_val.and_then(Value::as_bool);
    let screen_recording = screen_preflight && capturable != Some(false);

    if accessibility && screen_recording {
        return Ok(ComputerUseStatus {
            enabled: true,
            beta: true,
            state: ComputerUseState::Ready,
            detail: "Accessibility and Screen Recording are available to Aiden Computer Use.".to_owned(),
            ready: true,
            available: true,
            retryable: false,
            can_request_permissions: false,
            driver_version: Some(CUA_DRIVER_VERSION.to_owned()),
            permissions: ComputerUsePermissions {
                accessibility: Some(accessibility),
                screen_recording: Some(screen_recording),
            },
        });
    }

    let mut missing = Vec::new();
    if !accessibility {
        missing.push("Accessibility");
    }
    if !screen_recording {
        missing.push("Screen Recording");
    }
    let verb = if missing.len() == 1 { " is" } else { "s are" };
    Ok(ComputerUseStatus {
        enabled: true,
        beta: true,
        state: ComputerUseState::PermissionRequired,
        detail: format!("{} permission{verb} required.", missing.join(" and ")),
        ready: false,
        available: true,
        retryable: true,
        can_request_permissions: true,
        driver_version: Some(CUA_DRIVER_VERSION.to_owned()),
        permissions: ComputerUsePermissions {
            accessibility: Some(accessibility),
            screen_recording: Some(screen_recording),
        },
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeKind {
    Status,
    Permission,
}

#[derive(Clone)]
struct CachedStatus {
    expires_at: u64,
    status: ComputerUseStatus,
}

struct InFlightProbe {
    id: u64,
    revision: u64,
    kind: ProbeKind,
    tx: broadcast::Sender<Result<ComputerUseStatus, CuaDriverError>>,
}

#[derive(Default)]
struct StatusState {
    cached: Option<CachedStatus>,
    in_flight: Option<InFlightProbe>,
    next_probe_id: u64,
    /// Live probes' abort handles (the TS `probeControllers` set), keyed by a per-probe id.
    probe_tokens: Vec<(u64, CancellationToken)>,
    next_token_id: u64,
    revision: u64,
    runtime_enabled: Option<bool>,
    closed: bool,
}

/// Readiness/permission probing with a short cache and one authenticated helper per probe
/// (`ComputerUseStatusService`).
pub struct ComputerUseStatusService {
    deps: Arc<dyn ComputerUseStatusDependencies>,
    cache_ms: u64,
    state: Arc<Mutex<StatusState>>,
}

/// Releases a probe's in-flight slot if its owner's future is dropped before it settles, so
/// waiters retry instead of waiting on a sender that would never send.
struct InFlightRelease {
    state: Arc<Mutex<StatusState>>,
    probe_id: u64,
}

impl Drop for InFlightRelease {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.in_flight.as_ref().is_some_and(|f| f.id == self.probe_id) {
            s.in_flight = None;
        }
    }
}

fn cancelled_error() -> CuaDriverError {
    CuaDriverError::new("cancelled", "Computer Use readiness request was cancelled.")
}

fn check_cancelled(cancel: Option<&CancellationToken>) -> Result<(), CuaDriverError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) { Err(cancelled_error()) } else { Ok(()) }
}

impl ComputerUseStatusService {
    /// Creates a status service with default 10s cache TTL.
    #[must_use]
    pub fn new(deps: Arc<dyn ComputerUseStatusDependencies>) -> Self {
        Self::with_cache_ms(deps, DEFAULT_CACHE_MS)
    }

    /// Creates a status service with custom cache TTL in milliseconds.
    #[must_use]
    pub fn with_cache_ms(deps: Arc<dyn ComputerUseStatusDependencies>, cache_ms: u64) -> Self {
        Self { deps, cache_ms, state: Arc::new(Mutex::new(StatusState::default())) }
    }

    /// Invalidates cached readiness and cancels any active probes.
    pub fn invalidate(&self) {
        let tokens = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.cached = None;
            s.revision += 1;
            std::mem::take(&mut s.probe_tokens)
        };
        for (_, token) in tokens {
            token.cancel();
        }
    }

    /// Applies the live enabled gate synchronously before persistence yields.
    pub fn set_runtime_enabled(&self, enabled: bool) {
        let tokens = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.closed {
                return;
            }
            s.runtime_enabled = Some(enabled);
            s.cached = None;
            s.revision += 1;
            std::mem::take(&mut s.probe_tokens)
        };
        for (_, token) in tokens {
            token.cancel();
        }
    }

    /// `enabledAtRevision`: `Ok(None)` when the gate moved underneath the read. A failed
    /// persisted read rejects the caller, like the TS `await isEnabled()`.
    async fn enabled_at_revision(&self, revision: u64) -> Result<Option<bool>, CuaDriverError> {
        {
            let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.closed {
                return Ok(Some(false));
            }
            if let Some(enabled) = s.runtime_enabled {
                return Ok(if revision == s.revision { Some(enabled) } else { None });
            }
        }
        let persisted = self.deps.is_enabled().await?;
        let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.closed {
            return Ok(Some(false));
        }
        if revision != s.revision {
            return Ok(None);
        }
        Ok(Some(s.runtime_enabled.unwrap_or(persisted)))
    }

    /// Queries Computer Use readiness, deduplicating concurrent probes and caching results.
    pub async fn status(&self, options: StatusQueryOptions) -> Result<ComputerUseStatus, CuaDriverError> {
        loop {
            check_cancelled(options.cancel.as_ref())?;
            let revision = {
                let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if s.closed {
                    return Ok(fixed_error_status(&CuaDriverError::new("host_closed", "closed")));
                }
                s.revision
            };
            let enabled = self.enabled_at_revision(revision).await?;
            check_cancelled(options.cancel.as_ref())?;
            let Some(enabled) = enabled else {
                continue;
            };
            if !enabled {
                return Ok(disabled_status());
            }

            let now = self.deps.now_ms();
            let existing_rx = {
                let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if s.closed {
                    return Ok(fixed_error_status(&CuaDriverError::new("host_closed", "closed")));
                }
                if s.revision != revision {
                    continue;
                }
                if !options.force
                    && let Some(cached) = &s.cached
                    && cached.expires_at > now
                {
                    return Ok(cached.status.clone());
                }
                if let Some(existing) = &s.in_flight {
                    Err(existing.tx.subscribe())
                } else {
                    s.next_probe_id += 1;
                    let id = s.next_probe_id;
                    let (tx, _) = broadcast::channel(4);
                    s.in_flight = Some(InFlightProbe { id, revision, kind: ProbeKind::Status, tx });
                    Ok(id)
                }
            };

            let probe_id = match existing_rx {
                Err(mut rx) => {
                    drop(wait_broadcast(&mut rx, options.cancel.as_ref()).await?);
                    check_cancelled(options.cancel.as_ref())?;
                    continue;
                }
                Ok(id) => id,
            };
            let release = InFlightRelease { state: Arc::clone(&self.state), probe_id };
            let probe_res = self.probe(false, options.cancel.as_ref()).await;
            self.finish_in_flight(probe_id, &probe_res);
            drop(release);
            let result = probe_res?;
            check_cancelled(options.cancel.as_ref())?;

            let still_current = {
                let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                s.revision == revision
            };
            if !still_current {
                continue;
            }
            let still_enabled = self.enabled_at_revision(revision).await?;
            check_cancelled(options.cancel.as_ref())?;
            let Some(still_enabled) = still_enabled else {
                continue;
            };
            if !still_enabled {
                return Ok(disabled_status());
            }
            {
                let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if s.revision == revision && !s.closed {
                    s.cached = Some(CachedStatus {
                        status: result.clone(),
                        expires_at: self.deps.now_ms().saturating_add(self.cache_ms),
                    });
                }
            }
            return Ok(result);
        }
    }

    /// Prompts for macOS Accessibility & Screen Recording permissions and rechecks in a fresh helper.
    pub async fn request_permissions(
        &self,
        options: RequestPermissionsOptions,
    ) -> Result<ComputerUseStatus, CuaDriverError> {
        check_cancelled(options.cancel.as_ref())?;
        let should_invalidate = {
            let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.in_flight.as_ref().is_none_or(|f| f.kind != ProbeKind::Permission)
        };
        if should_invalidate {
            self.invalidate();
        }
        loop {
            check_cancelled(options.cancel.as_ref())?;
            let revision = {
                let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if s.closed {
                    return Ok(fixed_error_status(&CuaDriverError::new("host_closed", "closed")));
                }
                s.revision
            };
            let enabled = self.enabled_at_revision(revision).await?;
            check_cancelled(options.cancel.as_ref())?;
            let Some(enabled) = enabled else {
                continue;
            };
            if !enabled {
                return Ok(disabled_status());
            }

            let existing = {
                let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if s.closed {
                    return Ok(fixed_error_status(&CuaDriverError::new("host_closed", "closed")));
                }
                if s.revision != revision {
                    continue;
                }
                if let Some(existing) = &s.in_flight {
                    Err((existing.kind, existing.revision, existing.tx.subscribe()))
                } else {
                    s.next_probe_id += 1;
                    let id = s.next_probe_id;
                    let (tx, _) = broadcast::channel(4);
                    s.in_flight = Some(InFlightProbe { id, revision, kind: ProbeKind::Permission, tx });
                    Ok(id)
                }
            };

            let probe_id = match existing {
                Ok(id) => id,
                Err((kind, existing_rev, mut rx)) => {
                    let Some(res) = wait_broadcast(&mut rx, options.cancel.as_ref()).await? else {
                        // The owner was dropped before it settled; its slot is free again.
                        continue;
                    };
                    check_cancelled(options.cancel.as_ref())?;
                    if kind != ProbeKind::Permission || existing_rev != revision {
                        continue;
                    }
                    let still_current = {
                        let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        s.revision == revision
                    };
                    if !still_current {
                        continue;
                    }
                    let still_enabled = self.enabled_at_revision(revision).await?;
                    check_cancelled(options.cancel.as_ref())?;
                    let Some(still_enabled) = still_enabled else {
                        continue;
                    };
                    if !still_enabled {
                        return Ok(disabled_status());
                    }
                    return res;
                }
            };
            let release = InFlightRelease { state: Arc::clone(&self.state), probe_id };
            let probe_res = self.prompt_and_recheck(revision, options.cancel.as_ref()).await;
            self.finish_in_flight(probe_id, &probe_res);
            drop(release);
            let result = probe_res?;
            check_cancelled(options.cancel.as_ref())?;

            let still_current = {
                let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                s.revision == revision
            };
            if !still_current {
                continue;
            }
            let still_enabled = self.enabled_at_revision(revision).await?;
            check_cancelled(options.cancel.as_ref())?;
            let Some(still_enabled) = still_enabled else {
                continue;
            };
            if !still_enabled {
                return Ok(disabled_status());
            }
            {
                let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if s.revision == revision && !s.closed {
                    s.cached = Some(CachedStatus {
                        status: result.clone(),
                        expires_at: self.deps.now_ms().saturating_add(self.cache_ms),
                    });
                }
            }
            return Ok(result);
        }
    }

    async fn prompt_and_recheck(
        &self,
        revision: u64,
        cancel: Option<&CancellationToken>,
    ) -> Result<ComputerUseStatus, CuaDriverError> {
        let prompted = self.probe(true, cancel).await?;
        check_cancelled(cancel)?;
        let (same_rev, closed) = {
            let s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            (s.revision == revision, s.closed)
        };
        if !same_rev || closed {
            return Ok(prompted);
        }
        let enabled = self.enabled_at_revision(revision).await?;
        check_cancelled(cancel)?;
        if enabled != Some(true) || !prompted.available {
            return Ok(if enabled == Some(false) { disabled_status() } else { prompted });
        }
        self.probe(false, cancel).await
    }

    /// Shuts down the status service, aborting any active probe and awaiting its teardown.
    ///
    /// The service is closed and its probes are aborted when this is called, before the returned
    /// future is polled.
    pub fn shutdown(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let rx_opt = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.closed = true;
            s.cached = None;
            s.revision += 1;
            let tokens = std::mem::take(&mut s.probe_tokens);
            for (_, token) in tokens {
                token.cancel();
            }
            s.in_flight.as_ref().map(|f| f.tx.subscribe())
        };
        async move {
            if let Some(mut rx) = rx_opt {
                drop(tokio::time::timeout(Duration::from_millis(SHUTDOWN_GRACE_MS), rx.recv()).await);
            }
        }
    }

    fn finish_in_flight(&self, probe_id: u64, res: &Result<ComputerUseStatus, CuaDriverError>) {
        let tx = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if s.in_flight.as_ref().is_some_and(|f| f.id == probe_id) { s.in_flight.take().map(|f| f.tx) } else { None }
        };
        if let Some(tx) = tx {
            drop(tx.send(res.clone()));
        }
    }

    async fn probe(
        &self,
        prompt: bool,
        caller_cancel: Option<&CancellationToken>,
    ) -> Result<ComputerUseStatus, CuaDriverError> {
        check_cancelled(caller_cancel)?;
        let token = match caller_cancel {
            Some(c) => c.child_token(),
            None => CancellationToken::new(),
        };
        let token_id = {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.next_token_id += 1;
            let id = s.next_token_id;
            s.probe_tokens.push((id, token.clone()));
            id
        };

        let probe_token = token.clone();
        let timeout_handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(PROBE_TIMEOUT_MS)).await;
            probe_token.cancel();
        });
        // `finally`: even when this probe's future is dropped mid-flight, its timer stops, its
        // controller is forgotten and the host it started shuts down.
        let mut cleanup = ProbeCleanup {
            state: Arc::clone(&self.state),
            token_id,
            token: token.clone(),
            timer: timeout_handle.abort_handle(),
            host: None,
        };

        let outcome: Result<ComputerUseStatus, CuaDriverError> = async {
            let created = self.deps.create_host(token.clone()).await?;
            cleanup.host = Some(Arc::clone(&created));
            let session = created.create_session(token.clone()).await?;
            let mut health_args = Object::new();
            health_args
                .insert("include", Value::Array(REQUIRED_HEALTH_CHECKS.iter().map(|s| Value::from(*s)).collect()));
            let health_raw = session
                .call_tool(
                    "health_report",
                    health_args,
                    CuaDriverCallOptions { cancel: Some(token.clone()), timeout: None },
                )
                .await?;
            let health = structured_tool_result(&health_raw, "health report")?;
            let mut perm_args = Object::new();
            perm_args.insert("prompt", Value::Bool(prompt));
            let perm_raw = session
                .call_tool(
                    "check_permissions",
                    perm_args,
                    CuaDriverCallOptions { cancel: Some(token.clone()), timeout: None },
                )
                .await?;
            let permissions = structured_tool_result(&perm_raw, "permission")?;
            readiness_status(&health, &permissions)
        }
        .await;

        timeout_handle.abort();
        {
            let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.probe_tokens.retain(|(id, _)| *id != token_id);
        }
        if let Some(host) = cleanup.host.take() {
            drop(tokio::time::timeout(Duration::from_millis(SHUTDOWN_GRACE_MS), host.shutdown()).await);
        }
        cleanup.disarm();

        if caller_cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(cancelled_error());
        }
        match outcome {
            Ok(status) => Ok(status),
            Err(err) => Ok(fixed_error_status(&err)),
        }
    }
}

/// The `finally` of a status probe for a future dropped before it settled.
struct ProbeCleanup {
    state: Arc<Mutex<StatusState>>,
    token_id: u64,
    token: CancellationToken,
    timer: tokio::task::AbortHandle,
    host: Option<Arc<dyn CuaDriverHostLike>>,
}

impl ProbeCleanup {
    /// The probe settled and cleaned up itself.
    fn disarm(mut self) {
        self.token_id = 0;
    }
}

impl Drop for ProbeCleanup {
    fn drop(&mut self) {
        if self.token_id == 0 {
            return;
        }
        self.timer.abort();
        self.token.cancel();
        let token_id = self.token_id;
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .probe_tokens
            .retain(|(id, _)| *id != token_id);
        if let Some(host) = self.host.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                drop(tokio::time::timeout(Duration::from_millis(SHUTDOWN_GRACE_MS), host.shutdown()).await);
            });
        }
    }
}

/// Waits for an in-flight probe's settlement. `Ok(None)` means its owner was dropped first.
async fn wait_broadcast(
    rx: &mut broadcast::Receiver<Result<ComputerUseStatus, CuaDriverError>>,
    cancel: Option<&CancellationToken>,
) -> Result<Option<Result<ComputerUseStatus, CuaDriverError>>, CuaDriverError> {
    let received = if let Some(c) = cancel {
        tokio::select! {
            () = c.cancelled() => return Err(cancelled_error()),
            msg = rx.recv() => msg,
        }
    } else {
        rx.recv().await
    };
    Ok(received.ok())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::driver::CuaDriverSessionLike;

    /// A host whose session never connects and that records its shutdown.
    struct StalledHost {
        shut_down: Arc<AtomicBool>,
        started: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl CuaDriverHostLike for StalledHost {
        async fn create_session(
            &self,
            _cancel: CancellationToken,
        ) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
            self.started.notify_one();
            std::future::pending().await
        }

        async fn shutdown(&self) -> Result<(), CuaDriverError> {
            self.shut_down.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    struct Deps {
        shut_down: Arc<AtomicBool>,
        started: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl ComputerUseStatusDependencies for Deps {
        async fn is_enabled(&self) -> Result<bool, CuaDriverError> {
            Ok(true)
        }

        async fn create_host(&self, _cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
            Ok(Arc::new(StalledHost { shut_down: Arc::clone(&self.shut_down), started: Arc::clone(&self.started) }))
        }

        fn now_ms(&self) -> u64 {
            0
        }
    }

    /// `status-core.ts` `finally { if (host) await settleWithin(host.shutdown(), ...) }`: a probe
    /// whose caller drops it mid-flight still shuts down the helper host it started.
    #[tokio::test]
    async fn a_dropped_status_probe_shuts_its_helper_host_down() {
        let shut_down = Arc::new(AtomicBool::new(false));
        let started = Arc::new(tokio::sync::Notify::new());
        let service = ComputerUseStatusService::new(Arc::new(Deps {
            shut_down: Arc::clone(&shut_down),
            started: Arc::clone(&started),
        }));
        let probe = service.status(StatusQueryOptions { force: true, cancel: None });
        tokio::select! {
            _ = probe => panic!("the stalled probe cannot settle"),
            () = started.notified() => {}
        }
        // The probe future is dropped here, while its session is still connecting.
        for _ in 0..100 {
            if shut_down.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(shut_down.load(Ordering::SeqCst), "the dropped probe's host was shut down");
    }
}
