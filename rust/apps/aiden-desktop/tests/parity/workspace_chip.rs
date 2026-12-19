//! port-of: renderer/lib/workspace-chip.test.ts

use aiden_desktop::environment_ui::github_repository_url;

/// ts: github.com owner/name keys open the repository page
#[test]
fn github_com_owner_name_keys_open_the_repository_page() {
    for (key, url) in [
        ("github.com/sambitcreate/aiden-agent", "https://github.com/sambitcreate/aiden-agent"),
        ("github.com/Owner.Name/repo_1", "https://github.com/Owner.Name/repo_1"),
    ] {
        assert_eq!(github_repository_url(key).as_deref(), Some(url));
    }
}

/// ts: other hosts and non owner/name shapes have no GitHub link
#[test]
fn other_hosts_and_non_owner_name_shapes_have_no_github_link() {
    for key in [
        "gitlab.com/group/project",
        "github.example.com/team/repo",
        "github.com/group/subgroup/project",
        "github.com/owner",
        "github.com//repo",
        "github.com/owner/..",
        "github.com/owner/repo?x=1",
        "github.com/owner/re po",
    ] {
        assert_eq!(github_repository_url(key), None, "{key}");
    }
}
