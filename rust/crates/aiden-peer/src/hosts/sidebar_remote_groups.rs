//! 1:1 Rust port of `renderer/lib/sidebar-remote-groups.ts` and `renderer/shared/peer-feed-inbox.ts`.

use std::collections::{BTreeMap, BTreeSet};

use aiden_json::Value;
use aiden_shared::chat_row_state::ChatRowState;
use serde::{Deserialize, Serialize};

use crate::hosts::host_chat_adapter::{HostAvailability, HostChatCapability};
use crate::types::{
    LOCAL_HOST_ID, PeerBlockedReason, PeerHostFeedSnapshot, PeerHostStatus, PeerHostView, PeerRepositoryIdentity,
    PeerRunState, PeerSupervisorState,
};

/// `LOCAL_SIDEBAR_HOST_ID`.
pub const LOCAL_SIDEBAR_HOST_ID: &str = LOCAL_HOST_ID;

/// Shown for a paired host with no name. Never a bare "Mac" or "computer".
pub const UNNAMED_PAIRED_HOST_LABEL: &str = "Paired computer";

/// `CHAT_PENDING_ATTENTION_SUMMARY_MAX`.
pub const CHAT_PENDING_ATTENTION_SUMMARY_MAX: usize = 200;

/// `localComputerNoun`: `"Mac"` on macOS (`darwin`), `"computer"` elsewhere.
pub fn local_computer_noun(platform: Option<&str>) -> &'static str {
    if platform == Some("darwin") { "Mac" } else { "computer" }
}

/// `thisComputerLabel` / `localMachineLabel`.
pub fn local_machine_label(platform: Option<&str>) -> &'static str {
    if platform == Some("darwin") { "This Mac" } else { "This computer" }
}

/// `projectOrderKey` (matches `sidebar-organization.ts`: local uses raw id, remote uses `host:id`).
pub fn project_order_key(host_id: &str, id: &str) -> String {
    if host_id == LOCAL_SIDEBAR_HOST_ID { id.to_owned() } else { format!("{host_id}:{id}") }
}

/// `SidebarMachineFilter`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum SidebarMachineFilter {
    #[default]
    All,
    Local,
    Host(String),
}

impl SidebarMachineFilter {
    pub fn from_str_value(s: &str) -> Self {
        if s == "local" {
            Self::Local
        } else if let Some(host_id) = s.strip_prefix("host:") {
            Self::Host(host_id.to_owned())
        } else {
            Self::All
        }
    }

    pub fn as_string(&self) -> String {
        match self {
            Self::All => "all".to_owned(),
            Self::Local => "local".to_owned(),
            Self::Host(id) => format!("host:{id}"),
        }
    }
}

/// `SidebarProjectGrouping`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SidebarProjectGrouping {
    #[default]
    Separate,
    Repository,
    RepositoryPath,
}

/// `ChatTriageEntry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTriageEntry {
    pub revision: u64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<i64>,
}

/// `SidebarHost`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarHost {
    pub id: String,
    pub label: String,
    pub availability: HostAvailability,
    pub blocked_reason: Option<PeerBlockedReason>,
}

/// `SidebarProjectSummary` (local or remote).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSidebarProject {
    pub key: String,
    pub name: String,
    pub search_text: Option<String>,
    pub created_at: Option<i64>,
    pub last_activity_at: Option<i64>,
    pub workspace_id: String,
}

/// `RemoteSidebarProject`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSidebarProject {
    pub key: String,
    pub name: String,
    pub search_text: String,
    pub created_at: Option<i64>,
    pub last_activity_at: Option<i64>,
    pub host_id: String,
    pub host_label: String,
    pub workspace_id: String,
    pub repository: Option<PeerRepositoryIdentity>,
    pub branch_name: Option<String>,
    pub stale: bool,
}

/// Either a local or remote sidebar project member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarProjectMember {
    Local(LocalSidebarProject),
    Remote(RemoteSidebarProject),
}

impl SidebarProjectMember {
    pub fn key(&self) -> &str {
        match self {
            Self::Local(p) => &p.key,
            Self::Remote(p) => &p.key,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Local(p) => &p.name,
            Self::Remote(p) => &p.name,
        }
    }

    pub fn search_text(&self) -> &str {
        match self {
            Self::Local(p) => p.search_text.as_deref().unwrap_or(&p.name),
            Self::Remote(p) => &p.search_text,
        }
    }

    pub fn created_at(&self) -> Option<i64> {
        match self {
            Self::Local(p) => p.created_at,
            Self::Remote(p) => p.created_at,
        }
    }

    pub fn last_activity_at(&self) -> Option<i64> {
        match self {
            Self::Local(p) => p.last_activity_at,
            Self::Remote(p) => p.last_activity_at,
        }
    }

    pub fn machine_id(&self) -> &str {
        match self {
            Self::Local(_) => LOCAL_SIDEBAR_HOST_ID,
            Self::Remote(p) => &p.host_id,
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }
}

/// `LocalSidebarChat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSidebarChat {
    pub key: String,
    pub project_key: String,
    pub title: String,
    pub created_at: Option<i64>,
    pub last_activity_at: Option<i64>,
    pub chat_id: String,
}

/// `RemoteSidebarChat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSidebarChat {
    pub key: String,
    pub project_key: String,
    pub title: String,
    pub created_at: Option<i64>,
    pub last_activity_at: Option<i64>,
    pub host_id: String,
    pub host_label: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub row_state: ChatRowState,
    pub unread: bool,
    pub last_run_failed: bool,
    pub stale: bool,
    pub revision: Option<String>,
    pub attention_since: Option<i64>,
    pub run_started_at: Option<i64>,
    pub last_assistant_at: Option<i64>,
    pub last_assistant_message_id: Option<String>,
    pub triage: Option<ChatTriageEntry>,
    pub attention_summary: Option<String>,
}

/// Either a local or remote sidebar chat.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "matches TS SidebarChatMember union without boxing callers")]
pub enum SidebarChatMember {
    Local(LocalSidebarChat),
    Remote(RemoteSidebarChat),
}

impl SidebarChatMember {
    pub fn project_key(&self) -> &str {
        match self {
            Self::Local(c) => &c.project_key,
            Self::Remote(c) => &c.project_key,
        }
    }

    pub fn set_project_key(&mut self, key: String) {
        match self {
            Self::Local(c) => c.project_key = key,
            Self::Remote(c) => c.project_key = key,
        }
    }
}

/// `RemoteChatRowActionId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteChatRowActionId {
    Open,
    MarkRead,
    Rename,
}

/// `RemoteChatRowAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteChatRowAction {
    pub id: RemoteChatRowActionId,
    pub disabled: bool,
}

/// `remoteChatRowActions`.
pub fn remote_chat_row_actions(
    chat: &RemoteSidebarChat,
    capabilities: &BTreeSet<HostChatCapability>,
) -> Vec<RemoteChatRowAction> {
    let mut actions = vec![RemoteChatRowAction { id: RemoteChatRowActionId::Open, disabled: false }];
    if chat.unread && capabilities.contains(&HostChatCapability::MarkRead) {
        actions.push(RemoteChatRowAction { id: RemoteChatRowActionId::MarkRead, disabled: chat.stale });
    }
    if chat.revision.is_some() && capabilities.contains(&HostChatCapability::Rename) {
        actions.push(RemoteChatRowAction { id: RemoteChatRowActionId::Rename, disabled: chat.stale });
    }
    actions
}

/// `hostAvailability`.
pub fn host_availability(status: Option<&PeerHostStatus>) -> (HostAvailability, Option<PeerBlockedReason>) {
    match status.map(|s| &s.state) {
        Some(PeerSupervisorState::Connected { .. }) => (HostAvailability::Online, None),
        Some(PeerSupervisorState::Backoff { .. }) => (HostAvailability::Offline, None),
        Some(PeerSupervisorState::Blocked { reason }) => (HostAvailability::Blocked, Some(*reason)),
        _ => (HostAvailability::Connecting, None),
    }
}

/// `sidebarHosts`.
pub fn sidebar_hosts(views: &[PeerHostView], statuses: &[PeerHostStatus]) -> Vec<SidebarHost> {
    let enabled: Vec<&PeerHostView> = views.iter().filter(|v| v.enabled).collect();
    let by_status: BTreeMap<&str, &PeerHostStatus> = statuses.iter().map(|s| (s.host_id.as_str(), s)).collect();
    fn name_of(v: &PeerHostView) -> &str {
        let t = v.name.trim();
        if t.is_empty() { UNNAMED_PAIRED_HOST_LABEL } else { t }
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    counts.insert(local_machine_label(Some("darwin")).to_lowercase(), 1);
    counts.insert(local_machine_label(Some("linux")).to_lowercase(), 1);
    for v in &enabled {
        *counts.entry(name_of(v).to_lowercase()).or_insert(0) += 1;
    }
    enabled
        .into_iter()
        .map(|v| {
            let name = name_of(v);
            let shared = counts.get(&name.to_lowercase()).copied().unwrap_or(0) > 1;
            let suffix: String = v.id.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
            let label = if shared { format!("{name} ({suffix})") } else { name.to_owned() };
            let (availability, blocked_reason) = host_availability(by_status.get(v.id.as_str()).copied());
            SidebarHost { id: v.id.clone(), label, availability, blocked_reason }
        })
        .collect()
}

/// `peerFeedTime`: parses an RFC 3339 timestamp field from a feed row into epoch ms.
pub fn peer_feed_time(row: &Value, field: &str) -> Option<i64> {
    let s = row.get(field)?.as_str()?;
    let dt = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()?;
    Some((dt.unix_timestamp_nanos() / 1_000_000) as i64)
}

/// `reportedTriage`.
pub fn reported_triage(row: &Value) -> Option<ChatTriageEntry> {
    let rev = row.get("triageRevision")?.as_f64()?;
    if !rev.is_finite() || rev.fract() != 0.0 || rev < 1.0 {
        return None;
    }
    let rev = rev as u64;
    let pinned_at = peer_feed_time(row, "pinnedAt");
    let done_at = peer_feed_time(row, "doneAt");
    let snoozed_until = peer_feed_time(row, "snoozedUntil");
    let updated_at = 0i64.max(pinned_at.unwrap_or(0)).max(done_at.unwrap_or(0));
    Some(ChatTriageEntry { revision: rev, updated_at, pinned_at, done_at, snoozed_until })
}

pub fn is_peer_live_run_state(state: &str) -> bool {
    matches!(state, "working" | "needs_approval" | "needs_input")
}

/// `latestPeerRuns`.
pub fn latest_peer_runs(runs: &[PeerRunState]) -> BTreeMap<String, PeerRunState> {
    let mut map = BTreeMap::new();
    for run in runs {
        map.insert(run.chat_id.clone(), run.clone());
    }
    map
}

fn parse_chat_row_state(s: &str) -> Option<ChatRowState> {
    match s {
        "needs_approval" => Some(ChatRowState::NeedsApproval),
        "needs_input" => Some(ChatRowState::NeedsInput),
        "working" => Some(ChatRowState::Working),
        "idle" => Some(ChatRowState::Idle),
        _ => None,
    }
}

fn row_state_rank(s: ChatRowState) -> u8 {
    match s {
        ChatRowState::NeedsApproval => 0,
        ChatRowState::NeedsInput => 1,
        ChatRowState::Working => 2,
        ChatRowState::Idle => 3,
    }
}

fn more_urgent(left: ChatRowState, right: ChatRowState) -> ChatRowState {
    if row_state_rank(left) <= row_state_rank(right) { left } else { right }
}

/// `PeerFeedChatState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerFeedChatState {
    pub row_state: ChatRowState,
    pub host_unread: bool,
    pub last_run_failed: bool,
    pub attention_since: Option<i64>,
    pub run_started_at: Option<i64>,
    pub last_assistant_at: Option<i64>,
    pub triage: Option<ChatTriageEntry>,
}

/// `peerFeedChatState`.
pub fn peer_feed_chat_state(row: &Value, run: Option<&PeerRunState>, stale: bool) -> PeerFeedChatState {
    let summary_state =
        row.get("rowState").and_then(Value::as_str).and_then(parse_chat_row_state).unwrap_or_else(|| {
            if row.get("activity").and_then(Value::as_str) == Some("active") {
                ChatRowState::Working
            } else {
                ChatRowState::Idle
            }
        });
    let run_state = run
        .filter(|r| is_peer_live_run_state(&r.state))
        .and_then(|r| parse_chat_row_state(&r.state))
        .unwrap_or(ChatRowState::Idle);
    let mut row_state = more_urgent(run_state, summary_state);
    if stale && row_state == ChatRowState::Working {
        row_state = ChatRowState::Idle;
    }
    let host_unread = match row.get("unread").and_then(Value::as_bool) {
        Some(v) => v,
        None => run.is_some_and(|r| r.unread),
    };
    PeerFeedChatState {
        row_state,
        host_unread,
        last_run_failed: row.get("lastRunFailed").and_then(Value::as_bool) == Some(true),
        attention_since: peer_feed_time(row, "attentionSince"),
        run_started_at: peer_feed_time(row, "runStartedAt"),
        last_assistant_at: peer_feed_time(row, "lastAssistantAt"),
        triage: reported_triage(row),
    }
}

/// `peerFeedBotAttention`.
pub fn peer_feed_bot_attention(row: &Value) -> (bool, bool) {
    let needs_you = row.get("needsYou").and_then(Value::as_bool) == Some(true);
    let failed = !needs_you && row.get("failed").and_then(Value::as_bool) == Some(true);
    (needs_you, failed)
}

fn is_format_or_control(ch: char) -> bool {
    if matches!(ch, '\u{200C}' | '\u{200D}') {
        return false;
    }
    if ch.is_control() {
        return true;
    }
    let cp = ch as u32;
    matches!(
        cp,
        0x00AD
            | 0x061C
            | 0x180E
            | 0x200B
            | 0x200E..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

fn strip_format_preserving_flag_tags(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\u{1F3F4}' {
            // Check for complete emoji tag sequence: U+1F3F4 [U+E0020..=U+E007E]+ U+E007F
            let mut j = i + 1;
            while j < chars.len() && matches!(chars[j] as u32, 0xE0020..=0xE007E) {
                j += 1;
            }
            if j > i + 1 && j < chars.len() && chars[j] == '\u{E007F}' {
                for &c in &chars[i..=j] {
                    out.push(c);
                }
                i = j + 1;
                continue;
            }
        }
        if !is_format_or_control(chars[i]) {
            out.push(chars[i]);
        }
        i += 1;
    }
    out
}

/// `clipPendingAttentionSummary`.
pub fn clip_pending_attention_summary(value: Option<&Value>, max: usize) -> String {
    let Some(raw) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let ws_collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = strip_format_preserving_flag_tags(&ws_collapsed);
    let mut normalized = String::with_capacity(cleaned.len());
    let mut prev_space = false;
    for ch in cleaned.trim().chars() {
        if ch == ' ' {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            prev_space = false;
            normalized.push(ch);
        }
    }
    let chars: Vec<char> = normalized.chars().collect();
    if chars.len() <= max {
        normalized
    } else {
        let prefix: String = chars[..max.saturating_sub(1)].iter().collect();
        format!("{}…", strip_format_preserving_flag_tags(&prefix))
    }
}

fn non_empty_trimmed(row: &Value, field: &str) -> Option<String> {
    row.get(field).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned)
}

fn repository_of(row: &Value) -> Option<PeerRepositoryIdentity> {
    let obj = row.get("repository")?.as_object()?;
    let canonical_key = obj.get("canonicalKey")?.as_str().filter(|s| !s.is_empty())?.to_owned();
    let relative_path = obj.get("relativePath")?.as_str()?.to_owned();
    Some(PeerRepositoryIdentity { canonical_key, relative_path })
}

/// `RemoteSidebarRows`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteSidebarRows {
    pub projects: Vec<RemoteSidebarProject>,
    pub chats: Vec<RemoteSidebarChat>,
}

/// `remoteSidebarRows`.
pub fn remote_sidebar_rows(
    host: &SidebarHost,
    snapshot: Option<&PeerHostFeedSnapshot>,
    is_open: impl Fn(&str, &str) -> bool,
) -> RemoteSidebarRows {
    let Some(snapshot) = snapshot else {
        return RemoteSidebarRows::default();
    };
    if snapshot.host_id != host.id {
        return RemoteSidebarRows::default();
    }
    let stale = snapshot.stale || host.availability != HostAvailability::Online;
    let projects: Vec<RemoteSidebarProject> = snapshot
        .workspaces
        .iter()
        .filter_map(|row| {
            let id = row.get("id")?.as_str()?;
            let name = non_empty_trimmed(row, "name").unwrap_or_else(|| "Untitled project".to_owned());
            let repo_name = non_empty_trimmed(row, "repositoryName").unwrap_or_default();
            Some(RemoteSidebarProject {
                key: project_order_key(&host.id, id),
                search_text: format!("{name} {repo_name} {}", host.label),
                name,
                created_at: peer_feed_time(row, "createdAt"),
                last_activity_at: peer_feed_time(row, "updatedAt"),
                host_id: host.id.clone(),
                host_label: host.label.clone(),
                workspace_id: id.to_owned(),
                repository: repository_of(row),
                branch_name: non_empty_trimmed(row, "branchName"),
                stale,
            })
        })
        .collect();
    let runs = latest_peer_runs(&snapshot.runs);
    let chats: Vec<RemoteSidebarChat> = snapshot
        .summaries
        .iter()
        .filter_map(|row| {
            let id = row.get("id")?.as_str()?;
            let workspace_id = non_empty_trimmed(row, "workspaceId")?;
            let run = runs.get(id);
            let st = peer_feed_chat_state(row, run, stale);
            let unread = !is_open(&host.id, id) && st.host_unread;
            let revision = non_empty_trimmed(row, "revision");
            let waiting = matches!(st.row_state, ChatRowState::NeedsApproval | ChatRowState::NeedsInput);
            let attention_summary = if waiting {
                run.filter(|r| is_peer_live_run_state(&r.state)).and_then(|r| r.attention_summary.clone())
            } else {
                None
            };
            Some(RemoteSidebarChat {
                key: project_order_key(&host.id, id),
                project_key: project_order_key(&host.id, &workspace_id),
                title: non_empty_trimmed(row, "title").unwrap_or_else(|| "New chat".to_owned()),
                created_at: peer_feed_time(row, "createdAt"),
                last_activity_at: peer_feed_time(row, "updatedAt"),
                host_id: host.id.clone(),
                host_label: host.label.clone(),
                chat_id: id.to_owned(),
                workspace_id,
                row_state: st.row_state,
                unread,
                last_run_failed: st.last_run_failed,
                stale,
                revision,
                attention_since: st.attention_since,
                run_started_at: st.run_started_at,
                last_assistant_at: st.last_assistant_at,
                last_assistant_message_id: row.get("lastAssistantMessageId").and_then(Value::as_str).map(str::to_owned),
                triage: st.triage,
                attention_summary,
            })
        })
        .collect();
    RemoteSidebarRows { projects, chats }
}

/// `effectiveMachineFilter`.
pub fn effective_machine_filter(filter: &SidebarMachineFilter, hosts: &[SidebarHost]) -> SidebarMachineFilter {
    if hosts.is_empty() {
        return SidebarMachineFilter::All;
    }
    match filter {
        SidebarMachineFilter::Host(host_id) => {
            if hosts.iter().any(|h| h.id == *host_id) {
                filter.clone()
            } else {
                SidebarMachineFilter::All
            }
        }
        other => other.clone(),
    }
}

/// `machineFilterLabel`.
pub fn machine_filter_label(filter: &SidebarMachineFilter, hosts: &[SidebarHost], platform: Option<&str>) -> String {
    match filter {
        SidebarMachineFilter::All => "All computers".to_owned(),
        SidebarMachineFilter::Local => local_machine_label(platform).to_owned(),
        SidebarMachineFilter::Host(host_id) => hosts
            .iter()
            .find(|h| h.id == *host_id)
            .map(|h| h.label.clone())
            .unwrap_or_else(|| "All computers".to_owned()),
    }
}

/// `SidebarProjectEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarProjectEntry {
    pub key: String,
    pub name: String,
    pub search_text: String,
    pub created_at: Option<i64>,
    pub last_activity_at: Option<i64>,
    pub primary: SidebarProjectMember,
    pub members: Vec<SidebarProjectMember>,
}

/// `CombinedSidebarRows`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CombinedSidebarRows {
    pub projects: Vec<SidebarProjectEntry>,
    pub chats: Vec<SidebarChatMember>,
}

/// `combineSidebarRows`.
pub fn combine_sidebar_rows(
    local_projects: &[LocalSidebarProject],
    local_chats: &[LocalSidebarChat],
    remote: &[RemoteSidebarRows],
    hosts: &[SidebarHost],
    filter: &SidebarMachineFilter,
    grouping: SidebarProjectGrouping,
    local_repository: impl Fn(&LocalSidebarProject) -> Option<PeerRepositoryIdentity>,
) -> CombinedSidebarRows {
    let effective = effective_machine_filter(filter, hosts);
    let show_local = matches!(effective, SidebarMachineFilter::All | SidebarMachineFilter::Local);
    let shown_host = |host_id: &str| match &effective {
        SidebarMachineFilter::All => true,
        SidebarMachineFilter::Host(id) => id == host_id,
        SidebarMachineFilter::Local => false,
    };
    let host_order: BTreeMap<&str, usize> = hosts.iter().enumerate().map(|(i, h)| (h.id.as_str(), i)).collect();
    let mut remote_projects: Vec<RemoteSidebarProject> =
        remote.iter().flat_map(|rows| rows.projects.iter()).filter(|p| shown_host(&p.host_id)).cloned().collect();
    remote_projects.sort_by(|left, right| {
        let lo = host_order.get(left.host_id.as_str()).copied().unwrap_or(usize::MAX);
        let ro = host_order.get(right.host_id.as_str()).copied().unwrap_or(usize::MAX);
        lo.cmp(&ro).then_with(|| left.host_label.cmp(&right.host_label)).then_with(|| left.key.cmp(&right.key))
    });

    let mut candidates: Vec<SidebarProjectMember> = Vec::new();
    if show_local {
        candidates.extend(local_projects.iter().cloned().map(SidebarProjectMember::Local));
    }
    candidates.extend(remote_projects.into_iter().map(SidebarProjectMember::Remote));

    let group_key_of = |member: &SidebarProjectMember| -> Option<String> {
        if grouping == SidebarProjectGrouping::Separate {
            return None;
        }
        let repo = match member {
            SidebarProjectMember::Remote(r) => r.repository.clone(),
            SidebarProjectMember::Local(l) => local_repository(l),
        }?;
        Some(match grouping {
            SidebarProjectGrouping::Repository => repo.canonical_key,
            SidebarProjectGrouping::RepositoryPath => {
                serde_json::json!([repo.canonical_key, repo.relative_path]).to_string()
            }
            SidebarProjectGrouping::Separate => unreachable!(),
        })
    };

    let mut groups: Vec<Vec<SidebarProjectMember>> = Vec::new();
    let mut by_group_key: BTreeMap<String, usize> = BTreeMap::new();
    for project in candidates {
        let gkey = group_key_of(&project);
        if let Some(gk) = &gkey
            && let Some(&idx) = by_group_key.get(gk)
            && !groups[idx].iter().any(|m| m.machine_id() == project.machine_id())
        {
            groups[idx].push(project);
            continue;
        }
        let idx = groups.len();
        groups.push(vec![project]);
        if let Some(gk) = gkey {
            by_group_key.entry(gk).or_insert(idx);
        }
    }

    let mut project_key_for: BTreeMap<String, String> = BTreeMap::new();
    let projects: Vec<SidebarProjectEntry> = groups
        .into_iter()
        .map(|members| {
            let primary = members[0].clone();
            if members.len() == 1 {
                return SidebarProjectEntry {
                    key: primary.key().to_owned(),
                    name: primary.name().to_owned(),
                    search_text: primary.search_text().to_owned(),
                    created_at: primary.created_at(),
                    last_activity_at: primary.last_activity_at(),
                    primary,
                    members,
                };
            }
            for member in &members[1..] {
                project_key_for.insert(member.key().to_owned(), primary.key().to_owned());
            }
            let search_text = members.iter().map(SidebarProjectMember::search_text).collect::<Vec<_>>().join(" ");
            let created_at = members.iter().filter_map(SidebarProjectMember::created_at).min();
            let last_activity_at = members.iter().filter_map(SidebarProjectMember::last_activity_at).max();
            SidebarProjectEntry {
                key: primary.key().to_owned(),
                name: primary.name().to_owned(),
                search_text,
                created_at,
                last_activity_at,
                primary,
                members,
            }
        })
        .collect();

    let mut chats: Vec<SidebarChatMember> = Vec::new();
    if show_local {
        chats.extend(local_chats.iter().cloned().map(SidebarChatMember::Local));
    }
    for rows in remote {
        for chat in &rows.chats {
            if shown_host(&chat.host_id) {
                chats.push(SidebarChatMember::Remote(chat.clone()));
            }
        }
    }
    for chat in &mut chats {
        if let Some(merged) = project_key_for.get(chat.project_key()) {
            chat.set_project_key(merged.clone());
        }
    }
    CombinedSidebarRows { projects, chats }
}

/// `projectEntryMachineLabels`.
pub fn project_entry_machine_labels(entry: &SidebarProjectEntry, platform: Option<&str>) -> Vec<String> {
    entry
        .members
        .iter()
        .map(|member| match member {
            SidebarProjectMember::Remote(r) => r.host_label.clone(),
            SidebarProjectMember::Local(_) => local_machine_label(platform).to_owned(),
        })
        .collect()
}
