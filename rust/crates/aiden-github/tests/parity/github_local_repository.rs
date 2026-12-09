//! port-of: main/services/github/github-local-repository.test.ts

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use aiden_github::credentials::{GitHubCredentialSource, GitHubCredentialSourceOptions};
use aiden_github::local_repository::{
    LocalGitHubRepository, LocalRepositoryAvailability, LocalRepositoryResolver, LocalRepositoryResolverOptions,
    LocalRepositoryResult, ParsedRemoteUrl, RepositoryResolver, parse_git_remote_url,
};
use tempfile::TempDir;

use crate::support::env_map;

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn make_repo() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    git(dir.path(), &["init", "--quiet", "--initial-branch", "main"]);
    git(
        dir.path(),
        &[
            "-c",
            "user.name=Aiden",
            "-c",
            "user.email=aiden@example.test",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    dir
}

/// ts: a fork checkout reads upstream as the base and the fork as the head
#[test]
fn a_fork_checkout_reads_upstream_as_the_base_and_the_fork_as_the_head() {
    let dir = make_repo();
    git(dir.path(), &["remote", "add", "origin", "git@github.com:Me/app.git"]);
    git(dir.path(), &["remote", "add", "upstream", "https://github.com/acme/app.git"]);
    git(dir.path(), &["checkout", "--quiet", "-b", "feature/login"]);
    git(dir.path(), &["config", "branch.feature/login.remote", "origin"]);
    git(dir.path(), &["config", "branch.feature/login.merge", "refs/heads/feature/login"]);
    let sha = git(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["update-ref", "refs/remotes/origin/feature/login", &sha]);

    let result = LocalRepositoryResolver::new(LocalRepositoryResolverOptions::default()).resolve(dir.path());
    assert_eq!(
        result,
        LocalRepositoryResult::Ok(LocalGitHubRepository {
            host: "github.com".into(),
            owner: "acme".into(),
            name: "app".into(),
            branch: Some("feature/login".into()),
            head_branch: Some("feature/login".into()),
            head_owner: Some("me".into()),
            head_sha: Some(sha),
        })
    );
}

/// ts: the remote marked by `gh repo set-default` wins over remote names
#[test]
fn the_remote_marked_by_gh_repo_set_default_wins_over_remote_names() {
    let dir = make_repo();
    git(dir.path(), &["remote", "add", "upstream", "https://github.com/acme/app.git"]);
    git(dir.path(), &["remote", "add", "mine", "https://github.com/me/app.git"]);
    git(dir.path(), &["config", "remote.mine.gh-resolved", "base"]);

    let result = LocalRepositoryResolver::new(LocalRepositoryResolverOptions::default()).resolve(dir.path());
    match result {
        LocalRepositoryResult::Ok(repo) => {
            assert_eq!(format!("{}/{}", repo.owner, repo.name), "me/app");
            assert_eq!(repo.branch.as_deref(), Some("main"));
            assert_eq!(repo.head_sha, None);
        }
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: push remote, merge ref, and insteadOf rewrites shape the head
#[test]
fn push_remote_merge_ref_and_instead_of_rewrites_shape_the_head() {
    let dir = make_repo();
    git(dir.path(), &["config", "url.https://github.com/.insteadOf", "gh:"]);
    git(dir.path(), &["remote", "add", "origin", "gh:acme/app"]);
    git(dir.path(), &["remote", "add", "fork", "gh:me/app"]);
    git(dir.path(), &["checkout", "--quiet", "-b", "local-name"]);
    git(dir.path(), &["config", "branch.local-name.remote", "origin"]);
    git(dir.path(), &["config", "branch.local-name.pushRemote", "fork"]);
    git(dir.path(), &["config", "branch.local-name.merge", "refs/heads/remote-name"]);
    let sha = git(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["update-ref", "refs/remotes/fork/local-name", &sha]);

    let result = LocalRepositoryResolver::new(LocalRepositoryResolverOptions::default()).resolve(dir.path());
    match result {
        LocalRepositoryResult::Ok(repo) => {
            assert_eq!(format!("{}/{}", repo.owner, repo.name), "acme/app");
            assert_eq!(repo.head_branch.as_deref(), Some("local-name"));
            assert_eq!(repo.head_owner.as_deref(), Some("me"));
            assert_eq!(repo.head_sha.as_deref(), Some(sha.as_str()));
        }
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: a triangular feature branch targets the push head, not the pull upstream
#[test]
fn a_triangular_feature_branch_targets_the_push_head_not_the_pull_upstream() {
    let dir = make_repo();
    git(dir.path(), &["remote", "add", "origin", "https://github.com/me/app.git"]);
    git(dir.path(), &["remote", "add", "upstream", "https://github.com/acme/app.git"]);
    git(dir.path(), &["checkout", "--quiet", "-b", "feature"]);
    git(dir.path(), &["config", "branch.feature.remote", "upstream"]);
    git(dir.path(), &["config", "branch.feature.merge", "refs/heads/main"]);
    git(dir.path(), &["config", "branch.feature.pushRemote", "origin"]);
    git(dir.path(), &["config", "push.default", "current"]);
    let sha = git(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["update-ref", "refs/remotes/origin/feature", &sha]);
    git(dir.path(), &["update-ref", "refs/remotes/upstream/main", &sha]);

    assert_eq!(git(dir.path(), &["rev-parse", "--abbrev-ref", "feature@{push}"]), "origin/feature");

    let result = LocalRepositoryResolver::new(LocalRepositoryResolverOptions::default()).resolve(dir.path());
    match result {
        LocalRepositoryResult::Ok(repo) => {
            assert_eq!(format!("{}/{}", repo.owner, repo.name), "acme/app");
            assert_eq!(repo.head_owner.as_deref(), Some("me"));
            assert_eq!(repo.head_branch.as_deref(), Some("feature"));
            assert_eq!(repo.head_sha.as_deref(), Some(sha.as_str()));
        }
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: SSH host aliases resolve to the GitHub host behind them
#[test]
fn ssh_host_aliases_resolve_to_the_github_host_behind_them() {
    let dir = make_repo();
    git(dir.path(), &["remote", "add", "origin", "git@github-work:acme/app.git"]);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asked_cb = Arc::clone(&asked);
    let resolver = LocalRepositoryResolver::new(LocalRepositoryResolverOptions {
        ssh_hostname: Some(Arc::new(move |alias| {
            asked_cb.lock().expect("lock").push(alias.to_owned());
            (alias == "github-work").then(|| "github.com".to_owned())
        })),
        ..Default::default()
    });

    let first = resolver.resolve(dir.path());
    let _second = resolver.resolve(dir.path());
    match first {
        LocalRepositoryResult::Ok(repo) => assert_eq!(repo.host, "github.com"),
        other => panic!("expected Ok, got {other:?}"),
    }
    assert_eq!(*asked.lock().expect("lock"), vec!["github-work"]);
}

/// ts: a global enterprise token does not accept an unknown workspace remote
#[test]
fn a_global_enterprise_token_does_not_accept_an_unknown_workspace_remote() {
    let dir = make_repo();
    git(dir.path(), &["remote", "add", "origin", "https://attacker.example/acme/app.git"]);
    let credentials = Arc::new(GitHubCredentialSource::new(GitHubCredentialSourceOptions {
        env: Some(Arc::new(|| env_map(&[("GH_ENTERPRISE_TOKEN", "enterprise-secret")]))),
        known_hosts: Some(Arc::new(Vec::new)),
        gh_auth_token: Some(Arc::new(|_| panic!("gh must not run for an unauthorized host"))),
        ..Default::default()
    }));
    let resolver = LocalRepositoryResolver::new(LocalRepositoryResolverOptions {
        is_github_host: Some(Arc::new(move |host| credentials.authorizes_host(host))),
        ssh_hostname: Some(Arc::new(|_| None)),
        ..Default::default()
    });

    assert_eq!(
        resolver.resolve(dir.path()),
        LocalRepositoryResult::Err {
            availability: LocalRepositoryAvailability::NotGithub,
            message: "This repository's remote is not hosted on GitHub.".into(),
        }
    );
}

/// ts: enterprise hosts count only when the host check accepts them
#[test]
fn enterprise_hosts_count_only_when_the_host_check_accepts_them() {
    let dir = make_repo();
    git(dir.path(), &["remote", "add", "origin", "https://git.corp.example/acme/app.git"]);

    let default_res = LocalRepositoryResolver::new(LocalRepositoryResolverOptions {
        ssh_hostname: Some(Arc::new(|_| None)),
        ..Default::default()
    })
    .resolve(dir.path());
    assert_eq!(
        default_res,
        LocalRepositoryResult::Err {
            availability: LocalRepositoryAvailability::NotGithub,
            message: "This repository's remote is not hosted on GitHub.".into(),
        }
    );

    let enterprise = LocalRepositoryResolver::new(LocalRepositoryResolverOptions {
        is_github_host: Some(Arc::new(|host| host == "git.corp.example")),
        ..Default::default()
    })
    .resolve(dir.path());
    match enterprise {
        LocalRepositoryResult::Ok(repo) => assert_eq!(repo.host, "git.corp.example"),
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: a folder outside git is not a repository
#[test]
fn a_folder_outside_git_is_not_a_repository() {
    let dir = TempDir::new().expect("tempdir");
    let res = LocalRepositoryResolver::new(LocalRepositoryResolverOptions::default()).resolve(dir.path());
    assert!(matches!(res, LocalRepositoryResult::Err { availability: LocalRepositoryAvailability::NotRepo, .. }));
}

/// ts: remote URLs parse across git's URL forms without keeping credentials
#[test]
fn remote_urls_parse_across_git_url_forms_without_keeping_credentials() {
    assert_eq!(
        parse_git_remote_url("git@github.com:Acme/App.git"),
        Some(ParsedRemoteUrl { host: "github.com".into(), owner: "acme".into(), name: "app".into(), ssh: true })
    );
    assert_eq!(
        parse_git_remote_url("ssh://git@ghe.example:2222/acme/app.git"),
        Some(ParsedRemoteUrl { host: "ghe.example".into(), owner: "acme".into(), name: "app".into(), ssh: true })
    );
    assert_eq!(
        parse_git_remote_url("https://user:secret@github.com/acme/app"),
        Some(ParsedRemoteUrl { host: "github.com".into(), owner: "acme".into(), name: "app".into(), ssh: false })
    );
    assert_eq!(parse_git_remote_url("/local/path/repo.git"), None);
    assert_eq!(parse_git_remote_url("https://github.com/acme/app/extra"), None);
    let _ = HashMap::<String, String>::new();
}
