//! port-of: main/services/aiden-remote-workspace-browser.test.ts
//! source: main/services/aiden-remote-workspace-browser.ts
//!
//! The approved-root folder browser: opaque locations, opaque page cursors and one-shot
//! selections. No local path crosses the wire; every page is device-bound and re-checks the
//! approved root and the folder's filesystem identity.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_remote_proto::ErrorCode;

use crate::error::{HostError, HostResult};
use crate::handles::{
    ApprovedRootView, HandleClaims, HandleCode, HandleError, HandleFilesystem, HandleKind, HandleResource, HandleStore,
    IssueOptions, ResolveOptions, inspect_filesystem_identity, verify_approved_root_identity,
};
use crate::ports::WorkspaceBrowserPort;
use crate::util::b64url;
use crate::workspaces::{ConsumedSelection, WorkspaceSelectionPort};

/// `LOCATION_TTL_MS`.
pub const LOCATION_TTL_MS: i64 = 10 * 60_000;
/// `CURSOR_TTL_MS`.
pub const CURSOR_TTL_MS: i64 = 2 * 60_000;
/// `SELECTION_TTL_MS`.
pub const SELECTION_TTL_MS: i64 = 2 * 60_000;
/// `PAGE_SIZE`.
pub const PAGE_SIZE: usize = 200;
/// `MAX_DIRECTORY_ENTRIES`.
pub const MAX_DIRECTORY_ENTRIES: usize = 5_000;
/// `MAX_DEPTH`.
pub const MAX_DEPTH: u32 = 20;

const SYSTEM_DIRECTORY_NAMES: [&str; 5] =
    [".DocumentRevisions-V100", ".Spotlight-V100", ".TemporaryItems", ".Trashes", "Library"];

/// The approved roots and approval store, read from the state document.
pub trait ApprovedRootsPort: Send + Sync {
    /// `state.snapshot().approvedRoots`.
    fn approved_roots(&self) -> HostResult<Vec<ApprovedRootView>>;
    /// The directory holding the persisted approval records.
    fn approval_store(&self) -> PathBuf;
}

fn browser_error(error: HandleError) -> HostError {
    error.map(HandleResource::FolderBrowser)
}

fn digest_text(text: &str) -> String {
    b64url(&crate::util::sha256(text.as_bytes()))
}

/// `safeLabel`: control characters become U+FFFD, at most 255 code points, with a fallback.
pub fn safe_label(value: &str, fallback: &str) -> String {
    let candidate: String = value
        .chars()
        .map(|character| {
            let code = character as u32;
            if code <= 0x1f || code == 0x7f { '\u{fffd}' } else { character }
        })
        .collect();
    let bounded: String = candidate.chars().take(255).collect();
    if bounded.is_empty() { fallback.to_owned() } else { bounded }
}

/// `path.basename`.
fn basename(value: &str) -> String {
    value.rsplit('/').find(|part| !part.is_empty()).unwrap_or(value).to_owned()
}

/// `compareNames` (`<` on JS strings: UTF-16 code units).
fn compare_names(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

/// `opaqueEntryId(rootId, entry)`.
fn opaque_entry_id(root_id: &str, device: &str, inode: &str) -> String {
    digest_text(&format!("{root_id}\0{device}\0{inode}"))
}

/// One directory entry the browser may show.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DirectoryEntry {
    name: String,
    canonical_path: String,
    filesystem_device: String,
    filesystem_inode: String,
}

/// `AidenRemoteWorkspaceBrowserService`'s options.
pub struct BrowserOptions {
    /// `instanceId`.
    pub instance_id: String,
    /// The approved roots.
    pub roots: Arc<dyn ApprovedRootsPort>,
    /// The handle store (shared with workspace files).
    pub handles: Arc<HandleStore>,
    /// Filesystem seam.
    pub filesystem: Arc<dyn HandleFilesystem>,
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

/// `AidenRemoteWorkspaceBrowserService`.
pub struct RemoteWorkspaceBrowserService {
    options: BrowserOptions,
}

impl RemoteWorkspaceBrowserService {
    /// A browser over the approved roots.
    pub fn new(options: BrowserOptions) -> Self {
        Self { options }
    }

    /// The shared handle store (workspace files use the same one).
    pub fn handles(&self) -> Arc<HandleStore> {
        Arc::clone(&self.options.handles)
    }

    fn now(&self) -> i64 {
        (self.options.now)()
    }

    fn approved_root(&self, root_id: &str) -> Result<ApprovedRootView, HandleError> {
        self.options
            .roots
            .approved_roots()
            .map_err(|_| HandleError(HandleCode::RootPolicyChanged))?
            .into_iter()
            .find(|candidate| candidate.id == root_id && !candidate.bots_only)
            .ok_or(HandleError(HandleCode::RootPolicyChanged))
    }

    fn claims_for_path(
        &self,
        device_id: &str,
        root: &ApprovedRootView,
        candidate_path: &str,
        extra: ClaimsExtra,
    ) -> Result<HandleClaims, HandleError> {
        if verify_approved_root_identity(
            self.options.filesystem.as_ref(),
            root,
            &self.options.roots.approval_store().to_string_lossy(),
        )
        .is_none()
        {
            return Err(HandleError(HandleCode::FilesystemIdentityChanged));
        }
        let identity =
            inspect_filesystem_identity(self.options.filesystem.as_ref(), &root.folder_path, candidate_path)?;
        if identity.kind != "directory" {
            return Err(HandleError(HandleCode::Invalid));
        }
        Ok(HandleClaims {
            instance_id: self.options.instance_id.clone(),
            device_id: device_id.to_owned(),
            workspace_id: None,
            root_id: root.id.clone(),
            policy_revision: root.policy_revision.clone(),
            canonical_root_path: identity.canonical_root_path,
            canonical_path: identity.canonical_path,
            filesystem_device: identity.filesystem_device,
            filesystem_inode: identity.filesystem_inode,
            confined_root_device: None,
            confined_root_inode: None,
            expires_at: extra.expires_at,
            depth: extra.depth,
            snapshot_id: extra.snapshot_id,
            cursor_offset: extra.cursor_offset,
            parent_handle_digest: extra.parent_handle_digest,
            display_path: None,
            kind: Some(identity.kind),
        })
    }

    fn resolve_location(&self, device_id: &str, token: &str) -> Result<(HandleClaims, ApprovedRootView), HandleError> {
        let stored = self.options.handles.claims_for(token, HandleKind::Location)?;
        let root = self.approved_root(&stored.root_id)?;
        let current = self.claims_for_path(
            device_id,
            &root,
            &stored.canonical_path,
            ClaimsExtra {
                expires_at: stored.expires_at,
                depth: stored.depth,
                snapshot_id: stored.snapshot_id.clone(),
                cursor_offset: stored.cursor_offset,
                parent_handle_digest: stored.parent_handle_digest.clone(),
            },
        )?;
        let claims = self.options.handles.resolve(token, HandleKind::Location, &current, ResolveOptions::default())?;
        Ok((claims, root))
    }

    fn directory_entries(&self, root: &ApprovedRootView, directory_path: &str) -> HostResult<Vec<DirectoryEntry>> {
        let read = std::fs::read_dir(directory_path)
            .map_err(|_| HandleError(HandleCode::Invalid).map(HandleResource::FolderBrowser))?;
        let mut entries = Vec::new();
        for entry in read.flatten() {
            entries.push(entry);
            if entries.len() > MAX_DIRECTORY_ENTRIES {
                let mut service = crate::error::ServiceError::new(
                    ErrorCode::WorkspaceUnavailable,
                    "This folder contains too many entries to browse remotely.",
                    409,
                );
                service = service.detail("limit", MAX_DIRECTORY_ENTRIES as i64);
                return Err(HostError::Service(service));
            }
        }
        let mut directories = Vec::new();
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
                || name.starts_with('.')
                || SYSTEM_DIRECTORY_NAMES.contains(&name.as_str())
            {
                continue;
            }
            let candidate = Path::new(directory_path).join(&name);
            let Ok(identity) = inspect_filesystem_identity(
                self.options.filesystem.as_ref(),
                &root.folder_path,
                &candidate.to_string_lossy(),
            ) else {
                // A raced, unreadable, or redirected entry is omitted.
                continue;
            };
            if identity.kind != "directory" {
                continue;
            }
            directories.push(DirectoryEntry {
                name: safe_label(&name, "Folder"),
                canonical_path: identity.canonical_path,
                filesystem_device: identity.filesystem_device,
                filesystem_inode: identity.filesystem_inode,
            });
        }
        directories.sort_by(|left, right| compare_names(&left.name, &right.name));
        Ok(directories)
    }

    fn breadcrumbs(
        &self,
        device_id: &str,
        root: &ApprovedRootView,
        current_path: &str,
    ) -> Result<Vec<Value>, HandleError> {
        let relative = Path::new(current_path)
            .strip_prefix(&root.folder_path)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        let segments: Vec<&str> = relative.split('/').filter(|segment| !segment.is_empty()).collect();
        let mut result = Vec::new();
        let mut candidate = root.folder_path.clone();
        for index in 0..=segments.len() {
            if index > 0 {
                candidate = Path::new(&candidate).join(segments[index - 1]).to_string_lossy().into_owned();
            }
            let claims = self.claims_for_path(
                device_id,
                root,
                &candidate,
                ClaimsExtra {
                    expires_at: self.now() + LOCATION_TTL_MS,
                    depth: Some(index as u32),
                    ..Default::default()
                },
            )?;
            let location = self.options.handles.issue(HandleKind::Location, &claims, &IssueOptions::default())?;
            let label = if index == 0 {
                safe_label(&root.label, "Approved folder")
            } else {
                safe_label(segments[index - 1], "Folder")
            };
            let mut breadcrumb = Object::new();
            breadcrumb.insert("label", label.into());
            breadcrumb.insert("location", location.into());
            result.push(Value::Object(breadcrumb));
        }
        Ok(result)
    }

    fn list_children_page(&self, device_id: &str, location: &str, cursor: Option<&str>) -> HostResult<Value> {
        let (claims, root) = self.resolve_location(device_id, location).map_err(browser_error)?;
        let depth = claims.depth.unwrap_or(0);
        if depth > MAX_DEPTH {
            return Err(HostError::Service(
                crate::error::ServiceError::new(
                    ErrorCode::HandleInvalid,
                    "This folder is deeper than Aiden's remote browser limit.",
                    400,
                )
                .detail("limit", i64::from(MAX_DEPTH)),
            ));
        }
        let entries = self.directory_entries(&root, &claims.canonical_path)?;
        let snapshot_id = digest_text(
            &entries
                .iter()
                .map(|entry| format!("{}\0{}\0{}", entry.name, entry.filesystem_device, entry.filesystem_inode))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let mut offset = 0_usize;
        if let Some(cursor) = cursor {
            let stored_cursor = self.options.handles.claims_for(cursor, HandleKind::Cursor).map_err(browser_error)?;
            let current_cursor = self
                .claims_for_path(
                    device_id,
                    &root,
                    &claims.canonical_path,
                    ClaimsExtra {
                        expires_at: stored_cursor.expires_at,
                        depth: Some(depth),
                        snapshot_id: Some(snapshot_id.clone()),
                        cursor_offset: stored_cursor.cursor_offset,
                        parent_handle_digest: Some(digest_text(location)),
                    },
                )
                .map_err(browser_error)?;
            let resolved = self
                .options
                .handles
                .resolve(cursor, HandleKind::Cursor, &current_cursor, ResolveOptions::default())
                .map_err(browser_error)?;
            let candidate = resolved.cursor_offset.map(i64::from).unwrap_or(-1);
            if candidate < 0 || candidate as usize >= entries.len() {
                return Err(HandleError(HandleCode::Invalid).map(HandleResource::FolderBrowser));
            }
            offset = candidate as usize;
        }
        let page = &entries[offset.min(entries.len())..(offset + PAGE_SIZE).min(entries.len())];
        let mut projected = Vec::with_capacity(page.len());
        for entry in page {
            let location_claims = self
                .claims_for_path(
                    device_id,
                    &root,
                    &entry.canonical_path,
                    ClaimsExtra {
                        expires_at: self.now() + LOCATION_TTL_MS,
                        depth: Some(depth + 1),
                        ..Default::default()
                    },
                )
                .map_err(browser_error)?;
            let token = self
                .options
                .handles
                .issue(HandleKind::Location, &location_claims, &IssueOptions::default())
                .map_err(browser_error)?;
            let mut object = Object::new();
            object.insert("id", opaque_entry_id(&root.id, &entry.filesystem_device, &entry.filesystem_inode).into());
            object.insert("name", entry.name.as_str().into());
            object.insert("location", token.into());
            projected.push(Value::Object(object));
        }
        let next_offset = offset + page.len();
        let next_cursor = if next_offset < entries.len() {
            let mut cursor_claims = claims.clone();
            cursor_claims.expires_at = self.now() + CURSOR_TTL_MS;
            cursor_claims.snapshot_id = Some(snapshot_id);
            cursor_claims.cursor_offset = Some(u32::try_from(next_offset).unwrap_or(u32::MAX));
            cursor_claims.parent_handle_digest = Some(digest_text(location));
            Some(
                self.options
                    .handles
                    .issue(HandleKind::Cursor, &cursor_claims, &IssueOptions::default())
                    .map_err(browser_error)?,
            )
        } else {
            None
        };
        let mut body = Object::new();
        body.insert("rootId", root.id.as_str().into());
        body.insert("label", safe_label(&basename(&claims.canonical_path), &root.label).into());
        body.insert(
            "breadcrumbs",
            Value::Array(self.breadcrumbs(device_id, &root, &claims.canonical_path).map_err(browser_error)?),
        );
        body.insert("entries", Value::Array(projected));
        if let Some(next_cursor) = next_cursor {
            body.insert("nextCursor", next_cursor.into());
        }
        Ok(Value::Object(body))
    }
}

#[derive(Default)]
struct ClaimsExtra {
    expires_at: i64,
    depth: Option<u32>,
    snapshot_id: Option<String>,
    cursor_offset: Option<u32>,
    parent_handle_digest: Option<String>,
}

impl WorkspaceBrowserPort for RemoteWorkspaceBrowserService {
    fn list_roots(&self, device_id: &str) -> HostResult<Value> {
        let roots = self.options.roots.approved_roots()?;
        let mut listed = Vec::new();
        let mut unavailable: Option<HandleError> = None;
        for root in roots {
            if root.bots_only {
                continue;
            }
            let claims = match self.claims_for_path(
                device_id,
                &root,
                &root.folder_path,
                ClaimsExtra { expires_at: self.now() + LOCATION_TTL_MS, depth: Some(0), ..Default::default() },
            ) {
                Ok(claims) => claims,
                Err(error) => {
                    // An unplugged, deleted or replaced root is omitted, not fatal for the others.
                    if unavailable.is_none() {
                        unavailable = Some(error);
                    }
                    continue;
                }
            };
            let location = match self.options.handles.issue(HandleKind::Location, &claims, &IssueOptions::default()) {
                Ok(token) => token,
                Err(error) => return Err(error.map(HandleResource::FolderBrowser)),
            };
            let mut object = Object::new();
            object.insert("id", root.id.as_str().into());
            object.insert("label", safe_label(&root.label, "Approved folder").into());
            object.insert("location", location.into());
            object.insert("policyRevision", root.policy_revision.as_str().into());
            listed.push(Value::Object(object));
        }
        if listed.is_empty()
            && let Some(error) = unavailable
        {
            return Err(error.map(HandleResource::FolderBrowser));
        }
        let mut body = Object::new();
        body.insert("roots", Value::Array(listed));
        Ok(Value::Object(body))
    }

    fn list_children(&self, device_id: &str, location: &str, cursor: Option<&str>) -> HostResult<Value> {
        self.list_children_page(device_id, location, cursor)
    }

    fn create_selection(&self, device_id: &str, location: &str) -> HostResult<Value> {
        let (claims, root) =
            self.resolve_location(device_id, location).map_err(|error| error.map(HandleResource::FolderBrowser))?;
        let expires_at = self.now() + SELECTION_TTL_MS;
        let fresh = self
            .claims_for_path(
                device_id,
                &root,
                &claims.canonical_path,
                ClaimsExtra { expires_at, depth: claims.depth, ..Default::default() },
            )
            .map_err(|error| error.map(HandleResource::FolderBrowser))?;
        let selection = self
            .options
            .handles
            .issue(HandleKind::Selection, &fresh, &IssueOptions::default())
            .map_err(|error| error.map(HandleResource::FolderBrowser))?;
        let mut body = Object::new();
        body.insert("selection", selection.into());
        body.insert("displayName", safe_label(&basename(&fresh.canonical_path), &root.label).into());
        body.insert("expiresAt", iso(expires_at).into());
        Ok(Value::Object(body))
    }
}

fn iso(ms: i64) -> String {
    aiden_remote_proto::time::iso_millis(ms).unwrap_or_default()
}

fn consumed(claims: &HandleClaims) -> ConsumedSelection {
    ConsumedSelection {
        instance_id: claims.instance_id.clone(),
        device_id: claims.device_id.clone(),
        root_id: claims.root_id.clone(),
        policy_revision: claims.policy_revision.clone(),
        canonical_root_path: claims.canonical_root_path.clone(),
        canonical_path: claims.canonical_path.clone(),
        filesystem_device: claims.filesystem_device.clone(),
        filesystem_inode: claims.filesystem_inode.clone(),
        expires_at: claims.expires_at,
        kind: claims.kind.clone().unwrap_or_else(|| "directory".to_owned()),
    }
}

impl WorkspaceSelectionPort for RemoteWorkspaceBrowserService {
    fn consume_selection(&self, device_id: &str, selection: &str) -> HostResult<ConsumedSelection> {
        let stored = self
            .options
            .handles
            .claims_for(selection, HandleKind::Selection)
            .map_err(|error| error.map(HandleResource::FolderBrowser))?;
        let root = self.approved_root(&stored.root_id).map_err(|error| error.map(HandleResource::FolderBrowser))?;
        let current = self
            .claims_for_path(
                device_id,
                &root,
                &stored.canonical_path,
                ClaimsExtra {
                    expires_at: stored.expires_at,
                    depth: stored.depth,
                    snapshot_id: stored.snapshot_id.clone(),
                    cursor_offset: stored.cursor_offset,
                    parent_handle_digest: stored.parent_handle_digest.clone(),
                },
            )
            .map_err(|error| error.map(HandleResource::FolderBrowser))?;
        let claims = self
            .options
            .handles
            .consume_selection(selection, &current, self.now(), |claims| Ok(claims.clone()))
            .map_err(|error| error.map(HandleResource::FolderBrowser))?;
        Ok(consumed(&claims))
    }

    fn revalidate_consumed_selection(
        &self,
        device_id: &str,
        claims: &ConsumedSelection,
    ) -> HostResult<ConsumedSelection> {
        let now = self.now();
        if now >= claims.expires_at {
            return Err(HandleError(HandleCode::Expired).map(HandleResource::FolderBrowser));
        }
        if claims.device_id != device_id || claims.instance_id != self.options.instance_id {
            return Err(HandleError(HandleCode::WrongDevice).map(HandleResource::FolderBrowser));
        }
        let root = self.approved_root(&claims.root_id).map_err(|error| error.map(HandleResource::FolderBrowser))?;
        let current = self
            .claims_for_path(
                device_id,
                &root,
                &claims.canonical_path,
                ClaimsExtra { expires_at: claims.expires_at, depth: None, ..Default::default() },
            )
            .map_err(|error| error.map(HandleResource::FolderBrowser))?;
        if current.policy_revision != claims.policy_revision
            || current.canonical_root_path != claims.canonical_root_path
            || current.canonical_path != claims.canonical_path
            || current.filesystem_device != claims.filesystem_device
            || current.filesystem_inode != claims.filesystem_inode
        {
            return Err(HandleError(HandleCode::FilesystemIdentityChanged).map(HandleResource::FolderBrowser));
        }
        Ok(consumed(&current))
    }
}
