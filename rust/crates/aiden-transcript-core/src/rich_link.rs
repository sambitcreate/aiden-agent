//! `renderer/lib/rich-link.ts`: offline URL classification for rich links (no fetch) and the
//! plain-message web link tokenizer. Segment offsets are byte offsets into the Rust string.

use std::sync::LazyLock;

use regex::Regex;
use url::Url;

use crate::js::{collapse_whitespace, trim};

/// The rich preview budget per message.
pub const MAX_RICH_LINKS_PER_MESSAGE: usize = 50;
const PRIMARY_LABEL_LIMIT: usize = 160;
const SECONDARY_LABEL_LIMIT: usize = 120;
const DISPLAY_URL_LIMIT: usize = 240;

/// `RichLinkProvider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RichLinkProvider {
    /// GitHub.
    Github,
    /// GitLab.
    Gitlab,
    /// Google Drive.
    GoogleDrive,
    /// SharePoint and OneDrive.
    Sharepoint,
    /// Box.
    Box,
    /// Notion.
    Notion,
    /// Slack.
    Slack,
    /// Microsoft Teams.
    Teams,
    /// Microsoft Outlook.
    Outlook,
}

impl RichLinkProvider {
    /// The TS id.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Gitlab => "gitlab",
            Self::GoogleDrive => "google-drive",
            Self::Sharepoint => "sharepoint",
            Self::Box => "box",
            Self::Notion => "notion",
            Self::Slack => "slack",
            Self::Teams => "teams",
            Self::Outlook => "outlook",
        }
    }
}

/// `RichLinkResourceKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RichLinkResourceKind {
    /// `repository`.
    Repository,
    /// `pull-request`.
    PullRequest,
    /// `issue`.
    Issue,
    /// `commit`.
    Commit,
    /// `release`.
    Release,
    /// `workflow`.
    Workflow,
    /// `discussion`.
    Discussion,
    /// `file`.
    File,
    /// `folder`.
    Folder,
    /// `document`.
    Document,
    /// `spreadsheet`.
    Spreadsheet,
    /// `presentation`.
    Presentation,
    /// `workspace`.
    Workspace,
    /// `message`.
    Message,
    /// `meeting`.
    Meeting,
    /// `email`.
    Email,
    /// `calendar`.
    Calendar,
    /// `link`.
    Link,
}

impl RichLinkResourceKind {
    /// The TS id.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Repository => "repository",
            Self::PullRequest => "pull-request",
            Self::Issue => "issue",
            Self::Commit => "commit",
            Self::Release => "release",
            Self::Workflow => "workflow",
            Self::Discussion => "discussion",
            Self::File => "file",
            Self::Folder => "folder",
            Self::Document => "document",
            Self::Spreadsheet => "spreadsheet",
            Self::Presentation => "presentation",
            Self::Workspace => "workspace",
            Self::Message => "message",
            Self::Meeting => "meeting",
            Self::Email => "email",
            Self::Calendar => "calendar",
            Self::Link => "link",
        }
    }
}

/// `RichLinkDescriptor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichLinkDescriptor {
    /// Provider.
    pub provider: RichLinkProvider,
    /// Provider display name.
    pub provider_label: String,
    /// Resource kind.
    pub resource_kind: RichLinkResourceKind,
    /// Resource kind display name.
    pub resource_label: String,
    /// The inline label.
    pub primary_label: String,
    /// A second line (`#247`, the repo of a file).
    pub secondary_label: Option<String>,
    /// Host and path only: never credentials, query, or fragment.
    pub safe_display_url: String,
}

/// `WebLinkSegment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebLinkSegment {
    /// Plain text.
    Text {
        /// The text.
        text: String,
        /// Byte start.
        start: usize,
        /// Byte end.
        end: usize,
    },
    /// A web link.
    Link {
        /// The link text.
        text: String,
        /// The href (equal to the text).
        href: String,
        /// Byte start.
        start: usize,
        /// Byte end.
        end: usize,
    },
}

impl WebLinkSegment {
    /// The segment text.
    pub fn text(&self) -> &str {
        match self {
            Self::Text { text, .. } | Self::Link { text, .. } => text,
        }
    }

    /// The href of a link segment.
    pub fn href(&self) -> Option<&str> {
        match self {
            Self::Link { href, .. } => Some(href),
            Self::Text { .. } => None,
        }
    }
}

fn hostname(url: &Url) -> &str {
    url.host_str().unwrap_or("")
}

fn has_host(url: &Url, host: &str) -> bool {
    let name = hostname(url);
    name == host || name.strip_suffix(host).is_some_and(|rest| rest.ends_with('.'))
}

fn exact_host(url: &Url, hosts: &[&str]) -> bool {
    hosts.contains(&hostname(url))
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).and_then(|d| u8::try_from(d).ok())
}

/// `decodeURIComponent`, or `None` where JavaScript throws.
pub fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = bytes.get(i + 1).copied().and_then(hex)?;
            let lo = bytes.get(i + 2).copied().and_then(hex)?;
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn encode(value: &str, keep: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if c.is_ascii_alphanumeric() || keep.contains(c) {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

/// `encodeURIComponent`.
pub fn encode_uri_component(value: &str) -> String {
    encode(value, "-_.!~*'()")
}

/// `encodeURI`.
pub fn encode_uri(value: &str) -> String {
    encode(value, "-_.!~*'();/?:@&=+$,#")
}

fn path_parts(url: &Url) -> Vec<String> {
    url.path()
        .split('/')
        .filter(|part| !part.is_empty())
        .map(|part| decode_uri_component(part).unwrap_or_else(|| part.to_owned()))
        .collect()
}

fn clean_label(value: &str, fallback: &str) -> String {
    let dashed: String = value.chars().map(|c| if c == '-' || c == '_' { ' ' } else { c }).collect();
    let cleaned = trim(&collapse_whitespace(&dashed)).to_owned();
    if cleaned.is_empty() { fallback.to_owned() } else { cleaned }
}

fn bound_text(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_owned();
    }
    let mut out: String = value.chars().take(limit - 1).collect();
    out.push('…');
    out
}

fn safe_path(url: &Url, parts: &[String]) -> String {
    let path = if parts.is_empty() {
        String::new()
    } else {
        format!("/{}", parts.iter().map(|p| encode_uri_component(p)).collect::<Vec<_>>().join("/"))
    };
    format!("{}{path}", hostname(url))
}

#[allow(clippy::too_many_arguments, reason = "mirrors the TS descriptor() signature")]
fn descriptor(
    provider: RichLinkProvider,
    provider_label: &str,
    resource_kind: RichLinkResourceKind,
    resource_label: &str,
    primary_label: &str,
    safe_display_url: &str,
    secondary_label: Option<String>,
) -> RichLinkDescriptor {
    RichLinkDescriptor {
        provider,
        provider_label: provider_label.to_owned(),
        resource_kind,
        resource_label: resource_label.to_owned(),
        primary_label: bound_text(primary_label, PRIMARY_LABEL_LIMIT),
        safe_display_url: bound_text(safe_display_url, DISPLAY_URL_LIMIT),
        secondary_label: secondary_label.filter(|s| !s.is_empty()).map(|s| bound_text(&s, SECONDARY_LABEL_LIMIT)),
    }
}

fn first_chars(value: &str, n: usize) -> String {
    // `slice(0, 12)` on an identifier (UTF-16 units; identifiers are ASCII in practice).
    value.chars().take(n).collect()
}

fn describe_github(url: &Url) -> Option<RichLinkDescriptor> {
    use RichLinkKindAlias as K;
    use RichLinkProvider::Github;
    if !exact_host(url, &["github.com"]) {
        return None;
    }
    let parts = path_parts(url);
    let owner = parts.first().map(String::as_str).unwrap_or("");
    let repository = parts.get(1).map(String::as_str).unwrap_or("");
    let path = safe_path(url, &parts);
    if owner.is_empty() || repository.is_empty() {
        let label = if owner.is_empty() { "GitHub" } else { owner };
        return Some(descriptor(Github, "GitHub", K::Workspace, "Profile", label, &path, None));
    }
    let repo_label = format!("{owner}/{repository}");
    let section = parts.get(2).map(|s| s.to_lowercase());
    let identifier = parts.get(3).filter(|s| !s.is_empty());
    let last = parts.last().filter(|s| !s.is_empty()).map_or(repository, String::as_str);
    Some(match (section.as_deref(), identifier) {
        (Some("pull"), Some(id)) => {
            descriptor(Github, "GitHub", K::PullRequest, "Pull request", &repo_label, &path, Some(format!("#{id}")))
        }
        (Some("issues"), Some(id)) => {
            descriptor(Github, "GitHub", K::Issue, "Issue", &repo_label, &path, Some(format!("#{id}")))
        }
        (Some("commit"), Some(id)) => {
            descriptor(Github, "GitHub", K::Commit, "Commit", &repo_label, &path, Some(first_chars(id, 12)))
        }
        (Some("releases"), _) => {
            let release = parts.get(4).filter(|s| !s.is_empty()).or(identifier);
            descriptor(
                Github,
                "GitHub",
                K::Release,
                "Release",
                &repo_label,
                &path,
                release.map(|r| clean_label(r, "Release")),
            )
        }
        (Some("actions"), _) => descriptor(Github, "GitHub", K::Workflow, "Workflow run", &repo_label, &path, None),
        (Some("discussions"), Some(id)) => {
            descriptor(Github, "GitHub", K::Discussion, "Discussion", &repo_label, &path, Some(format!("#{id}")))
        }
        (Some("blob"), _) => descriptor(
            Github,
            "GitHub",
            K::File,
            "File",
            &clean_label(last, repository),
            &path,
            Some(repo_label.clone()),
        ),
        (Some("tree"), _) => descriptor(
            Github,
            "GitHub",
            K::Folder,
            "Folder",
            &clean_label(last, repository),
            &path,
            Some(repo_label.clone()),
        ),
        _ => descriptor(Github, "GitHub", K::Repository, "Repository", &repo_label, &path, None),
    })
}

type RichLinkKindAlias = RichLinkResourceKind;

fn describe_gitlab(url: &Url) -> Option<RichLinkDescriptor> {
    use RichLinkKindAlias as K;
    use RichLinkProvider::Gitlab;
    if !exact_host(url, &["gitlab.com"]) {
        return None;
    }
    let parts = path_parts(url);
    if parts.is_empty() {
        return Some(descriptor(Gitlab, "GitLab", K::Workspace, "Workspace", "GitLab", hostname(url), None));
    }
    let path = safe_path(url, &parts);
    let separator = parts.iter().position(|p| p == "-");
    let project_parts = &parts[..separator.unwrap_or(parts.len())];
    let project_label = project_parts.join("/");
    let Some(separator) = separator else {
        return Some(descriptor(Gitlab, "GitLab", K::Repository, "Project", &project_label, &path, None));
    };
    let section = parts.get(separator + 1).map(|s| s.to_lowercase());
    let identifier = parts.get(separator + 2).filter(|s| !s.is_empty());
    let last_or = |fallback: &str| -> String {
        let last = parts
            .last()
            .filter(|s| !s.is_empty())
            .or_else(|| project_parts.last().filter(|s| !s.is_empty()))
            .map_or(fallback, String::as_str);
        clean_label(last, fallback)
    };
    Some(match (section.as_deref(), identifier) {
        (Some("merge_requests"), Some(id)) => {
            descriptor(Gitlab, "GitLab", K::PullRequest, "Merge request", &project_label, &path, Some(format!("!{id}")))
        }
        (Some("issues"), Some(id)) => {
            descriptor(Gitlab, "GitLab", K::Issue, "Issue", &project_label, &path, Some(format!("#{id}")))
        }
        (Some("commit"), Some(id)) => {
            descriptor(Gitlab, "GitLab", K::Commit, "Commit", &project_label, &path, Some(first_chars(id, 12)))
        }
        (Some("pipelines"), id) => {
            descriptor(Gitlab, "GitLab", K::Workflow, "Pipeline", &project_label, &path, id.map(|id| format!("#{id}")))
        }
        (Some("releases"), id) => descriptor(
            Gitlab,
            "GitLab",
            K::Release,
            "Release",
            &project_label,
            &path,
            id.map(|id| clean_label(id, "Release")),
        ),
        (Some("blob"), _) => {
            descriptor(Gitlab, "GitLab", K::File, "File", &last_or("File"), &path, Some(project_label.clone()))
        }
        (Some("tree"), _) => {
            descriptor(Gitlab, "GitLab", K::Folder, "Folder", &last_or("Folder"), &path, Some(project_label.clone()))
        }
        _ => descriptor(Gitlab, "GitLab", K::Repository, "Project", &project_label, &path, None),
    })
}

fn describe_google(url: &Url) -> Option<RichLinkDescriptor> {
    use RichLinkKindAlias as K;
    use RichLinkProvider::GoogleDrive;
    let parts = path_parts(url);
    let host = hostname(url);
    if exact_host(url, &["docs.google.com"]) {
        match parts.first().map(|p| p.to_lowercase()).as_deref() {
            Some("document") => {
                return Some(descriptor(
                    GoogleDrive,
                    "Google Drive",
                    K::Document,
                    "Google Doc",
                    "Document",
                    &format!("{host}/document"),
                    None,
                ));
            }
            Some("spreadsheets") => {
                return Some(descriptor(
                    GoogleDrive,
                    "Google Drive",
                    K::Spreadsheet,
                    "Google Sheet",
                    "Spreadsheet",
                    &format!("{host}/spreadsheets"),
                    None,
                ));
            }
            Some("presentation") => {
                return Some(descriptor(
                    GoogleDrive,
                    "Google Drive",
                    K::Presentation,
                    "Google Slides",
                    "Presentation",
                    &format!("{host}/presentation"),
                    None,
                ));
            }
            _ => {}
        }
    }
    if exact_host(url, &["drive.google.com"]) {
        let is_folder = parts.first().is_some_and(|p| p == "drive") && parts.get(1).is_some_and(|p| p == "folders");
        return Some(if is_folder {
            descriptor(GoogleDrive, "Google Drive", K::Folder, "Folder", "Shared folder", host, None)
        } else {
            descriptor(GoogleDrive, "Google Drive", K::File, "File", "Shared file", host, None)
        });
    }
    None
}

fn first_label(url: &Url) -> &str {
    hostname(url).split('.').next().unwrap_or("")
}

fn describe_sharepoint(url: &Url) -> Option<RichLinkDescriptor> {
    use RichLinkKindAlias as K;
    let sharepoint = has_host(url, "sharepoint.com");
    if !sharepoint && !exact_host(url, &["onedrive.live.com", "1drv.ms"]) {
        return None;
    }
    let looks_like_folder = path_parts(url).iter().any(|part| {
        let lower = part.to_lowercase();
        lower.contains("folder") || lower == ":f:"
    });
    let primary = if sharepoint {
        let first = first_label(url);
        clean_label(if first.is_empty() { "SharePoint" } else { first }, "SharePoint")
    } else {
        "Shared item".to_owned()
    };
    Some(descriptor(
        RichLinkProvider::Sharepoint,
        if sharepoint { "SharePoint" } else { "OneDrive" },
        if looks_like_folder { K::Folder } else { K::File },
        if looks_like_folder { "Folder" } else { "Shared item" },
        &primary,
        hostname(url),
        None,
    ))
}

fn describe_box(url: &Url) -> Option<RichLinkDescriptor> {
    use RichLinkKindAlias as K;
    if !has_host(url, "box.com") {
        return None;
    }
    let parts = path_parts(url);
    let folder = parts.iter().any(|p| p.to_lowercase() == "folder");
    let file = parts.iter().any(|p| p.to_lowercase() == "file");
    let label = if folder {
        "Shared folder"
    } else if file {
        "Shared file"
    } else {
        "Shared item"
    };
    Some(descriptor(
        RichLinkProvider::Box,
        "Box",
        if folder { K::Folder } else { K::File },
        if folder { "Folder" } else { "File" },
        label,
        hostname(url),
        None,
    ))
}

static NOTION_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)(?:-|^)(?:[0-9a-f]{32}|[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})$").ok());

fn describe_notion(url: &Url) -> Option<RichLinkDescriptor> {
    if !exact_host(url, &["notion.so", "www.notion.so"]) && !has_host(url, "notion.site") {
        return None;
    }
    let parts = path_parts(url);
    let last = parts.last().filter(|s| !s.is_empty()).map_or("Notion page", String::as_str);
    let without_id = match NOTION_ID.as_ref() {
        Some(re) => re.replace(last, "").into_owned(),
        None => last.to_owned(),
    };
    Some(descriptor(
        RichLinkProvider::Notion,
        "Notion",
        RichLinkResourceKind::Document,
        "Page",
        &clean_label(&without_id, "Notion page"),
        hostname(url),
        None,
    ))
}

fn describe_slack(url: &Url) -> Option<RichLinkDescriptor> {
    use RichLinkKindAlias as K;
    if !has_host(url, "slack.com") {
        return None;
    }
    let parts = path_parts(url);
    let archive = parts.iter().position(|p| p == "archives");
    let channel = archive.and_then(|i| parts.get(i + 1)).filter(|c| !c.is_empty());
    let host = hostname(url);
    let workspace = if host == "app.slack.com" {
        "Slack".to_owned()
    } else {
        let first = first_label(url);
        clean_label(if first.is_empty() { "Slack" } else { first }, "Slack")
    };
    let display = match (archive, channel) {
        (Some(_), Some(channel)) => format!("{host}/archives/{}", encode_uri(channel)),
        _ => host.to_owned(),
    };
    Some(descriptor(
        RichLinkProvider::Slack,
        "Slack",
        if archive.is_some() { K::Message } else { K::Workspace },
        if archive.is_some() { "Message" } else { "Workspace" },
        &workspace,
        &display,
        channel.map(|c| format!("Channel {c}")),
    ))
}

fn describe_teams(url: &Url) -> Option<RichLinkDescriptor> {
    use RichLinkKindAlias as K;
    if !exact_host(url, &["teams.microsoft.com", "teams.live.com"]) {
        return None;
    }
    let parts: Vec<String> = path_parts(url).iter().map(|p| p.to_lowercase()).collect();
    let meeting = parts.iter().any(|p| p == "meetup-join" || p == "meet");
    let message = parts.iter().any(|p| p == "message" || p == "l");
    let (kind, label, primary) = if meeting {
        (K::Meeting, "Meeting", "Teams meeting")
    } else if message {
        (K::Message, "Message", "Teams message")
    } else {
        (K::Workspace, "Workspace", "Microsoft Teams")
    };
    Some(descriptor(RichLinkProvider::Teams, "Microsoft Teams", kind, label, primary, hostname(url), None))
}

fn describe_outlook(url: &Url) -> Option<RichLinkDescriptor> {
    use RichLinkKindAlias as K;
    if !exact_host(url, &["outlook.office.com", "outlook.office365.com", "outlook.live.com", "outlook.cloud.microsoft"])
    {
        return None;
    }
    let calendar = url.path().to_lowercase().contains("calendar");
    Some(if calendar {
        descriptor(
            RichLinkProvider::Outlook,
            "Microsoft Outlook",
            K::Calendar,
            "Calendar",
            "Outlook calendar",
            hostname(url),
            None,
        )
    } else {
        descriptor(
            RichLinkProvider::Outlook,
            "Microsoft Outlook",
            K::Email,
            "Email",
            "Outlook email",
            hostname(url),
            None,
        )
    })
}

/// `describeRichLink`: a local preview descriptor for a supported service URL, else `None`.
pub fn describe_rich_link(href: &str) -> Option<RichLinkDescriptor> {
    let url = Url::parse(href).ok()?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }
    // An explicit non-default port is a distinct origin; it never inherits a provider label.
    if url.port().is_some() {
        return None;
    }
    describe_github(&url)
        .or_else(|| describe_gitlab(&url))
        .or_else(|| describe_google(&url))
        .or_else(|| describe_sharepoint(&url))
        .or_else(|| describe_box(&url))
        .or_else(|| describe_notion(&url))
        .or_else(|| describe_slack(&url))
        .or_else(|| describe_teams(&url))
        .or_else(|| describe_outlook(&url))
}

const SIMPLE_TRAILING_PUNCTUATION: [char; 8] = ['.', ',', '!', '?', ':', ';', '\'', '"'];
const CLOSING_TO_OPENING: [(char, char); 3] = [(')', '('), (']', '['), ('}', '{')];

fn trim_web_url_candidate(candidate: &str) -> &str {
    let mut unmatched: Vec<(char, usize)> = CLOSING_TO_OPENING
        .iter()
        .map(|&(closing, opening)| {
            let balance = candidate.chars().fold(0i64, |b, c| {
                if c == opening {
                    b - 1
                } else if c == closing {
                    b + 1
                } else {
                    b
                }
            });
            (closing, usize::try_from(balance.max(0)).unwrap_or(0))
        })
        .collect();
    let mut end = candidate.len();
    while let Some(last) = candidate[..end].chars().next_back() {
        if SIMPLE_TRAILING_PUNCTUATION.contains(&last) {
            end -= last.len_utf8();
            continue;
        }
        if let Some(entry) = unmatched.iter_mut().find(|(c, n)| *c == last && *n > 0) {
            entry.1 -= 1;
            end -= last.len_utf8();
            continue;
        }
        break;
    }
    &candidate[..end]
}

fn is_valid_web_url(value: &str) -> bool {
    Url::parse(value).is_ok_and(|url| (url.scheme() == "http" || url.scheme() == "https") && !hostname(&url).is_empty())
}

#[derive(Debug, Clone, Copy)]
struct TextRange {
    start: usize,
    end: usize,
}

struct TextLine<'a> {
    start: usize,
    end: usize,
    value: &'a str,
}

fn text_lines(content: &str) -> Vec<TextLine<'_>> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < content.len() {
        let newline = content[start..].find('\n').map(|i| start + i);
        let end = newline.map_or(content.len(), |n| n + 1);
        let raw = &content[start..newline.unwrap_or(content.len())];
        lines.push(TextLine { start, end, value: raw.strip_suffix('\r').unwrap_or(raw) });
        start = end;
    }
    lines
}

struct FenceMarker<'a> {
    character: u8,
    length: usize,
    rest: &'a str,
}

fn fence_marker(line: &str) -> Option<FenceMarker<'_>> {
    let bytes = line.as_bytes();
    let indent = bytes.iter().take(3).take_while(|b| **b == b' ').count();
    let character = *bytes.get(indent)?;
    if character != b'`' && character != b'~' {
        return None;
    }
    let mut end = indent;
    while bytes.get(end) == Some(&character) {
        end += 1;
    }
    let length = end - indent;
    (length >= 3).then(|| FenceMarker { character, length, rest: &line[end..] })
}

fn fenced_code_ranges(content: &str) -> Vec<TextRange> {
    let lines = text_lines(content);
    let mut ranges = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let opening_line = &lines[index];
        let Some(opening) = fence_marker(opening_line.value) else {
            index += 1;
            continue;
        };
        let closing = (index + 1..lines.len()).find(|&i| {
            fence_marker(lines[i].value).is_some_and(|c| {
                c.character == opening.character && c.length >= opening.length && trim(c.rest).is_empty()
            })
        });
        let end = closing.map_or(content.len(), |c| lines[c].end);
        ranges.push(TextRange { start: opening_line.start, end });
        match closing {
            Some(c) => index = c + 1,
            None => break,
        }
    }
    ranges
}

fn backtick_code_ranges(content: &str, fenced: &[TextRange]) -> Vec<TextRange> {
    let bytes = content.as_bytes();
    let mut ranges = Vec::new();
    let mut fenced_index = 0;
    let mut cursor = 0;
    while cursor < bytes.len() {
        let Some(start) = content[cursor..].find('`').map(|i| cursor + i) else { break };
        while fenced.get(fenced_index).is_some_and(|r| r.end <= start) {
            fenced_index += 1;
        }
        if let Some(range) = fenced.get(fenced_index).filter(|r| start >= r.start && start < r.end) {
            cursor = range.end;
            continue;
        }
        let mut delimiter_end = start + 1;
        while bytes.get(delimiter_end) == Some(&b'`') {
            delimiter_end += 1;
        }
        let delimiter = &content[start..delimiter_end];
        let mut search_from = delimiter_end;
        let mut closing_start = None;
        while search_from < bytes.len() {
            let Some(candidate) = content[search_from..].find(delimiter).map(|i| search_from + i) else { break };
            let extends_before = candidate > 0 && bytes[candidate - 1] == b'`';
            let extends_after = bytes.get(candidate + delimiter.len()) == Some(&b'`');
            if !extends_before && !extends_after {
                closing_start = Some(candidate);
                break;
            }
            search_from = candidate + 1;
        }
        let end = closing_start.map_or(bytes.len(), |c| c + delimiter.len());
        ranges.push(TextRange { start, end });
        cursor = end;
    }
    ranges
}

fn merge_text_ranges(mut ranges: Vec<TextRange>) -> Vec<TextRange> {
    ranges.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    let mut merged: Vec<TextRange> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(previous) if range.start <= previous.end => previous.end = previous.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

static WEB_URL_PATTERN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)https?://[^\t\n\x0B\x0C\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}<>]+",
    )
    .ok()
});

/// `tokenizeWebLinks`: split plain message text into text and web link segments, leaving URLs
/// inside backtick code and fenced code literal.
pub fn tokenize_web_links(content: &str) -> Vec<WebLinkSegment> {
    let mut segments = Vec::new();
    let fenced = fenced_code_ranges(content);
    let mut code = backtick_code_ranges(content, &fenced);
    code.extend(fenced.iter().copied());
    let code = merge_text_ranges(code);
    let mut code_index = 0;
    let mut cursor = 0;
    if let Some(pattern) = WEB_URL_PATTERN.as_ref() {
        for found in pattern.find_iter(content) {
            let match_start = found.start();
            while code.get(code_index).is_some_and(|r| r.end <= match_start) {
                code_index += 1;
            }
            if code.get(code_index).is_some_and(|r| match_start >= r.start && match_start < r.end) {
                continue;
            }
            let url_text = trim_web_url_candidate(found.as_str());
            if url_text.is_empty() || !is_valid_web_url(url_text) {
                continue;
            }
            if match_start > cursor {
                segments.push(WebLinkSegment::Text {
                    text: content[cursor..match_start].to_owned(),
                    start: cursor,
                    end: match_start,
                });
            }
            let link_end = match_start + url_text.len();
            segments.push(WebLinkSegment::Link {
                text: url_text.to_owned(),
                href: url_text.to_owned(),
                start: match_start,
                end: link_end,
            });
            cursor = link_end;
        }
    }
    if cursor < content.len() {
        segments.push(WebLinkSegment::Text { text: content[cursor..].to_owned(), start: cursor, end: content.len() });
    }
    if segments.is_empty() {
        segments.push(WebLinkSegment::Text { text: content.to_owned(), start: 0, end: content.len() });
    }
    segments
}
