//! Watch source readers: bounded HTTP GET and Bot-folder scripts
//! (`main/services/bot-routine-events/watch-sources.ts`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_bots::routine_trigger::{BotWatchSource, parse_bot_watch_url};
use aiden_schedule::script::{BoundScriptRunOptions, ScriptProcessResult, run_scheduled_script};
use aiden_web::public_only::{PublicOnlyError, PublicOnlyFetch};
use tokio::sync::watch;

use crate::connector_types::BotConnectorWatchBaseline;
use crate::runtime_scope::spawn_scoped;
use crate::store::BotEventPublicationGuard;
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoxFuture};

pub const BOT_WATCH_URL_BYTES: usize = 256 * 1024;
pub const BOT_WATCH_URL_TIMEOUT_MS: u64 = 30_000;
pub const BOT_WATCH_SCRIPT_BYTES: usize = 1024 * 1024;
pub const BOT_WATCH_SCRIPT_TIMEOUT_MS: u64 = 60_000;

/// Publication handle returned by a connector watch check, released once: by
/// [`BotWatchPublication::release`] or when dropped.
pub struct BotWatchPublication {
    pub signal: AbortSignal,
    pub guard: BotEventPublicationGuard,
    release: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl BotWatchPublication {
    pub fn new(signal: AbortSignal, guard: BotEventPublicationGuard, release: impl FnOnce() + Send + 'static) -> Self {
        Self { signal, guard, release: Mutex::new(Some(Box::new(release))) }
    }

    pub fn release(&self) {
        let release = self.release.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(release) = release {
            release();
        }
    }
}

impl Drop for BotWatchPublication {
    fn drop(&mut self) {
        self.release();
    }
}

/// Connector watch check metadata.
#[derive(Debug, Clone)]
pub struct BotWatchConnectorResult {
    pub baseline: BotConnectorWatchBaseline,
    pub item_count: usize,
    pub change_count: usize,
    pub payload: String,
}

/// Result of one watch source check (`BotWatchCheck`).
pub enum BotWatchCheck {
    Ok { bytes: Vec<u8>, publication: Option<BotWatchPublication>, connector: Option<BotWatchConnectorResult> },
    Err { error: String, pause: bool, skipped: bool },
}

impl BotWatchCheck {
    pub fn ok_bytes(bytes: Vec<u8>) -> Self {
        Self::Ok { bytes, publication: None, connector: None }
    }

    pub fn failed(error: impl Into<String>) -> Self {
        Self::Err { error: error.into(), pause: false, skipped: false }
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }

    pub fn error_message(&self) -> Option<&str> {
        match self {
            Self::Err { error, .. } => Some(error.as_str()),
            Self::Ok { .. } => None,
        }
    }
}

/// Error returned by a custom fetch port when an address is refused for policy reasons
/// (such as private/loopback IP on an agent-proposed URL).
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct WatchAddressRefused(pub String);

/// Error from a custom watch fetch port.
#[derive(Debug, Clone)]
pub enum WatchFetchError {
    Refused(WatchAddressRefused),
    TimedOut,
    Network(String),
}

/// Response from a custom watch fetch port.
#[derive(Debug, Clone)]
pub struct WatchFetchResponse {
    pub status: u16,
    pub opaque_redirect: bool,
    pub content_length: Option<usize>,
    pub body: Vec<u8>,
}

/// Injectable fetch port for [`fetch_bot_watch_url`].
pub type WatchFetchPort = Arc<
    dyn Fn(String, Option<AbortSignal>) -> BoxFuture<'static, Result<WatchFetchResponse, WatchFetchError>>
        + Send
        + Sync,
>;

/// Options for [`fetch_bot_watch_url`].
#[derive(Clone, Default)]
pub struct FetchBotWatchUrlOptions {
    pub fetch: Option<WatchFetchPort>,
    pub timeout_ms: Option<u64>,
    pub max_bytes: Option<usize>,
    pub signal: Option<AbortSignal>,
}

/// `createPublicOnlyFetch` as a fetch port: for an address the owner has not approved. It answers
/// only from public addresses, resolved once and checked before connecting.
pub fn public_only_watch_fetch(fetch: PublicOnlyFetch) -> WatchFetchPort {
    Arc::new(move |url, _signal| {
        let fetch = fetch.clone();
        Box::pin(async move {
            let answer = tokio::task::spawn_blocking(move || fetch.get(&url))
                .await
                .map_err(|error| WatchFetchError::Network(error.to_string()))?;
            match answer {
                Ok(response) => Ok(WatchFetchResponse {
                    status: response.status,
                    opaque_redirect: false,
                    content_length: response
                        .headers
                        .iter()
                        .find(|(name, _)| name == "content-length")
                        .and_then(|(_, value)| value.trim().parse().ok()),
                    body: response.body,
                }),
                Err(PublicOnlyError::Refused(message)) => Err(WatchFetchError::Refused(WatchAddressRefused(message))),
                Err(PublicOnlyError::Failed(message)) => Err(WatchFetchError::Network(message)),
            }
        })
    })
}

/// The words for one check of one address.
struct UrlCheck {
    host: String,
    max_bytes: usize,
}

impl UrlCheck {
    fn unreachable(&self) -> BotWatchCheck {
        BotWatchCheck::failed(format!("Aiden couldn't reach {}.", self.host))
    }

    fn timed_out() -> BotWatchCheck {
        BotWatchCheck::failed("The check timed out after 30 seconds.")
    }

    fn cut_off(&self) -> BotWatchCheck {
        BotWatchCheck::failed(format!("The answer from {} was cut off.", self.host))
    }

    fn too_large(&self) -> BotWatchCheck {
        BotWatchCheck::failed(format!("The answer is larger than {} KB.", (self.max_bytes as f64 / 1024.0).round()))
    }

    /// Why an answer's head already fails the check.
    fn refuses(&self, status: u16, opaque_redirect: bool, content_length: Option<usize>) -> Option<BotWatchCheck> {
        if opaque_redirect || (300..400).contains(&status) {
            return Some(BotWatchCheck::failed("The address redirects. Use the address it ends up at."));
        }
        if !(200..300).contains(&status) {
            return Some(BotWatchCheck::failed(format!("{} answered {status}.", self.host)));
        }
        content_length.is_some_and(|length| length > self.max_bytes).then(|| self.too_large())
    }

    /// The direct GET: no cookies, credentials or redirects. `answered` is set once the head is in.
    fn get(&self, url: &str, timeout: Duration, stop: &AbortSignal, answered: &AtomicBool) -> BotWatchCheck {
        let agent: ureq::Agent = aiden_net_trust::agent_config_for(url)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .build()
            .into();
        let Ok(response) = agent.get(url).header("accept", "*/*").call() else { return self.unreachable() };
        answered.store(true, Ordering::SeqCst);
        let length =
            response.headers().get("content-length").and_then(|value| value.to_str().ok()?.trim().parse().ok());
        if let Some(refused) = self.refuses(response.status().as_u16(), false, length) {
            return refused;
        }
        let mut reader = response.into_body().into_reader();
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(_) | Err(_) if stop.is_aborted() => return self.cut_off(),
                Ok(0) => return BotWatchCheck::ok_bytes(bytes),
                Ok(read) if bytes.len() + read > self.max_bytes => return self.too_large(),
                Ok(read) => bytes.extend_from_slice(&chunk[..read]),
                Err(_) => return self.cut_off(),
            }
        }
    }
}

/// One GET of `raw_url`: the body's bytes, or why it didn't count as a check (`fetchBotWatchUrl`).
pub async fn fetch_bot_watch_url(raw_url: &str, options: FetchBotWatchUrlOptions) -> BotWatchCheck {
    let Some(url) = parse_bot_watch_url(raw_url) else {
        return BotWatchCheck::failed("This address isn't allowed. Use https, or http only for this computer.");
    };
    let timeout = Duration::from_millis(options.timeout_ms.unwrap_or(BOT_WATCH_URL_TIMEOUT_MS));
    let parsed = url::Url::parse(&url).ok();
    let name = parsed.as_ref().and_then(url::Url::host_str).unwrap_or_default();
    let check = Arc::new(UrlCheck {
        host: parsed.as_ref().and_then(url::Url::port).map_or_else(|| name.to_owned(), |port| format!("{name}:{port}")),
        max_bytes: options.max_bytes.unwrap_or(BOT_WATCH_URL_BYTES),
    });
    let deadline = AbortSignal::timeout(timeout);
    let stop = match &options.signal {
        Some(signal) => AbortSignal::any(&[deadline.clone(), signal.clone()]),
        None => deadline.clone(),
    };
    let answered = Arc::new(AtomicBool::new(false));
    let request: BoxFuture<'static, BotWatchCheck> = match options.fetch {
        Some(fetch) => {
            let response = fetch(url, Some(stop.clone()));
            let check = check.clone();
            Box::pin(async move {
                match response.await {
                    Ok(answer) => {
                        let body = answer.body;
                        let refused = check.refuses(answer.status, answer.opaque_redirect, answer.content_length);
                        refused.unwrap_or_else(|| {
                            if body.len() > check.max_bytes { check.too_large() } else { BotWatchCheck::ok_bytes(body) }
                        })
                    }
                    Err(WatchFetchError::Refused(refusal)) => BotWatchCheck::failed(refusal.0),
                    Err(WatchFetchError::TimedOut) => UrlCheck::timed_out(),
                    Err(WatchFetchError::Network(_)) => check.unreachable(),
                }
            })
        }
        None => {
            let work = {
                let (check, stop, answered) = (check.clone(), stop.clone(), answered.clone());
                tokio::task::spawn_blocking(move || check.get(&url, timeout, &stop, &answered))
            };
            let check = check.clone();
            Box::pin(async move { work.await.unwrap_or_else(|_| check.unreachable()) })
        }
    };
    tokio::select! {
        biased;
        // The deadline may have ended the request itself, and it names the reason.
        result = request => if !result.is_ok() && deadline.is_aborted() { UrlCheck::timed_out() } else { result },
        _ = stop.cancelled() => {
            if deadline.is_aborted() {
                UrlCheck::timed_out()
            } else if answered.load(Ordering::SeqCst) {
                check.cut_off()
            } else {
                check.unreachable()
            }
        }
    }
}

/// Grant for running a watch script (`BotWatchScriptGrant`).
pub enum BotWatchScriptGrant {
    Allowed { signal: AbortSignal, release: Arc<dyn Fn() + Send + Sync> },
    Denied { error: String },
}

/// Authorizer callback for [`run_bot_watch_script`].
pub type BotWatchScriptAuthorizer =
    Arc<dyn Fn() -> BoxFuture<'static, Result<BotWatchScriptGrant, String>> + Send + Sync>;

/// Custom script runner callback for [`run_bot_watch_script`].
pub type BotWatchScriptRunner = Arc<
    dyn Fn(PathBuf, PathBuf, u64, usize, AbortSignal) -> BoxFuture<'static, Result<ScriptProcessResult, String>>
        + Send
        + Sync,
>;

/// Options for [`run_bot_watch_script`].
pub struct RunBotWatchScriptOptions {
    pub authorize: BotWatchScriptAuthorizer,
    pub run: Option<BotWatchScriptRunner>,
    pub timeout_ms: Option<u64>,
    pub max_bytes: Option<usize>,
    pub signal: Option<AbortSignal>,
}

fn is_path_strictly_inside(root: &Path, candidate: &Path) -> bool {
    if candidate == root {
        return false;
    }
    candidate.starts_with(root)
}

/// Resolve the script's real path when it is a regular file inside `home` (`resolveBotWatchScript`).
pub async fn resolve_bot_watch_script(home: &Path, script: &str) -> Result<PathBuf, String> {
    let missing = format!("{script} isn't in the Bot's folder.");
    let real_home = tokio::fs::canonicalize(home).await.map_err(|_| missing.clone())?;
    let real_script = tokio::fs::canonicalize(real_home.join(script)).await.map_err(|_| missing.clone())?;
    if !is_path_strictly_inside(&real_home, &real_script) {
        return Err(format!("{script} points outside the Bot's folder."));
    }
    let meta = tokio::fs::metadata(&real_script).await.map_err(|_| missing.clone())?;
    if !meta.is_file() {
        return Err(missing);
    }
    Ok(real_script)
}

/// `runScheduledScript`: the shared runner, which limits the environment, time and output and
/// stops the script's whole process group.
async fn run_watch_script(
    script: PathBuf,
    cwd: PathBuf,
    timeout_ms: u64,
    output_limit: usize,
    signal: AbortSignal,
) -> Result<ScriptProcessResult, String> {
    let (stop, cancel) = watch::channel(false);
    let options = BoundScriptRunOptions {
        timeout_ms: Some(timeout_ms),
        output_limit: Some(output_limit),
        cancel: Some(cancel),
        ..BoundScriptRunOptions::new(cwd)
    };
    let run = run_scheduled_script(&script, options);
    tokio::pin!(run);
    tokio::select! {
        result = &mut run => return result,
        _ = signal.cancelled() => stop.send_replace(true),
    };
    run.await
}

/// Runs the script with the Bot's folder as its working directory (`runBotWatchScript`).
pub async fn run_bot_watch_script(home: &Path, script: &str, options: RunBotWatchScriptOptions) -> BotWatchCheck {
    let resolved = match resolve_bot_watch_script(home, script).await {
        Ok(path) => path,
        Err(error) => return BotWatchCheck::failed(error),
    };
    let (access, release) = match (options.authorize)().await {
        Ok(BotWatchScriptGrant::Allowed { signal, release }) => (signal, release),
        Ok(BotWatchScriptGrant::Denied { error }) => return BotWatchCheck::failed(error),
        Err(_) => return BotWatchCheck::failed(format!("Aiden couldn't confirm this Bot may run {script}.")),
    };
    let grant = Defer::new(move || release());
    if access.is_aborted() || options.signal.as_ref().is_some_and(AbortSignal::is_aborted) {
        return BotWatchCheck::failed(format!("{script} was stopped."));
    }
    let Ok(cwd) = tokio::fs::canonicalize(home).await else {
        return BotWatchCheck::failed(format!("{script} couldn't start."));
    };
    let signal = match &options.signal {
        Some(signal) => AbortSignal::any(&[access.clone(), signal.clone()]),
        None => access.clone(),
    };
    let timeout_ms = options.timeout_ms.unwrap_or(BOT_WATCH_SCRIPT_TIMEOUT_MS);
    let max_bytes = options.max_bytes.unwrap_or(BOT_WATCH_SCRIPT_BYTES);
    let run: BoxFuture<'static, Result<ScriptProcessResult, String>> = match &options.run {
        Some(run) => run(resolved, cwd, timeout_ms, max_bytes, signal),
        None => Box::pin(run_watch_script(resolved, cwd, timeout_ms, max_bytes, signal)),
    };
    // On its own task, with the grant: a caller that stops waiting never leaves the script running
    // unwatched or its access released early.
    let finished = spawn_scoped(async move {
        let _grant = grant;
        run.await
    })
    .await;
    let Ok(Ok(result)) = finished else {
        return BotWatchCheck::failed(format!("{script} couldn't start."));
    };
    BotWatchCheck::failed(if access.is_aborted() {
        format!("{script} was stopped because the Bot's Shell access changed.")
    } else if result.timed_out {
        format!("{script} ran longer than 60 seconds.")
    } else if result.output_limit_exceeded {
        format!("{script} printed more than 1 MB.")
    } else if result.aborted {
        format!("{script} was stopped.")
    } else {
        match result.exit_code {
            Some(0) => return BotWatchCheck::ok_bytes(result.stdout.into_bytes()),
            Some(code) => format!("{script} exited with code {code}."),
            None => format!("{script} was stopped by {}.", result.signal.as_deref().unwrap_or("a signal")),
        }
    })
}

/// Runs one check of a watch source (`checkBotWatchSource`).
pub async fn check_bot_watch_source(
    source: &BotWatchSource,
    home: impl FnOnce() -> BoxFuture<'static, Result<PathBuf, String>>,
    authorize: BotWatchScriptAuthorizer,
    fetch: Option<WatchFetchPort>,
    run: Option<BotWatchScriptRunner>,
    signal: Option<AbortSignal>,
) -> BotWatchCheck {
    match source {
        BotWatchSource::Url { url } => {
            fetch_bot_watch_url(url, FetchBotWatchUrlOptions { fetch, signal, ..Default::default() }).await
        }
        BotWatchSource::Connector { .. } => {
            BotWatchCheck::failed("Connector watches need the computer that runs this Bot.")
        }
        BotWatchSource::Script { script } => match home().await {
            Ok(folder) => {
                run_bot_watch_script(
                    &folder,
                    script,
                    RunBotWatchScriptOptions { authorize, run, timeout_ms: None, max_bytes: None, signal },
                )
                .await
            }
            Err(_) => BotWatchCheck::failed("Aiden couldn't find the Bot's folder."),
        },
    }
}
