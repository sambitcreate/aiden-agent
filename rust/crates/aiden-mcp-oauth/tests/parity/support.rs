//! Shared fixtures: JSON literals, the in-memory encrypted store, counters and status sinks.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, PoisonError};

use aiden_json::Value;
use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens};
use aiden_mcp_oauth::store::{McpOAuthSessionSource, McpOAuthSessionStore, McpOAuthStoreError};

/// Parse a JSON literal (the TS fixtures' shape).
pub fn value(text: &str) -> Value {
    aiden_json::parse(text).unwrap_or_else(|error| panic!("invalid JSON fixture: {error}: {text}"))
}

/// A session holding `access` as its bearer token.
pub fn tokens(access: &str) -> McpOAuthSession {
    McpOAuthSession {
        tokens: Some(OAuthTokens {
            access_token: access.to_owned(),
            token_type: "Bearer".to_owned(),
            ..OAuthTokens::default()
        }),
        ..McpOAuthSession::default()
    }
}

/// The in-memory encrypted store the cache and provider tests use: ciphertext is `enc:<json>`,
/// reads and decrypts are counted, and a read can be held to test an in-flight invalidation.
#[derive(Debug, Default)]
pub struct MemoryStore {
    file: Mutex<BTreeMap<String, String>>,
    reads: AtomicUsize,
    decrypts: AtomicUsize,
    unreadable: AtomicBool,
    locked: AtomicBool,
    hold: Mutex<Option<Receiver<()>>>,
}

impl MemoryStore {
    /// A store from `(id, session)` pairs.
    pub fn with_sessions(entries: &[(&str, McpOAuthSession)]) -> Self {
        let store = Self::default();
        for (id, session) in entries {
            store.write(id, session);
        }
        store
    }

    /// `write(id, session)`.
    pub fn write(&self, id: &str, session: &McpOAuthSession) {
        self.file
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned(), format!("enc:{}", session.to_json_text()));
    }

    /// `reads()`.
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// `decrypts()`.
    pub fn decrypts(&self) -> usize {
        self.decrypts.load(Ordering::SeqCst)
    }

    /// `setUnreadable`.
    pub fn set_unreadable(&self, unreadable: bool) {
        self.unreadable.store(unreadable, Ordering::SeqCst);
    }

    /// `setLocked`.
    pub fn set_locked(&self, locked: bool) {
        self.locked.store(locked, Ordering::SeqCst);
    }

    /// `holdNextRead`: the next `read_map` snapshots the file now but returns only once the
    /// returned sender is dropped.
    pub fn hold_next_read(&self) -> std::sync::mpsc::Sender<()> {
        let (sender, receiver) = channel();
        *self.hold.lock().unwrap_or_else(PoisonError::into_inner) = Some(receiver);
        sender
    }
}

impl McpOAuthSessionSource for MemoryStore {
    fn read_map(&self) -> Result<BTreeMap<String, String>, McpOAuthStoreError> {
        if self.unreadable.load(Ordering::SeqCst) {
            self.reads.fetch_add(1, Ordering::SeqCst);
            return Err(McpOAuthStoreError::plain("EACCES"));
        }
        let snapshot = self.file.lock().unwrap_or_else(PoisonError::into_inner).clone();
        // Counted only once the snapshot exists: a test that waits for `reads() > 0` and then
        // writes must not race the snapshot it is holding.
        self.reads.fetch_add(1, Ordering::SeqCst);
        let held = self.hold.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(receiver) = held {
            let _received: Result<(), _> = receiver.recv();
        }
        Ok(snapshot)
    }

    fn decrypt(&self, ciphertext: &str) -> Result<McpOAuthSession, McpOAuthStoreError> {
        self.decrypts.fetch_add(1, Ordering::SeqCst);
        if self.locked.load(Ordering::SeqCst) {
            return Err(McpOAuthStoreError::plain("keychain locked"));
        }
        let text = ciphertext.strip_prefix("enc:").unwrap_or(ciphertext);
        McpOAuthSession::from_json_text(text).map_err(McpOAuthStoreError::plain)
    }
}

impl McpOAuthSessionStore for MemoryStore {
    fn get(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError> {
        if !is_current() {
            return Err(McpOAuthStoreError::plain(
                "MCP OAuth credentials changed while this operation was in progress.",
            ));
        }
        let ciphertext = {
            let file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
            file.get(server_id).cloned()
        };
        match ciphertext {
            None => Ok(McpOAuthSession::default()),
            Some(ciphertext) => self.decrypt(&ciphertext),
        }
    }

    fn set(
        &self,
        server_id: &str,
        session: &McpOAuthSession,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        if !is_current() {
            return Err(McpOAuthStoreError::plain(
                "MCP OAuth credentials changed while this operation was in progress.",
            ));
        }
        self.write(server_id, session);
        Ok(())
    }

    fn clear_all(&self, _is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.file.lock().unwrap_or_else(PoisonError::into_inner).clear();
        Ok(())
    }

    fn clear(&self, server_id: &str, is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        if !is_current() {
            return Err(McpOAuthStoreError::plain(
                "MCP OAuth credentials changed while this operation was in progress.",
            ));
        }
        self.file.lock().unwrap_or_else(PoisonError::into_inner).remove(server_id);
        Ok(())
    }

    fn update(
        &self,
        server_id: &str,
        mutate: &mut dyn FnMut(&McpOAuthSession) -> Option<McpOAuthSession>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), McpOAuthStoreError> {
        if !is_current() {
            return Err(McpOAuthStoreError::plain(
                "MCP OAuth credentials changed while this operation was in progress.",
            ));
        }
        let current = self.get(server_id, is_current)?;
        if let Some(next) = mutate(&current) {
            self.write(server_id, &next);
        }
        Ok(())
    }
}

/// An HTTP client backed by a closure, for canned discovery/registration/token responses.
pub struct ClosureHttp<F>(pub F);

impl<F> aiden_mcp_oauth::http::HttpClient for ClosureHttp<F>
where
    F: Fn(
            &aiden_mcp_oauth::http::HttpRequest,
        ) -> Result<aiden_mcp_oauth::http::HttpResponse, aiden_mcp_oauth::client::McpOAuthFailure>
        + Send
        + Sync,
{
    fn send(
        &self,
        request: &aiden_mcp_oauth::http::HttpRequest,
    ) -> Result<aiden_mcp_oauth::http::HttpResponse, aiden_mcp_oauth::client::McpOAuthFailure> {
        (self.0)(request)
    }
}

/// Loopback tests pick a free port and bind it themselves, so they run one at a time. A test that
/// spawns a child process takes the same lock: on macOS a socket gets `FD_CLOEXEC` only after it is
/// created, so a concurrent spawn (`aiden_testkit::repo_path` runs `git ls-files`) can inherit a
/// listening socket and keep its port bound until the child exits.
pub fn sockets_and_spawns() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
