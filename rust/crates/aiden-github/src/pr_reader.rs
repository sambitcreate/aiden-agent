//! Pull request reads that share work: identical reads in flight are answered
//! once, reads issued within a short window travel in one GraphQL document
//! (up to 25 per host), and answers are cached briefly by how fast they can
//! change. Failures are never cached.
//!
//! Port of `main/services/github/github-pull-request-reader.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

use crate::api::{CancelToken, GitHubApi, GitHubApiError, GitHubApiResult, GitHubGraphQlRequest};
use crate::chat_pull_requests::{ChatPullRequestChecksState, ChatPullRequestState};
use crate::pr_graphql::{
    PullRequestEntryReader, PullRequestEntryResult, PullRequestQueryEntry, PullRequestReadOptions,
    build_pull_request_document, pull_request_entry_key, pull_request_entry_results,
};

const MINUTE: i64 = 60_000;
const DEFAULT_WINDOW_MS: u64 = 15;
const DEFAULT_MAX_ENTRIES: usize = 25;

pub fn pull_request_cache_ttl(entry: &PullRequestQueryEntry, result: &PullRequestEntryResult) -> i64 {
    let PullRequestEntryResult::Ok { pull_requests, .. } = result else {
        return 0;
    };
    let open: Vec<_> = pull_requests.iter().filter(|p| p.summary.state == ChatPullRequestState::Open).collect();
    let checks_running = open.iter().any(|p| p.summary.checks_state == Some(ChatPullRequestChecksState::Pending));
    match entry {
        PullRequestQueryEntry::Repository { .. } => 30 * MINUTE,
        PullRequestQueryEntry::Number { .. } => {
            if open.is_empty() {
                10 * MINUTE
            } else if checks_running {
                15_000
            } else {
                MINUTE
            }
        }
        PullRequestQueryEntry::Head { .. } => {
            if checks_running {
                MINUTE
            } else {
                4 * MINUTE
            }
        }
        PullRequestQueryEntry::List { .. } => MINUTE,
    }
}

struct CachedEntry {
    result: PullRequestEntryResult,
    expires_at: i64,
}

struct InflightSlot {
    done: bool,
    result: Option<PullRequestEntryResult>,
}

struct QueuedRead {
    host: String,
    entry: PullRequestQueryEntry,
    key: String,
    operation: String,
    interactive: bool,
    slot: Arc<(Mutex<InflightSlot>, Condvar)>,
}

struct ReaderState {
    cache: HashMap<String, CachedEntry>,
    inflight: HashMap<String, Arc<(Mutex<InflightSlot>, Condvar)>>,
    queued: Vec<QueuedRead>,
    flush_scheduled: bool,
}

pub struct BatchedPullRequestReaderOptions {
    pub api: Arc<GitHubApi>,
    pub clock: Option<Arc<dyn Clock>>,
    pub window_ms: Option<u64>,
    pub max_entries: Option<usize>,
}

pub struct BatchedPullRequestReader {
    api: Arc<GitHubApi>,
    clock: Arc<dyn Clock>,
    window_ms: u64,
    max_entries: usize,
    state: Arc<Mutex<ReaderState>>,
}

impl BatchedPullRequestReader {
    pub fn new(options: BatchedPullRequestReaderOptions) -> Arc<Self> {
        Arc::new(Self {
            api: options.api,
            clock: options.clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            window_ms: options.window_ms.unwrap_or(DEFAULT_WINDOW_MS),
            max_entries: options.max_entries.unwrap_or(DEFAULT_MAX_ENTRIES).max(1),
            state: Arc::new(Mutex::new(ReaderState {
                cache: HashMap::new(),
                inflight: HashMap::new(),
                queued: Vec::new(),
                flush_scheduled: false,
            })),
        })
    }

    fn flush(self: &Arc<Self>) {
        let batches: Vec<(String, Vec<QueuedRead>)> = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.flush_scheduled = false;
            let queued = std::mem::take(&mut st.queued);
            let mut by_host: HashMap<String, Vec<QueuedRead>> = HashMap::new();
            for q in queued {
                by_host.entry(q.host.clone()).or_default().push(q);
            }
            let mut out = Vec::new();
            for (host, mut reads) in by_host {
                while !reads.is_empty() {
                    let take = reads.len().min(self.max_entries);
                    let chunk: Vec<QueuedRead> = reads.drain(..take).collect();
                    out.push((host.clone(), chunk));
                }
            }
            out
        };

        for (host, reads) in batches {
            let reader = Arc::clone(self);
            thread::spawn(move || reader.send_batch(&host, reads));
        }
    }

    fn send_batch(self: &Arc<Self>, host: &str, reads: Vec<QueuedRead>) {
        let entry_keys: Vec<String> = reads.iter().map(|r| pull_request_entry_key(host, &r.entry)).collect();
        let mut unique_keys: Vec<String> = Vec::new();
        let mut unique_index: HashMap<String, usize> = HashMap::new();
        let mut entries: Vec<PullRequestQueryEntry> = Vec::new();
        for (i, ek) in entry_keys.iter().enumerate() {
            if !unique_index.contains_key(ek) {
                let idx = unique_keys.len();
                unique_index.insert(ek.clone(), idx);
                unique_keys.push(ek.clone());
                entries.push(reads[i].entry.clone());
            }
        }

        let doc = build_pull_request_document(&entries);
        let operation = if reads.len() == 1 { reads[0].operation.clone() } else { "pr.batch".to_owned() };
        let interactive = reads.iter().any(|r| r.interactive);
        let mut req = GitHubGraphQlRequest::new(host, operation, doc.query);
        req.variables = Some(doc.variables);
        req.interactive = interactive;

        let api_res = self.api.graphql(req);
        let split_failed_batch =
            matches!(api_res, Ok(GitHubApiResult::Failed { status: Some(200), .. })) && entries.len() > 1;
        if split_failed_batch {
            for read in reads {
                let reader = Arc::clone(self);
                let host_owned = host.to_owned();
                thread::spawn(move || reader.send_batch(&host_owned, vec![read]));
            }
            return;
        }

        let results: Vec<PullRequestEntryResult> = match api_res {
            Ok(ref res) => {
                let answers = pull_request_entry_results(host, &entries, res);
                entry_keys.iter().map(|ek| answers[unique_index[ek]].clone()).collect()
            }
            Err(_) => reads
                .iter()
                .map(|_| PullRequestEntryResult::Failed {
                    status: None,
                    message: "Aiden could not read pull requests from GitHub.".into(),
                })
                .collect(),
        };

        let now = self.clock.now_ms();
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for (read, result) in reads.iter().zip(results.iter()) {
                if matches!(result, PullRequestEntryResult::Ok { .. }) {
                    let ttl = pull_request_cache_ttl(&read.entry, result);
                    st.cache.insert(read.key.clone(), CachedEntry { result: result.clone(), expires_at: now + ttl });
                } else {
                    st.cache.remove(&read.key);
                }
                st.inflight.remove(&read.key);
            }
            if st.cache.len() >= 500 {
                st.cache.retain(|_, v| v.expires_at > now);
            }
        }

        for (read, result) in reads.into_iter().zip(results) {
            let (lock, cvar) = &*read.slot;
            let mut slot = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.done = true;
            slot.result = Some(result);
            cvar.notify_all();
        }
    }
}

impl PullRequestEntryReader for Arc<BatchedPullRequestReader> {
    fn read(
        &self,
        host: &str,
        entry: PullRequestQueryEntry,
        options: PullRequestReadOptions,
    ) -> Result<PullRequestEntryResult, GitHubApiError> {
        if options.cancel.as_ref().is_some_and(CancelToken::is_aborted) {
            return Err(GitHubApiError::Aborted);
        }
        let base_key = pull_request_entry_key(host, &entry);
        let key = match &options.version {
            Some(v) if !v.is_empty() => format!("{base_key}|{v}"),
            _ => base_key,
        };
        let slot = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !options.interactive && !options.fresh {
                let now = self.clock.now_ms();
                if let Some(cached) = st.cache.get(&key)
                    && cached.expires_at > now
                {
                    return Ok(cached.result.clone());
                }
            }
            if let Some(existing) = st.inflight.get(&key).cloned() {
                if options.interactive
                    && let Some(q) = st.queued.iter_mut().find(|q| q.key == key)
                {
                    q.interactive = true;
                }
                existing
            } else {
                let slot = Arc::new((Mutex::new(InflightSlot { done: false, result: None }), Condvar::new()));
                st.inflight.insert(key.clone(), Arc::clone(&slot));
                st.queued.push(QueuedRead {
                    host: host.to_owned(),
                    entry,
                    key,
                    operation: options.operation,
                    interactive: options.interactive,
                    slot: Arc::clone(&slot),
                });
                if !st.flush_scheduled {
                    st.flush_scheduled = true;
                    let reader = Arc::clone(self);
                    let delay = Duration::from_millis(self.window_ms);
                    thread::spawn(move || {
                        let gate = (Mutex::new(false), Condvar::new());
                        let guard = gate.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        drop(gate.1.wait_timeout(guard, delay));
                        reader.flush();
                    });
                }
                slot
            }
        };

        if let Some(cancel) = &options.cancel {
            let slot_cb = Arc::clone(&slot);
            cancel.on_abort(move || {
                let (_, cvar) = &*slot_cb;
                cvar.notify_all();
            });
        }

        let (lock, cvar) = &*slot;
        let mut guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !guard.done {
            if options.cancel.as_ref().is_some_and(CancelToken::is_aborted) {
                return Err(GitHubApiError::Aborted);
            }
            guard = cvar.wait(guard).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if options.cancel.as_ref().is_some_and(CancelToken::is_aborted) {
            return Err(GitHubApiError::Aborted);
        }
        Ok(guard.result.clone().unwrap_or(PullRequestEntryResult::Failed {
            status: None,
            message: "Aiden could not read pull requests from GitHub.".into(),
        }))
    }
}
