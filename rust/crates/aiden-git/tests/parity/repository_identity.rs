//! port-of: main/services/repository-identity.test.ts

use std::path::Path;

use aiden_git::repository_identity::{
    RepositoryIdentity, canonical_repository_key, primary_remote_url, repository_relative_path,
};

use super::support::{create_repository, fixture_service};

/// ts: every common spelling of one remote shares a credential-free canonical key
#[test]
fn every_common_spelling_of_one_remote_shares_a_credential_free_canonical_key() {
    for url in [
        "https://github.com/Example/Aiden.git",
        "https://GitHub.com/Example/Aiden",
        "https://x-access-token:ghp_secretvalue@github.com/Example/Aiden.git",
        "https://user:p%40ss@github.com:8443/Example/Aiden.git?token=secret#frag",
        "git@github.com:Example/Aiden.git",
        "ssh://git@github.com:22/Example/Aiden.git",
        "git+ssh://git@github.com/Example/Aiden",
        "git://github.com/Example/Aiden.git/",
    ] {
        assert_eq!(canonical_repository_key(url).as_deref(), Some("github.com/Example/Aiden"), "{url}");
    }
}

/// ts: canonical keys never carry userinfo, ports, queries or secrets
#[test]
fn canonical_keys_never_carry_userinfo_ports_queries_or_secrets() {
    let key = canonical_repository_key(
        "https://deploy:hunter2-token@git.example.com:9443/team/sub/repo.git?private_token=abc",
    )
    .unwrap();
    assert_eq!(key, "git.example.com/team/sub/repo");
    for secret in ["deploy", "hunter2", "9443", "private_token", "abc", "@", ":"] {
        assert!(!key.contains(secret), "{secret}");
    }
}

/// ts: local paths, file URLs, transport helpers and unsafe paths have no identity
#[test]
fn local_paths_file_urls_transport_helpers_and_unsafe_paths_have_no_identity() {
    let too_long = format!("https://github.com/{}", "a".repeat(2_100));
    for url in [
        "",
        "   ",
        "/Users/me/src/aiden",
        "./aiden",
        "../aiden",
        "~/src/aiden",
        "C:\\src\\aiden",
        "C:/src/aiden",
        "file:///Users/me/src/aiden",
        "ext::ssh -i key host %S repo",
        "https://github.com/",
        "git@github.com:owner/../secret",
        "https://github.com/owner/%2e%2e%2fsecret",
        "https://github.com/owner/repo name",
        "https://github.com/owner/re\0po",
        "https://bad_host.example/owner/repo",
        &too_long,
    ] {
        assert_eq!(canonical_repository_key(url), None, "{url:?}");
    }
}

/// ts: relative paths are POSIX inside the repository and absent outside it
#[test]
fn relative_paths_are_posix_inside_the_repository_and_absent_outside_it() {
    let top = Path::new("/work/aiden");
    assert_eq!(repository_relative_path(top, top).as_deref(), Some(""));
    assert_eq!(repository_relative_path(top, &top.join("packages").join("cli")).as_deref(), Some("packages/cli"));
    assert_eq!(repository_relative_path(top, Path::new("/work/other")), None);
    assert_eq!(repository_relative_path(top, Path::new("/work")), None);
}

/// ts: the primary remote is origin, else the only remote
#[test]
fn the_primary_remote_is_origin_else_the_only_remote() {
    let remote = |name: &str, url: &str| format!("{name}\t{url} (fetch)\n{name}\t{url} (push)\n");
    let upstream = remote("upstream", "https://a.example/x/y");
    assert_eq!(
        primary_remote_url(&(upstream + &remote("origin", "git@b.example:o/r.git"))).as_deref(),
        Some("git@b.example:o/r.git")
    );
    let fork = remote("fork", "https://a.example/x/y");
    assert_eq!(primary_remote_url(&fork).as_deref(), Some("https://a.example/x/y"));
    assert_eq!(primary_remote_url(&(fork + &remote("upstream", "https://b.example/x/y"))), None);
    assert_eq!(primary_remote_url(""), None);
}

/// Rust-side wiring: a status read is what makes the folder's identity available.
#[test]
fn a_status_read_remembers_the_folder_s_identity() {
    let repo = create_repository();
    let root = repo.path().canonicalize().unwrap();
    repo.git(&["remote", "add", "origin", "https://user:secret@github.com/Example/Aiden.git"]);
    repo.write("packages/cli/main.rs", "");
    let packages = root.join("packages");

    let service = fixture_service(repo.root(), None, None);
    assert_eq!(service.cached_repository_identity(&packages), None, "nothing was read yet");
    service.info(&packages, None).unwrap();
    assert_eq!(
        service.cached_repository_identity(&packages),
        Some(RepositoryIdentity {
            canonical_key: "github.com/Example/Aiden".to_owned(),
            relative_path: "packages".to_owned()
        })
    );

    repo.git(&["remote", "remove", "origin"]);
    service.info(&packages, None).unwrap();
    assert_eq!(service.cached_repository_identity(&packages), None, "no remote, no identity");
}
