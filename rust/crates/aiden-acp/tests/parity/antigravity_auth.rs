//! port-of: main/services/antigravity/auth.test.ts

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_acp::antigravity::{AUTH_URL_MARKER, antigravity_profile_dir, antigravity_token_path};
use aiden_acp::antigravity_auth::{
    AntigravityAuthEvent, AntigravityAuthInteraction, AntigravityAuthPrompt, has_antigravity_sign_in,
    parse_authorization_url, parse_callback_url, sign_in_failure_message, sign_in_failure_message_parts,
    sign_in_with_google, sign_out_of_google,
};
use aiden_acp::environment::{ChildEnvironmentOptions, build_child_environment};
use aiden_acp::errors::{AcpHarnessError, AcpHarnessErrorCode};
use aiden_acp::harness::{
    AcpHarnessDefinition, AcpHostPermission, AcpLaunchContext, AcpLaunchPurpose, AcpLaunchSpec, AcpModelProjection,
    AcpPermissionClassification, AcpPlatformAsset, AcpRelease,
};
use aiden_acp::installer::{AcpDownloadResponse, AcpInstallerDependencies, AcpRuntimeInstaller, AcpRuntimeLease};
use aiden_acp::launcher::{AcpLaunchObservers, AcpLauncherOptions, AcpRuntimeLauncher};
use aiden_acp::pid_ledger::AcpPidLedger;
use aiden_acp::protocol::{InitializeResponse, RequestPermissionRequest, SessionConfigOption};
use aiden_core::EnvSnapshot;
use aiden_git::executable::ExecPlatform;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

const GOOGLE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
use crate::support::fake_acp_agent_bin;

fn current_exec_platform() -> ExecPlatform {
    if cfg!(target_os = "macos") {
        ExecPlatform::Darwin
    } else if cfg!(target_os = "windows") {
        ExecPlatform::Windows
    } else {
        ExecPlatform::Linux
    }
}

struct FakeAuthDefinition {
    release: AcpRelease,
}

#[async_trait]
impl AcpHarnessDefinition for FakeAuthDefinition {
    fn id(&self) -> &str {
        "fake"
    }
    fn label(&self) -> &str {
        "Fake Agent"
    }
    fn publisher(&self) -> &str {
        "Fake Labs"
    }
    fn api(&self) -> &str {
        "fake-acp"
    }
    fn agent_name(&self) -> &str {
        "fake-acp"
    }
    fn release(&self) -> &AcpRelease {
        &self.release
    }
    fn file_system(&self) -> bool {
        true
    }
    fn validate_initialize(&self, _initialize: &InitializeResponse, _expected_version: &str) -> Option<String> {
        None
    }
    async fn prepare_launch(&self, context: &AcpLaunchContext) -> Result<AcpLaunchSpec, AcpHarnessError> {
        let mut set = BTreeMap::new();
        set.insert(
            "GEMINI_HOME".to_owned(),
            antigravity_profile_dir(Path::new(&context.state_dir)).to_string_lossy().into_owned(),
        );
        if let Some(hook) = &context.browser_hook {
            set.insert("BROWSER".to_owned(), hook.clone());
        }
        let env = build_child_environment(
            &ChildEnvironmentOptions { strip: Vec::new(), set },
            &EnvSnapshot::capture_all(),
            current_exec_platform(),
        );
        Ok(AcpLaunchSpec { command: fake_acp_agent_bin().to_owned(), args: Vec::new(), env })
    }
    fn native_mode_for(&self, _permission: AcpHostPermission) -> Option<String> {
        Some("default".to_owned())
    }
    fn fallback_models(&self) -> Vec<aiden_pi_ai::Model> {
        Vec::new()
    }
    fn project_models(&self, _options: &[SessionConfigOption]) -> AcpModelProjection {
        AcpModelProjection { models: Vec::new(), model_config_id: None }
    }
    fn native_model_id(&self, model: &aiden_pi_ai::Model, _reasoning: Option<&str>) -> String {
        model.id.clone()
    }
    fn classify_permission(&self, _request: &RequestPermissionRequest) -> AcpPermissionClassification {
        AcpPermissionClassification::Approval { warning: None }
    }
}

struct UnusedInstallerDeps;

#[async_trait]
impl AcpInstallerDependencies for UnusedInstallerDeps {
    async fn fetch(&self, _url: &str, _cancel: CancellationToken) -> Result<AcpDownloadResponse, String> {
        Err("not used".to_owned())
    }
    async fn free_bytes(&self, _directory: &Path) -> Result<u64, String> {
        Ok(10_000_000_000)
    }
    async fn validate(
        &self,
        _runtime_dir: &Path,
        _asset: &AcpPlatformAsset,
        _cancel: CancellationToken,
    ) -> Result<(), String> {
        Ok(())
    }
}

fn launcher_for(state_dir: &Path) -> (Arc<AcpRuntimeLauncher>, AcpRuntimeLease) {
    let release = AcpRelease { version: "1".to_owned(), platforms: BTreeMap::new() };
    let def: Arc<dyn AcpHarnessDefinition> = Arc::new(FakeAuthDefinition { release: release.clone() });
    let installer =
        Arc::new(AcpRuntimeInstaller::new(release, None, state_dir.join("runtime"), Arc::new(UnusedInstallerDeps)));
    let ledger = Arc::new(AcpPidLedger::new(state_dir.join("processes.json"), None, None));
    let launcher = Arc::new(AcpRuntimeLauncher::new(AcpLauncherOptions {
        definition: def,
        installer,
        state_dir: state_dir.to_path_buf(),
        tmp_root: state_dir.join("tmp"),
        ledger,
        browser_url_marker: Some(AUTH_URL_MARKER.to_owned()),
    }));
    let lease = AcpRuntimeLease::new(
        state_dir.to_path_buf(),
        AcpPlatformAsset {
            url: String::new(),
            sha256: String::new(),
            archive_bytes: 0,
            members: Vec::new(),
            executable: String::new(),
            args: Vec::new(),
        },
        "1".to_owned(),
        || {},
    );
    (launcher, lease)
}

fn hit_loopback(url: String) {
    tokio::task::spawn_blocking(move || {
        let _ = ureq::Agent::new_with_defaults().get(&url).call();
    });
}

struct TestInteraction {
    cancel: CancellationToken,
    events: Mutex<Vec<AntigravityAuthEvent>>,
    prompts: Mutex<Vec<AntigravityAuthPrompt>>,
    on_url: Box<dyn Fn(&str) + Send + Sync>,
    pasted: Option<
        Box<
            dyn Fn(
                    CancellationToken,
                )
                    -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>
                + Send
                + Sync,
        >,
    >,
}

#[async_trait]
impl AntigravityAuthInteraction for TestInteraction {
    fn signal(&self) -> CancellationToken {
        self.cancel.clone()
    }
    fn notify(&self, event: AntigravityAuthEvent) {
        if let AntigravityAuthEvent::AuthUrl { ref url, .. } = event {
            (self.on_url)(url);
        }
        self.events.lock().unwrap().push(event);
    }
    async fn prompt(&self, prompt: AntigravityAuthPrompt, cancel: CancellationToken) -> Result<String, String> {
        self.prompts.lock().unwrap().push(prompt);
        if let Some(pasted) = &self.pasted {
            pasted(cancel).await
        } else {
            cancel.cancelled().await;
            Err("aborted".to_owned())
        }
    }
}

/// ts: only Google's OAuth endpoint redirecting to a high loopback port is accepted
#[test]
fn only_googles_oauth_endpoint_redirecting_to_high_loopback_port_is_accepted() {
    let good = format!("{GOOGLE}?response_type=code&state=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A51234%2F");
    let parsed = parse_authorization_url(&good).expect("valid auth url");
    assert_eq!(parsed.state, "abc");
    assert_eq!(parsed.port, 51234);

    for bad in [
        good.replace("accounts.google.com", "accounts.google.com.evil.example"),
        good.replace("https:", "http:"),
        good.replace("51234", "80"),
        good.replace("127.0.0.1", "example.com"),
        format!("{good}&state=second"),
        good.replace("response_type=code", "response_type=token"),
        "not a url".to_owned(),
    ] {
        assert_eq!(parse_authorization_url(&bad), None, "{bad}");
    }
}

/// ts: a pasted redirect must match the pending sign-in exactly
#[test]
fn a_pasted_redirect_must_match_the_pending_sign_in_exactly() {
    let pending = parse_authorization_url(&format!(
        "{GOOGLE}?response_type=code&state=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A51234%2F"
    ))
    .unwrap();

    let ok = parse_callback_url("http://127.0.0.1:51234/?state=abc&code=4/xyz", &pending).unwrap();
    let code = ok.query_pairs().find(|(k, _)| k == "code").map(|(_, v)| v.into_owned());
    assert_eq!(code.as_deref(), Some("4/xyz"));

    let e1 = parse_callback_url("http://127.0.0.1:51234/?state=other&code=1", &pending).unwrap_err();
    assert!(e1.message.contains("does not belong"));
    let e2 = parse_callback_url("http://127.0.0.1:9999/?state=abc&code=1", &pending).unwrap_err();
    assert!(e2.message.contains("does not belong"));
    let e3 = parse_callback_url("http://127.0.0.1:51234/?state=abc", &pending).unwrap_err();
    assert!(e3.message.contains("not a Google sign-in response"));
    let e4 = parse_callback_url("http://127.0.0.1:51234/?state=abc&code=1&error=x", &pending).unwrap_err();
    assert!(e4.message.contains("not a Google"));
    let e5 = parse_callback_url("whatever", &pending).unwrap_err();
    assert!(e5.message.contains("complete address"));
}

/// ts: agent failures become specific, actionable messages
#[test]
fn agent_failures_become_specific_actionable_messages() {
    assert!(
        sign_in_failure_message_parts("SUBSCRIPTION_REQUIRED for account", None, None)
            .contains("eligible Antigravity subscription")
    );
    assert!(sign_in_failure_message_parts("access_denied", None, None).contains("not approved"));
    assert!(sign_in_failure_message_parts("boom", None, None).contains("did not finish"));
    let err = AcpHarnessError::new(AcpHarnessErrorCode::Protocol, "internal").with_rpc_code(Some(-32603));
    assert!(sign_in_failure_message(&err).contains("could not start a session"));

    // v0.75: a crash names its cause here too, unless it is one the app explains itself.
    let exit = |cause: &str| {
        sign_in_failure_message(&AcpHarnessError::new(
            AcpHarnessErrorCode::ProcessExit,
            format!("The agent stopped unexpectedly (code 1). {cause}"),
        ))
    };
    let refused = "proxyconnect tcp: dial tcp 127.0.0.1:3128: connect: connection refused";
    assert_eq!(exit(refused), format!("The agent stopped unexpectedly (code 1). {refused}"));
    assert!(exit("SUBSCRIPTION_REQUIRED").contains("eligible Antigravity subscription"));
}

/// ts: sign-in shows Google's URL, finishes when the browser redirects, and stores the token in the private profile
#[tokio::test]
async fn sign_in_shows_googles_url_finishes_when_browser_redirects_and_stores_token() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    let (launcher, lease) = launcher_for(state_dir);

    let interaction = Arc::new(TestInteraction {
        cancel: CancellationToken::new(),
        events: Mutex::new(Vec::new()),
        prompts: Mutex::new(Vec::new()),
        on_url: Box::new(|url| {
            let parsed = url::Url::parse(url).unwrap();
            let redirect_raw = parsed.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1.into_owned();
            let state = parsed.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();
            let mut redirect = url::Url::parse(&redirect_raw).unwrap();
            redirect.query_pairs_mut().append_pair("state", &state).append_pair("code", "4/approved");
            hit_loopback(redirect.to_string());
        }),
        pasted: None,
    });

    let cwd = state_dir.to_string_lossy().into_owned();
    let lease_slot = Arc::new(Mutex::new(Some(lease)));
    let records = Arc::new(Mutex::new(Vec::<String>::new()));
    let records_sink = Arc::clone(&records);
    sign_in_with_google(
        Arc::clone(&interaction) as Arc<dyn AntigravityAuthInteraction>,
        &cwd.clone(),
        Arc::new(move |on_line| {
            let launcher = Arc::clone(&launcher);
            let cwd = cwd.clone();
            let lease = lease_slot.lock().unwrap().take();
            let sink = Arc::clone(&records_sink);
            let on_record = Arc::new(move |line: &str| sink.lock().unwrap().push(line.to_owned()));
            Box::pin(async move {
                launcher
                    .launch_with(
                        AcpLaunchPurpose::Auth,
                        &cwd,
                        AcpLaunchObservers { on_raw_stderr_line: Some(on_line), on_stderr_line: Some(on_record) },
                        lease,
                    )
                    .await
            })
        }),
    )
    .await
    .unwrap();

    let auth_url = interaction
        .events
        .lock()
        .unwrap()
        .iter()
        .find_map(|e| match e {
            AntigravityAuthEvent::AuthUrl { url, .. } => Some(url.clone()),
            _ => None,
        })
        .unwrap();
    assert!(auth_url.starts_with(GOOGLE));
    // Only the sign-in observer may see the raw OAuth state.
    let parsed = url::Url::parse(&auth_url).unwrap();
    let state = parsed.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();
    let records = records.lock().unwrap().clone();
    assert!(!state.is_empty() && !records.is_empty());
    assert!(!records.iter().any(|record| record.contains(&state)), "{records:?}");
    assert!(has_antigravity_sign_in(state_dir));
    assert!(antigravity_token_path(state_dir).exists());
}

/// ts: when the redirect page cannot load, a pasted address completes sign-in
#[tokio::test]
async fn when_redirect_page_cannot_load_pasted_address_completes_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    let (launcher, lease) = launcher_for(state_dir);

    let auth_url_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let slot_for_cb = Arc::clone(&auth_url_slot);
    let slot_for_paste = Arc::clone(&auth_url_slot);

    let interaction = Arc::new(TestInteraction {
        cancel: CancellationToken::new(),
        events: Mutex::new(Vec::new()),
        prompts: Mutex::new(Vec::new()),
        on_url: Box::new(move |url| {
            *slot_for_cb.lock().unwrap() = Some(url.to_owned());
        }),
        pasted: Some(Box::new(move |_cancel| {
            let slot = Arc::clone(&slot_for_paste);
            Box::pin(async move {
                let raw = loop {
                    if let Some(u) = slot.lock().unwrap().clone() {
                        break u;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                };
                let parsed = url::Url::parse(&raw).unwrap();
                let redirect_raw = parsed.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1.into_owned();
                let state = parsed.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();
                let mut redirect = url::Url::parse(&redirect_raw).unwrap();
                redirect.query_pairs_mut().append_pair("state", &state).append_pair("code", "4/pasted");
                Ok(redirect.to_string())
            })
        })),
    });

    let cwd = state_dir.to_string_lossy().into_owned();
    let lease_slot = Arc::new(Mutex::new(Some(lease)));
    sign_in_with_google(
        Arc::clone(&interaction) as Arc<dyn AntigravityAuthInteraction>,
        &cwd.clone(),
        Arc::new(move |on_line| {
            let launcher = Arc::clone(&launcher);
            let cwd = cwd.clone();
            let lease = lease_slot.lock().unwrap().take();
            Box::pin(async move {
                launcher
                    .launch_with(
                        AcpLaunchPurpose::Auth,
                        &cwd,
                        AcpLaunchObservers { on_raw_stderr_line: Some(on_line), ..AcpLaunchObservers::default() },
                        lease,
                    )
                    .await
            })
        }),
    )
    .await
    .unwrap();

    assert_eq!(interaction.prompts.lock().unwrap().first().map(|p| p.kind.as_str()), Some("manual_code"));
    assert!(has_antigravity_sign_in(state_dir));
}

/// ts: a declined consent fails with a clear message and stores nothing
#[tokio::test]
async fn declined_consent_fails_with_clear_message_and_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    let (launcher, lease) = launcher_for(state_dir);

    let interaction = Arc::new(TestInteraction {
        cancel: CancellationToken::new(),
        events: Mutex::new(Vec::new()),
        prompts: Mutex::new(Vec::new()),
        on_url: Box::new(|url| {
            let parsed = url::Url::parse(url).unwrap();
            let redirect_raw = parsed.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1.into_owned();
            let state = parsed.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();
            let mut redirect = url::Url::parse(&redirect_raw).unwrap();
            redirect.query_pairs_mut().append_pair("state", &state).append_pair("error", "access_denied");
            hit_loopback(redirect.to_string());
        }),
        pasted: None,
    });

    let cwd = state_dir.to_string_lossy().into_owned();
    let lease_slot = Arc::new(Mutex::new(Some(lease)));
    let err = sign_in_with_google(
        Arc::clone(&interaction) as Arc<dyn AntigravityAuthInteraction>,
        &cwd.clone(),
        Arc::new(move |on_line| {
            let launcher = Arc::clone(&launcher);
            let cwd = cwd.clone();
            let lease = lease_slot.lock().unwrap().take();
            Box::pin(async move {
                launcher
                    .launch_with(
                        AcpLaunchPurpose::Auth,
                        &cwd,
                        AcpLaunchObservers { on_raw_stderr_line: Some(on_line), ..AcpLaunchObservers::default() },
                        lease,
                    )
                    .await
            })
        }),
    )
    .await
    .unwrap_err();

    assert!(err.message.contains("not approved"), "got: {}", err.message);
    assert!(!has_antigravity_sign_in(state_dir));
}

/// ts: sign-out removes local credentials even when the agent cannot be started
#[tokio::test]
async fn sign_out_removes_local_credentials_even_when_agent_cannot_be_started() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path();
    let (launcher, lease) = launcher_for(state_dir);

    let interaction = Arc::new(TestInteraction {
        cancel: CancellationToken::new(),
        events: Mutex::new(Vec::new()),
        prompts: Mutex::new(Vec::new()),
        on_url: Box::new(|url| {
            let parsed = url::Url::parse(url).unwrap();
            let redirect_raw = parsed.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1.into_owned();
            let state = parsed.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();
            let mut redirect = url::Url::parse(&redirect_raw).unwrap();
            redirect.query_pairs_mut().append_pair("state", &state).append_pair("code", "4/ok");
            hit_loopback(redirect.to_string());
        }),
        pasted: None,
    });

    let cwd = state_dir.to_string_lossy().into_owned();
    let lease_slot = Arc::new(Mutex::new(Some(lease)));
    sign_in_with_google(
        Arc::clone(&interaction) as Arc<dyn AntigravityAuthInteraction>,
        &cwd.clone(),
        Arc::new(move |on_line| {
            let launcher = Arc::clone(&launcher);
            let cwd = cwd.clone();
            let lease = lease_slot.lock().unwrap().take();
            Box::pin(async move {
                launcher
                    .launch_with(
                        AcpLaunchPurpose::Auth,
                        &cwd,
                        AcpLaunchObservers { on_raw_stderr_line: Some(on_line), ..AcpLaunchObservers::default() },
                        lease,
                    )
                    .await
            })
        }),
    )
    .await
    .unwrap();
    assert!(has_antigravity_sign_in(state_dir));

    sign_out_of_google(
        state_dir,
        Some(Arc::new(|| Box::pin(async { Err(AcpHarnessError::new(AcpHarnessErrorCode::Spawn, "runtime missing")) }))),
    )
    .await;
    assert!(!has_antigravity_sign_in(state_dir));
}
