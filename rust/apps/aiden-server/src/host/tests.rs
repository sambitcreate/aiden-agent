use super::*;

struct NoHostProbe;
impl HostProbe for NoHostProbe {
    fn pid(&self) -> u32 {
        1
    }
    fn hostname(&self) -> String {
        "localhost".to_owned()
    }
    fn is_alive(&self, _pid: u32) -> bool {
        false
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn host_open_installs_portable_credential_snapshot_listener() {
    let dir = tempfile::TempDir::new().unwrap();
    let user_data = dir.path().join("userData");
    let config_dir = dir.path().join("aiden");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&user_data).unwrap();
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let options = HostOptions {
        user_data,
        config_dir,
        home,
        profile: RuntimeProfileId::Development,
        clock: Arc::new(aiden_core::SystemClock::new()),
        ids: Arc::new(aiden_core::RandomIds),
        random: Arc::new(aiden_remote_crypto::OsRandom),
        state_deps: None,
        host_probe: Arc::new(NoHostProbe),
        endpoint_host: "aiden-test.local".to_owned(),
        certificate_hostnames: vec!["aiden-test".to_owned()],
        computer_name: "Aiden Test".to_owned(),
        app_version: "0.1.0".to_owned(),
        child_env: vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
        sse: SseTiming::default(),
        log: Arc::new(|_| {}),
        identity_clock: None,
        tls_refresh_interval: TLS_REFRESH_INTERVAL,
        port_candidates: None,
        push_sender: Arc::new(aiden_remote_server::push::RelaySender::from_env(&aiden_core::EnvSnapshot::empty())),
    };
    let host = Host::open(options).await.expect("open server host");
    host.credential_snapshot.sync().expect("installed snapshot listener syncs");
    let value = host
        .credential_snapshot
        .mutate_and_sync::<_, aiden_config::credential_snapshot::CredentialSnapshotError>(|| Ok("ok"))
        .expect("mutate_and_sync runs through installed listener");
    assert_eq!(value, "ok");
}
