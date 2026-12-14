//! port-of: renderer/shared/workspace-intake.test.ts

use aiden_remote_host::workspace_intake::{parse_clone_url, workspace_clone_id};

/// ts: clone URLs accept network sources and name the repository
#[test]
fn clone_urls_accept_network_sources_and_name_the_repository() {
    let accepted = [
        ("https://github.com/acme/widget.git", "https://github.com/acme/widget.git", "widget"),
        ("  https://GitHub.com/acme/widget  ", "https://github.com/acme/widget", "widget"),
        ("https://gitlab.example.com/group/sub/tool.git", "https://gitlab.example.com/group/sub/tool.git", "tool"),
        ("git@github.com:acme/widget.git", "git@github.com:acme/widget.git", "widget"),
        ("git@example.com:widget", "git@example.com:widget", "widget"),
        ("ssh://git@example.com:2222/srv/widget.git", "ssh://git@example.com:2222/srv/widget.git", "widget"),
        ("acme/widget", "https://github.com/acme/widget.git", "widget"),
        ("acme/widget.git", "https://github.com/acme/widget.git", "widget"),
        ("acme-co/my.repo_2", "https://github.com/acme-co/my.repo_2.git", "my.repo_2"),
    ];
    for (input, expected_url, expected_repo) in accepted {
        assert_eq!(parse_clone_url(Some(input)), Ok((expected_url.to_owned(), expected_repo.to_owned())), "{input}");
    }
}

/// ts: clone URLs refuse local transports, option injection and malformed input
#[test]
fn clone_urls_refuse_local_transports_option_injection_and_malformed_input() {
    let long = format!("https://github.com/acme/{}", "x".repeat(2_100));
    let rejected: Vec<Option<&str>> = vec![
        Some(""),
        Some("   "),
        None,
        Some("--upload-pack=touch /tmp/pwned"),
        Some("-c core.sshCommand=evil"),
        Some("ext::sh -c touch% /tmp/pwned"),
        Some("ext::sh"),
        Some("fd::17"),
        Some("file:///etc"),
        Some("file:///Users/me/repo.git"),
        Some("/srv/repos/widget.git"),
        Some("./widget"),
        Some("../widget"),
        Some("~/widget"),
        Some("http://github.com/acme/widget.git"),
        Some("ftp://example.com/widget.git"),
        Some("git://example.com/widget.git"),
        Some("https://user:token@github.com/acme/widget.git"),
        Some("https://token@github.com/acme/widget.git"),
        Some("https://github.com/acme/widget.git?ref=main"),
        Some("https://github.com/acme/widget.git#main"),
        Some("https://github.com/"),
        Some("https://github.com/acme/.."),
        Some("https://github.com/acme/-widget"),
        Some("ssh://-oProxyCommand=touch%20x/widget"),
        Some("ssh://-oProxyCommand=x@example.com/widget"),
        Some("git@-oProxyCommand=x:widget"),
        Some("git@example.com:-oProxyCommand=x"),
        Some("git@example.com:acme/../../widget"),
        Some("git@example.com:acme/widget;rm"),
        Some("https://github.com/acme/widget\n--upload-pack=x"),
        Some("https://github.com/acme/wid get"),
        Some("https://github.com/acme/widget\u{0000}"),
        Some("acme/widget/extra"),
        Some("https://evil.example/x/.git.git"),
        Some("https://evil.example/x/.git"),
        Some("acme/.git.git"),
        Some("acme/.git"),
        Some("acme/.GIT.git"),
        Some("git@evil.example:x/.GIT.git"),
        Some("ssh://git@evil.example/x/.Git.git"),
        Some("acme/.hidden"),
        Some("https://evil.example/x/..git"),
        Some("-acme/widget"),
        Some(long.as_str()),
    ];
    for input in rejected {
        assert!(parse_clone_url(input).is_err(), "accepted {input:?}");
    }
}

/// ts: clone ids are bounded tokens
#[test]
fn clone_ids_are_bounded_tokens() {
    assert_eq!(workspace_clone_id(Some("clone_abc-1234")), Ok("clone_abc-1234".to_owned()));
    let too_long = "x".repeat(65);
    for bad in [Some("short"), Some("has space here"), Some("../../etc/passwd"), None, Some(too_long.as_str())] {
        let err = workspace_clone_id(bad).expect_err(&format!("expected reject for {bad:?}"));
        assert!(err.contains("Invalid clone identifier"), "{err}");
    }
}
