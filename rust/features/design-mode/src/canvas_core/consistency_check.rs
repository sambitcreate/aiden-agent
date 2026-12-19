//! Consistency check runner and ticketed in-memory result store
//! (`renderer/design/consistency-check.ts`, S224, S227, N2).
//!
//! Scans up to 12 live app/component frames in reading order, at most 4 concurrently, builds
//! per-frame token sets (falling back to same-scheme or any-frame CSS variables of the same app),
//! computes code drifts, and merges results via `aiden_design_core::consistency`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_design_core::app_scan_messages::{AppScanReply, AppTokensReply};
use aiden_design_core::code_drift::{CodeDrift, CodeDriftsInput, ColorScheme, code_drifts, merge_drifts};
use aiden_design_core::consistency::{
    AppRootDrifts, CheckedFrame, ConsistencyInput, ConsistencyLimits, ConsistencyResults, SkippedFrame, SkippedReason,
    consistency_results, drift_count,
};
use aiden_design_core::design_tokens::{
    AppCssVar, BuildTokenSetInput, DesignMdTokenWire, ScanGroup, TokenSet, build_token_set,
};
use aiden_design_core::schema::{DesignCanvas, DesignColorScheme, DesignFrame, DesignFrameKind};

use crate::canvas_core::item_names::design_item_name;

/// Canonical IPC reply shape for `designCanvas:designSystem` (`DesignSystemReply`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignSystemReply {
    /// Successfully parsed `DESIGN.md` (`status: "ok"`).
    Ok {
        /// App root path relative to workspace.
        app_root: String,
        /// Workspace-relative POSIX `DESIGN.md` path.
        path: String,
        /// SHA-256 content hash.
        hash: String,
        /// Parsed design tokens.
        tokens: Vec<DesignMdTokenWire>,
    },
    /// No `DESIGN.md` exists for this app root (`status: "missing"`).
    Missing {
        /// App root path.
        app_root: String,
    },
    /// File exceeded maximum size (`status: "too-large"`).
    TooLarge {
        /// App root path.
        app_root: String,
        /// Path if known.
        path: Option<String>,
    },
    /// File could not be read (`status: "unreadable"`).
    Unreadable {
        /// App root path.
        app_root: String,
        /// Path if known.
        path: Option<String>,
    },
    /// Path escaped app root or failed confinement (`status: "invalid"`, tokens ignored even if present).
    Invalid {
        /// App root path.
        app_root: String,
        /// Path if known.
        path: Option<String>,
        /// Ignored wire tokens (only `Ok` counts, S216).
        tokens: Vec<DesignMdTokenWire>,
    },
    /// Any other non-ok status (e.g. `"timed-out"`, `"lint-failed"`).
    Status {
        /// Wire status string.
        status: String,
        /// App root path if known.
        app_root: String,
    },
    /// Transport/IPC error (e.g. `"unavailable"`).
    Error(String),
}

impl DesignSystemReply {
    /// Returns the `DESIGN.md` tokens that count: only an `Ok` reply's (S216).
    #[must_use]
    pub fn tokens(&self) -> &[DesignMdTokenWire] {
        match self {
            Self::Ok { tokens, .. } => tokens.as_slice(),
            Self::Missing { .. }
            | Self::TooLarge { .. }
            | Self::Unreadable { .. }
            | Self::Invalid { .. }
            | Self::Status { .. }
            | Self::Error(_) => &[],
        }
    }

    /// Returns the content hash if this is an `Ok` reply.
    #[must_use]
    pub fn hash(&self) -> Option<&str> {
        match self {
            Self::Ok { hash, .. } => Some(hash.as_str()),
            Self::Missing { .. }
            | Self::TooLarge { .. }
            | Self::Unreadable { .. }
            | Self::Invalid { .. }
            | Self::Status { .. }
            | Self::Error(_) => None,
        }
    }

    /// Returns the workspace-relative `DESIGN.md` path when present.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Ok { path, .. } => Some(path.as_str()),
            Self::TooLarge { path, .. } | Self::Unreadable { path, .. } | Self::Invalid { path, .. } => path.as_deref(),
            Self::Missing { .. } | Self::Status { .. } | Self::Error(_) => None,
        }
    }

    /// Returns the app root associated with this reply, if any.
    #[must_use]
    pub fn app_root(&self) -> Option<&str> {
        match self {
            Self::Ok { app_root, .. }
            | Self::Missing { app_root }
            | Self::TooLarge { app_root, .. }
            | Self::Unreadable { app_root, .. }
            | Self::Invalid { app_root, .. }
            | Self::Status { app_root, .. } => Some(app_root.as_str()),
            Self::Error(_) => None,
        }
    }

    /// True when this reply is a transport/unavailable error.
    #[must_use]
    pub fn is_error(&self) -> bool {
        matches!(self, Self::Error(_))
    }

    /// Builds a non-`Ok` reply from a wire status string.
    #[must_use]
    pub fn from_status(status: &str, app_root: impl Into<String>, path: Option<String>) -> Self {
        let app_root = app_root.into();
        match status {
            "missing" => Self::Missing { app_root },
            "too-large" => Self::TooLarge { app_root, path },
            "unreadable" => Self::Unreadable { app_root, path },
            "invalid" => Self::Invalid { app_root, path, tokens: Vec::new() },
            other => Self::Status { status: other.to_owned(), app_root },
        }
    }
}

/// Extracts `DESIGN.md` tokens that count: only from an `Ok` reply (`designMdTokensOf`, S216).
#[must_use]
pub fn design_md_tokens_of(reply: Option<&DesignSystemReply>) -> &[DesignMdTokenWire] {
    reply.map_or(&[], DesignSystemReply::tokens)
}

/// Human-readable reason why `DESIGN.md` produced no tokens, or `None` when `Ok` (`designMdNote`, S221).
#[must_use]
pub fn design_md_note(reply: Option<&DesignSystemReply>) -> Option<&'static str> {
    match reply {
        None | Some(DesignSystemReply::Error(_)) => Some("DESIGN.md isn't available here."),
        Some(DesignSystemReply::Ok { .. }) => None,
        Some(DesignSystemReply::Missing { .. }) => Some("This app has no DESIGN.md."),
        Some(DesignSystemReply::TooLarge { .. }) => Some("DESIGN.md is too large to read."),
        Some(DesignSystemReply::Unreadable { .. }) => Some("DESIGN.md can't be read."),
        Some(DesignSystemReply::Invalid { .. }) => Some("DESIGN.md is outside the app's folder."),
        Some(DesignSystemReply::Status { .. }) => Some("DESIGN.md couldn't be checked."),
    }
}

/// Bridge command sent to a live app/component frame during a consistency check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsistencyBridgeCommand {
    /// Read `:root` CSS custom properties (`tokens-read`).
    TokensRead {
        /// Unique request id.
        request_id: String,
    },
    /// Scan visible element styles (`scan`).
    Scan {
        /// Unique request id.
        request_id: String,
    },
}

/// Bridge reply returned by a live app/component frame.
#[derive(Debug, Clone, PartialEq)]
pub enum ConsistencyBridgeReply {
    /// Reply to `TokensRead`.
    Tokens(AppTokensReply),
    /// Reply to `Scan`.
    Scanned(AppScanReply),
}

/// Host API needed to run a consistency check (`ConsistencyApi`).
pub trait ConsistencyApi: Sync {
    /// Loads `DESIGN.md` for `(chat_id, app_root)`.
    fn design_system(&self, chat_id: &str, app_root: &str) -> DesignSystemReply;
    /// Reports telemetry when a person-initiated check completes (`design_drift_checked`).
    fn drift_checked(&self, chat_id: &str, count: usize);
}

/// Frame bridge requester (`requestFromFrame`).
pub trait ConsistencyFrameRequester: Sync {
    /// Sends `command` to `frame_id` with a timeout budget in ms; returns `None` on no reply.
    fn request(
        &self,
        frame_id: &str,
        command: ConsistencyBridgeCommand,
        timeout_ms: u64,
    ) -> Option<ConsistencyBridgeReply>;
}

/// Synchronous ticket taken at the gesture before any async work (`ConsistencyTicket`, S224).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsistencyTicket {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Page id.
    pub page_id: String,
    /// Monotonic generation.
    pub generation: u64,
}

/// Frame selection filter for [`ConsistencyCheckStore::run`].
pub enum ConsistencyFrameScope<'a> {
    /// Scan all visible live app/component frames on the ticket's page.
    Page,
    /// Scan only the named frame ids on the ticket's page.
    Ids(&'a [&'a str]),
}

struct ChatConsistencyEntry {
    workspace_id: String,
    pages: HashMap<String, ConsistencyResults>,
}

#[derive(Default)]
struct ConsistencyStoreInner {
    generation: u64,
    latest: HashMap<String, u64>,
    results: HashMap<String, ChatConsistencyEntry>,
    seen_workspaces: HashMap<String, String>,
}

/// Thread-safe store managing consistency tickets, workspace scoping, and cached page results.
#[derive(Clone, Default)]
pub struct ConsistencyCheckStore {
    inner: Arc<Mutex<ConsistencyStoreInner>>,
}

static NEXT_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_req_id(prefix: &str) -> String {
    let n = NEXT_REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{n}")
}

/// Default bridge timeouts matching `APP_TOKENS_TIMING`.
pub const TOKENS_READ_TIMEOUT_MS: u64 = 2000;
/// Default scan timeout matching `APP_TOKENS_TIMING`.
pub const SCAN_TIMEOUT_MS: u64 = 3000;

impl ConsistencyCheckStore {
    /// Creates an empty consistency store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes a synchronous ticket for `(chat_id, workspace_id, page_id)` (`consistencyTicket`).
    /// Makes every earlier ticket for `chat_id` stale.
    pub fn ticket(&self, chat_id: &str, workspace_id: &str, page_id: &str) -> ConsistencyTicket {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.generation += 1;
        let generation = inner.generation;
        inner.latest.insert(chat_id.to_owned(), generation);
        ConsistencyTicket {
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            page_id: page_id.to_owned(),
            generation,
        }
    }

    /// Returns true if `ticket` is still the latest generation for its chat (`consistencyTicketCurrent`).
    pub fn is_ticket_current(&self, ticket: &ConsistencyTicket) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.latest.get(&ticket.chat_id).copied() == Some(ticket.generation)
    }

    /// Invalidates any running consistency check for `chat_id` (`invalidateConsistencyChecks`).
    pub fn invalidate(&self, chat_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.generation += 1;
        let current_gen = inner.generation;
        inner.latest.insert(chat_id.to_owned(), current_gen);
    }

    /// Invalidates checks and clears stored results for `chat_id` (`clearConsistencyResults`).
    pub fn clear(&self, chat_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.generation += 1;
        let current_gen = inner.generation;
        inner.latest.insert(chat_id.to_owned(), current_gen);
        inner.results.remove(chat_id);
    }

    /// Records the workspace `chat_id`'s canvas is showing (`noteConsistencyWorkspace`, N2).
    /// Clears results and running checks when the workspace changed; returns `true` if cleared.
    pub fn note_workspace(&self, chat_id: &str, workspace_id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let prev = inner.seen_workspaces.insert(chat_id.to_owned(), workspace_id.to_owned());
        if prev.as_deref().is_some_and(|old| old != workspace_id) {
            inner.generation += 1;
            let current_gen = inner.generation;
            inner.latest.insert(chat_id.to_owned(), current_gen);
            inner.results.remove(chat_id);
            true
        } else {
            false
        }
    }

    /// Reads stored results for `(chat_id, page_id)`, optionally scoped to `workspace_id`
    /// (`consistencyResultsFor`).
    pub fn results_for(&self, chat_id: &str, page_id: &str, workspace_id: Option<&str>) -> Option<ConsistencyResults> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = inner.results.get(chat_id)?;
        if workspace_id.is_some_and(|ws| entry.workspace_id != ws) {
            return None;
        }
        entry.pages.get(page_id).cloned()
    }

    /// Forgets every ticket, workspace observation, and result (`resetConsistencyForTests`).
    pub fn reset(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.latest.clear();
        inner.results.clear();
        inner.seen_workspaces.clear();
    }

    fn keep(&self, ticket: &ConsistencyTicket, value: ConsistencyResults) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let needs_reset =
            inner.results.get(&ticket.chat_id).is_none_or(|entry| entry.workspace_id != ticket.workspace_id);
        if needs_reset {
            inner.results.insert(
                ticket.chat_id.clone(),
                ChatConsistencyEntry { workspace_id: ticket.workspace_id.clone(), pages: HashMap::new() },
            );
        }
        if let Some(entry) = inner.results.get_mut(&ticket.chat_id) {
            entry.pages.insert(ticket.page_id.clone(), value);
        }
    }

    /// Runs one consistency check (`runConsistencyCheck`).
    ///
    /// Executes up to [`ConsistencyLimits::CONCURRENT`] (4) frame scans concurrently alongside
    /// per-app-root `DESIGN.md` loads, returning `None` if `ticket` became stale before
    /// completion.
    #[allow(clippy::too_many_arguments, reason = "mirrors TS runConsistencyCheck parameters with injected host ports")]
    pub fn run<FSkip, A, R>(
        &self,
        ticket: &ConsistencyTicket,
        doc: &DesignCanvas,
        scope: ConsistencyFrameScope<'_>,
        mut skipped_reason: FSkip,
        api: &A,
        requester: &R,
        person: bool,
        now_ms: i64,
    ) -> Option<ConsistencyResults>
    where
        FSkip: FnMut(&DesignFrame) -> Option<SkippedReason>,
        A: ConsistencyApi,
        R: ConsistencyFrameRequester,
    {
        let wanted: Option<HashSet<&str>> = match scope {
            ConsistencyFrameScope::Page => None,
            ConsistencyFrameScope::Ids(ids) => Some(ids.iter().copied().collect()),
        };

        let mut frames: Vec<&DesignFrame> = doc
            .frames
            .iter()
            .filter(|f| {
                matches!(f.kind, DesignFrameKind::App | DesignFrameKind::Component)
                    && f.page_id == ticket.page_id
                    && f.hidden != Some(true)
                    && wanted.as_ref().is_none_or(|w| w.contains(f.id.as_str()))
            })
            .collect();
        frames.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));

        let mut skipped: Vec<SkippedFrame> = Vec::new();
        let mut scannable: Vec<(&DesignFrame, String)> = Vec::new();
        for frame in frames {
            let title = design_item_name(frame);
            let reason = match frame.app_root.as_deref() {
                None => Some(SkippedReason::NotApp),
                Some(_) => skipped_reason(frame),
            };
            if let Some(r) = reason {
                skipped.push(SkippedFrame { frame_id: frame.id.clone(), title, reason: r });
            } else if scannable.len() >= ConsistencyLimits::FRAMES {
                skipped.push(SkippedFrame { frame_id: frame.id.clone(), title, reason: SkippedReason::OverLimit });
            } else if let Some(root) = frame.app_root.clone() {
                scannable.push((frame, root));
            }
        }

        // Distinct app roots in reading order.
        let mut roots: Vec<String> = Vec::new();
        let mut seen_roots: HashSet<&str> = HashSet::new();
        for (_, root) in &scannable {
            if seen_roots.insert(root.as_str()) {
                roots.push(root.clone());
            }
        }

        struct FrameRead<'a> {
            frame: &'a DesignFrame,
            app_root: String,
            vars: Option<Vec<AppCssVar>>,
            root_font_size: f64,
            groups: Option<Vec<ScanGroup>>,
            truncated: bool,
        }

        let read_slots: Vec<Mutex<Option<FrameRead<'_>>>> = (0..scannable.len()).map(|_| Mutex::new(None)).collect();
        let design_replies_slot: Mutex<HashMap<String, DesignSystemReply>> = Mutex::new(HashMap::new());
        let next_idx = AtomicUsize::new(0);
        let worker_count = ConsistencyLimits::CONCURRENT.min(scannable.len());

        std::thread::scope(|s| {
            // Load DESIGN.md once per app root in parallel with frame reads.
            let roots_ref = &roots;
            let replies_ref = &design_replies_slot;
            s.spawn(move || {
                for root in roots_ref {
                    let reply = api.design_system(&ticket.chat_id, root);
                    let mut guard = replies_ref.lock().unwrap_or_else(PoisonError::into_inner);
                    guard.insert(root.clone(), reply);
                }
            });

            let scannable_ref = &scannable;
            let slots_ref = &read_slots;
            let next_ref = &next_idx;
            for _ in 0..worker_count {
                s.spawn(move || {
                    loop {
                        let idx = next_ref.fetch_add(1, Ordering::SeqCst);
                        if idx >= scannable_ref.len() {
                            break;
                        }
                        let (frame, ref root) = scannable_ref[idx];
                        let result = if !self.is_ticket_current(ticket) {
                            FrameRead {
                                frame,
                                app_root: root.clone(),
                                vars: None,
                                root_font_size: 16.0,
                                groups: None,
                                truncated: false,
                            }
                        } else {
                            let tokens = match requester.request(
                                &frame.id,
                                ConsistencyBridgeCommand::TokensRead { request_id: next_req_id("tok") },
                                TOKENS_READ_TIMEOUT_MS,
                            ) {
                                Some(ConsistencyBridgeReply::Tokens(t)) => Some(t),
                                _ => None,
                            };
                            let scanned = match requester.request(
                                &frame.id,
                                ConsistencyBridgeCommand::Scan { request_id: next_req_id("scan") },
                                SCAN_TIMEOUT_MS,
                            ) {
                                Some(ConsistencyBridgeReply::Scanned(sc)) => Some(sc),
                                _ => None,
                            };
                            let truncated = scanned.as_ref().is_some_and(|sc| sc.truncated)
                                || tokens.as_ref().is_some_and(|t| t.truncated);
                            let root_font_size = tokens.as_ref().map_or(16.0, |t| t.root_font_size);
                            let vars = tokens.map(|t| t.vars);
                            let groups = scanned.map(|sc| sc.groups);
                            FrameRead { frame, app_root: root.clone(), vars, root_font_size, groups, truncated }
                        };
                        let mut guard = slots_ref[idx].lock().unwrap_or_else(PoisonError::into_inner);
                        *guard = Some(result);
                    }
                });
            }
        });

        if !self.is_ticket_current(ticket) {
            return None;
        }

        let design_replies: HashMap<String, DesignSystemReply> =
            design_replies_slot.into_inner().unwrap_or_else(PoisonError::into_inner);

        let mut answered: Vec<FrameRead<'_>> = Vec::new();
        for slot in read_slots {
            if let Some(read) = slot.into_inner().unwrap_or_else(PoisonError::into_inner) {
                if read.groups.is_some() {
                    answered.push(read);
                } else {
                    skipped.push(SkippedFrame {
                        frame_id: read.frame.id.clone(),
                        title: design_item_name(read.frame),
                        reason: SkippedReason::NoReply,
                    });
                }
            }
        }

        // Group answered reads by app root, preserving first-seen root order.
        let mut root_order: Vec<String> = Vec::new();
        let mut by_root: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, read) in answered.iter().enumerate() {
            if !by_root.contains_key(&read.app_root) {
                root_order.push(read.app_root.clone());
            }
            by_root.entry(read.app_root.clone()).or_default().push(idx);
        }

        let scheme_of = |read: &FrameRead<'_>| -> ColorScheme {
            if read.frame.color_scheme == Some(DesignColorScheme::Dark) {
                ColorScheme::Dark
            } else {
                ColorScheme::Light
            }
        };
        let has_vars = |read: &FrameRead<'_>| read.vars.as_ref().is_some_and(|v| !v.is_empty());

        let mut frame_sets: HashMap<String, TokenSet> = HashMap::new();
        let mut token_sets_pairs: Vec<(String, TokenSet)> = Vec::new();
        let mut seen_token_set_roots: HashSet<String> = HashSet::new();

        for root in &root_order {
            let Some(indices) = by_root.get(root) else {
                continue;
            };
            let tokens = design_md_tokens_of(design_replies.get(root));
            for &idx in indices {
                let read = &answered[idx];
                let scheme = scheme_of(read);
                let same_scheme: Vec<&FrameRead<'_>> =
                    indices.iter().map(|&i| &answered[i]).filter(|o| scheme_of(o) == scheme).collect();
                let vars_from = if has_vars(read) {
                    Some(read)
                } else {
                    same_scheme
                        .iter()
                        .copied()
                        .find(|o| has_vars(o))
                        .or_else(|| indices.iter().map(|&i| &answered[i]).find(|o| has_vars(o)))
                };
                let css_vars: &[AppCssVar] = vars_from.and_then(|v| v.vars.as_deref()).unwrap_or(&[]);
                let same_scheme_groups: Vec<ScanGroup> =
                    same_scheme.iter().flat_map(|o| o.groups.iter().flatten().cloned()).collect();
                let rfs = vars_from.unwrap_or(read).root_font_size;
                let set = build_token_set(BuildTokenSetInput {
                    design_md: tokens,
                    css_vars,
                    groups: &same_scheme_groups,
                    root_font_size: Some(rfs),
                });
                if seen_token_set_roots.insert(root.clone()) {
                    token_sets_pairs.push((root.clone(), set.clone()));
                }
                frame_sets.insert(read.frame.id.clone(), set);
            }
        }

        let checked: Vec<CheckedFrame> = answered
            .iter()
            .map(|read| CheckedFrame {
                frame_id: read.frame.id.clone(),
                app_root: read.app_root.clone(),
                route: read.frame.route.clone().unwrap_or_else(|| "/".to_owned()),
                title: design_item_name(read.frame),
                groups: read.groups.clone().unwrap_or_default(),
                truncated: read.truncated,
                token_set: frame_sets.get(&read.frame.id).cloned(),
            })
            .collect();

        let mut drifts_pairs: Vec<(String, AppRootDrifts)> = Vec::new();
        for root in &root_order {
            let Some(indices) = by_root.get(root) else {
                continue;
            };
            let reply = design_replies.get(root);
            let tokens = design_md_tokens_of(reply);
            let path = match reply {
                Some(DesignSystemReply::Ok { path, .. }) => Some(path.as_str()),
                _ => None,
            };
            let Some(path) = path.filter(|_| !tokens.is_empty()) else {
                continue;
            };
            let root_reads: Vec<&FrameRead<'_>> = indices.iter().map(|&i| &answered[i]).collect();
            let with_vars: Vec<&FrameRead<'_>> = if root_reads.iter().any(|r| has_vars(r)) {
                root_reads.into_iter().filter(|r| has_vars(r)).collect()
            } else {
                root_reads
            };
            let mut lists: Vec<Vec<CodeDrift>> = Vec::new();
            let mut unused_on: Vec<Vec<String>> = Vec::new();
            for read in with_vars {
                let Some(vars) = read.vars.as_deref() else {
                    continue;
                };
                let found = code_drifts(CodeDriftsInput {
                    tokens,
                    vars,
                    scheme: scheme_of(read),
                    root_font_size: read.root_font_size,
                    frame_id: &read.frame.id,
                });
                lists.push(found.drifts);
                unused_on.push(found.unused);
            }
            if !lists.is_empty() {
                drifts_pairs.push((
                    root.clone(),
                    AppRootDrifts {
                        path: path.to_owned(),
                        drifts: merge_drifts(&lists),
                        not_as_variables: unused_on_every(&unused_on),
                    },
                ));
            }
        }

        let token_sets = token_sets_pairs.into_iter().collect();
        let drifts = drifts_pairs.into_iter().collect();
        let found = consistency_results(ConsistencyInput {
            frames: &checked,
            skipped: &skipped,
            token_sets: &token_sets,
            drifts: &drifts,
            now: now_ms,
        });

        self.keep(ticket, found.clone());
        if person {
            api.drift_checked(&ticket.chat_id, drift_count(&found));
        }
        Some(found)
    }
}

/// How many token paths every page lists as unused (`unusedOnEvery`).
fn unused_on_every(pages: &[Vec<String>]) -> usize {
    let Some((first, rest)) = pages.split_first() else {
        return 0;
    };
    let unique: HashSet<&str> = first
        .iter()
        .map(String::as_str)
        .filter(|path| rest.iter().all(|page| page.iter().any(|p| p == path)))
        .collect();
    unique.len()
}
