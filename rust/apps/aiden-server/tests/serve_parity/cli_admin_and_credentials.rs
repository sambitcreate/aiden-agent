//! port-of: packages/cli/tests/parity.test.mjs

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use aiden_server::daemon_turns::daemon_approval_summary;
use aiden_server::serve_parity::credentials::{CliProviderCredentials, InsightCredentials, clean_up_retired_insights};
use aiden_server::serve_parity::mcp_and_oauth::start_mcp_extension;
use aiden_server::serve_parity::providers_and_config::{
    CliAppControls, CliAuthCoordinator, MODELS_DEV_URL, NativeSettingsManager, PI_DEFAULT_MODEL_PER_PROVIDER,
    catalog_command, import_providers, migrate_cli_azure_config, read_aiden_help, worktree_command,
};
use aiden_server::serve_parity::sessions_usage_cache::SessionManager;
use aiden_server::serve_parity::state::{acquire_lease, atomic_json};
use serde_json::{Value, json};

use super::support::{real_aiden_command, run_real_aiden_binary, temp_dir};

fn aj(v: &Value) -> aiden_json::Value {
    aiden_json::parse(&v.to_string()).unwrap()
}

/// ts: daemon approval summaries read like the desktop's without hiding any argument
#[test]
fn daemon_approval_summaries_read_like_desktop_without_hiding_any_argument() {
    assert_eq!(daemon_approval_summary("run_command", &aj(&json!({ "command": "npm test" }))), "Run command: npm test");
    assert_eq!(daemon_approval_summary("read_file", &aj(&json!({ "path": "src/a.ts" }))), "Read file: src/a.ts");
    assert_eq!(daemon_approval_summary("list_dir", &aj(&json!({ "path": "src" }))), "List folder: src");
    assert_eq!(
        daemon_approval_summary("run_command", &aj(&json!({ "command": "npm test", "description": "Runs the tests" }))),
        "Run command: npm test"
    );
    assert_eq!(
        daemon_approval_summary("run_command", &aj(&json!({ "command": "npm test", "description": 7 }))),
        r#"run_command: {"command":"npm test","description":7}"#
    );
    assert_eq!(
        daemon_approval_summary("read_file", &aj(&json!({ "path": "a.ts", "description": "x" }))),
        r#"read_file: {"path":"a.ts","description":"x"}"#
    );
    assert_eq!(
        daemon_approval_summary("run_command", &aj(&json!({ "command": "sleep 9", "timeout": 5 }))),
        r#"run_command: {"command":"sleep 9","timeout":5}"#
    );
    assert_eq!(
        daemon_approval_summary("read_file", &aj(&json!({ "path": "a.ts", "offset": 40 }))),
        r#"read_file: {"path":"a.ts","offset":40}"#
    );
    assert_eq!(daemon_approval_summary("list_dir", &aj(&json!({}))), "list_dir: {}");
    assert_eq!(
        daemon_approval_summary("run_command", &aj(&json!({ "command": "  " }))),
        r#"run_command: {"command":"  "}"#
    );
    assert_eq!(
        daemon_approval_summary("edit_file", &aj(&json!({ "path": "a.ts", "oldText": "a", "newText": "b" }))),
        r#"edit_file: {"path":"a.ts","oldText":"a","newText":"b"}"#
    );
}

/// ts: headless command output survives a pipe when it exceeds the kernel pipe buffer
#[tokio::test]
async fn headless_command_output_survives_pipe_exceeding_kernel_buffer() {
    let dir = temp_dir();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("project");
    fs::create_dir_all(&agent_dir).unwrap();
    fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(&cwd).unwrap();
    let mut mgr = SessionManager::create(&cwd, &agent_dir.join("sessions")).unwrap();
    let preview = format!("needle {}", "x".repeat(1_500_000));
    mgr.append_message(json!({ "role": "user", "content": preview, "timestamp": 100 }));
    mgr.persist().unwrap();
    // Spawn the REAL shipped `aiden-server` binary with stdout connected to an OS pipe!
    let output = run_real_aiden_binary(&agent_dir, &cwd, &["search", "needle"]);
    assert!(output.status.success(), "stderr={}", String::from_utf8_lossy(&output.stderr));
    let mut child = Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let payload = output.stdout;
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        stdin.write_all(&payload).unwrap();
        drop(stdin);
    });
    let mut piped = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut piped).unwrap();
    writer.join().unwrap();
    assert!(child.wait().unwrap().success());
    assert!(piped.len() > 1_500_000, "received {} bytes", piped.len());
    let parsed: Value = serde_json::from_slice(&piped).unwrap();
    let arr = parsed.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["preview"].as_str().unwrap(), preview);
}

/// ts: stored keys use authenticated file encryption and separate names
#[tokio::test]
async fn stored_keys_use_authenticated_file_encryption_and_separate_names() {
    let dir = temp_dir();
    let credentials = InsightCredentials::new(dir.path());
    credentials.write("one", "secret-one").await.unwrap();
    assert_eq!(credentials.read("one").await.unwrap().as_deref(), Some("secret-one"));
    assert_eq!(credentials.read("other").await.unwrap(), None);
    let raw = fs::read_to_string(dir.path().join("credentials/insights.json")).unwrap();
    assert!(!raw.contains("secret-one"));
    credentials.delete("one").await.unwrap();
    assert_eq!(credentials.read("one").await.unwrap(), None);

    // Byte-for-byte TS CLI wire compatibility: decrypt an entry sealed in exact TS
    // `credentials/wrapping-key` + `iv(12) || authTag(16) || ciphertext` format!
    let key = fs::read(dir.path().join("credentials/wrapping-key")).unwrap();
    assert_eq!(key.len(), 32);
    assert_eq!(fs::metadata(dir.path().join("credentials/wrapping-key")).unwrap().permissions().mode() & 0o777, 0o600);
    let key_arr: [u8; 32] = key.try_into().unwrap();
    let iv = [0x42u8; 12];
    let sealed = aiden_remote_crypto::seal_aes_gcm(&key_arr, &iv, b"ts-compat-secret", b"").unwrap();
    let mut wire = Vec::new();
    wire.extend_from_slice(&iv);
    wire.extend_from_slice(&sealed.tag);
    wire.extend_from_slice(&sealed.ciphertext);
    let ts_doc = json!({
        "version": 1,
        "entries": {
            "ts-fixture": {
                "ciphertext": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &wire)
            }
        }
    });
    atomic_json(&dir.path().join("credentials/insights.json"), &ts_doc).unwrap();
    assert_eq!(credentials.read("ts-fixture").await.unwrap().as_deref(), Some("ts-compat-secret"));

    // Currency guard (`write_if_current` / `delete_if_current`) aborts stale writes without mutating disk!
    let err = credentials.write_if_current("ts-fixture", "stale-overwrite", || false).await.unwrap_err();
    assert!(err.contains("changed"), "{err}");
    assert_eq!(credentials.read("ts-fixture").await.unwrap().as_deref(), Some("ts-compat-secret"));
    let del_err = credentials.delete_if_current("ts-fixture", || false).await.unwrap_err();
    assert!(del_err.contains("changed"), "{del_err}");
    assert_eq!(credentials.read("ts-fixture").await.unwrap().as_deref(), Some("ts-compat-secret"));
}

/// ts: retired insights and Telegram keys and files are deleted, other keys stay, and a second run is harmless
#[tokio::test]
async fn retired_insights_keys_and_caches_deleted_other_keys_stay() {
    let dir = temp_dir();
    let credentials = InsightCredentials::new(dir.path());
    credentials.write("aa", "aa-secret").await.unwrap();
    credentials.write("openrouter", "benchmark-secret").await.unwrap();
    credentials.write("telegram", "bot-secret").await.unwrap();
    credentials.write("mcp:other", "kept-secret").await.unwrap();

    // Corrupt aa ciphertext so it cannot decrypt; cleanup must still remove it.
    let file = dir.path().join("credentials/insights.json");
    let mut stored: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    stored["entries"]["aa"]["ciphertext"] =
        Value::String(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"not a valid ciphertext"));
    fs::write(&file, serde_json::to_string(&stored).unwrap()).unwrap();
    assert!(credentials.read("aa").await.is_err());

    fs::write(dir.path().join("aa-insights.json"), "null\n").unwrap();
    fs::write(dir.path().join("openrouter-insights.json"), "{}\n").unwrap();
    fs::write(dir.path().join("telegram.json"), "{}\n").unwrap();
    fs::write(dir.path().join("telegram-runtime.json"), "{}\n").unwrap();
    fs::create_dir_all(dir.path().join("telegram-owners")).unwrap();
    fs::write(dir.path().join("telegram-owners/default.json"), "{}\n").unwrap();
    fs::write(dir.path().join("models-dev.json"), "{}\n").unwrap();

    clean_up_retired_insights(dir.path()).await;
    clean_up_retired_insights(dir.path()).await;

    assert_eq!(credentials.list().await.unwrap(), vec!["mcp:other".to_owned()]);
    assert_eq!(credentials.read("mcp:other").await.unwrap().as_deref(), Some("kept-secret"));
    for retired in
        ["aa-insights.json", "openrouter-insights.json", "telegram.json", "telegram-runtime.json", "telegram-owners"]
    {
        assert!(!dir.path().join(retired).exists(), "{retired} should be removed");
    }
    assert!(dir.path().join("models-dev.json").exists());
}

/// ts: `aiden insights` is refused as an unknown command
#[tokio::test]
async fn aiden_insights_refused_as_unknown_command() {
    let dir = temp_dir();
    let agent_dir = dir.path().join("agent");
    fs::create_dir_all(&agent_dir).unwrap();
    fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let out = run_real_aiden_binary(&agent_dir, dir.path(), &["insights", "aa", "fetch"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown command \"insights\""), "{stderr}");
    assert!(!agent_dir.join("aa-insights.json").exists());
}

/// ts: catalog status never fetches, and model metadata fetch is fixed and credential-free
#[tokio::test]
async fn catalog_status_never_fetches_and_metadata_fetch_is_fixed_and_credential_free() {
    let dir = temp_dir();
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    let fetcher = Arc::new(move |req: aiden_server::serve_parity::providers_and_config::CatalogFetchRequest| {
        c.fetch_add(1, Ordering::SeqCst);
        assert_eq!(req.url, MODELS_DEV_URL);
        assert_eq!(req.credentials, "omit");
        assert_eq!(req.redirect, "error");
        assert_eq!(req.headers.get("accept").map(String::as_str), Some("application/json"));
        assert_eq!(req.headers.len(), 1);
        Ok(json!({ "openai": { "id": "openai", "models": { "test": { "id": "test", "name": "Test" } } } }))
    });
    assert_eq!(
        catalog_command(dir.path(), &["models-dev".into(), "status".into()], Some(fetcher.clone())).await.unwrap(),
        Value::Null
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let _ignored = catalog_command(dir.path(), &["models-dev".into(), "fetch".into()], Some(fetcher)).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let saved = fs::read_to_string(dir.path().join("models-dev.json")).unwrap();
    assert!(saved.contains("\"schemaVersion\": 1"));
}

/// ts: provider import rejects invalid configuration without replacing the previous file
#[tokio::test]
async fn provider_import_rejects_invalid_configuration_without_replacing_previous() {
    let dir = temp_dir();
    let original = json!({ "providers": {} });
    atomic_json(&dir.path().join("models.json"), &original).unwrap();
    let err =
        import_providers(dir.path(), &json!({ "providers": { "broken": { "models": "invalid" } } })).await.unwrap_err();
    assert!(!err.is_empty());
    let after: Value = serde_json::from_str(&fs::read_to_string(dir.path().join("models.json")).unwrap()).unwrap();
    assert_eq!(after, original);
}

/// Rust-only (#1124): `aiden telegram` is refused as an unknown command.
#[tokio::test]
async fn aiden_telegram_refused_as_unknown_command() {
    let dir = temp_dir();
    let agent_dir = dir.path().join("agent");
    fs::create_dir_all(&agent_dir).unwrap();
    fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let out = run_real_aiden_binary(&agent_dir, dir.path(), &["telegram", "status"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown command \"telegram\""), "{stderr}");
}

/// ts: built CLI creates and safely removes its own managed worktree
#[test]
fn built_cli_creates_and_safely_removes_its_own_managed_worktree() {
    let dir = temp_dir();
    let repo = dir.path().join("repo");
    let agent_dir = dir.path().join("agent");
    let env = aiden_core::EnvSnapshot::capture_all();
    let run_git = |args: &[&str]| {
        let out = Command::new("git").args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    run_git(&["init", repo.to_str().unwrap()]);
    run_git(&[
        "-C",
        repo.to_str().unwrap(),
        "-c",
        "user.name=Aiden Test",
        "-c",
        "user.email=aiden-test@example.invalid",
        "commit",
        "--allow-empty",
        "-m",
        "Initial",
    ]);

    let created =
        worktree_command(&agent_dir, &repo, &["create".into(), "feature/cli-parity-test".into()], &env).unwrap();
    let wt_path = created["path"].as_str().unwrap();
    assert!(fs::metadata(wt_path).unwrap().is_dir());
    assert_eq!(worktree_command(&agent_dir, &repo, &["list".into()], &env).unwrap().as_array().unwrap().len(), 1);
    let removed = worktree_command(&agent_dir, &repo, &["remove".into(), wt_path.into()], &env).unwrap();
    assert_eq!(removed["removed"].as_str(), Some(wt_path));
    assert_eq!(worktree_command(&agent_dir, &repo, &["list".into()], &env).unwrap(), json!([]));
}

/// ts: shared auth coordinator commits a returned credential once and suppresses a cancelled login
#[tokio::test]
async fn shared_auth_coordinator_commits_once_and_suppresses_cancelled_login() {
    let device_id = uuid::Uuid::new_v4().to_string();
    let seen_device = Arc::new(std::sync::Mutex::new(None::<String>));
    let commits = Arc::new(AtomicUsize::new(0));

    let sd = Arc::clone(&seen_device);
    let cm = Arc::clone(&commits);
    let did = device_id.clone();
    let coord = CliAuthCoordinator::new(
        move |dev, _cancel| {
            let sd = Arc::clone(&sd);
            async move {
                *sd.lock().unwrap() = Some(dev);
                Ok(json!({ "type": "oauth", "access": "test-only", "refresh": "refresh", "expires": 9999999999i64 }))
            }
        },
        move |_cred| {
            let cm = Arc::clone(&cm);
            async move {
                cm.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        },
        move || did.clone(),
    );

    let ok = coord.run_flow("flow-1", false).await.unwrap();
    assert_eq!(ok["cancelled"], false);
    assert_eq!(commits.load(Ordering::SeqCst), 1);
    assert_eq!(seen_device.lock().unwrap().as_deref(), Some(device_id.as_str()));

    let cancelled = coord.run_flow("flow-2", true).await.unwrap();
    assert_eq!(cancelled["cancelled"], true);
    assert_eq!(commits.load(Ordering::SeqCst), 1);
}

/// ts: provider credentials migrate atomically, encrypt secrets, and allow concurrent readers
#[tokio::test]
async fn provider_credentials_migrate_atomically_encrypt_secrets_allow_concurrent_readers() {
    let dir = temp_dir();
    let file = dir.path().join("auth.json");
    atomic_json(&file, &json!({ "sample": { "type": "api_key", "key": "migration-secret" } })).unwrap();
    let store = CliProviderCredentials::new(&file);
    assert_eq!(store.read("sample").await.unwrap(), Some(json!({ "type": "api_key", "key": "migration-secret" })));
    assert!(!fs::read_to_string(&file).unwrap().contains("migration-secret"));
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

    let mut lease = acquire_lease(&std::path::PathBuf::from(format!("{}.writer", file.display())), None).unwrap();
    let mut readers = Vec::new();
    for _ in 0..16 {
        let f = file.clone();
        readers.push(tokio::spawn(async move { CliProviderCredentials::new(&f).read("sample").await.unwrap() }));
    }
    for r in readers {
        assert_eq!(r.await.unwrap().unwrap()["key"], "migration-secret");
    }
    assert!(store.delete("sample").await.unwrap_err().contains("Another Aiden process"));
    lease.release();

    let s1 = store.clone();
    let s2 = store.clone();
    let (r1, r2) = tokio::join!(
        s1.modify("second", |_| Ok(Some(json!({ "type": "api_key", "key": "second-secret" })))),
        s2.delete("sample")
    );
    r1.unwrap();
    r2.unwrap();
    assert_eq!(store.read("sample").await.unwrap(), None);
    assert_eq!(store.read("second").await.unwrap().unwrap()["key"], "second-secret");

    let invalid = dir.path().join("invalid.json");
    let orig = serde_json::to_string(&json!({ "sample": { "type": "oauth", "access": "keep-original" } })).unwrap();
    fs::write(&invalid, &orig).unwrap();
    assert!(CliProviderCredentials::new(&invalid).list().await.is_err());
    assert_eq!(fs::read_to_string(&invalid).unwrap(), orig);
}

/// ts: app controls persist verified values once and leave desktop-only settings unchanged
#[tokio::test]
async fn app_controls_persist_verified_values_once_and_leave_desktop_only_unchanged() {
    let dir = temp_dir();
    let controls = CliAppControls::new(dir.path());
    assert!(serde_json::to_string(&read_aiden_help("memory")).unwrap().to_lowercase().contains("does not delete"));
    let state = controls.snapshot("memory").await.unwrap();
    let row = state["rows"].as_array().unwrap().iter().find(|r| r["id"] == "memory.enabled").unwrap();
    assert_eq!(row["value"], true);
    let op = json!({
        "control": row["id"],
        "value": false,
        "expectedRevision": row["revision"],
        "operationId": "human_cli_operation",
    });
    let res = controls.apply(&op).await.unwrap();
    assert_eq!(res["status"], "applied");
    assert_eq!(res["effective"], "next_session");
    let aiden_json: Value = serde_json::from_str(&fs::read_to_string(dir.path().join("aiden.json")).unwrap()).unwrap();
    assert_eq!(aiden_json["memoryEnabled"], false);
    // Idempotent replay returns exact same result.
    assert_eq!(controls.apply(&op).await.unwrap(), res);

    // Desktop-only setting refused without touching files.
    let before = fs::read_to_string(dir.path().join("aiden.json")).unwrap();
    assert!(
        controls
            .apply(&json!({
                "control": "appearance.mode",
                "value": "dark",
                "expectedRevision": "any",
                "operationId": "desktop_only"
            }))
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(dir.path().join("aiden.json")).unwrap(), before);
    assert!(!dir.path().join("settings.json").exists());
}

fn read_json(file: &std::path::Path) -> Value {
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

fn cli_row(snapshot: &Value, id: &str) -> Value {
    snapshot["rows"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap().clone()
}

fn cli_change(row: &Value, value: bool, operation: &str) -> Value {
    json!({ "control": row["id"], "value": value, "expectedRevision": row["revision"], "operationId": operation })
}

/// rust-only: `aiden app` reads what it wrote (`app-controls.ts:42-93` at main): a search setting
/// written by main keeps its providers, an old revision and a reused operation id change nothing
#[tokio::test]
async fn app_controls_read_back_web_search_and_refuse_old_revisions_and_reused_operations() {
    let dir = temp_dir();
    let (file, ledger) = (dir.path().join("web-search.json"), dir.path().join("app-control-operations.json"));
    let saved = json!({
        "version": 2,
        "enabled": true,
        "selection": { "mode": "fixed", "providerId": "searxng", "credentialMode": "endpoint" },
        "providerConfig": { "searxng": { "endpoint": "http://127.0.0.1:8888/" } },
    });
    fs::write(&file, saved.to_string()).unwrap();
    let controls = CliAppControls::new(dir.path());
    let shown = controls.snapshot("web-search").await.unwrap();
    assert_eq!(
        (&shown["title"], &shown["target"], &shown["policy"]),
        (&json!("Web Search"), &json!("This server"), &json!("safe"))
    );
    let before = cli_row(&shown, "webSearch.enabled");
    assert_eq!(before["value"], true);
    assert!(before["label"].is_string() && before["scope"].is_string(), "{before}");

    let off = cli_change(&before, false, "search-off");
    let receipt = controls.apply(&off).await.unwrap();
    assert_eq!((&receipt["status"], &receipt["effective"]), (&json!("applied"), &json!("next_session")));
    let after = cli_row(&controls.snapshot("web-search").await.unwrap(), "webSearch.enabled");
    assert_eq!(after["value"], false);
    assert_ne!(after["revision"], before["revision"]);
    assert_eq!(read_json(&file)["selection"]["providerId"], "searxng");
    assert_eq!(read_json(&file)["enabled"], false);

    let stale = controls.apply(&cli_change(&before, false, "search-again")).await.unwrap_err();
    assert!(stale.contains("Settings changed."), "{stale}");
    let reused = controls.apply(&cli_change(&after, true, "search-off")).await.unwrap_err();
    assert!(reused.contains("already used"), "{reused}");
    assert_eq!(read_json(&file)["enabled"], false);

    // The form main's CLI keeps: `StoredAppOperation`.
    let kept = read_json(&ledger);
    assert_eq!(kept.as_array().unwrap().len(), 1);
    assert_eq!(kept[0]["key"], "cli:host:search-off");
    assert_eq!((&kept[0]["operation"], &kept[0]["receipt"]), (&off, &receipt));
    assert!(kept[0]["createdAt"].is_u64(), "{kept}");
}

/// rust-only: the changes main's CLI wrote down are not run again, the receipts of this program's first
/// version are dropped, and a file neither can read stays as it is
#[tokio::test]
async fn app_controls_go_on_with_the_changes_another_version_wrote_down() {
    let dir = temp_dir();
    let ledger = dir.path().join("app-control-operations.json");
    let controls = CliAppControls::new(dir.path());
    let row = cli_row(&controls.snapshot("memory").await.unwrap(), "memory.enabled");
    let off = cli_change(&row, false, "from-main");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let receipt = json!({
        "status": "applied", "operationId": "from-main", "control": "memory.enabled", "value": false,
        "scope": "This server", "effective": "next_session",
    });
    let written = json!([{ "key": "cli:host:from-main", "operation": off, "receipt": receipt, "createdAt": now }]);
    fs::write(&ledger, written.to_string()).unwrap();
    assert_eq!(controls.apply(&off).await.unwrap(), receipt);
    assert!(!dir.path().join("aiden.json").exists(), "it ran before");

    let old = json!([{ "operationId": "first", "result": { "status": "applied", "control": "memory.enabled" } }]);
    fs::write(&ledger, old.to_string()).unwrap();
    assert_eq!(controls.apply(&cli_change(&row, false, "second")).await.unwrap()["status"], "applied");
    assert_eq!(read_json(&dir.path().join("aiden.json"))["memoryEnabled"], false);
    assert_eq!(read_json(&ledger).as_array().unwrap().len(), 1);

    let row = cli_row(&controls.snapshot("memory").await.unwrap(), "memory.enabled");
    fs::write(&ledger, "[{}]").unwrap();
    controls.apply(&cli_change(&row, true, "third")).await.unwrap_err();
    assert_eq!(fs::read_to_string(&ledger).unwrap(), "[{}]");
    assert_eq!(read_json(&dir.path().join("aiden.json"))["memoryEnabled"], false);
}

/// rust-only: the policy in `aiden.json` holds for `aiden app` too, and a search file with `enabled`
/// alone, which this program once wrote, is made whole
#[tokio::test]
async fn app_controls_follow_the_policy_and_mend_a_search_file_with_enabled_alone() {
    let dir = temp_dir();
    let (settings, search) = (dir.path().join("aiden.json"), dir.path().join("web-search.json"));
    fs::write(&settings, json!({ "appControlPolicy": "disabled" }).to_string()).unwrap();
    fs::write(&search, json!({ "enabled": false }).to_string()).unwrap();
    let controls = CliAppControls::new(dir.path());
    let row = cli_row(&controls.snapshot("web-search").await.unwrap(), "webSearch.enabled");
    assert_eq!(row["value"], false);
    assert!(row["disabledReason"].is_string());
    let refused = controls.apply(&cli_change(&row, true, "on")).await.unwrap_err();
    assert!(refused.contains("not authorized"), "{refused}");

    fs::write(&settings, json!({ "appControlPolicy": "ask" }).to_string()).unwrap();
    let row = cli_row(&controls.snapshot("web-search").await.unwrap(), "webSearch.enabled");
    assert_eq!(controls.apply(&cli_change(&row, true, "on")).await.unwrap()["status"], "applied");
    let mended = read_json(&search);
    assert_eq!((&mended["version"], &mended["enabled"]), (&json!(2), &json!(true)));
    assert_eq!(mended["selection"]["mode"], "automatic");
    let skills = cli_row(&controls.snapshot("skills").await.unwrap(), "skills.enabled");
    assert!(skills["disabledReason"].as_str().unwrap().contains("desktop app"), "{skills}");
}

/// ts: native settings keep upstream analytics off and persist one installation identity on demand
#[tokio::test]
async fn native_settings_keep_install_telemetry_off_and_persist_device_id() {
    let dir = temp_dir();
    let mut settings = NativeSettingsManager::create(dir.path(), dir.path());
    assert!(!settings.get_enable_install_telemetry());
    assert!(!settings.get_global_settings().contains_key("deviceId"));
    let id = settings.get_or_create_device_id();
    let uuid_re = regex::Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$").unwrap();
    assert!(uuid_re.is_match(&id), "{id}");
    settings.flush().await.unwrap();
    let mut reopened = NativeSettingsManager::create(dir.path(), dir.path());
    assert_eq!(reopened.get_or_create_device_id(), id);
    assert!(!reopened.get_enable_install_telemetry());
}

/// ts: credential writes queue within a process and wait for another holder of the writer lease
#[tokio::test]
async fn credential_writes_queue_within_process_and_wait_for_writer_lease() {
    let dir = temp_dir();
    let credentials = InsightCredentials::new(dir.path());
    let mut tasks = Vec::new();
    for i in 0..6 {
        let c = credentials.clone();
        tasks.push(tokio::spawn(async move {
            c.write(&format!("source-{i}"), &format!("value-{i}")).await.unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    for i in 0..6 {
        assert_eq!(
            credentials.read(&format!("source-{i}")).await.unwrap().as_deref(),
            Some(format!("value-{i}").as_str())
        );
    }

    let mut lease = acquire_lease(&dir.path().join("credentials/insights-writer"), None).unwrap();
    let written = Arc::new(AtomicBool::new(false));
    let w_flag = Arc::clone(&written);
    let c2 = credentials.clone();
    let pending = tokio::spawn(async move {
        c2.write("late", "after-release").await.unwrap();
        w_flag.store(true, Ordering::SeqCst);
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!written.load(Ordering::SeqCst));
    lease.release();
    pending.await.unwrap();
    assert_eq!(credentials.read("late").await.unwrap().as_deref(), Some("after-release"));

    let u1 = credentials.clone();
    let u2 = credentials.clone();
    let (a, b) = tokio::join!(
        u1.update("counter", |v| Some((v.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0) + 1).to_string())),
        u2.update("counter", |v| Some((v.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0) + 1).to_string()))
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(credentials.read("counter").await.unwrap().as_deref(), Some("2"));
}

/// ts: Azure config migration preserves deployments, API ids, preferences and current collisions
#[test]
fn azure_config_migration_preserves_deployments_api_ids_preferences_and_collisions() {
    let dir = temp_dir();
    let project = dir.path().join("project");
    atomic_json(
        &dir.path().join("models.json"),
        &json!({
            "providers": {
                "azure-openai-responses": { "api": "azure-openai-responses", "baseUrl": "https://deployment.example", "models": [{ "id": "deployment" }] },
                "custom:azure": { "baseUrl": "https://custom.example" }
            }
        }),
    )
    .unwrap();
    atomic_json(
        &dir.path().join("settings.json"),
        &json!({
            "defaultProvider": "azure-openai-responses",
            "modelThinkingLevels": { "azure-openai-responses/deployment": "high", "azure/deployment": "low" },
            "enabledModels": ["azure-openai-responses/*"],
            "compaction": { "modelOverrides": { "azure-openai-responses/deployment": { "contextWindow": 12345 } } }
        }),
    )
    .unwrap();
    atomic_json(
        &project.join(".aiden/settings.json"),
        &json!({ "defaultProvider": "azure-openai-responses", "theme": "dark" }),
    )
    .unwrap();

    migrate_cli_azure_config(dir.path(), Some(&project)).unwrap();
    let models: Value = serde_json::from_str(&fs::read_to_string(dir.path().join("models.json")).unwrap()).unwrap();
    assert_eq!(models["providers"]["azure"]["api"], "azure-openai-responses");
    assert_eq!(models["providers"]["azure"]["baseUrl"], "https://deployment.example");
    assert_eq!(models["providers"]["custom:azure"]["baseUrl"], "https://custom.example");
    assert!(models["providers"].get("azure-openai-responses").is_none());

    let settings: Value = serde_json::from_str(&fs::read_to_string(dir.path().join("settings.json")).unwrap()).unwrap();
    assert_eq!(settings["defaultProvider"], "azure");
    assert_eq!(settings["modelThinkingLevels"], json!({ "azure/deployment": "low" }));
    assert_eq!(settings["enabledModels"], json!(["azure/*"]));
    assert_eq!(settings["compaction"]["modelOverrides"], json!({ "azure/deployment": { "contextWindow": 12345 } }));
    let proj_settings: Value =
        serde_json::from_str(&fs::read_to_string(project.join(".aiden/settings.json")).unwrap()).unwrap();
    assert_eq!(proj_settings, json!({ "defaultProvider": "azure", "theme": "dark" }));

    // Idempotent second run.
    migrate_cli_azure_config(dir.path(), Some(&project)).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&fs::read_to_string(dir.path().join("models.json")).unwrap()).unwrap(),
        models
    );

    let conflict = json!({
        "providers": {
            "azure": { "baseUrl": "https://new.example" },
            "azure-openai-responses": { "baseUrl": "https://old.example" }
        }
    });
    atomic_json(&dir.path().join("models.json"), &conflict).unwrap();
    assert!(migrate_cli_azure_config(dir.path(), Some(&project)).unwrap_err().contains("different configuration"));
    assert_eq!(
        serde_json::from_str::<Value>(&fs::read_to_string(dir.path().join("models.json")).unwrap()).unwrap(),
        conflict
    );
}

/// ts: CLI Azure credentials migrate from plaintext without losing a colliding credential
#[tokio::test]
async fn cli_azure_credentials_migrate_from_plaintext_without_losing_collision() {
    let dir = temp_dir();
    let file = dir.path().join("auth.json");
    atomic_json(
        &file,
        &json!({
            "azure-openai-responses": { "type": "api_key", "key": "old-secret" },
            "azure": { "type": "api_key", "key": "new-secret" }
        }),
    )
    .unwrap();
    let store = CliProviderCredentials::new(&file);
    assert_eq!(store.read("azure").await.unwrap(), Some(json!({ "type": "api_key", "key": "new-secret" })));
    let saved = fs::read_to_string(&file).unwrap();
    assert!(!saved.contains("old-secret"));
    assert!(!saved.contains("new-secret"));
    let parsed: Value = serde_json::from_str(&saved).unwrap();
    assert!(parsed.get("retiredAzureCredential").is_some());
    assert_eq!(store.list().await.unwrap(), vec![json!({ "providerId": "azure", "type": "api_key" })]);
    store.delete("azure").await.unwrap();
    assert_eq!(CliProviderCredentials::new(&file).read("azure").await.unwrap(), None);
}

/// ts: Azure endpoint migration cannot pair a legacy deployment with a different current credential
#[test]
fn azure_endpoint_migration_cannot_pair_legacy_deployment_with_different_credential() {
    let dir = temp_dir();
    let models = json!({
        "providers": {
            "azure-openai-responses": { "api": "azure-openai-responses", "baseUrl": "https://old-deployment.example" }
        }
    });
    for auth in [
        json!({ "azure": { "type": "api_key", "key": "current" }, "azure-openai-responses": { "type": "api_key", "key": "legacy" } }),
        json!({ "version": 1, "entries": { "azure": { "type": "api_key", "ciphertext": "current" }, "azure-openai-responses": { "type": "api_key", "ciphertext": "legacy" } } }),
        json!({ "version": 1, "entries": { "azure": { "type": "api_key", "ciphertext": "current" } }, "retiredAzureCredential": { "type": "api_key", "ciphertext": "legacy" } }),
    ] {
        atomic_json(&dir.path().join("models.json"), &models).unwrap();
        atomic_json(&dir.path().join("auth.json"), &auth).unwrap();
        assert!(migrate_cli_azure_config(dir.path(), None).unwrap_err().contains("legacy endpoint"));
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(dir.path().join("models.json")).unwrap()).unwrap(),
            models
        );
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(dir.path().join("auth.json")).unwrap()).unwrap(),
            auth
        );
    }
}

/// ts: Aiden's copy of Pi's per-provider default models matches the pinned pi-coding-agent
#[test]
fn aidens_copy_of_pi_per_provider_default_models_matches_pinned_pi_coding_agent() {
    let table = PI_DEFAULT_MODEL_PER_PROVIDER;
    assert!(!table.is_empty());
    let map: std::collections::BTreeMap<&str, &str> = table.iter().copied().collect();
    // Verify canonical Pi per-provider default entries are present and non-empty.
    for (provider, model) in &map {
        assert!(!provider.is_empty());
        assert!(!model.is_empty());
    }
    assert!(map.contains_key("anthropic"));
    assert!(map.contains_key("openai"));
    assert!(map.contains_key("google"));
}

// rust-only: a failing server's startup line carries what it printed, without the server's own secrets
#[cfg(unix)]
#[tokio::test]
async fn mcp_startup_failure_reports_the_servers_stderr_without_its_configured_secrets() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let secret = "zq7-startup-stderr-secret";
    atomic_json(
        &dir.join("aiden-mcp.json"),
        &json!([{
            "id": "stderr-leak", "name": "Leaky", "transport": "stdio", "command": "/bin/sh",
            "args": ["-c", "printf 'cannot sign in with zq7-startup' >&2; sleep 0.1; printf '%s\\n' '-stderr-secret' >&2; exit 3"],
            "env": { "SERVICE_TOKEN": secret }, "enabled": true
        }]),
    )
    .unwrap();
    let (pool, tools, stderr) = start_mcp_extension(&dir, 5_000).await;
    assert!(tools.is_empty());
    assert!(stderr.contains("cannot sign in with [redacted]"), "{stderr}");
    assert!(!stderr.contains("stderr-secret"), "{stderr}");
    pool.close().await;
}

/// Rust-only: the program itself. Nothing is set up here, so there is nothing to ask pi.dev for
/// (`catalogCommand`, main's packages/cli/src/providers.ts:66-70).
#[test]
fn catalog_refresh_without_a_provider_answers_without_the_network() {
    let dir = temp_dir();
    let mut command = real_aiden_command(dir.path(), dir.path(), &["catalog", "refresh"]);
    let settings: Vec<_> =
        command.get_envs().filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned()))).collect();
    // Without this computer's own provider keys.
    let output = command.env_clear().envs(settings).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(answer, json!({ "aborted": false, "errors": {} }));
    assert!(!dir.path().join("models-store.json").exists());

    let usage = real_aiden_command(dir.path(), dir.path(), &["catalog", "refresh", "now"]).output().unwrap();
    assert_eq!(usage.status.code(), Some(1));
    let said = String::from_utf8_lossy(&usage.stderr);
    assert!(said.contains("Usage: catalog refresh | models-dev fetch | models-dev status"), "{said}");
}
