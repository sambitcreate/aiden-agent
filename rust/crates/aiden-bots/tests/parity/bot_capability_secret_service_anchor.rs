//! port-of: main/services/bot-capability-secret-service-anchor.test.ts

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_bots::capability::authority::{
    BotAuthorityOptions, bot_capability_authority_account_for_canonical_root, create_bot_authorities,
};
use aiden_bots::capability::authority_item::{
    BOOTSTRAP_SERVICE, BotCapabilityAuthorityCommand, BotCapabilityCommandResult, ROLLBACK_SERVICE,
};
use aiden_bots::capability::contracts::{
    BootstrapMarkerPhase, BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
};
use aiden_bots::capability::secret_service_anchor::{
    AuthorityHelperRuntime, BotCapabilitySecretServiceItemOptions, SecretServiceAuthorityCommand,
    create_bot_capability_secret_service_anchor, create_bot_capability_secret_service_bootstrap_marker,
    create_secret_service_authority_command, create_secret_service_authority_command_with_environment,
    create_secret_service_authority_command_with_timeout, resolve_secret_service_authority_helper,
    secret_service_authority_environment,
};
use tempfile::TempDir;

fn account() -> String {
    bot_capability_authority_account_for_canonical_root("/tmp/aiden-test").unwrap()
}

fn result(exit_code: Option<i32>, stdout: &str) -> BotCapabilityCommandResult {
    BotCapabilityCommandResult { exit_code, stdout: stdout.to_owned(), stderr: String::new() }
}

fn write_helper(directory: &TempDir, name: &str, body: &str) -> PathBuf {
    let path = directory.path().join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn helper_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn index_of(args: &[String], needle: &str) -> Option<usize> {
    args.iter().position(|argument| argument == needle)
}

/// ts: Linux authority preserves independent namespaces, stdin-only values and marker transitions
#[test]
fn linux_authority_preserves_independent_namespaces_stdin_only_values_and_marker_transitions() {
    let account = account();
    let values = Arc::new(Mutex::new(BTreeMap::<String, String>::new()));
    let command: SecretServiceAuthorityCommand = {
        let account = account.clone();
        let values = Arc::clone(&values);
        Arc::new(move |args: &[String], stdin: Option<&str>| {
            assert_eq!(args.len(), 3);
            assert_eq!(args.get(2), Some(&account));
            if args.first().map(String::as_str) == Some("store") {
                let stdin = stdin.expect("store carries stdin");
                assert!(!args.iter().any(|argument| argument == stdin));
                values.lock().unwrap().insert(args[1].clone(), stdin.to_owned());
                return Ok(result(Some(0), ""));
            }
            let stored = values.lock().unwrap().get(&args[1]).cloned();
            Ok(match stored {
                Some(value) => result(Some(0), &value),
                None => result(Some(4), ""),
            })
        })
    };
    let options = BotCapabilitySecretServiceItemOptions::new(account).with_command(command);
    let anchor = create_bot_capability_secret_service_anchor(&options);
    assert_eq!(anchor.load().unwrap(), None);
    anchor.store("generation-one", None).unwrap();
    assert!(anchor.store("generation-two", None).unwrap_err().to_string().contains("changed"));
    anchor.store("generation-two", Some("generation-one")).unwrap();
    let marker = create_bot_capability_secret_service_bootstrap_marker(&options);
    let pending = BotCapabilityBootstrapMarkerState { phase: BootstrapMarkerPhase::Pending, key_proof: "a".repeat(64) };
    marker.store(&pending, None).unwrap();
    assert!(marker.store(&pending, Some(&pending)).unwrap_err().to_string().contains("transition"));
    marker
        .store(
            &BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Consumed,
                key_proof: pending.key_proof.clone(),
            },
            Some(&pending),
        )
        .unwrap();
    assert_eq!(values.lock().unwrap().len(), 2);
}

/// ts: Linux authority rejects locked, duplicate, unavailable and invalid responses without diagnostics
#[test]
fn linux_authority_rejects_locked_duplicate_unavailable_and_invalid_responses_without_diagnostics() {
    let account = account();
    for code in [2, 3, 5, 6, 99] {
        let command: SecretServiceAuthorityCommand = Arc::new(move |_: &[String], _: Option<&str>| {
            let mut unavailable = result(Some(code), "");
            unavailable.stderr = "private-secret".to_owned();
            Ok(unavailable)
        });
        let anchor = create_bot_capability_secret_service_anchor(
            &BotCapabilitySecretServiceItemOptions::new(account.clone()).with_command(command),
        );
        let message = anchor.load().unwrap_err().to_string();
        assert!(!message.contains("private-secret"));
        assert!(message.contains("unavailable"));
    }
    let long_value = "x".repeat(1025);
    for value in ["", "x\n", "x\r", "x\0", long_value.as_str()] {
        let command: SecretServiceAuthorityCommand = {
            let value = value.to_owned();
            Arc::new(move |_: &[String], _: Option<&str>| Ok(result(Some(0), &value)))
        };
        let anchor = create_bot_capability_secret_service_anchor(
            &BotCapabilitySecretServiceItemOptions::new(account.clone()).with_command(command),
        );
        assert!(anchor.load().is_err());
    }
    let command: SecretServiceAuthorityCommand = Arc::new(|args: &[String], _: Option<&str>| {
        if args.first().map(String::as_str) == Some("store") {
            Ok(result(Some(0), ""))
        } else {
            Ok(result(Some(4), ""))
        }
    });
    let anchor = create_bot_capability_secret_service_anchor(
        &BotCapabilitySecretServiceItemOptions::new(account).with_command(command),
    );
    assert!(anchor.store("not-persisted", None).unwrap_err().to_string().contains("verified"));
    assert!(anchor.store("bad\ninput", None).unwrap_err().to_string().contains("invalid"));
}

/// ts: native helper runner bounds output/time and handles missing executables without revealing stdin
#[test]
fn native_helper_runner_bounds_output_time_and_handles_missing_executables_without_revealing_stdin() {
    let directory = TempDir::new().unwrap();
    let helper = directory.path().join("helper");
    write_helper(
        &directory,
        "helper",
        "#!/bin/sh\nvalue=$(cat)\ncase \"$*\" in\n  *\"$value\"*) exit 6 ;;\nesac\n[ \"$#\" -eq 3 ] || exit 6\nprintf '%s' \"$value\"\n",
    );
    let stored = ["store".to_owned(), ROLLBACK_SERVICE.to_owned(), account()];
    let echoed =
        create_secret_service_authority_command(helper_path(&helper))(&stored, Some("private-secret")).unwrap();
    assert_eq!(echoed.exit_code, Some(0));
    assert_eq!(echoed.stdout, "private-secret");
    write_helper(
        &directory,
        "helper",
        "#!/bin/sh\ncat > /dev/null\nawk 'BEGIN { for (i = 0; i < 5000; i += 1) printf \"x\" }'\n",
    );
    let overflow =
        create_secret_service_authority_command(helper_path(&helper))(&stored, Some("private-secret")).unwrap_err();
    assert!(overflow.to_string().contains("unavailable"));
    write_helper(&directory, "helper", "#!/bin/sh\nsleep 10\n");
    let timed_out = create_secret_service_authority_command_with_timeout(helper_path(&helper), 30)(
        &["lookup".to_owned(), ROLLBACK_SERVICE.to_owned(), account()],
        None,
    )
    .unwrap_err();
    assert!(timed_out.to_string().contains("unavailable"));
    let missing = create_secret_service_authority_command(helper_path(&directory.path().join("absent")))(
        &stored,
        Some("private-secret"),
    )
    .unwrap_err();
    assert!(missing.to_string().contains("unavailable"));
    let command = create_secret_service_authority_command(helper_path(&helper));
    assert!(
        command(&["store".to_owned(), "unknown".to_owned(), account()], Some("secret"))
            .unwrap_err()
            .to_string()
            .contains("invalid")
    );
    assert!(
        command(&["store".to_owned(), ROLLBACK_SERVICE.to_owned(), "invalid".to_owned()], Some("secret"))
            .unwrap_err()
            .to_string()
            .contains("invalid")
    );
    assert!(
        command(&["store".to_owned(), ROLLBACK_SERVICE.to_owned(), account()], None)
            .unwrap_err()
            .to_string()
            .contains("invalid")
    );
    assert!(
        command(&["lookup".to_owned(), ROLLBACK_SERVICE.to_owned(), account()], Some("secret"))
            .unwrap_err()
            .to_string()
            .contains("invalid")
    );
}

/// ts: helper resolution and unsupported platform preserve lazy fail-closed startup
#[test]
fn helper_resolution_and_unsupported_platform_preserve_lazy_fail_closed_startup() {
    assert_eq!(
        resolve_secret_service_authority_helper(&AuthorityHelperRuntime::new("/workspace")),
        "/workspace/build/native/aiden-secret-service-authority"
    );
    assert_eq!(
        resolve_secret_service_authority_helper(
            &AuthorityHelperRuntime::new("/workspace").with_resources_path("/opt/aiden/resources")
        ),
        "/opt/aiden/Helpers/aiden-secret-service-authority"
    );
    assert_eq!(
        resolve_secret_service_authority_helper(
            &AuthorityHelperRuntime::new("/workspace")
                .with_resources_path("/opt/electron/resources")
                .with_default_app(true)
        ),
        "/workspace/build/native/aiden-secret-service-authority"
    );
    let authorities = create_bot_authorities(&BotAuthorityOptions::new(account()), "win32");
    assert!(authorities.anchor.load().unwrap_err().to_string().contains("unsupported"));
}

/// ts: native authority helper inherits only validated desktop bus context
#[test]
fn native_authority_helper_inherits_only_validated_desktop_bus_context() {
    let mut source = BTreeMap::new();
    source.insert("DBUS_SESSION_BUS_ADDRESS".to_owned(), "unix:path=/run/user/1000/bus".to_owned());
    source.insert("XDG_RUNTIME_DIR".to_owned(), "/run/user/1000".to_owned());
    source.insert("LD_PRELOAD".to_owned(), "private-loader".to_owned());
    source.insert("NODE_OPTIONS".to_owned(), "private-node-option".to_owned());
    source.insert("OPENAI_API_KEY".to_owned(), "private-key".to_owned());
    source.insert("PATH".to_owned(), "/private/bin".to_owned());
    source.insert("LANG".to_owned(), "private-locale".to_owned());
    source.insert("HOME".to_owned(), "/private/home".to_owned());
    let clean = secret_service_authority_environment(&source);
    let expected = BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("LANG".to_owned(), "C.UTF-8".to_owned()),
        ("LC_ALL".to_owned(), "C.UTF-8".to_owned()),
        ("DBUS_SESSION_BUS_ADDRESS".to_owned(), "unix:path=/run/user/1000/bus".to_owned()),
        ("XDG_RUNTIME_DIR".to_owned(), "/run/user/1000".to_owned()),
    ]);
    assert_eq!(clean, expected);
    for bus in ["tcp:host=remote", "unix:path=/tmp/invalid%xx", "unix:path=/tmp/bus\n"] {
        let environment = secret_service_authority_environment(&BTreeMap::from([(
            "DBUS_SESSION_BUS_ADDRESS".to_owned(),
            bus.to_owned(),
        )]));
        assert_eq!(environment.get("DBUS_SESSION_BUS_ADDRESS"), None);
    }
    // Semicolon-separated lists preserve valid local Unix transports and strip remote ones (#1080).
    let mixed = secret_service_authority_environment(&BTreeMap::from([(
        "DBUS_SESSION_BUS_ADDRESS".to_owned(),
        "unix:path=/tmp/bus;tcp:host=remote;unix:abstract=/tmp/dbus-abc".to_owned(),
    )]));
    assert_eq!(
        mixed.get("DBUS_SESSION_BUS_ADDRESS").map(String::as_str),
        Some("unix:path=/tmp/bus;unix:abstract=/tmp/dbus-abc")
    );
    for dir in ["relative", "/run/../tmp", "/tmp/bad\n"] {
        let environment =
            secret_service_authority_environment(&BTreeMap::from([("XDG_RUNTIME_DIR".to_owned(), dir.to_owned())]));
        assert_eq!(environment.get("XDG_RUNTIME_DIR"), None);
    }
    let directory = TempDir::new().unwrap();
    let helper =
        write_helper(&directory, "helper", "#!/bin/sh\ncat > /dev/null\n/usr/bin/env -u _ -u PWD -u OLDPWD -u SHLVL\n");
    let response = create_secret_service_authority_command_with_environment(helper_path(&helper), 5_000, &source)(
        &["lookup".to_owned(), ROLLBACK_SERVICE.to_owned(), account()],
        None,
    )
    .unwrap();
    assert_eq!(response.exit_code, Some(0));
    let inherited: BTreeMap<String, String> = response
        .stdout
        .lines()
        .filter_map(|line| line.split_once('=').map(|(key, value)| (key.to_owned(), value.to_owned())))
        .collect();
    assert_eq!(inherited, clean);
    assert_eq!(response.stderr, "");
}

/// ts: macOS and Linux Bot authorities keep the rollback and bootstrap namespaces separate
/// (Renamed in origin/main #1124 to "macOS and Linux Bot authorities keep the rollback and bootstrap
/// namespaces separate", keeping the two non-Telegram namespaces on both platforms.)
#[test]
fn macos_and_linux_bot_authorities_keep_the_rollback_and_bootstrap_namespaces_separate() {
    fn queried(
        platform: &str,
        account: &str,
        not_found: impl Fn(&[String]) -> bool + Send + Sync + 'static,
    ) -> BTreeMap<String, Vec<String>> {
        let services = Arc::new(Mutex::new(BTreeMap::<String, Vec<String>>::new()));
        let current = Arc::new(Mutex::new(String::new()));
        let command: BotCapabilityAuthorityCommand = {
            let services = Arc::clone(&services);
            let current = Arc::clone(&current);
            let platform = platform.to_owned();
            Arc::new(move |args: &[String], _: Option<&str>| {
                let service = if platform == "darwin" {
                    index_of(args, "-s").and_then(|index| args.get(index + 1)).cloned()
                } else {
                    args.get(1).cloned()
                };
                let name = current.lock().unwrap().clone();
                services.lock().unwrap().entry(name).or_default().push(service.unwrap_or_default());
                if not_found(args) {
                    Ok(result(Some(if platform == "darwin" { 44 } else { 4 }), ""))
                } else {
                    Ok(result(Some(1), ""))
                }
            })
        };
        let authorities =
            create_bot_authorities(&BotAuthorityOptions::new(account.to_owned()).with_command(command), platform);
        *current.lock().unwrap() = "anchor".to_owned();
        assert_eq!(authorities.anchor.load().unwrap(), None, "{platform} anchor reads its own item");
        *current.lock().unwrap() = "bootstrapMarker".to_owned();
        assert_eq!(authorities.bootstrap_marker.load().unwrap(), None, "{platform} bootstrapMarker reads its own item");
        let mut services = services.lock().unwrap().clone();
        services.retain(|_, queried| !queried.is_empty());
        services
    }
    let account = account();
    let expected = BTreeMap::from([
        ("anchor".to_owned(), vec![ROLLBACK_SERVICE.to_owned()]),
        ("bootstrapMarker".to_owned(), vec![BOOTSTRAP_SERVICE.to_owned()]),
    ]);
    let distinct: std::collections::BTreeSet<_> = expected.values().flatten().collect();
    assert_eq!(distinct.len(), 2);
    assert_eq!(
        queried("darwin", &account, |args: &[String]| args.first().map(String::as_str)
            == Some("find-generic-password")),
        expected
    );
    assert_eq!(
        queried("linux", &account, |args: &[String]| args.first().map(String::as_str) == Some("lookup")),
        expected
    );
}

/// ts: Linux authority preserves distinct safe failure classifications for locked, unavailable, missing libsecret, and helper spawn failures
#[test]
fn linux_bus_env_falls_back_to_xdg_runtime_dir_socket_and_classifies_secret_service_exits() {
    use aiden_bots::capability::secret_service_anchor::secret_service_authority_environment_with_socket_check;
    use aiden_shared::bots::secret_service_errors::BotSecretServiceFailureReason;

    let runtime_only = BTreeMap::from([("XDG_RUNTIME_DIR".to_owned(), "/run/user/1000".to_owned())]);
    let derived = secret_service_authority_environment_with_socket_check(&runtime_only, |p| p == "/run/user/1000/bus");
    assert_eq!(derived.get("DBUS_SESSION_BUS_ADDRESS").map(String::as_str), Some("unix:path=/run/user/1000/bus"));

    let missing_sock = secret_service_authority_environment_with_socket_check(&runtime_only, |_| false);
    assert_eq!(missing_sock.get("DBUS_SESSION_BUS_ADDRESS"), None);

    // Explicit invalid bus does NOT fall back to XDG_RUNTIME_DIR/bus.
    let explicit_tcp = BTreeMap::from([
        ("XDG_RUNTIME_DIR".to_owned(), "/run/user/1000".to_owned()),
        ("DBUS_SESSION_BUS_ADDRESS".to_owned(), "tcp:host=remote".to_owned()),
    ]);
    let no_fallback = secret_service_authority_environment_with_socket_check(&explicit_tcp, |_| true);
    assert_eq!(no_fallback.get("DBUS_SESSION_BUS_ADDRESS"), None);

    // Exit code classification without leaking stderr.
    let cases = [
        (3, "locked /home/u", Some(BotSecretServiceFailureReason::SecretServiceLocked)),
        (2, "no daemon", Some(BotSecretServiceFailureReason::SecretServiceUnavailable)),
        (
            127,
            "error while loading shared libraries: libsecret-1.so.0: cannot open",
            Some(BotSecretServiceFailureReason::SecretServiceMissingLibsecret),
        ),
        (127, "exec failed /opt/aiden/helper", Some(BotSecretServiceFailureReason::SecretServiceHelperUnavailable)),
        (6, "unknown failure", None),
    ];
    for (code, stderr, expected_reason) in cases {
        let stderr_owned = stderr.to_owned();
        let command: SecretServiceAuthorityCommand = Arc::new(move |_: &[String], _: Option<&str>| {
            Ok(BotCapabilityCommandResult {
                exit_code: Some(code),
                stdout: String::new(),
                stderr: stderr_owned.clone(),
            })
        });
        let anchor = create_bot_capability_secret_service_anchor(
            &BotCapabilitySecretServiceItemOptions::new(account()).with_command(command),
        );
        let err = anchor.load().unwrap_err();
        assert_eq!(err.reason, expected_reason, "exit code {code}");
        assert!(!err.message.contains("/home/u"));
        assert!(!err.message.contains("/opt/aiden/helper"));
    }
}
