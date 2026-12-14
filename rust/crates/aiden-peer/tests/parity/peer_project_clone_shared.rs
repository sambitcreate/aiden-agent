//! port-of: renderer/shared/peer-project-clone.test.ts

use aiden_json::json;
use aiden_peer::{PeerProjectFile, parse_peer_project_clone};
use pretty_assertions::assert_eq;

/// ts: clone requests admit only explicit bounded environment text files and network remotes
#[test]
fn clone_requests_admit_only_explicit_bounded_environment_text_files_and_network_remotes() {
    let sel = format!("sel_{}", "a".repeat(43));
    let base_url = "git@example.invalid:acme/widget.git";
    let base = json!({
        "mode": "clone",
        "selection": sel,
        "url": base_url,
        "files": []
    });
    assert_eq!(parse_peer_project_clone(&base).unwrap().files, vec![]);

    let with_env = json!({
        "mode": "clone",
        "selection": sel,
        "url": base_url,
        "files": [{ "name": ".env.local", "content": "A=synthetic" }]
    });
    assert_eq!(
        parse_peer_project_clone(&with_env).unwrap().files,
        vec![PeerProjectFile { name: ".env.local".to_owned(), content: "A=synthetic".to_owned() }]
    );

    let five_max: Vec<_> =
        (0..5).map(|i| json!({ "name": format!(".env.{i}"), "content": "x".repeat(131_072) })).collect();
    let bad_files = vec![
        json!([{ "name": "../.env", "content": "" }]),
        json!([{ "name": ".git/config", "content": "" }]),
        json!([{ "name": ".env", "content": "binary\0" }]),
        json!([{ "name": ".env", "content": "x".repeat(131_073) }]),
        json!([{ "name": ".env", "content": "a" }, { "name": ".ENV", "content": "b" }]),
        aiden_json::Value::Array(five_max),
    ];
    for files in bad_files {
        let req = json!({
            "mode": "clone",
            "selection": sel,
            "url": base_url,
            "files": files
        });
        assert!(parse_peer_project_clone(&req).is_err());
    }

    for url in ["file:///tmp/repo", "ext::helper", "https://user:secret@example.invalid/repo.git"] {
        let req = json!({
            "mode": "clone",
            "selection": sel,
            "url": url,
            "files": []
        });
        assert!(parse_peer_project_clone(&req).is_err());
    }
}
