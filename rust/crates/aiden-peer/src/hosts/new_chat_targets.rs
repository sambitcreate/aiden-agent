//! 1:1 Rust port of `renderer/lib/hosts/new-chat-targets.ts`.

use std::collections::{BTreeMap, BTreeSet};

use aiden_json::Value;
use aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES;

use crate::hosts::host_chat_adapter::{HostAvailability, HostChatCapability};
use crate::hosts::remote_host_adapter::{host_control_refusal, remote_host_capabilities};
use crate::hosts::sidebar_remote_groups::{
    SidebarHost, clip_pending_attention_summary, local_computer_noun, peer_feed_bot_attention, peer_feed_time,
    sidebar_hosts,
};
use crate::types::{PeerHostFeedSnapshot, PeerHostStatus, PeerHostView};

/// The longest preview a remote Bot row shows (`REMOTE_BOT_PREVIEW_MAX`).
pub const REMOTE_BOT_PREVIEW_MAX: usize = 140;

/// `NewChatMachine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChatMachine {
    pub host: SidebarHost,
    pub disabled_reason: Option<String>,
}

fn unavailable_reason(
    host: &SidebarHost,
    view: Option<&PeerHostView>,
    capability: HostChatCapability,
    action: &str,
    platform: Option<&str>,
) -> Option<String> {
    if !view.is_some_and(|v| remote_host_capabilities(v).contains(&capability)) {
        return Some(format!("{} hasn't allowed this {} to {action}.", host.label, local_computer_noun(platform)));
    }
    host_control_refusal(host.availability, host.blocked_reason, Some(&host.label)).map(|e| e.message)
}

/// `newChatMachines`.
pub fn new_chat_machines(
    views: &[PeerHostView],
    statuses: &[PeerHostStatus],
    platform: Option<&str>,
) -> Vec<NewChatMachine> {
    let by_id: BTreeMap<&str, &PeerHostView> = views.iter().map(|v| (v.id.as_str(), v)).collect();
    sidebar_hosts(views, statuses)
        .into_iter()
        .map(|host| {
            let disabled_reason = unavailable_reason(
                &host,
                by_id.get(host.id.as_str()).copied(),
                HostChatCapability::CreateChat,
                "start chats",
                platform,
            );
            NewChatMachine { host, disabled_reason }
        })
        .collect()
}

/// `RemoteProjectChoice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProjectChoice {
    pub id: String,
    pub name: String,
    pub detail: Option<String>,
}

fn trimmed_str(row: &Value, field: &str) -> Option<String> {
    let s = row.get(field)?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// `remoteProjectChoices`.
pub fn remote_project_choices(
    feed: Option<&PeerHostFeedSnapshot>,
    created: &[RemoteProjectChoice],
) -> Vec<RemoteProjectChoice> {
    let mut rows: Vec<&Value> = feed.map(|f| f.workspaces.iter().collect()).unwrap_or_default();
    rows.sort_by(|a, b| {
        let ta = peer_feed_time(a, "updatedAt").unwrap_or(0);
        let tb = peer_feed_time(b, "updatedAt").unwrap_or(0);
        tb.cmp(&ta)
    });
    let listed: Vec<RemoteProjectChoice> = rows
        .into_iter()
        .filter_map(|row| {
            let id = row.get("id")?.as_str()?.to_owned();
            let name = trimmed_str(row, "name").unwrap_or_else(|| "Untitled project".to_owned());
            let detail = trimmed_str(row, "repositoryName");
            Some(RemoteProjectChoice { id, name, detail })
        })
        .collect();
    let known: BTreeSet<&str> = listed.iter().map(|p| p.id.as_str()).collect();
    let mut out: Vec<RemoteProjectChoice> =
        created.iter().filter(|p| !known.contains(p.id.as_str())).cloned().collect();
    out.extend(listed);
    out
}

/// `CreatedProjects`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedProjects {
    pub host_id: String,
    pub pending: Vec<RemoteProjectChoice>,
    pub listed: BTreeSet<String>,
}

/// `CreatedProjectsEvent`.
pub enum CreatedProjectsEvent<'a> {
    Created { host_id: &'a str, project: RemoteProjectChoice },
    Feed { host_id: &'a str, feed: Option<&'a PeerHostFeedSnapshot> },
}

pub fn created_projects(host_id: impl Into<String>) -> CreatedProjects {
    CreatedProjects { host_id: host_id.into(), pending: Vec::new(), listed: BTreeSet::new() }
}

/// `reduceCreatedProjects`.
pub fn reduce_created_projects(state: &CreatedProjects, event: CreatedProjectsEvent<'_>) -> CreatedProjects {
    let event_host_id = match &event {
        CreatedProjectsEvent::Created { host_id, .. } | CreatedProjectsEvent::Feed { host_id, .. } => *host_id,
    };
    let mut current = if state.host_id == event_host_id { state.clone() } else { created_projects(event_host_id) };
    match event {
        CreatedProjectsEvent::Created { project, .. } => {
            if current.listed.contains(&project.id) {
                return current;
            }
            current.pending.retain(|p| p.id != project.id);
            current.pending.insert(0, project);
            current
        }
        CreatedProjectsEvent::Feed { feed, .. } => {
            let rows = feed.map(|f| f.workspaces.as_slice()).unwrap_or(&[]);
            for row in rows {
                if let Some(id) = row.get("id").and_then(Value::as_str) {
                    current.listed.insert(id.to_owned());
                }
            }
            current.pending.retain(|p| !current.listed.contains(&p.id));
            current
        }
    }
}

/// `RemoteBotPhotoAsset` (`renderer/lib/hosts/remote-bot-photo-asset.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBotPhotoAsset {
    pub asset_revision: String,
    pub byte_size: u64,
}

fn parse_remote_bot_photo_asset(row: &Value) -> Option<RemoteBotPhotoAsset> {
    let asset = row.get("avatar")?.as_object()?.get("asset")?.as_object()?;
    let asset_revision = asset.get("assetRevision")?.as_str()?;
    if asset_revision.is_empty()
        || asset_revision.len() > 128
        || !asset_revision.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return None;
    }
    if asset.get("mimeType").and_then(Value::as_str) != Some("image/png") {
        return None;
    }
    let byte_size = asset.get("byteSize")?.as_i64()?;
    if byte_size <= 0 || byte_size as u64 > MAX_INLINE_IMAGE_BYTES {
        return None;
    }
    Some(RemoteBotPhotoAsset { asset_revision: asset_revision.to_owned(), byte_size: byte_size as u64 })
}

/// `RemoteBotChoice`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteBotChoice {
    pub id: String,
    pub name: String,
    pub purpose: Option<String>,
    pub avatar: Option<Value>,
    pub working: bool,
    pub needs_you: bool,
    pub status: Option<String>,
    pub preview: Option<String>,
    pub last_reply_at: Option<i64>,
    pub photo: Option<RemoteBotPhotoAsset>,
    pub summarized: bool,
}

/// `RemoteBotGroup`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteBotGroup {
    pub host: NewChatMachine,
    pub bots: Vec<RemoteBotChoice>,
}

/// `remoteBotGroups`.
pub fn remote_bot_groups(
    views: &[PeerHostView],
    statuses: &[PeerHostStatus],
    feeds: &BTreeMap<String, Option<PeerHostFeedSnapshot>>,
    platform: Option<&str>,
) -> Vec<RemoteBotGroup> {
    let by_id: BTreeMap<&str, &PeerHostView> = views.iter().map(|v| (v.id.as_str(), v)).collect();
    let mut groups = Vec::new();
    for host in sidebar_hosts(views, statuses) {
        let feed = feeds.get(&host.id).and_then(|opt| opt.as_ref());
        let host_online = host.availability == HostAvailability::Online && feed.is_none_or(|f| !f.stale);
        let bots: Vec<RemoteBotChoice> = feed
            .map(|f| f.bots.as_slice())
            .unwrap_or(&[])
            .iter()
            .filter_map(|row| {
                let id = row.get("id")?.as_str()?.to_owned();
                let purpose = trimmed_str(row, "purpose");
                let semantic = row
                    .get("avatar")
                    .and_then(Value::as_object)
                    .and_then(|a| a.get("semantic"))
                    .filter(|s| s.get("version").and_then(Value::as_i64) == Some(1))
                    .cloned();
                let (needs_you, _) = peer_feed_bot_attention(row);
                let clipped = clip_pending_attention_summary(row.get("preview"), REMOTE_BOT_PREVIEW_MAX);
                let preview = (!clipped.is_empty()).then_some(clipped);
                let last_reply_at = peer_feed_time(row, "lastReplyAt").filter(|t| *t > 0);
                let photo = parse_remote_bot_photo_asset(row);
                let session_state = row.get("sessionState").and_then(Value::as_str);
                let status =
                    session_state.filter(|s| matches!(*s, "paused" | "interrupted" | "needs_model")).map(str::to_owned);
                Some(RemoteBotChoice {
                    id,
                    name: trimmed_str(row, "name").unwrap_or_else(|| "Untitled Bot".to_owned()),
                    purpose,
                    avatar: semantic,
                    working: host_online && session_state == Some("running"),
                    needs_you,
                    status,
                    preview,
                    last_reply_at,
                    photo,
                    summarized: row.get("summarized").and_then(Value::as_bool) == Some(true),
                })
            })
            .collect();
        let view = by_id.get(host.id.as_str()).copied();
        if bots.is_empty() {
            if let Some(v) = view
                && v.features.iter().any(|f| f == "bot-durable-session-v1")
                && !v.capabilities.iter().any(|c| c == "bot:read")
            {
                let disabled_reason = Some(format!(
                    "To use {}'s Bots here, pair this {} with it again.",
                    host.label,
                    local_computer_noun(platform)
                ));
                groups.push(RemoteBotGroup { host: NewChatMachine { host, disabled_reason }, bots: Vec::new() });
            }
            continue;
        }
        let disabled_reason =
            unavailable_reason(&host, view, HostChatCapability::BotChats, "start Bot chats", platform);
        groups.push(RemoteBotGroup { host: NewChatMachine { host, disabled_reason }, bots });
    }
    groups
}

/// `parseRemoteNewChatSearch` (`renderer/lib/hosts/remote-new-chat-search.ts`).
pub fn parse_remote_new_chat_search(input: &Value) -> Option<String> {
    let raw = input.get("workspaceId").and_then(Value::as_str)?;
    crate::types::host_identifier(raw).ok()
}
