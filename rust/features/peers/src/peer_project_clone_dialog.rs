//! 1:1 Rune port of `renderer/main/peer-project-clone-dialog.tsx` and
//! `renderer/main/remote-folder-list.tsx`.

use std::collections::BTreeSet;

use aiden_peer::hosts::host_resources::{HostBrowserPage, HostBrowserRoot};
use aiden_peer::hosts::remote_new_chat::{
    HostFolderPlace, host_folder_place_ancestor, host_folder_place_entry, host_folder_place_root,
};
use aiden_peer::types::{
    PEER_PROJECT_CLONE_FEATURE, PEER_PROJECT_FILES_MAX_BYTES, PeerHostStatus, PeerHostView, PeerProjectSource,
    PeerSupervisorState,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::checkbox;
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Tx, col, icon, row, text};

pub const PEER_CLONE_DIALOG_KEY: &str = "peer-project-clone-dialog";

/// Eligible paired hosts for cloning a workspace (`PeerProjectCloneDialog` filter).
pub fn available_clone_hosts(hosts: &[PeerHostView], statuses: &[PeerHostStatus]) -> Vec<PeerHostView> {
    hosts
        .iter()
        .filter(|h| {
            h.enabled
                && h.features.iter().any(|f| f == PEER_PROJECT_CLONE_FEATURE)
                && h.capabilities.iter().any(|c| c == "workspace:manage")
                && h.capabilities.iter().any(|c| c == "workspace:browse")
                && statuses
                    .iter()
                    .any(|s| s.host_id == h.id && matches!(s.state, PeerSupervisorState::Connected { .. }))
        })
        .cloned()
        .collect()
}

/// UI state for `PeerProjectCloneDialog`.
#[derive(Debug, Clone, Default)]
pub struct PeerProjectCloneDialogState {
    pub open: bool,
    pub workspace_id: String,
    pub dialog: DialogState,
    pub target_host_id: Option<String>,
    pub source_loading: bool,
    pub source: Option<PeerProjectSource>,
    pub source_error: Option<String>,
    pub roots: Vec<HostBrowserRoot>,
    pub roots_error: Option<String>,
    pub place: Option<HostFolderPlace>,
    pub pages: Vec<HostBrowserPage>,
    pub folders_loading: bool,
    pub folders_error: Option<String>,
    pub has_more: bool,
    pub selected_files: BTreeSet<String>,
    pub busy: bool,
    pub active_clone_id: Option<String>,
    pub stop_requested: bool,
    pub error: Option<String>,
}

impl PeerProjectCloneDialogState {
    pub fn open_for(workspace_id: impl Into<String>) -> Self {
        let mut dialog = DialogState::default();
        dialog.open = true;
        Self { open: true, dialog, workspace_id: workspace_id.into(), source_loading: true, ..Self::default() }
    }

    pub fn selected_bytes(&self) -> usize {
        self.source
            .as_ref()
            .map(|src| src.files.iter().filter(|f| self.selected_files.contains(&f.name)).map(|f| f.bytes).sum())
            .unwrap_or(0)
    }

    pub fn toggle_file(&mut self, name: &str) {
        if !self.selected_files.remove(name) {
            self.selected_files.insert(name.to_owned());
        }
    }

    pub fn can_submit(&self, available: &[PeerHostView]) -> bool {
        !self.busy
            && self.source.is_some()
            && !available.is_empty()
            && self.place.is_some()
            && self.selected_bytes() <= PEER_PROJECT_FILES_MAX_BYTES
    }
}

/// `RemoteFolderList` (`renderer/main/remote-folder-list.tsx`).
#[allow(clippy::too_many_arguments)]
pub fn remote_folder_list<S: 'static>(
    host_label: &str,
    roots: &[HostBrowserRoot],
    roots_error: Option<&str>,
    place: Option<&HostFolderPlace>,
    pages: &[HostBrowserPage],
    loading: bool,
    error: Option<&str>,
    has_more: bool,
    busy: bool,
    on_open: impl Fn(&mut S, Option<HostFolderPlace>, &mut Tx) + Clone + 'static,
    on_load_more: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let region_label = match place {
        Some(current) => format!("Folders in {}", current.location.label),
        None => format!("Shared folders on {host_label}"),
    };
    let mut box_el = col()
        .key("remote-folder-list")
        .role("region")
        .label(region_label)
        .w_full()
        .gap(8.0)
        .radius(RADII.card)
        .fill(p.well)
        .padding(12.0);

    if let Some(err) = roots_error {
        return box_el.child(text(err.to_owned()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
    }

    if let Some(current) = place {
        let mut crumbs = row().items_center().flex_wrap().gap(2.0);
        let on_top = on_open.clone();
        crumbs = crumbs.child(
            Button::<S>::new("remote-folder-roots", host_label.to_owned())
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(busy)
                .on_press(move |s: &mut S, tx: &mut Tx| on_top(s, None, tx))
                .build(p, t)
                .px(6.0),
        );
        if let Some(first_page) = pages.first() {
            let last_crumb = first_page.breadcrumbs.len().saturating_sub(1);
            for (idx, crumb) in first_page.breadcrumbs.iter().enumerate() {
                let next_place = host_folder_place_ancestor(current, crumb, idx);
                let cb = on_open.clone();
                crumbs =
                    crumbs.child(icon(&aiden_icons::lucide::CHEVRON_RIGHT, 12.0).color(p.text3).a11y_hidden()).child(
                        Button::<S>::new(format!("remote-crumb-{idx}"), crumb.label.clone())
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .disabled(busy || idx == last_crumb)
                            .on_press(move |s: &mut S, tx: &mut Tx| cb(s, Some(next_place.clone()), tx))
                            .build(p, t)
                            .px(6.0),
                    );
            }
        }
        box_el = box_el.child(crumbs);
        if let Some(err) = error {
            box_el =
                box_el.child(text(err.to_owned()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
        } else {
            let entries: Vec<_> = pages.iter().flat_map(|pg| pg.entries.iter()).collect();
            if entries.is_empty() && !loading {
                box_el = box_el.child(text("No subfolders here.").font(t.small).color(p.text2).px(6.0));
            } else {
                for entry in entries {
                    let next_place = host_folder_place_entry(current, entry);
                    let cb = on_open.clone();
                    box_el = box_el.child(
                        Button::<S>::new(format!("remote-folder-entry-{}", entry.id), entry.name.clone())
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .icon(&aiden_icons::lucide::FOLDER)
                            .disabled(busy)
                            .on_press(move |s: &mut S, tx: &mut Tx| cb(s, Some(next_place.clone()), tx))
                            .build(p, t)
                            .w_full()
                            .justify_start(),
                    );
                }
            }
            if has_more {
                box_el = box_el.child(
                    Button::<S>::new("remote-folder-load-more", "Show more")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .disabled(busy || loading)
                        .on_press(on_load_more)
                        .build(p, t),
                );
            }
        }
    } else if roots.is_empty() && !loading {
        box_el = box_el.child(
            text(format!("{host_label} hasn't shared any folders with this computer."))
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );
    } else {
        for root in roots {
            let next_place = host_folder_place_root(root);
            let cb = on_open.clone();
            box_el = box_el.child(
                Button::<S>::new(format!("remote-folder-root-{}", root.id), root.label.clone())
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&aiden_icons::lucide::FOLDER)
                    .disabled(busy)
                    .on_press(move |s: &mut S, tx: &mut Tx| cb(s, Some(next_place.clone()), tx))
                    .build(p, t)
                    .w_full()
                    .justify_start(),
            );
        }
    }

    if loading {
        box_el = box_el.child(
            row()
                .role("status")
                .items_center()
                .gap(6.0)
                .child(icon(&aiden_icons::lucide::LOADER_CIRCLE, 14.0).color(p.text2))
                .child(text("Loading folders…").font(t.small).color(p.text2)),
        );
    }

    box_el
}

/// `PeerProjectEnvironmentFiles`.
pub fn peer_project_environment_files<S: 'static>(
    source: Option<&PeerProjectSource>,
    selected: &BTreeSet<String>,
    disabled: bool,
    on_toggle: impl Fn(&mut S, &str) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut section = col()
        .key("peer-project-env-files")
        .role("group")
        .label("Optional environment files")
        .w_full()
        .gap(8.0)
        .child(text("Optional environment files").font(t.small_strong).color(p.text))
        .child(
            text("These files may contain secrets. Nothing is selected by default. Only ignored root-level .env and .dev.vars files are offered, up to 128 KiB each. Existing files on the destination are never overwritten.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );

    let files = source.map(|s| s.files.as_slice()).unwrap_or(&[]);
    if files.is_empty() {
        section = section.child(text("No eligible environment files.").font(t.small).color(p.text2));
    } else {
        for file in files {
            let name = file.name.clone();
            let cb = on_toggle.clone();
            let checked = selected.contains(&file.name);
            let cb_key = format!("peer-env-file-{}", file.name);
            let mut cb_el = checkbox(
                &cb_key,
                &file.name,
                checked,
                disabled,
                move |s: &mut S| {
                    if !disabled {
                        cb(s, &name);
                    }
                },
                p,
                t,
            );
            if disabled {
                cb_el = cb_el.disabled(true).opacity(0.45);
            }
            section = section.child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .child(cb_el)
                    .child(text(format!("{} bytes", file.bytes)).font(t.small).color(p.text2)),
            );
        }
    }
    section
}

pub type CloneActionFn<S> = Box<dyn Fn(&mut S, &mut Tx)>;
pub type CloneStrActionFn<S> = Box<dyn Fn(&mut S, &str, &mut Tx)>;
pub type ClonePlaceActionFn<S> = Box<dyn Fn(&mut S, Option<HostFolderPlace>, &mut Tx)>;
pub type CloneToggleFileFn<S> = Box<dyn Fn(&mut S, &str)>;

/// Handlers for `PeerProjectCloneDialog`.
pub struct PeerProjectCloneHandlers<S: 'static> {
    pub on_select_host: CloneStrActionFn<S>,
    pub on_open_place: ClonePlaceActionFn<S>,
    pub on_load_more: CloneActionFn<S>,
    pub on_toggle_file: CloneToggleFileFn<S>,
    pub on_submit: CloneActionFn<S>,
    pub on_stop: CloneActionFn<S>,
    pub on_close: CloneActionFn<S>,
}

/// `PeerProjectCloneDialog` (`renderer/main/peer-project-clone-dialog.tsx`).
#[allow(clippy::too_many_arguments)]
pub fn peer_project_clone_dialog<S: 'static>(
    state: &PeerProjectCloneDialogState,
    hosts: &[PeerHostView],
    statuses: &[PeerHostStatus],
    viewport: (f32, f32),
    handlers: PeerProjectCloneHandlers<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if !state.open {
        return None;
    }
    let available = available_clone_hosts(hosts, statuses);
    let active_host = state
        .target_host_id
        .as_deref()
        .and_then(|id| available.iter().find(|h| h.id == id))
        .or_else(|| available.first());
    let total_bytes = state.selected_bytes();
    let over_limit = total_bytes > PEER_PROJECT_FILES_MAX_BYTES;
    let can_submit = state.can_submit(&available);

    let on_select_host = std::rc::Rc::new(handlers.on_select_host);
    let on_open_place = std::rc::Rc::new(handlers.on_open_place);
    let on_toggle_file = std::rc::Rc::new(handlers.on_toggle_file);

    // React mounts and unmounts these rows with no motion: the busy line is gone the frame the
    // alert that replaces it appears, so the two never paint over each other.
    let mut body = col().w_full().gap(16.0).child_exit(rune::Transition::none());
    if state.source_loading {
        body = body.child(text("Reading project…").font(t.small).color(p.text2));
    } else if let Some(err) = &state.source_error {
        body = body.child(text(err.clone()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
    } else if let Some(src) = &state.source {
        body = body.child(text(format!("{} · {}", src.name, src.url)).font(t.small).color(p.text2).wrap());
    }

    if !available.is_empty() {
        let mut group = row().role("group").label("Destination computer").flex_wrap().gap(8.0);
        for row_host in &available {
            let selected = active_host.is_some_and(|h| h.id == row_host.id);
            let id = row_host.id.clone();
            let cb = std::rc::Rc::clone(&on_select_host);
            let mut btn = Button::<S>::new(format!("peer-clone-dest-{id}"), row_host.name.clone())
                .variant(if selected { Variant::Filled } else { Variant::Transparent })
                .size(Size::Small)
                .disabled(state.busy)
                .on_press(move |s: &mut S, tx: &mut Tx| cb(s, &id, tx));
            if selected {
                btn = btn.icon(&aiden_icons::lucide::CHECK);
            }
            group = group.child(btn.build(p, t));
        }
        body = body.child(group);
    } else {
        body = body.child(
            text("Connect a paired computer running a version of Aiden that supports project cloning. Allow project creation and folder browsing there.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );
    }

    if let Some(host) = active_host {
        let repo_name = state.source.as_ref().map(|s| s.repository_name.as_str()).unwrap_or("repository");
        body = body.child(
            text(format!(
                "Choose the parent folder on {}. A new {repo_name} folder will be created inside it.",
                host.name
            ))
            .font(t.small)
            .color(p.text2)
            .wrap(),
        );
        let open_cb = std::rc::Rc::clone(&on_open_place);
        body = body.child(remote_folder_list(
            &host.name,
            &state.roots,
            state.roots_error.as_deref(),
            state.place.as_ref(),
            &state.pages,
            state.folders_loading,
            state.folders_error.as_deref(),
            state.has_more,
            state.busy,
            move |s: &mut S, next: Option<HostFolderPlace>, tx: &mut Tx| open_cb(s, next, tx),
            handlers.on_load_more,
            p,
            t,
        ));
    }

    body = body.child(peer_project_environment_files(
        state.source.as_ref(),
        &state.selected_files,
        state.busy,
        move |s: &mut S, name: &str| on_toggle_file(s, name),
        p,
        t,
    ));

    if over_limit {
        body = body.child(
            text("Choose up to 512 KiB of environment files.")
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink),
        );
    }

    // React: `busy ? <div role="status">Loader · text · <Button size="small" variant="transparent">Stop</Button></div>`;
    // the dialog's own Cancel stays "Cancel" and is disabled while busy.
    if state.busy {
        let on_stop = handlers.on_stop;
        body = body.child(
            row()
                .key("peer-clone-busy")
                .role("status")
                .w_full()
                .items_center()
                .gap(8.0)
                .child(icon(&aiden_icons::lucide::LOADER_CIRCLE, 16.0).color(p.text2))
                .child(
                    text("Cloning and copying selected files. This can take up to 90 seconds.")
                        .font(t.small)
                        .color(p.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(
                    Button::<S>::new("peer-clone-stop", "Stop")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(move |s: &mut S, tx: &mut Tx| on_stop(s, tx))
                        .build(p, t),
                ),
        );
    }

    if let Some(err) = &state.error {
        body = body.child(
            text(err.clone())
                .key("peer-clone-error")
                .role("alert")
                .w_full()
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .wrap(),
        );
    }

    let on_close = std::rc::Rc::new(handlers.on_close);
    let busy = state.busy;
    // `<Dialog busy={busy}>`: Cancel, Escape and outside clicks are blocked while the clone runs.
    let mut dialog_state = state.dialog.clone();
    dialog_state.busy = busy;
    let footer = dialog_footer(
        DialogActions {
            key: "peer-clone-actions",
            cancel_label: None,
            confirm_label: Some(if state.busy { "Cloning project…" } else { "Clone project" }),
            confirm_hidden: false,
            confirm_disabled: !can_submit,
            confirm_destructive: false,
            on_cancel: {
                let on_close = std::rc::Rc::clone(&on_close);
                Box::new(move |s: &mut S, tx: &mut Tx| {
                    if !busy {
                        on_close(s, tx);
                    }
                })
            },
            on_confirm: handlers.on_submit,
        },
        &dialog_state,
        p,
        t,
    );

    Some(dialog(
        DialogFrame {
            key: PEER_CLONE_DIALOG_KEY,
            title: "Add project to another computer",
            description: Some(
                "Clone the repository on a paired computer. That computer uses its own Git credentials. Local edits and unpushed commits stay here.",
            ),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport,
        },
        &dialog_state,
        body,
        Some(footer),
        move |s: &mut S, tx: &mut Tx| {
            if !busy {
                on_close(s, tx);
            }
        },
        m,
        p,
        t,
    ))
}

// ---------------------------------------------------------------------------
// NOTE O-peers5: `PeerProjectCloneDialog.submit` / Stop / unmount, shared by the desktop and the
// parity tests (the TS component's `request`, `stopRequested` and `mounted` refs).
// ---------------------------------------------------------------------------

/// The IPC calls the dialog makes: `adapter.selectFolder`, `workspacesApi.peerClone` and
/// `workspacesApi.cancelPeerClone`.
#[async_trait::async_trait]
pub trait PeerCloneTransferIpc: Send + Sync {
    /// `adapter.selectFolder(location)`: the approved selection, or the failure message.
    async fn select_folder(&self, location: &str) -> Result<String, String>;
    /// `workspacesApi.peerClone({ cloneId, hostId, workspaceId, selection, files })`.
    async fn peer_clone(&self, input: aiden_json::Value) -> Result<aiden_peer::types::PeerOperationOutcome, String>;
    /// `void workspacesApi.cancelPeerClone(cloneId)`.
    fn cancel_peer_clone(&self, clone_id: &str);
}

/// The dialog's refs: the transfer in flight, whether Stop was pressed, whether it is mounted.
#[derive(Debug)]
pub struct PeerCloneTransferRefs {
    request: std::sync::Mutex<Option<String>>,
    stop_requested: std::sync::atomic::AtomicBool,
    mounted: std::sync::atomic::AtomicBool,
}

impl Default for PeerCloneTransferRefs {
    fn default() -> Self {
        Self {
            request: std::sync::Mutex::new(None),
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            mounted: std::sync::atomic::AtomicBool::new(true),
        }
    }
}

impl PeerCloneTransferRefs {
    fn request(&self) -> Option<String> {
        self.request.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn is(&self, clone_id: &str) -> bool {
        self.request().as_deref() == Some(clone_id)
    }

    /// Whether the dialog is still mounted.
    pub fn mounted(&self) -> bool {
        self.mounted.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether Stop was pressed for the current transfer.
    pub fn stop_requested(&self) -> bool {
        self.stop_requested.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The Stop button: `stopRequested.current = true; if (request.current) cancelPeerClone(...)`.
    pub fn stop(&self, ipc: &dyn PeerCloneTransferIpc) {
        self.stop_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(id) = self.request() {
            ipc.cancel_peer_clone(&id);
        }
    }

    /// The unmount effect: the dialog went away, so any transfer it started is cancelled.
    pub fn unmount(&self, ipc: &dyn PeerCloneTransferIpc) {
        self.mounted.store(false, std::sync::atomic::Ordering::SeqCst);
        self.stop(ipc);
    }
}

/// One `submit`: the transfer the person confirmed.
#[derive(Debug, Clone)]
pub struct PeerCloneTransferRequest {
    pub clone_id: String,
    pub host_id: String,
    pub host_name: String,
    pub workspace_id: String,
    pub location: String,
    pub files: Vec<String>,
}

/// How a `submit` settled, for the dialog to apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerCloneTransferEnd {
    /// `onCreated(host.id, workspace); onClose()`.
    Created { host_id: String, workspace_id: String, workspace_name: String },
    /// `setError(message)` (only while still mounted and still the current request).
    Failed(String),
    /// Nothing to show (unmounted, or a newer request owns the dialog).
    Quiet,
}

/// The outcome of [`run_peer_clone_transfer`]: how it ended, and whether the dialog is still
/// mounted to clear its busy state (`finally { if (mounted.current) setBusy(false) }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerCloneTransferOutcome {
    pub end: PeerCloneTransferEnd,
    pub clear_busy: bool,
}

/// Starts a transfer: the refs now name `clone_id` (`request.current = cloneId;
/// stopRequested.current = false`). Call on the UI thread before spawning
/// [`run_peer_clone_transfer`].
pub fn begin_peer_clone_transfer(refs: &PeerCloneTransferRefs, clone_id: &str) {
    *refs.request.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(clone_id.to_owned());
    refs.stop_requested.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// `PeerProjectCloneDialog.submit` after `setBusy(true)`: approve the folder on the paired
/// computer, then transfer the project, honouring Stop and unmount at each step.
pub async fn run_peer_clone_transfer(
    ipc: &dyn PeerCloneTransferIpc,
    refs: &PeerCloneTransferRefs,
    request: PeerCloneTransferRequest,
) -> PeerCloneTransferOutcome {
    let clone_id = request.clone_id.clone();
    let end = async {
        let selection = ipc.select_folder(&request.location).await?;
        if !refs.mounted() || !refs.is(&clone_id) || refs.stop_requested() {
            return Ok(if refs.mounted() {
                PeerCloneTransferEnd::Failed("Project transfer stopped.".to_owned())
            } else {
                PeerCloneTransferEnd::Quiet
            });
        }
        let input = aiden_json::json!({
            "cloneId": clone_id.clone(),
            "hostId": request.host_id.clone(),
            "workspaceId": request.workspace_id.clone(),
            "selection": selection,
            "files": request.files.clone(),
        });
        let workspace = match ipc.peer_clone(input).await? {
            aiden_peer::types::PeerOperationOutcome::Ok { value, .. } => value,
            aiden_peer::types::PeerOperationOutcome::Err { error, .. } => {
                return Err(if error.code == "outcome_unknown" {
                    "The connection changed before the clone was confirmed. Check the paired computer's project list before trying again.".to_owned()
                } else {
                    error.message
                });
            }
        };
        if !refs.mounted() || !refs.is(&clone_id) {
            return Ok(PeerCloneTransferEnd::Quiet);
        }
        if refs.stop_requested() {
            return Ok(PeerCloneTransferEnd::Failed(format!(
                "The project finished before cancellation. It is available in the {} sidebar.",
                request.host_name
            )));
        }
        let workspace = workspace.get("workspace").cloned().unwrap_or(workspace);
        let text = |key: &str| workspace.get(key).and_then(aiden_json::Value::as_str).map(str::to_owned);
        Ok(match text("id") {
            Some(workspace_id) => PeerCloneTransferEnd::Created {
                host_id: request.host_id.clone(),
                workspace_id,
                workspace_name: text("name").unwrap_or_default(),
            },
            None => PeerCloneTransferEnd::Failed("The project could not be cloned.".to_owned()),
        })
    }
    .await;
    let end = match end {
        Ok(end) => end,
        Err(message) if refs.mounted() && refs.is(&clone_id) => PeerCloneTransferEnd::Failed(message),
        Err(_) => PeerCloneTransferEnd::Quiet,
    };
    {
        let mut current = refs.request.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if current.as_deref() == Some(clone_id.as_str()) {
            *current = None;
        }
    }
    PeerCloneTransferOutcome { end, clear_busy: refs.mounted() }
}

impl PeerProjectCloneDialogState {
    /// `submit`'s guard and `setBusy(true); setError(null); request.current = cloneId;
    /// stopRequested.current = false`: the transfer to run, or `None` when nothing starts
    /// (`!host || !place || !source.data || busy`).
    pub fn start_transfer(
        &mut self,
        refs: &PeerCloneTransferRefs,
        clone_id: &str,
        hosts: &[PeerHostView],
    ) -> Option<PeerCloneTransferRequest> {
        let host = hosts.iter().find(|h| Some(&h.id) == self.target_host_id.as_ref())?;
        let place = self.place.as_ref()?;
        if self.source.is_none() || self.busy {
            return None;
        }
        let request = PeerCloneTransferRequest {
            clone_id: clone_id.to_owned(),
            host_id: host.id.clone(),
            host_name: host.name.clone(),
            workspace_id: self.workspace_id.clone(),
            location: place.location.location.clone(),
            files: self.selected_files.iter().cloned().collect(),
        };
        self.busy = true;
        self.error = None;
        self.stop_requested = false;
        self.active_clone_id = Some(clone_id.to_owned());
        begin_peer_clone_transfer(refs, clone_id);
        Some(request)
    }

    /// Applies a settled [`run_peer_clone_transfer`]; returns `(host id, workspace id, name)` for
    /// `onCreated` (the caller then closes the dialog).
    pub fn finish_transfer(
        &mut self,
        clone_id: &str,
        outcome: PeerCloneTransferOutcome,
    ) -> Option<(String, String, String)> {
        if self.active_clone_id.as_deref() == Some(clone_id) {
            self.active_clone_id = None;
        }
        if outcome.clear_busy {
            self.busy = false;
        }
        match outcome.end {
            PeerCloneTransferEnd::Created { host_id, workspace_id, workspace_name } => {
                Some((host_id, workspace_id, workspace_name))
            }
            PeerCloneTransferEnd::Failed(message) => {
                self.error = Some(message);
                None
            }
            PeerCloneTransferEnd::Quiet => None,
        }
    }
}
