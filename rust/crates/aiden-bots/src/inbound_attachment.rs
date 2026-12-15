//! Bot-bound inbound attachment destination resolution:
//! `main/services/bot-inbound-attachment-home.ts`.

use std::path::{Component, Path};

use crate::managed_workspace::BotManagedWorkspaceResolution;

/// Ports used to resolve and revalidate the managed home.
pub trait BotInboundAttachmentHomePorts {
    /// Resolve the Bot's managed workspace.
    fn resolve_managed_workspace(&self, bot_id: &str) -> Result<BotManagedWorkspaceResolution, String>;
    /// Revalidate a previously resolved managed workspace.
    fn revalidate_managed_workspace(
        &self,
        expected: &BotManagedWorkspaceResolution,
    ) -> Result<BotManagedWorkspaceResolution, String>;
    /// Canonicalize a path.
    fn canonicalize(&self, candidate: &str) -> Result<String, String>;
}

/// A resolved, revalidated inbound attachment home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInboundAttachmentHomeLease {
    /// The canonical managed home path.
    pub home_path: String,
    /// The directory identity.
    pub identity: (String, String),
    managed: BotManagedWorkspaceResolution,
}

/// Errors from inbound attachment home resolution.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotInboundAttachmentHomeError {
    /// Missing managed home workspace.
    #[error("This Bot attachment is missing its managed home workspace.")]
    MissingWorkspace,
    /// Mismatched bot/workspace.
    #[error("This Bot attachment does not match its managed home workspace.")]
    WorkspaceMismatch,
    /// Unsafe home path.
    #[error("This Bot attachment has an unsafe managed home workspace.")]
    UnsafeHome,
    /// Managed home changed.
    #[error("This Bot attachment's managed home workspace changed.")]
    Changed,
    /// Port failure.
    #[error("{0}")]
    Port(String),
}

fn normalize_absolute(value: &str) -> Option<String> {
    let path = Path::new(value);
    if !path.is_absolute() {
        return None;
    }
    let mut out = String::new();
    for component in path.components() {
        match component {
            Component::RootDir => out.push('/'),
            Component::Normal(part) => {
                if !out.ends_with('/') {
                    out.push('/');
                }
                out.push_str(&part.to_string_lossy());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                let trimmed = out.trim_end_matches('/');
                match trimmed.rfind('/') {
                    Some(0) | None => out = "/".to_owned(),
                    Some(index) => out.truncate(index),
                }
            }
            Component::Prefix(_) => return None,
        }
    }
    if out.is_empty() { Some("/".to_owned()) } else { Some(out) }
}

fn is_safe_home_path(path: &str) -> bool {
    if !path.starts_with('/') || path == "/" || path.ends_with('/') {
        return false;
    }
    normalize_absolute(path).as_deref() == Some(path)
}

/// Resolve the only valid local-file destination for a Bot-bound inbound item.
/// Returns `Ok(None)` for an ordinary route (no `bot_id`).
pub fn resolve_bot_inbound_attachment_home(
    bot_id: Option<&str>,
    workspace_id: Option<&str>,
    ports: &dyn BotInboundAttachmentHomePorts,
) -> Result<Option<BotInboundAttachmentHomeLease>, BotInboundAttachmentHomeError> {
    let Some(bot_id) = bot_id else { return Ok(None) };
    let Some(workspace_id) = workspace_id.filter(|id| !id.is_empty()) else {
        return Err(BotInboundAttachmentHomeError::MissingWorkspace);
    };
    let managed = ports.resolve_managed_workspace(bot_id).map_err(BotInboundAttachmentHomeError::Port)?;
    if managed.bot_id != bot_id || managed.workspace_id != workspace_id {
        return Err(BotInboundAttachmentHomeError::WorkspaceMismatch);
    }
    if !is_safe_home_path(&managed.home_path) {
        return Err(BotInboundAttachmentHomeError::UnsafeHome);
    }
    let lease = BotInboundAttachmentHomeLease {
        home_path: managed.home_path.clone(),
        identity: (managed.incarnation.device.clone(), managed.incarnation.inode.clone()),
        managed,
    };
    revalidate_lease(&lease, ports)?;
    Ok(Some(lease))
}

fn revalidate_lease(
    lease: &BotInboundAttachmentHomeLease,
    ports: &dyn BotInboundAttachmentHomePorts,
) -> Result<(), BotInboundAttachmentHomeError> {
    let managed = &lease.managed;
    let current = ports.revalidate_managed_workspace(managed).map_err(BotInboundAttachmentHomeError::Port)?;
    if current.bot_id != managed.bot_id
        || current.workspace_id != managed.workspace_id
        || current.created_at != managed.created_at
        || current.home_path != managed.home_path
        || current.incarnation.device != managed.incarnation.device
        || current.incarnation.inode != managed.incarnation.inode
    {
        return Err(BotInboundAttachmentHomeError::Changed);
    }
    let canonical = ports.canonicalize(&current.home_path).map_err(BotInboundAttachmentHomeError::Port)?;
    if canonical != managed.home_path {
        return Err(BotInboundAttachmentHomeError::Changed);
    }
    Ok(())
}

impl BotInboundAttachmentHomeLease {
    /// Re-prove the managed home identity and path immediately before/after a filesystem effect.
    pub fn revalidate_before_effect(
        &self,
        ports: &dyn BotInboundAttachmentHomePorts,
    ) -> Result<(), BotInboundAttachmentHomeError> {
        revalidate_lease(self, ports)
    }
}
