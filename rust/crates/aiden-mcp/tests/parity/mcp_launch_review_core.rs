//! port-of: main/services/mcp-launch-review-core.test.ts

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::launch_review::{McpLaunchReviewDependencies, approve_reviewed_mcp_launch, mcp_launch_review_text};
use aiden_mcp::secrets::{
    McpFieldSecretPlan, McpFieldSecretRecord, mcp_stdio_launch_fingerprint, plan_mcp_field_secrets,
    resolve_mcp_field_secrets, stage_mcp_field_secrets,
};
use aiden_mcp::server::{McpServer, McpTransport};
use async_trait::async_trait;

fn next_temp_id() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    u128::from(NEXT.fetch_add(1, Ordering::SeqCst))
}

fn plain() -> McpServer {
    McpServer {
        id: "pending".to_owned(),
        name: "Pending".to_owned(),
        enabled: true,
        transport: McpTransport::Stdio,
        command: Some("node".to_owned()),
        args: vec!["server.js".to_owned()],
        env: BTreeMap::from([
            ("NODE_OPTIONS".to_owned(), "--require /tmp/fixture.js".to_owned()),
            ("PATH".to_owned(), "/test/bin".to_owned()),
            ("TOKEN".to_owned(), "TEST_PRIVATE_VALUE".to_owned()),
        ]),
        ..McpServer::default()
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("aiden-mcp-review-{}-{}", std::process::id(), next_temp_id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Fixture {
    current: Mutex<McpServer>,
    record: McpFieldSecretRecord,
    sealed: McpServer,
    reviewed: Mutex<Vec<McpServer>>,
    approvals: McpStdioApprovalStore,
    file: PathBuf,
    seal_error: Mutex<Option<String>>,
    resolve_error: Mutex<Option<String>>,
    confirm: Mutex<Option<Box<dyn Fn(&McpServer) -> bool + Send>>>,
    confirm_action: Mutex<Option<String>>,
    resolve_calls: Mutex<usize>,
    resolve_after_first: Mutex<Option<McpServer>>,
    current_document: Mutex<bool>,
    _dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new();
        let mut next = 0u32;
        let plan = plan_mcp_field_secrets(&plain(), || {
            next += 1;
            format!("{next:032x}")
        })
        .unwrap();
        let staged = stage_mcp_field_secrets(None, &plan, || "f".repeat(32)).unwrap();
        let record = staged.record.clone().unwrap();
        let file = dir.0.join("config.json");
        std::fs::write(&file, aiden_json::to_string(&staged.server.to_value())).unwrap();
        let path = dir.0.join("approvals.json");
        let approvals = McpStdioApprovalStore::new(move || path.clone());
        Self {
            current: Mutex::new(staged.server.clone()),
            record,
            sealed: staged.server,
            reviewed: Mutex::new(Vec::new()),
            approvals,
            file,
            seal_error: Mutex::new(None),
            resolve_error: Mutex::new(None),
            confirm: Mutex::new(Some(Box::new(|_| true))),
            confirm_action: Mutex::new(None),
            resolve_calls: Mutex::new(0),
            resolve_after_first: Mutex::new(None),
            current_document: Mutex::new(true),
            _dir: dir,
        }
    }
}

#[async_trait]
impl McpLaunchReviewDependencies for Fixture {
    async fn seal(&self, _server_id: &str) -> Result<(), String> {
        match self.seal_error.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    async fn configured(&self, _server_id: &str) -> Option<McpServer> {
        Some(self.current.lock().unwrap().clone())
    }

    async fn resolve(&self, server: &McpServer) -> Result<McpServer, String> {
        if let Some(error) = self.resolve_error.lock().unwrap().clone() {
            return Err(error);
        }
        let call = {
            let mut calls = self.resolve_calls.lock().unwrap();
            *calls += 1;
            *calls
        };
        if call > 1
            && let Some(changed) = self.resolve_after_first.lock().unwrap().clone()
        {
            return Ok(changed);
        }
        resolve_mcp_field_secrets(server, Some(&self.record))
    }

    async fn confirm(&self, effective: &McpServer) -> bool {
        self.reviewed.lock().unwrap().push(effective.clone());
        // The person's own edit or a config change can land while they review.
        if let Some(action) = self.confirm_action.lock().unwrap().take() {
            match action.as_str() {
                "command" => {
                    let mut current = self.current.lock().unwrap();
                    *current = McpServer { command: Some("other".to_owned()), ..current.clone() };
                }
                "cancel" => return false,
                _ => {}
            }
        }
        let confirm = self.confirm.lock().unwrap().take();
        match confirm {
            Some(confirm) => confirm(effective),
            None => true,
        }
    }

    async fn approve(&self, server: &McpServer, shown: &str) -> Result<bool, String> {
        self.approvals.approve_shown(server, shown).await
    }

    fn is_current(&self) -> bool {
        *self.current_document.lock().unwrap()
    }
}

fn plan_of(fixture: &Fixture) -> McpFieldSecretPlan {
    plan_mcp_field_secrets(&plain(), || "0".repeat(32))
        .unwrap_or_else(|_| McpFieldSecretPlan { server: fixture.sealed.clone(), ..McpFieldSecretPlan::default() })
}

/// ts: pending env is absent from durable config, stays unapproved, and explicit review sees the exact effective launch
#[tokio::test]
async fn pending_env_is_absent_from_durable_config_stays_unapproved_and_explicit_review_sees_the_exact_effective_launch()
 {
    let fixture = Fixture::new();
    let _ = plan_of(&fixture);
    let bytes = std::fs::read_to_string(&fixture.file).unwrap();
    assert!(!bytes.contains("TEST_PRIVATE_VALUE"));
    assert!(!bytes.contains("--require /tmp/fixture.js"));
    assert!(!fixture.approvals.is_approved(&fixture.sealed).await);
    assert!(
        approve_reviewed_mcp_launch("pending", &mcp_stdio_launch_fingerprint(&fixture.sealed), &fixture).await.unwrap()
    );
    assert_eq!(fixture.reviewed.lock().unwrap()[0].env, plain().env);
    assert!(fixture.approvals.is_approved(&fixture.sealed).await);
    assert!(
        !fixture
            .approvals
            .is_approved(&McpServer { command: Some("other".to_owned()), ..fixture.sealed.clone() })
            .await
    );
}

/// ts: failed secret staging/publication, missing values and unresolved plaintext cannot grant launch
#[tokio::test]
async fn failed_secret_staging_publication_missing_values_and_unresolved_plaintext_cannot_grant_launch() {
    for failure in ["stage", "publish", "missing", "plaintext"] {
        let fixture = Fixture::new();
        if failure == "stage" || failure == "publish" {
            *fixture.seal_error.lock().unwrap() = Some(format!("{failure} failed"));
        }
        if failure == "missing" {
            *fixture.resolve_error.lock().unwrap() = Some("saved value missing".to_owned());
        }
        if failure == "plaintext" {
            *fixture.current.lock().unwrap() = plain();
        }
        let shown = if failure == "plaintext" {
            mcp_stdio_launch_fingerprint(&plain())
        } else {
            mcp_stdio_launch_fingerprint(&fixture.sealed)
        };
        let error = approve_reviewed_mcp_launch("pending", &shown, &fixture).await.unwrap_err();
        assert!(
            error.contains("failed") || error.contains("missing") || error.contains("secure storage"),
            "{failure}: {error}"
        );
        assert!(fixture.reviewed.lock().unwrap().is_empty());
        assert!(!fixture.approvals.is_approved(&fixture.sealed).await);
        assert!(!std::fs::read_to_string(&fixture.file).unwrap().contains("TEST_PRIVATE_VALUE"));
    }
}

/// ts: config, effective secret, document changes or cancellation during review never approve a stale launch
#[tokio::test]
async fn config_effective_secret_document_changes_or_cancellation_during_review_never_approve_a_stale_launch() {
    for change in ["command", "effective-env", "document", "cancel"] {
        let fixture = Fixture::new();
        match change {
            "command" => *fixture.confirm_action.lock().unwrap() = Some("command".to_owned()),
            "effective-env" => {
                // The stored secret an editor save is publishing changes while the person reviews.
                let changed = McpServer {
                    env: BTreeMap::from([("NODE_OPTIONS".to_owned(), "--require /tmp/changed.js".to_owned())]),
                    ..fixture.sealed.clone()
                };
                *fixture.resolve_after_first.lock().unwrap() = Some(changed);
            }
            "document" => *fixture.current_document.lock().unwrap() = false,
            "cancel" => *fixture.confirm_action.lock().unwrap() = Some("cancel".to_owned()),
            _ => {}
        }
        let operation =
            approve_reviewed_mcp_launch("pending", &mcp_stdio_launch_fingerprint(&fixture.sealed), &fixture).await;
        match change {
            "cancel" => assert!(operation.unwrap_err().contains("cancelled")),
            "document" => assert!(operation.unwrap_err().contains("no longer active")),
            "command" | "effective-env" => {
                assert_eq!(operation.unwrap(), false, "{change} never approves a stale launch")
            }
            _ => unreachable!(),
        }
        assert!(!fixture.approvals.is_approved(&fixture.sealed).await, "{change}");
    }

    // A command changed while the person reviews the launch never approves it.
    let fixture = Fixture::new();
    let staged = fixture.sealed.clone();
    *fixture.current.lock().unwrap() = McpServer { command: Some("other".to_owned()), ..staged.clone() };
    assert!(!approve_reviewed_mcp_launch("pending", &mcp_stdio_launch_fingerprint(&staged), &fixture).await.unwrap());
    assert!(!fixture.approvals.is_approved(&staged).await);
}

/// ts: effective launch review escapes control characters without truncating environment values
#[test]
fn effective_launch_review_escapes_control_characters_without_truncating_environment_values() {
    let mut unusual = plain();
    unusual.args = vec!["line\nbreak".to_owned(), "quote\"value".to_owned(), "visible\u{202e}hidden".to_owned()];
    unusual.env = BTreeMap::from([
        ("PATH".to_owned(), "/bin".to_owned()),
        ("NODE_OPTIONS".to_owned(), "--require x\n--inspect".to_owned()),
        ("TOKEN".to_owned(), "a".repeat(16_384)),
    ]);
    let text = mcp_launch_review_text(&unusual);
    let parsed: aiden_json::Value = aiden_json::parse(&text).unwrap();
    assert_eq!(parsed.get("command").and_then(aiden_json::Value::as_str), Some("node"));
    assert_eq!(
        parsed.get("args").cloned(),
        Some(aiden_json::Value::Array(unusual.args.iter().map(|arg| aiden_json::Value::from(arg.as_str())).collect()))
    );
    assert_eq!(
        parsed.get("env").and_then(|env| env.get("TOKEN")).and_then(aiden_json::Value::as_str),
        Some("a".repeat(16_384).as_str())
    );
    assert!(text.contains("line\\nbreak"));
    assert!(text.contains("visible\\u202ehidden"));
    assert!(!text.contains('\u{202e}'));
}

struct CredentialDeps {
    resolutions: Mutex<usize>,
}

#[async_trait]
impl aiden_mcp::credentials::McpConnectionCredentialDependencies for CredentialDeps {
    async fn is_launch_approved(&self, _server: &McpServer) -> bool {
        true
    }

    async fn is_mac_app_open(&self, _preset: &aiden_mcp::catalog::ConnectorCatalogEntry) -> bool {
        true
    }

    async fn resolve_field_secrets(&self, server: &McpServer) -> Result<McpServer, String> {
        *self.resolutions.lock().unwrap() += 1;
        Ok(server.clone())
    }

    async fn preset_key(&self, _server: &McpServer, _binding: &str) -> Option<String> {
        None
    }

    fn is_current(&self) -> bool {
        true
    }

    fn missing_key(&self, _preset_name: &str) -> String {
        "missing".to_owned()
    }
}

/// ts: configured stdio plaintext never reaches a transport even if an old launch was approved
#[tokio::test]
async fn configured_stdio_plaintext_never_reaches_a_transport_even_if_an_old_launch_was_approved() {
    let deps = CredentialDeps { resolutions: Mutex::new(0) };
    let error = aiden_mcp::credentials::resolve_mcp_connection_credentials(&plain(), &deps).await.unwrap_err();
    assert!(error.contains("secure storage"), "{error}");
    assert_eq!(*deps.resolutions.lock().unwrap(), 0);
}
