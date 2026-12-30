//! `main/services/mcp-stdio-approvals.ts`: main-owned approvals for local (stdio) MCP servers.
//!
//! A stdio server runs its command only when its exact launch fingerprint (command, arguments,
//! env names and value hashes) was approved on this device. A server added or changed by editing
//! `config.json` by hand stays unapproved and never runs.

use std::collections::BTreeMap;

use indexmap::IndexMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_fs::durable::{WriteAtomic, WriteJson, write_json_atomic};
use aiden_json::{Object, Value};

use crate::secrets::mcp_stdio_launch_fingerprint;
use crate::server::{McpServer, McpTransport};

const MAX_APPROVALS: usize = 256;
/// The configured launch plus editor saves whose publication is not confirmed yet.
const MAX_PER_SERVER: usize = 4;

/// `McpStdioApprovalRequiredError`: the error copy Settings shows for an unapproved server.
pub fn mcp_stdio_approval_required(server_name: &str) -> String {
    format!(
        "“{server_name}” was added outside Aiden. Approve it in Settings → Skills & Connectors → Connectors before it can run."
    )
}

/// Server id → approved launch fingerprints, oldest first (`Approvals`). Server ids keep the
/// file's order and a (re)approval moves its server to the end, as the TS `Map` does, so the
/// `MAX_APPROVALS` cap drops the least recently approved servers.
type Approvals = IndexMap<String, Vec<String>>;

fn is_fingerprint(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn parse(text: &str) -> Result<Approvals, String> {
    let value: Value = aiden_json::parse(text).map_err(|_| "Invalid MCP stdio approvals.".to_owned())?;
    let valid_envelope = value.is_object()
        && value.get("version").and_then(Value::as_f64) == Some(1.0)
        && value.get("approved").is_some_and(Value::is_object);
    if !valid_envelope {
        return Err("Invalid MCP stdio approvals.".to_owned());
    }
    let mut result = Approvals::new();
    if let Some(approved) = value.get("approved").and_then(Value::as_object) {
        for (id, entry) in approved.iter() {
            let list: Vec<&Value> = match entry {
                Value::Array(items) => items.iter().collect(),
                other => vec![other],
            };
            let mut fingerprints: Vec<String> = list
                .into_iter()
                .filter_map(Value::as_str)
                .filter(|text| is_fingerprint(text))
                .map(str::to_owned)
                .collect();
            if fingerprints.len() > MAX_PER_SERVER {
                fingerprints = fingerprints.split_off(fingerprints.len() - MAX_PER_SERVER);
            }
            if !fingerprints.is_empty() {
                result.insert(id.clone(), fingerprints);
            }
        }
    }
    Ok(result)
}

/// `McpStdioApprovalStore`.
pub struct McpStdioApprovalStore {
    file: Box<dyn Fn() -> PathBuf + Send + Sync>,
    tail: Arc<tokio::sync::Mutex<()>>,
}

impl McpStdioApprovalStore {
    /// A store rooted at `file()`.
    pub fn new(file: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self { file: Box::new(file), tail: Arc::new(tokio::sync::Mutex::new(())) }
    }

    fn read(&self) -> Approvals {
        // Missing or unreadable approvals approve nothing (fail closed).
        std::fs::read_to_string((self.file)()).ok().and_then(|text| parse(&text).ok()).unwrap_or_default()
    }

    fn write(&self, approved: &Approvals) -> Result<(), String> {
        let path = (self.file)();
        let entries: Vec<(&String, &Vec<String>)> =
            approved.iter().skip(approved.len().saturating_sub(MAX_APPROVALS)).collect();
        let mut object = Object::new();
        for (id, fingerprints) in entries {
            object.insert(
                id.clone(),
                Value::Array(fingerprints.iter().map(|fingerprint| Value::from(fingerprint.as_str())).collect()),
            );
        }
        let mut root = Object::new();
        root.insert("version".to_owned(), Value::Number(1.0));
        root.insert("approved".to_owned(), Value::Object(object));
        write_json_atomic(
            &path,
            &Value::Object(root),
            WriteJson {
                space: Some(2),
                trailing_newline: false,
                write: WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() },
            },
        )
        .map_err(|error| error.to_string())
    }

    fn same_list(left: Option<&Vec<String>>, right: &[String]) -> bool {
        left.is_some_and(|left| left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a == b))
    }

    /// Non-stdio servers need no approval.
    pub async fn is_approved(&self, server: &McpServer) -> bool {
        if server.transport != McpTransport::Stdio {
            return true;
        }
        let _guard = self.tail.lock().await;
        let fingerprint = mcp_stdio_launch_fingerprint(server);
        self.read().get(&server.id).is_some_and(|list| list.contains(&fingerprint))
    }

    /// [`Self::is_approved`] from the file as it is now, without waiting for a write in progress
    /// (every write replaces the file atomically).
    pub fn is_approved_now(&self, server: &McpServer) -> bool {
        server.transport != McpTransport::Stdio
            || self.read().get(&server.id).is_some_and(|list| list.contains(&mcp_stdio_launch_fingerprint(server)))
    }

    /// Approve exactly this launch, replacing the server's other approvals.
    pub async fn approve(&self, server: &McpServer) -> Result<(), String> {
        if server.transport != McpTransport::Stdio {
            return Ok(());
        }
        let _guard = self.tail.lock().await;
        let mut approved = self.read();
        let next = vec![mcp_stdio_launch_fingerprint(server)];
        if Self::same_list(approved.get(&server.id), &next) {
            return Ok(());
        }
        approved.shift_remove(&server.id);
        approved.insert(server.id.clone(), next);
        self.write(&approved)
    }

    /// Approve this launch alongside the server's current approvals.
    pub async fn approve_alongside(&self, server: &McpServer) -> Result<(), String> {
        if server.transport != McpTransport::Stdio {
            return Ok(());
        }
        let _guard = self.tail.lock().await;
        let mut approved = self.read();
        let fingerprint = mcp_stdio_launch_fingerprint(server);
        if approved.get(&server.id).is_some_and(|existing| existing.contains(&fingerprint)) {
            return Ok(());
        }
        let mut existing = approved.shift_remove(&server.id).unwrap_or_default();
        existing.push(fingerprint);
        if existing.len() > MAX_PER_SERVER {
            existing = existing.split_off(existing.len() - MAX_PER_SERVER);
        }
        approved.insert(server.id.clone(), existing);
        self.write(&approved)
    }

    /// Keep only the approval of `configured`, and only if it was already approved.
    pub async fn retain_only(&self, server_id: &str, configured: Option<&McpServer>) -> Result<(), String> {
        let _guard = self.tail.lock().await;
        let mut approved = self.read();
        let Some(existing) = approved.get(server_id).cloned() else {
            return Ok(());
        };
        let keep = configured
            .filter(|server| server.id == server_id && server.transport == McpTransport::Stdio)
            .map(mcp_stdio_launch_fingerprint);
        match keep {
            Some(keep) if existing.contains(&keep) => {
                if Self::same_list(Some(&existing), std::slice::from_ref(&keep)) {
                    return Ok(());
                }
                approved.insert(server_id.to_owned(), vec![keep]);
            }
            _ => {
                approved.shift_remove(server_id);
            }
        }
        self.write(&approved)
    }

    /// Approve `server` only if it still has the fingerprint the user was shown.
    pub async fn approve_shown(&self, server: &McpServer, shown_fingerprint: &str) -> Result<bool, String> {
        if server.transport != McpTransport::Stdio || mcp_stdio_launch_fingerprint(server) != shown_fingerprint {
            return Ok(false);
        }
        self.approve(server).await?;
        Ok(true)
    }

    /// Forget every approval for `server_id`.
    pub async fn forget(&self, server_id: &str) -> Result<(), String> {
        let _guard = self.tail.lock().await;
        let mut approved = self.read();
        if approved.shift_remove(server_id).is_none() {
            return Ok(());
        }
        self.write(&approved)
    }
}

/// Publish a saved record together with its launch approval (`publishWithLaunchApproval`).
pub async fn publish_with_launch_approval<P, Fut>(
    approvals: &McpStdioApprovalStore,
    staged: &McpServer,
    approve: bool,
    publish: P,
) -> Result<McpServer, String>
where
    P: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<McpServer, String>>,
{
    if approve {
        approvals.approve_alongside(staged).await?;
    }
    let saved = publish().await?;
    approvals.retain_only(&staged.id, Some(&saved)).await?;
    Ok(saved)
}

/// Serialize helper used by callers that must hold the store lock across their own work.
pub fn store_lock(store: &McpStdioApprovalStore) -> Arc<tokio::sync::Mutex<()>> {
    store.tail.clone()
}

/// The approvals file path inside an application-support folder.
pub fn mcp_stdlib_approvals_path(app_support: &Path) -> PathBuf {
    app_support.join("mcp-stdio-approvals.json")
}

/// A poisoned-mutex-free clone of the approvals map (tests and diagnostics).
pub fn approvals_snapshot(store: &McpStdioApprovalStore) -> BTreeMap<String, Vec<String>> {
    store.read().into_iter().collect()
}
