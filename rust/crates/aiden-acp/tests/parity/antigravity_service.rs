//! port-of: main/services/antigravity/service.test.ts

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_acp::antigravity::{
    AntigravityFetchFn, AntigravityService, AntigravityServiceOptions, project_native_models,
};
use aiden_acp::antigravity_auth::{AntigravityAuthEvent, AntigravityAuthInteraction, AntigravityAuthPrompt};
use aiden_acp::harness::{AcpPlatformAsset, AcpRelease, AcpReleaseMember, host_platform_key};
use aiden_acp::installer::{AcpDownloadResponse, build_stored_zip};
use aiden_acp::shared::AcpHarnessRuntimeStatus;
use aiden_core::EnvSnapshot;
use aiden_pi_ai::{AssistantMessage, Content, SimpleStreamOptions, StopReason};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::support::{RecordingHost, make_transcript, user_message};

const VERSION: &str = "1.3.0";
use crate::support::fake_acp_agent_bin;

fn fake_model() -> aiden_pi_ai::Model {
    project_native_models(&[
        ("fake-flash-low".to_owned(), "Fake Flash (Low)".to_owned()),
        ("fake-flash-high".to_owned(), "Fake Flash (High)".to_owned()),
    ])
    .into_iter()
    .next()
    .unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let digest = h.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn fake_runtime() -> (AcpRelease, Vec<u8>) {
    let server = format!(
        "#!/bin/sh\nFAKE_AGENT_NAME=antigravity-acp FAKE_AGENT_VERSION={VERSION} exec \"{}\" \"$@\"\n",
        fake_acp_agent_bin()
    )
    .into_bytes();
    let harness = b"#!/bin/sh\nexit 0\n".to_vec();
    let archive = build_stored_zip(&[("agy_acp_server.par", &server), ("localharness_external", &harness)]);
    let platform = host_platform_key().expect("tests run on a supported platform");
    let mut platforms = BTreeMap::new();
    platforms.insert(
        platform,
        AcpPlatformAsset {
            url: "https://dl.google.com/fake.zip".to_owned(),
            sha256: sha256_hex(&archive),
            archive_bytes: archive.len() as u64,
            members: vec![
                AcpReleaseMember { name: "agy_acp_server.par".to_owned(), bytes: server.len() as u64 },
                AcpReleaseMember { name: "localharness_external".to_owned(), bytes: harness.len() as u64 },
            ],
            executable: "agy_acp_server.par".to_owned(),
            args: Vec::new(),
        },
    );
    (AcpRelease { version: VERSION.to_owned(), platforms }, archive)
}

fn make_service(base_dir: &Path, release: AcpRelease, archive: Vec<u8>) -> (Arc<AntigravityService>, Arc<AtomicUsize>) {
    let fetches = Arc::new(AtomicUsize::new(0));
    let fetches_cb = Arc::clone(&fetches);
    let fetch: AntigravityFetchFn = Arc::new(move |_url, _cancel| {
        let fetches = Arc::clone(&fetches_cb);
        let data = archive.clone();
        Box::pin(async move {
            fetches.fetch_add(1, Ordering::SeqCst);
            let stream = futures_util::stream::iter(vec![Ok(data)]);
            Ok(AcpDownloadResponse { status: 200, body: Some(Box::pin(stream)) })
        })
    });
    let svc = Arc::new(AntigravityService::with_options(AntigravityServiceOptions {
        base_dir: base_dir.to_path_buf(),
        env: EnvSnapshot::capture_all(),
        release: Some(release),
        fetch: Some(fetch),
        platform: None,
    }));
    (svc, fetches)
}

struct AutoApproveInteraction;

#[async_trait]
impl AntigravityAuthInteraction for AutoApproveInteraction {
    fn signal(&self) -> CancellationToken {
        CancellationToken::new()
    }
    fn notify(&self, event: AntigravityAuthEvent) {
        if let AntigravityAuthEvent::AuthUrl { url, .. } = event {
            let parsed = url::Url::parse(&url).unwrap();
            let redirect_raw = parsed.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1.into_owned();
            let state = parsed.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();
            let mut redirect = url::Url::parse(&redirect_raw).unwrap();
            redirect.query_pairs_mut().append_pair("state", &state).append_pair("code", "4/ok");
            let target = redirect.to_string();
            tokio::task::spawn_blocking(move || {
                let _ = ureq::Agent::new_with_defaults().get(&target).call();
            });
        }
    }
    async fn prompt(&self, _prompt: AntigravityAuthPrompt, cancel: CancellationToken) -> Result<String, String> {
        cancel.cancelled().await;
        Err("aborted".to_owned())
    }
}

async fn chat(target: &AntigravityService, chat_id: &str, text: &str) -> AssistantMessage {
    let model = fake_model();
    let stream = target.runtime.stream(
        &model,
        make_transcript(vec![user_message(text)], Some("Be helpful."), Vec::new()),
        SimpleStreamOptions { session_id: Some(chat_id.to_owned()), ..Default::default() },
        None,
    );
    tokio::task::spawn_blocking(move || stream.result().expect("assistant message")).await.unwrap()
}

/// ts: install, sign in, restart, and chat without opening Settings first
#[tokio::test]
async fn install_sign_in_restart_and_chat_without_opening_settings_first() {
    let base_dir = tempfile::tempdir().unwrap();
    let (release, archive) = fake_runtime();
    let (first, fetches) = make_service(base_dir.path(), release.clone(), archive.clone());

    assert_eq!(first.status().await.runtime.status, AcpHarnessRuntimeStatus::NotInstalled);
    assert_eq!(fetches.load(Ordering::SeqCst), 0, "nothing downloads before Install");

    first.install().await.unwrap();
    assert_eq!(first.status().await.runtime.status, AcpHarnessRuntimeStatus::Installed);

    first.sign_in(Arc::new(AutoApproveInteraction)).await.unwrap();
    assert!(first.status().await.signed_in);
    first.shutdown().await;

    // A fresh process: the first thing that happens is a chat turn.
    let (second, _) = make_service(base_dir.path(), release, archive);
    let chat_cwd = tempfile::tempdir().unwrap();
    let cwd_str = chat_cwd.path().to_string_lossy().into_owned();
    let host = RecordingHost::new("chat-restart", &cwd_str);
    let unregister = second.hosts.register(Arc::clone(&host) as Arc<dyn aiden_acp::host::AcpTurnHost>);

    let reply = chat(&second, "chat-restart", "echo:after restart").await;
    assert_eq!(reply.stop_reason, StopReason::Stop, "err={:?}", reply.error_message);
    let text = reply.content.iter().find_map(|b| match b {
        Content::Text(t) => Some(t.text.as_str()),
        _ => None,
    });
    assert_eq!(text, Some("after restart"));

    // Removing the runtime and installing again keeps Antigravity usable.
    second.remove_runtime().await.unwrap();
    assert_eq!(second.status().await.runtime.status, AcpHarnessRuntimeStatus::NotInstalled);
    second.install().await.unwrap();
    let again = chat(&second, "chat-restart", "echo:reinstalled").await;
    assert_eq!(again.stop_reason, StopReason::Stop, "err={:?}", again.error_message);

    drop(unregister);
    second.shutdown().await;
}

/// ts: signing out clears the agent's own credentials
#[tokio::test]
async fn signing_out_clears_the_agents_own_credentials() {
    let base_dir = tempfile::tempdir().unwrap();
    let (release, archive) = fake_runtime();
    let (target, _) = make_service(base_dir.path(), release, archive);

    target.install().await.unwrap();
    target.sign_in(Arc::new(AutoApproveInteraction)).await.unwrap();
    assert!(target.status().await.signed_in);

    target.sign_out().await;
    assert!(!target.status().await.signed_in);
    target.shutdown().await;
}
