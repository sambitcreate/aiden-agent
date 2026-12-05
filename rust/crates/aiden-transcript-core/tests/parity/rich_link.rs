//! port-of: renderer/lib/rich-link.test.ts

use aiden_transcript_core::rich_link::{
    MAX_RICH_LINKS_PER_MESSAGE, WebLinkSegment, describe_rich_link, tokenize_web_links,
};

fn joined(segments: &[WebLinkSegment]) -> String {
    segments.iter().map(WebLinkSegment::text).collect()
}

fn hrefs(segments: &[WebLinkSegment]) -> Vec<&str> {
    segments.iter().filter_map(WebLinkSegment::href).collect()
}

/// ts: supported service URLs produce local preview descriptors
#[test]
fn supported_service_urls_produce_local_preview_descriptors() {
    let cases = [
        ("https://github.com/openai/codex", "github", "repository", "openai/codex"),
        ("https://github.com/openai/codex/pull/247", "github", "pull-request", "openai/codex"),
        ("https://github.com/openai/codex/issues/12", "github", "issue", "openai/codex"),
        ("https://github.com/openai/codex/commit/abcdef1234567890", "github", "commit", "openai/codex"),
        ("https://github.com/openai/codex/releases/tag/v1.2.3", "github", "release", "openai/codex"),
        ("https://github.com/openai/codex/actions/runs/123", "github", "workflow", "openai/codex"),
        ("https://github.com/openai/codex/discussions/3", "github", "discussion", "openai/codex"),
        ("https://gitlab.com/group/project/-/merge_requests/9", "gitlab", "pull-request", "group/project"),
        ("https://gitlab.com/group/project/-/issues/8", "gitlab", "issue", "group/project"),
        ("https://docs.google.com/document/d/private-id/edit", "google-drive", "document", "Document"),
        ("https://docs.google.com/spreadsheets/d/private-id/edit", "google-drive", "spreadsheet", "Spreadsheet"),
        ("https://docs.google.com/presentation/d/private-id/edit", "google-drive", "presentation", "Presentation"),
        ("https://drive.google.com/drive/folders/private-id", "google-drive", "folder", "Shared folder"),
        ("https://tenant.sharepoint.com/:f:/s/Team/opaque", "sharepoint", "folder", "tenant"),
        ("https://onedrive.live.com/?id=secret", "sharepoint", "file", "Shared item"),
        ("https://app.box.com/folder/12345", "box", "folder", "Shared folder"),
        (
            "https://www.notion.so/Project-Roadmap-0123456789abcdef0123456789abcdef",
            "notion",
            "document",
            "Project Roadmap",
        ),
        (
            "https://www.notion.so/Project-Roadmap-01234567-89ab-cdef-0123-456789abcdef",
            "notion",
            "document",
            "Project Roadmap",
        ),
        ("https://workspace.slack.com/archives/C123/p1720000000000000", "slack", "message", "workspace"),
        ("https://teams.microsoft.com/l/meetup-join/opaque", "teams", "meeting", "Teams meeting"),
        ("https://outlook.office.com/calendar/view/month", "outlook", "calendar", "Outlook calendar"),
        ("https://outlook.live.com/mail/0/inbox/id/opaque", "outlook", "email", "Outlook email"),
    ];
    for (href, provider, resource_kind, primary_label) in cases {
        let result = describe_rich_link(href).unwrap_or_else(|| panic!("{href}"));
        assert_eq!(result.provider.as_str(), provider, "{href}");
        assert_eq!(result.resource_kind.as_str(), resource_kind, "{href}");
        assert_eq!(result.primary_label, primary_label, "{href}");
    }
}

/// ts: host matching rejects lookalikes, non-web protocols, and malformed URLs
#[test]
fn host_matching_rejects_lookalikes_non_web_protocols_and_malformed_urls() {
    for href in [
        "https://github.com.evil.example/openai/codex/pull/1",
        "https://gitlab.com.evil.example/group/project",
        "https://docs.google.com.evil.example/document/d/id",
        "https://slack.com.evil.example/archives/C1/p1",
        "https://notion.site.evil.example/page",
        "https://github.com:8443/openai/codex/pull/1",
        "http://gitlab.com:8080/group/project",
        "javascript:alert(1)",
        "file:///Users/example/repo",
        "/relative/path",
        "not a URL",
    ] {
        assert!(describe_rich_link(href).is_none(), "{href}");
    }
    let provider = |href| describe_rich_link(href).map(|d| d.provider.as_str());
    assert_eq!(provider("https://GITHUB.COM/openai/codex"), Some("github"));
    assert_eq!(provider("https://github.com:443/openai/codex"), Some("github"));
    assert_eq!(provider("http://github.com:80/openai/codex"), Some("github"));
}

/// ts: preview display values omit credentials, query secrets, fragments, and message timestamps
#[test]
fn preview_display_values_omit_credentials_query_secrets_fragments_and_message_timestamps() {
    let github =
        describe_rich_link("https://user:password@github.com/openai/codex/pull/247?token=secret#discussion_r1")
            .expect("github");
    assert_eq!(github.safe_display_url, "github.com/openai/codex/pull/247");
    for secret in ["user", "password", "secret", "discussion_r1"] {
        assert!(!github.safe_display_url.contains(secret));
    }
    assert_eq!(
        describe_rich_link("https://docs.google.com/document/d/private-id/edit?usp=sharing")
            .map(|d| d.safe_display_url),
        Some("docs.google.com/document".to_owned())
    );
    assert_eq!(
        describe_rich_link("https://workspace.slack.com/archives/C123/p1720000000000000?thread_ts=secret")
            .map(|d| d.safe_display_url),
        Some("workspace.slack.com/archives/C123".to_owned())
    );
}

/// ts: URL-derived labels and display paths stay bounded for adversarial links
#[test]
fn url_derived_labels_and_display_paths_stay_bounded_for_adversarial_links() {
    let long_segment = "界".repeat(500);
    let result =
        describe_rich_link(&format!("https://github.com/{long_segment}/repo/blob/main/{long_segment}")).expect("link");
    assert!(result.primary_label.chars().count() <= 160);
    assert!(result.secondary_label.as_deref().unwrap_or("").chars().count() <= 120);
    assert!(result.safe_display_url.chars().count() <= 240);
    let _ = describe_rich_link("https://github.com/openai/codex/blob/main/%E0%A4%A");
}

/// ts: plain-message tokenization preserves surrounding text and balanced punctuation
#[test]
fn plain_message_tokenization_preserves_surrounding_text_and_balanced_punctuation() {
    let content = "See (https://github.com/openai/codex/pull/247), then https://example.com/a_(b). Done.";
    let segments = tokenize_web_links(content);
    assert_eq!(joined(&segments), content);
    assert_eq!(hrefs(&segments), vec!["https://github.com/openai/codex/pull/247", "https://example.com/a_(b)"]);
}

/// ts: plain-message tokenization falls back without changing invalid and non-web text
#[test]
fn plain_message_tokenization_falls_back_without_changing_invalid_and_non_web_text() {
    for value in [
        "src/main.ts:42",
        "/Users/example/project",
        "person@example.com",
        "javascript:alert(1)",
        "https://[invalid host",
        "Unicode stays exact: 你好 👋",
    ] {
        let segments = tokenize_web_links(value);
        assert_eq!(joined(&segments), value);
        assert!(hrefs(&segments).is_empty(), "{value}");
    }
}

/// ts: plain-message tokenization leaves URLs in backtick code literal
#[test]
fn plain_message_tokenization_leaves_urls_in_backtick_code_literal() {
    let content = [
        "Run `curl https://github.com/acme/repo`.",
        "``Use https://gitlab.com/group/project here``.",
        "```sh\ncurl https://docs.google.com/document/d/private/edit\n```",
        "Unclosed `https://workspace.slack.com/archives/C1/p1",
    ]
    .join("\n");
    let segments = tokenize_web_links(&content);
    assert_eq!(joined(&segments), content);
    assert!(hrefs(&segments).is_empty());

    let with_outside = format!("{content}\nOpen https://github.com/openai/codex instead.");
    let outside = tokenize_web_links(&with_outside);
    assert_eq!(joined(&outside), with_outside);
    assert!(
        hrefs(&outside).is_empty(),
        "an unclosed backtick span intentionally protects the remainder of the message"
    );

    let closed_then_outside = "`https://github.com/acme/repo` https://github.com/openai/codex";
    assert_eq!(hrefs(&tokenize_web_links(closed_then_outside)), vec!["https://github.com/openai/codex"]);

    let fenced = [
        "```text",
        "A literal ``` run does not close this fence.",
        "https://github.com/acme/private",
        "```",
        "~~~sh",
        "curl https://gitlab.com/acme/private",
        "~~~~",
        "https://github.com/openai/codex",
    ]
    .join("\n");
    assert_eq!(hrefs(&tokenize_web_links(&fenced)), vec!["https://github.com/openai/codex"]);
}

/// ts: trailing delimiter trimming stays linear for long generated links
#[test]
fn trailing_delimiter_trimming_stays_linear_for_long_generated_links() {
    let trailing = ")".repeat(20_000);
    let value = format!("https://example.com/path{trailing}");
    let segments = tokenize_web_links(&value);
    assert!(matches!(segments.first(), Some(WebLinkSegment::Link { .. })));
    assert_eq!(segments.first().map(WebLinkSegment::text), Some("https://example.com/path"));
    assert_eq!(segments.get(1).map(WebLinkSegment::text), Some(trailing.as_str()));
}

/// ts: the rich preview budget remains explicitly bounded
#[test]
fn the_rich_preview_budget_remains_explicitly_bounded() {
    assert_eq!(MAX_RICH_LINKS_PER_MESSAGE, 50);
}
