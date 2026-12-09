//! port-of: main/services/github/github-credentials.test.ts

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use aiden_github::credentials::{
    GhTokenError, GitHubCredentialMissingReason, GitHubCredentialProvider, GitHubCredentialResult,
    GitHubCredentialSource, GitHubCredentialSourceKind, GitHubCredentialSourceOptions, default_gh_hosts_path,
    environment_github_token, github_cli_environment, is_authorized_github_host, parse_gh_hosts_file,
};
use tempfile::TempDir;

use crate::support::{ManualClock, env_map};

fn make_source(
    env: HashMap<String, String>,
    gh: Option<Arc<dyn Fn(&str) -> Result<String, GhTokenError> + Send + Sync>>,
    clock: Arc<ManualClock>,
    known_hosts: Vec<String>,
) -> (Arc<GitHubCredentialSource>, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asked_cb = Arc::clone(&asked);
    let src = Arc::new(GitHubCredentialSource::new(GitHubCredentialSourceOptions {
        env: Some(Arc::new(move || env.clone())),
        clock: Some(clock),
        known_hosts: Some(Arc::new(move || known_hosts.clone())),
        gh_auth_token: Some(Arc::new(move |host| {
            asked_cb.lock().expect("lock").push(host.to_owned());
            match &gh {
                Some(f) => f(host),
                None => Err(GhTokenError::Failed("gh: not logged in".into())),
            }
        })),
        home: None,
    }));
    (src, asked)
}

/// ts: environment tokens follow gh's host precedence
#[test]
fn environment_tokens_follow_gh_host_precedence() {
    let env =
        env_map(&[("GH_TOKEN", "dotcom"), ("GITHUB_TOKEN", "dotcom-fallback"), ("GH_ENTERPRISE_TOKEN", "enterprise")]);
    assert_eq!(environment_github_token("github.com", &env).as_deref(), Some("dotcom"));
    assert_eq!(environment_github_token("acme.ghe.com", &env).as_deref(), Some("dotcom"));
    assert_eq!(environment_github_token("github.acme.test", &env), None);

    let mut with_host = env.clone();
    with_host.insert("GH_HOST".into(), "github.acme.test".into());
    assert_eq!(environment_github_token("github.acme.test", &with_host).as_deref(), Some("enterprise"));

    let mut other_host = env.clone();
    other_host.insert("GH_HOST".into(), "other.acme.test".into());
    assert_eq!(environment_github_token("github.acme.test", &other_host), None);
    assert_eq!(environment_github_token("attacker.example", &env), None);
    assert_eq!(environment_github_token("github.com", &env_map(&[("GITHUB_TOKEN", "only")])).as_deref(), Some("only"));
}

/// ts: an unknown remote host is not authorized by a global enterprise token
#[test]
fn an_unknown_remote_host_is_not_authorized_by_a_global_enterprise_token() {
    let env = env_map(&[("GH_ENTERPRISE_TOKEN", "enterprise-secret")]);
    let (credentials, asked) = make_source(env.clone(), None, ManualClock::new(0), vec![]);
    assert!(!is_authorized_github_host("attacker.example", &env, &[]));
    assert!(!credentials.authorizes_host("attacker.example"));
    assert!(!credentials.resolve("attacker.example").is_ok());
    assert!(asked.lock().expect("lock").is_empty());

    let (configured, asked2) = make_source(
        env_map(&[("GH_ENTERPRISE_TOKEN", "enterprise-secret"), ("GH_HOST", "git.corp.example")]),
        None,
        ManualClock::new(0),
        vec![],
    );
    assert!(configured.authorizes_host("git.corp.example"));
    assert!(!configured.authorizes_host("attacker.example"));
    match configured.resolve("git.corp.example") {
        GitHubCredentialResult::Ok(c) => assert_eq!(c.token, "enterprise-secret"),
        other => panic!("expected Ok, got {other:?}"),
    }
    assert!(!configured.resolve("attacker.example").is_ok());
    assert!(asked2.lock().expect("lock").is_empty());
}

/// ts: gh hosts.yml is discovered with GH_CONFIG_DIR, then XDG, then ~/.config/gh
#[test]
fn gh_hosts_yml_is_discovered_with_gh_config_dir_then_xdg_then_home() {
    let home = Path::new("/Users/ada");
    assert_eq!(default_gh_hosts_path(&HashMap::new(), home), home.join(".config/gh/hosts.yml"));
    assert!(!default_gh_hosts_path(&HashMap::new(), home).to_string_lossy().contains("Application Support"));
    assert_eq!(
        default_gh_hosts_path(&env_map(&[("XDG_CONFIG_HOME", "/Users/ada/xdg")]), home),
        Path::new("/Users/ada/xdg/gh/hosts.yml")
    );
    assert_eq!(
        default_gh_hosts_path(
            &env_map(&[("GH_CONFIG_DIR", "/tmp/gh-config"), ("XDG_CONFIG_HOME", "/Users/ada/xdg")]),
            home
        ),
        Path::new("/tmp/gh-config/hosts.yml")
    );
}

/// ts: default host discovery authorizes an enterprise login from gh's config directory
#[test]
fn default_host_discovery_authorizes_an_enterprise_login_from_gh_config_directory() {
    let root = TempDir::new().expect("tempdir");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let write_hosts = |dir: &Path, host: &str| {
        fs::create_dir_all(dir).expect("mkdir");
        fs::write(dir.join("hosts.yml"), format!("{host}:\n    oauth_token: ghe_must-not-be-read\n")).expect("write");
    };

    let config_dir = root.path().join("override");
    write_hosts(&config_dir, "git.corp.example");
    let asked_cb = Arc::clone(&asked);
    let config_dir_s = config_dir.to_string_lossy().into_owned();
    let from_override = GitHubCredentialSource::new(GitHubCredentialSourceOptions {
        env: Some(Arc::new(move || env_map(&[("GH_CONFIG_DIR", &config_dir_s)]))),
        gh_auth_token: Some(Arc::new(move |host| {
            asked_cb.lock().expect("lock").push(host.to_owned());
            Ok(format!("token-for-{host}"))
        })),
        ..Default::default()
    });
    assert!(from_override.authorizes_host("git.corp.example"));
    assert!(!from_override.authorizes_host("attacker.example"));
    match from_override.resolve("git.corp.example") {
        GitHubCredentialResult::Ok(c) => {
            assert_eq!(c.token, "token-for-git.corp.example");
            assert_eq!(c.source, GitHubCredentialSourceKind::Gh);
        }
        other => panic!("expected Ok, got {other:?}"),
    }
    assert!(!from_override.resolve("attacker.example").is_ok());
    assert_eq!(*asked.lock().expect("lock"), vec!["git.corp.example"]);

    let xdg_home = root.path().join("xdg");
    write_hosts(&xdg_home.join("gh"), "github.acme.test");
    let xdg_s = xdg_home.to_string_lossy().into_owned();
    let from_xdg = GitHubCredentialSource::new(GitHubCredentialSourceOptions {
        env: Some(Arc::new(move || env_map(&[("XDG_CONFIG_HOME", &xdg_s)]))),
        gh_auth_token: Some(Arc::new(|_| Ok("xdg-token".into()))),
        ..Default::default()
    });
    assert!(from_xdg.authorizes_host("github.acme.test"));
    match from_xdg.resolve("github.acme.test") {
        GitHubCredentialResult::Ok(c) => assert_eq!(c.token, "xdg-token"),
        other => panic!("expected Ok, got {other:?}"),
    }

    let empty_s = root.path().join("empty").to_string_lossy().into_owned();
    let missing_file = GitHubCredentialSource::new(GitHubCredentialSourceOptions {
        env: Some(Arc::new(move || env_map(&[("GH_CONFIG_DIR", &empty_s)]))),
        gh_auth_token: Some(Arc::new(|_| Ok("unused".into()))),
        ..Default::default()
    });
    assert!(!missing_file.authorizes_host("git.corp.example"));
}

/// ts: gh hosts.yml records known enterprise hosts without exposing tokens
#[test]
fn gh_hosts_yml_records_known_enterprise_hosts_without_exposing_tokens() {
    let hosts = parse_gh_hosts_file(
        "github.com:\n    oauth_token: gho_should-never-appear\n    user: octocat\ngit.corp.example:\n    oauth_token: ghe_should-never-appear\n",
    );
    assert_eq!(hosts, vec!["github.com", "git.corp.example"]);
    assert!(hosts.iter().all(|h| !h.contains("gho_") && !h.contains("ghe_")));
}

/// ts: an environment token is used without asking gh
#[test]
fn an_environment_token_is_used_without_asking_gh() {
    let (credentials, asked) = make_source(env_map(&[("GH_TOKEN", "env-token")]), None, ManualClock::new(0), vec![]);
    match credentials.resolve("github.com") {
        GitHubCredentialResult::Ok(c) => {
            assert_eq!(c.token, "env-token");
            assert_eq!(c.source, GitHubCredentialSourceKind::Environment);
        }
        other => panic!("expected Ok, got {other:?}"),
    }
    assert!(asked.lock().expect("lock").is_empty());
}

/// ts: gh auth token is asked per host and cached for five minutes
#[test]
fn gh_auth_token_is_asked_per_host_and_cached_for_five_minutes() {
    let clock = ManualClock::new(0);
    let (credentials, asked) = make_source(
        HashMap::new(),
        Some(Arc::new(|host| Ok(format!("token-for-{host}\n")))),
        Arc::clone(&clock),
        vec!["github.acme.test".into()],
    );
    let first = credentials.resolve("github.com");
    credentials.resolve("github.com");
    clock.set(4 * 60_000);
    credentials.resolve("github.com");
    match first {
        GitHubCredentialResult::Ok(c) => assert_eq!(c.token, "token-for-github.com"),
        other => panic!("expected Ok, got {other:?}"),
    }
    assert_eq!(*asked.lock().expect("lock"), vec!["github.com"]);

    clock.set(5 * 60_000 + 1);
    credentials.resolve("github.com");
    credentials.resolve("github.acme.test");
    assert_eq!(*asked.lock().expect("lock"), vec!["github.com", "github.com", "github.acme.test"]);
}

/// ts: concurrent resolves share one gh process
#[test]
fn concurrent_resolves_share_one_gh_process() {
    let clock = ManualClock::new(0);
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let calls = Arc::new(AtomicUsize::new(0));
    let entered_cb = Arc::clone(&entered);
    let release_cb = Arc::clone(&release);
    let calls_cb = Arc::clone(&calls);
    let (credentials, _) = make_source(
        HashMap::new(),
        Some(Arc::new(move |_| {
            if calls_cb.fetch_add(1, Ordering::SeqCst) == 0 {
                entered_cb.wait();
                release_cb.wait();
            }
            Ok("shared".into())
        })),
        clock,
        vec![],
    );
    let c1 = Arc::clone(&credentials);
    let t1 = thread::spawn(move || c1.resolve("github.com"));
    entered.wait();
    let c2 = Arc::clone(&credentials);
    let t2 = thread::spawn(move || c2.resolve("github.com"));
    let c3 = Arc::clone(&credentials);
    let t3 = thread::spawn(move || c3.resolve("github.com"));
    thread::sleep(std::time::Duration::from_millis(20));
    release.wait();
    assert!(t1.join().expect("t1").is_ok());
    assert!(t2.join().expect("t2").is_ok());
    assert!(t3.join().expect("t3").is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// ts: a missing token is remembered for ten seconds and reported by cause
#[test]
fn a_missing_token_is_remembered_for_ten_seconds_and_reported_by_cause() {
    let clock = ManualClock::new(0);
    let (credentials, asked) = make_source(HashMap::new(), None, Arc::clone(&clock), vec![]);
    let missing = credentials.resolve("github.com");
    assert!(matches!(
        missing,
        GitHubCredentialResult::Missing(ref m) if m.reason == GitHubCredentialMissingReason::Unauthenticated
    ));
    clock.set(9_000);
    credentials.resolve("github.com");
    assert_eq!(asked.lock().expect("lock").len(), 1);
    clock.set(10_001);
    credentials.resolve("github.com");
    assert_eq!(asked.lock().expect("lock").len(), 2);

    let no_cli = GitHubCredentialSource::new(GitHubCredentialSourceOptions {
        env: Some(Arc::new(HashMap::new)),
        gh_auth_token: Some(Arc::new(|_| Err(GhTokenError::NotFound("spawn gh ENOENT".into())))),
        ..Default::default()
    });
    let res = no_cli.resolve("github.com");
    assert!(matches!(
        res,
        GitHubCredentialResult::Missing(ref m) if m.reason == GitHubCredentialMissingReason::MissingTool
    ));
}

/// ts: invalidating a refused token makes the next resolve ask again
#[test]
fn invalidating_a_refused_token_makes_the_next_resolve_ask_again() {
    let issued = Arc::new(AtomicUsize::new(0));
    let issued_cb = Arc::clone(&issued);
    let (credentials, asked) = make_source(
        HashMap::new(),
        Some(Arc::new(move |_| {
            let n = issued_cb.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(format!("token-{n}"))
        })),
        ManualClock::new(0),
        vec![],
    );
    let first = match credentials.resolve("github.com") {
        GitHubCredentialResult::Ok(c) => c,
        other => panic!("expected Ok, got {other:?}"),
    };
    credentials.invalidate("github.com", Some("github.com:not-this-one"));
    credentials.resolve("github.com");
    assert_eq!(asked.lock().expect("lock").len(), 1, "a stale fingerprint must not drop the current token");

    credentials.invalidate("github.com", Some(&first.fingerprint));
    let second = match credentials.resolve("github.com") {
        GitHubCredentialResult::Ok(c) => c,
        other => panic!("expected Ok, got {other:?}"),
    };
    assert_eq!(second.token, "token-2");
    assert_ne!(second.fingerprint, first.fingerprint);
    assert!(!second.fingerprint.contains("token-2"));
}

/// ts: GitHub CLI environment removes Git routing while preserving noninteractive auth lookup
#[test]
fn github_cli_environment_removes_git_routing_while_preserving_noninteractive_auth_lookup() {
    let source = env_map(&[
        ("GIT_DIR", "/tmp/wrong.git"),
        ("GIT_CONFIG_KEY_0", "remote.origin.url"),
        ("GH_HOST", "github.example.test"),
        ("GH_REPO", "owner/other"),
        ("GH_TOKEN", "kept-for-gh"),
    ]);
    let env = github_cli_environment(&source);
    assert!(!env.contains_key("GIT_DIR"));
    assert!(!env.contains_key("GIT_CONFIG_KEY_0"));
    assert!(!env.contains_key("GH_HOST"));
    assert!(!env.contains_key("GH_REPO"));
    assert_eq!(env.get("GIT_TERMINAL_PROMPT").map(String::as_str), Some("0"));
    assert_eq!(env.get("GH_TOKEN").map(String::as_str), Some("kept-for-gh"));
}
