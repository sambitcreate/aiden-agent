//! The workspace-attached boundary (`main/services/pi-compaction-session-store.ts`): when a chat
//! moves to another workspace or its missing folder is replaced, its journal gains a note so the
//! model knows earlier paths and tool outputs came from the previous folder. The note is a message
//! plus an `aiden.workspace-attached.v1` marker; the marker lets the skill-free projection
//! ([`crate::visible_projection`]) keep the note where the move happened.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::session::{EntryKind, SessionEntry, SessionError, SessionPort, append_transaction};
use aiden_json::{Object, Value, json};

use crate::chat_sync::AIDEN_CHAT_MESSAGE_MARKER;

/// `AIDEN_WORKSPACE_ATTACHED_MARKER`.
pub const AIDEN_WORKSPACE_ATTACHED_MARKER: &str = "aiden.workspace-attached.v1";
/// The synthetic id prefix of a projected boundary note.
pub const VISIBLE_WORKSPACE_ATTACHED_PREFIX: &str = "visible-skill-free-workspace-attached-";
const MAX_COPIED_PATHS: usize = 40;

/// Where the chat ran before (`PiWorkspaceAttachedBoundaryInfo.from`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceAttachedFrom {
    /// Its own temporary private folder (the default, as older journals recorded).
    #[default]
    PrivateFolder,
    /// Another workspace.
    Workspace,
    /// The same workspace, whose missing folder was replaced by another one.
    FolderChanged,
}

impl WorkspaceAttachedFrom {
    fn as_str(self) -> &'static str {
        match self {
            Self::PrivateFolder => "private-folder",
            Self::Workspace => "workspace",
            Self::FolderChanged => "folder-changed",
        }
    }
}

/// `PiWorkspaceAttachedBoundaryInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkspaceAttachedBoundary {
    /// The workspace the chat runs in now.
    pub target_workspace_id: String,
    /// Its name.
    pub target_workspace_name: String,
    /// Its folder.
    pub target_folder_path: String,
    /// Workspace-relative paths of the files that came along.
    pub copied_paths: Vec<String>,
    /// Where the chat ran before.
    pub from: WorkspaceAttachedFrom,
    /// The chat moved to a fresh No workspace folder of its own.
    pub to_private_folder: bool,
}

impl WorkspaceAttachedBoundary {
    /// `parseWorkspaceAttachedBoundaryData(data)`.
    pub fn parse(data: &Value) -> Option<Self> {
        let record = data.as_object()?;
        let text = |key: &str| record.get(key).and_then(Value::as_str);
        let target_workspace_id = text("targetWorkspaceId")?.to_owned();
        let target_folder_path = text("targetFolderPath")?.to_owned();
        let target_workspace_name = text("targetWorkspaceName")
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                Path::new(&target_folder_path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| target_workspace_id.clone())
            });
        let copied_paths = record
            .get("copiedPaths")
            .and_then(Value::as_array)
            .map(|paths| {
                paths.iter().filter_map(Value::as_str).take(MAX_COPIED_PATHS).map(str::to_owned).collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let from = match text("from") {
            Some("workspace") => WorkspaceAttachedFrom::Workspace,
            Some("folder-changed") => WorkspaceAttachedFrom::FolderChanged,
            _ => WorkspaceAttachedFrom::PrivateFolder,
        };
        Some(Self {
            target_workspace_id,
            target_workspace_name,
            target_folder_path,
            copied_paths,
            from,
            to_private_folder: record.get("toPrivateFolder") == Some(&Value::Bool(true)),
        })
    }

    fn copied(&self) -> &[String] {
        &self.copied_paths[..self.copied_paths.len().min(MAX_COPIED_PATHS)]
    }

    fn marker(&self) -> Value {
        let mut data = Object::new();
        data.insert("targetWorkspaceId", self.target_workspace_id.clone().into());
        data.insert("targetWorkspaceName", self.target_workspace_name.clone().into());
        data.insert("targetFolderPath", self.target_folder_path.clone().into());
        data.insert("copiedPaths", Value::Array(self.copied().iter().map(|path| path.clone().into()).collect()));
        data.insert("from", self.from.as_str().into());
        if self.to_private_folder {
            data.insert("toPrivateFolder", true.into());
        }
        Value::Object(data)
    }

    /// `workspaceBoundaryLead(info)`.
    fn lead(&self) -> String {
        let (name, folder) = (&self.target_workspace_name, &self.target_folder_path);
        if self.from == WorkspaceAttachedFrom::FolderChanged {
            return format!(
                "Aiden workspace boundary: the folder of workspace \"{name}\" went missing and the person pointed the workspace at another folder ({folder})."
            );
        }
        if self.to_private_folder {
            return format!(
                "Aiden workspace boundary: this conversation was moved out of its workspace into a new, empty private folder of its own ({folder})."
            );
        }
        if self.from == WorkspaceAttachedFrom::Workspace {
            return format!(
                "Aiden workspace boundary: this conversation was moved from another workspace to workspace \"{name}\" ({folder})."
            );
        }
        format!(
            "Aiden workspace boundary: this conversation was attached from its temporary private folder to workspace \"{name}\" ({folder})."
        )
    }

    /// `workspaceAttachedBoundaryMessage(info, timestamp)`.
    fn message(&self, timestamp: f64) -> Result<AgentMessage, SessionError> {
        let copied = self.copied();
        let suffix = if copied.is_empty() {
            String::new()
        } else {
            format!(" Copied scratch files now in this workspace: {}.", copied.join(", "))
        };
        let text = format!(
            "{} Earlier file paths or tool outputs in this history came from the previous folder. Inspect the current workspace before assuming earlier files or commands apply here.{suffix}",
            self.lead()
        );
        aiden_json::from_value(json!({
            "role": "assistant",
            "content": [{ "type": "text", "text": text }],
            "api": "openai-completions",
            "provider": "aiden",
            "model": "workspace-attached",
            "usage": {
                "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
            },
            "stopReason": "stop",
            "timestamp": timestamp,
        }))
        .map_err(|error| SessionError(format!("Invalid workspace boundary message: {error}")))
    }
}

/// `recordPiWorkspaceAttachedBoundary(session, info)`: the note and its marker, all or nothing.
pub async fn record_workspace_attached_boundary(
    session: &dyn SessionPort,
    boundary: &WorkspaceAttachedBoundary,
    transaction_id: &str,
    now: f64,
) -> Result<(), SessionError> {
    let message = boundary.message(now)?;
    append_transaction(session, transaction_id, async {
        session.append_message(&message).await?;
        session.append_custom_entry(AIDEN_WORKSPACE_ATTACHED_MARKER, boundary.marker()).await?;
        Ok(())
    })
    .await
}

/// `workspaceAttachedNotesByMessage`'s result.
#[derive(Default)]
pub(crate) struct AttachedNotes {
    /// Notes recorded before any visible message.
    pub before_first: Vec<SessionEntry>,
    /// Notes by the visible message they follow.
    pub after_message: HashMap<String, Vec<SessionEntry>>,
}

/// `workspaceAttachedNotesByMessage(branch, visibleMessageIds)`.
pub(crate) fn attached_notes_by_message(
    branch: &[SessionEntry],
    visible_ids: &HashSet<&str>,
) -> Result<AttachedNotes, SessionError> {
    let mut notes = AttachedNotes::default();
    let mut last_visible: Option<&str> = None;
    for entry in branch {
        let EntryKind::Custom { custom_type, data } = &entry.kind else { continue };
        if custom_type == AIDEN_CHAT_MESSAGE_MARKER {
            if let Some(id) = data.get("chatMessageId").and_then(Value::as_str).filter(|id| visible_ids.contains(id)) {
                last_visible = Some(id);
            }
            continue;
        }
        if custom_type != AIDEN_WORKSPACE_ATTACHED_MARKER {
            continue;
        }
        let Some(boundary) = WorkspaceAttachedBoundary::parse(data) else { continue };
        let note = SessionEntry {
            id: format!("{VISIBLE_WORKSPACE_ATTACHED_PREFIX}{}", entry.id),
            parent_id: None,
            timestamp: entry.timestamp,
            kind: EntryKind::Message { message: boundary.message(entry.timestamp)? },
        };
        match last_visible {
            None => notes.before_first.push(note),
            Some(id) => notes.after_message.entry(id.to_owned()).or_default().push(note),
        }
    }
    Ok(notes)
}
