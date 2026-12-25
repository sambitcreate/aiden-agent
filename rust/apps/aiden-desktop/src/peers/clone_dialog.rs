//! "Add project to another computer" (`peer-project-clone-dialog.tsx`): the project's source, the
//! other computer's folders, and the transfer itself. Nothing here waits on the window's thread.

use std::future::Future;
use std::sync::Arc;

use aiden_feature_peers::peer_project_clone_dialog::{
    PeerCloneTransferIpc, PeerCloneTransferOutcome, PeerCloneTransferRefs, PeerProjectCloneDialogState,
    PeerProjectCloneHandlers, available_clone_hosts, peer_project_clone_dialog, run_peer_clone_transfer,
};
use aiden_json::Value;
use aiden_peer::hosts::host_chat_adapter::{HostChatAdapter as _, host_result_value};
use aiden_peer::hosts::host_resources::{HostBrowserPage, HostBrowserRoot};
use aiden_peer::hosts::remote_host_adapter::{PeerHostTransport, RemoteHostAdapter};
use aiden_peer::{PeerOperationOutcome, PeerProjectSource};
use async_trait::async_trait;
use rune::El;

use super::{DesktopPeersHost, PeerBackgroundEvent, lock};
use crate::app::App;

/// One answer the open dialog waits for.
pub enum CloneRead {
    /// The local project (`peerProjectSource`).
    Source { workspace_id: String, source: Result<PeerProjectSource, String> },
    /// The other computer's shared folders.
    Roots { host_id: String, roots: Result<Vec<HostBrowserRoot>, String> },
    /// A page of the open folder; `first` replaces the pages.
    Page { host_id: String, location: String, first: bool, page: Result<HostBrowserPage, String> },
}

/// NOTE O-peers5: the clone dialog's IPC in the app: the selected host's adapter approves the
/// folder, `workspaces:peerClone` / `workspaces:peerCloneCancel` go through the real
/// [`aiden_peer::handlers::PeerProjectCloneHandlers`] with the window as the owner.
struct DesktopCloneIpc {
    adapter: Arc<RemoteHostAdapter>,
    handlers: Arc<aiden_peer::handlers::PeerProjectCloneHandlers>,
    owner: Arc<dyn aiden_peer::handlers::PeerDocumentOwner>,
}

#[async_trait]
impl PeerCloneTransferIpc for DesktopCloneIpc {
    async fn select_folder(&self, location: &str) -> Result<String, String> {
        self.adapter.ready().await;
        self.adapter.select_folder(location).await.map(|selection| selection.selection).map_err(|e| e.message)
    }

    async fn peer_clone(&self, input: Value) -> Result<PeerOperationOutcome, String> {
        self.handlers.clone_project(Some(&self.owner), &input).await
    }

    fn cancel_peer_clone(&self, clone_id: &str) {
        drop(self.handlers.cancel(Some(&self.owner), clone_id));
    }
}

impl DesktopPeersHost {
    /// Opens the "Add project to another computer" dialog for a local Git workspace.
    pub fn open_clone_dialog(&mut self, workspace_id: &str) {
        self.refresh_sync();
        let mut state = PeerProjectCloneDialogState::open_for(workspace_id);
        let available = available_clone_hosts(&self.cached_hosts, &self.cached_statuses);
        state.target_host_id = available.first().map(|h| h.id.clone());

        self.close_clone_dialog();
        self.clone_refs = Arc::new(PeerCloneTransferRefs::default());
        let source = lock(&self.faults).override_clone_source.clone();
        if let Some(source) = source {
            state.source = Some(source);
            state.source_loading = false;
        } else {
            let (reader, id) = (Arc::clone(&self.project_source), workspace_id.to_owned());
            self.read_for_clone(async move {
                let source = reader.preview(&id).await;
                CloneRead::Source { workspace_id: id, source }
            });
        }
        self.clone_dialog = Some(state);
        self.clone_read_roots();
    }

    /// `setTarget(id); setPlace(null)`: another computer offers its own shared folders.
    fn clone_select_host(&mut self, host_id: &str) {
        let Some(dialog) = self.clone_dialog.as_mut() else { return };
        if dialog.target_host_id.as_deref() == Some(host_id) {
            dialog.place = None;
            return;
        }
        dialog.target_host_id = Some(host_id.to_owned());
        dialog.roots.clear();
        self.clone_open_place(None);
        self.clone_read_roots();
    }

    /// The chosen computer's shared folders (`peer-project-clone-roots`).
    fn clone_read_roots(&mut self) {
        let roots = lock(&self.faults).override_roots.clone();
        let adapter = self.clone_adapter();
        let Some(dialog) = self.clone_dialog.as_mut() else { return };
        dialog.roots_error = None;
        if let Some(roots) = roots {
            dialog.roots = roots;
        } else if let Some(adapter) = adapter {
            dialog.folders_loading = true;
            self.read_for_clone(async move {
                adapter.ready().await;
                let roots = host_result_value(adapter.roots().await).map_err(|error| error.message);
                adapter.dispose();
                CloneRead::Roots { host_id: adapter.host_id().to_owned(), roots }
            });
        }
    }

    /// Reads for the dialog off the window's thread: the other computer can take long to answer.
    fn read_for_clone(&self, read: impl Future<Output = CloneRead> + Send + 'static) {
        let (events, wake) = (Arc::clone(&self.background), Arc::clone(&self.ui_wake));
        self.spawn(async move {
            let read = read.await;
            lock(&events).push(PeerBackgroundEvent::CloneRead(read));
            wake();
        });
    }

    /// Shows what arrived, unless the person moved on to another project, computer or folder.
    pub(super) fn clone_read(&mut self, read: CloneRead) {
        let Some(dialog) = self.clone_dialog.as_mut() else { return };
        match read {
            CloneRead::Source { workspace_id, source } if dialog.workspace_id == workspace_id => {
                dialog.source_loading = false;
                match source {
                    Ok(source) => dialog.source = Some(source),
                    Err(error) => dialog.source_error = Some(error),
                }
            }
            CloneRead::Roots { host_id, roots } if dialog.target_host_id.as_deref() == Some(host_id.as_str()) => {
                if dialog.place.is_none() {
                    dialog.folders_loading = false;
                }
                match roots {
                    Ok(roots) => dialog.roots = roots,
                    Err(error) => dialog.roots_error = Some(error),
                }
            }
            CloneRead::Page { host_id, location, first, page }
                if dialog.target_host_id.as_deref() == Some(host_id.as_str())
                    && dialog.place.as_ref().is_some_and(|place| place.location.location == location) =>
            {
                dialog.folders_loading = false;
                match page {
                    Ok(page) => {
                        if first {
                            dialog.pages.clear();
                        }
                        dialog.has_more = page.next_cursor.is_some();
                        dialog.pages.push(page);
                    }
                    Err(error) => dialog.folders_error = Some(error),
                }
            }
            _ => {}
        }
    }

    fn clone_adapter(&self) -> Option<Arc<RemoteHostAdapter>> {
        let host_id = self.clone_dialog.as_ref()?.target_host_id.clone()?;
        let view = self.cached_hosts.iter().find(|h| h.id == host_id)?;
        let handle = self.runtime_handle();
        let _enter = handle.as_ref().map(tokio::runtime::Handle::enter);
        Some(RemoteHostAdapter::new(
            view,
            Arc::clone(&self.transport) as Arc<dyn PeerHostTransport>,
            Some(Arc::clone(&self.adapter_registry)),
        ))
    }

    /// `RemoteFolderList.onOpen`: shows a folder on the paired computer and reads its first page.
    fn clone_open_place(&mut self, place: Option<aiden_peer::hosts::remote_new_chat::HostFolderPlace>) {
        let Some(d) = self.clone_dialog.as_mut() else {
            return;
        };
        d.place = place.clone();
        d.pages.clear();
        d.has_more = false;
        d.folders_error = None;
        d.folders_loading = false;
        let Some(place) = place else {
            return;
        };
        self.clone_read_page(place.location.location, None);
    }

    /// `RemoteFolderList.onLoadMore`: the next page of the open folder.
    fn clone_load_more(&mut self) {
        let Some(dialog) = self.clone_dialog.as_ref() else { return };
        let next = dialog.pages.last().and_then(|page| page.next_cursor.clone());
        if let (Some(place), Some(cursor)) = (dialog.place.clone(), next) {
            self.clone_read_page(place.location.location, Some(cursor));
        }
    }

    fn clone_read_page(&mut self, location: String, cursor: Option<String>) {
        let Some(adapter) = self.clone_adapter() else { return };
        if let Some(dialog) = self.clone_dialog.as_mut() {
            dialog.folders_loading = true;
        }
        self.read_for_clone(async move {
            adapter.ready().await;
            let page = host_result_value(adapter.children(&location, cursor.as_deref()).await);
            adapter.dispose();
            CloneRead::Page {
                host_id: adapter.host_id().to_owned(),
                location,
                first: cursor.is_none(),
                page: page.map_err(|error| error.message),
            }
        });
    }

    /// `PeerProjectCloneDialog.submit` off the UI thread (NOTE O-peers5: through the shared
    /// [`run_peer_clone_transfer`], the TS component's own refs and branches): the transfer runs on
    /// the desktop runtime so the window stays live and Stop (`workspaces:peerCloneCancel`) can
    /// interrupt it; the result lands as [`PeerBackgroundEvent::CloneFinished`]. Returns `false`
    /// when nothing was started.
    pub fn clone_submit_begin(&mut self) -> bool {
        let Some(handle) = lock(&self.rt_handle).clone() else {
            return false;
        };
        let Some(adapter) = self.clone_adapter() else {
            return false;
        };
        let clone_id = format!("clone_{}", aiden_peer::mint_peer_idempotency_key().replace('-', ""));
        let refs = Arc::clone(&self.clone_refs);
        let Some(request) =
            self.clone_dialog.as_mut().and_then(|d| d.start_transfer(&refs, &clone_id, &self.cached_hosts))
        else {
            return false;
        };
        let host_id = request.host_id.clone();
        let ipc = DesktopCloneIpc {
            adapter,
            handlers: Arc::clone(&self.clone_handlers),
            owner: Arc::clone(&self.window_owner),
        };
        let events = Arc::clone(&self.background);
        let wake = Arc::clone(&self.ui_wake);
        handle.spawn(async move {
            let outcome = run_peer_clone_transfer(&ipc, &refs, request).await;
            lock(&events).push(PeerBackgroundEvent::CloneFinished { clone_id, host_id, outcome });
            wake();
        });
        true
    }

    /// Lands a settled transfer on the dialog; returns the created workspace `(id, name)` when
    /// the dialog should hand off to the new chat (`onCreated(host.id, workspace); onClose()`).
    pub fn clone_finished(&mut self, clone_id: &str, outcome: PeerCloneTransferOutcome) -> Option<(String, String)> {
        let (_host, workspace_id, name) = self.clone_dialog.as_mut()?.finish_transfer(clone_id, outcome)?;
        Some((workspace_id, name))
    }

    /// `PeerProjectCloneDialog`'s Stop: cancels the running transfer (`workspaces:peerCloneCancel`).
    pub fn clone_stop(&mut self) {
        let Some(adapter) = self.clone_adapter() else {
            return;
        };
        if let Some(d) = self.clone_dialog.as_mut() {
            d.stop_requested = true;
        }
        let ipc = DesktopCloneIpc {
            adapter,
            handlers: Arc::clone(&self.clone_handlers),
            owner: Arc::clone(&self.window_owner),
        };
        self.clone_refs.stop(&ipc);
    }

    /// Closes the clone dialog. A transfer it started is cancelled (the TS unmount effect).
    pub fn close_clone_dialog(&mut self) {
        if self.clone_dialog.take().is_none() {
            return;
        }
        let refs = std::mem::take(&mut self.clone_refs);
        struct CancelOnly(
            Arc<aiden_peer::handlers::PeerProjectCloneHandlers>,
            Arc<dyn aiden_peer::handlers::PeerDocumentOwner>,
        );
        #[async_trait]
        impl PeerCloneTransferIpc for CancelOnly {
            async fn select_folder(&self, _: &str) -> Result<String, String> {
                Err("Project transfer stopped.".to_owned())
            }
            async fn peer_clone(&self, _: Value) -> Result<PeerOperationOutcome, String> {
                Err("Project transfer stopped.".to_owned())
            }
            fn cancel_peer_clone(&self, clone_id: &str) {
                drop(self.0.cancel(Some(&self.1), clone_id));
            }
        }
        refs.unmount(&CancelOnly(Arc::clone(&self.clone_handlers), Arc::clone(&self.window_owner)));
    }
}

/// Renders the `PeerProjectCloneDialog` modal overlay when open.
pub fn peer_clone_overlay(app: &App, look: &aiden_feature_settings::Look) -> Option<El> {
    let state = app.peers.clone_dialog.as_ref()?;
    if !state.open {
        return None;
    }
    peer_project_clone_dialog::<App>(
        state,
        &app.peers.cached_hosts,
        &app.peers.cached_statuses,
        app.viewport(),
        PeerProjectCloneHandlers {
            on_select_host: Box::new(|s, host_id, _tx| s.peers.clone_select_host(host_id)),
            on_open_place: Box::new(|s, place, _tx| s.peers.clone_open_place(place)),
            on_load_more: Box::new(|s, _tx| s.peers.clone_load_more()),
            on_toggle_file: Box::new(|s, name| {
                if let Some(d) = s.peers.clone_dialog.as_mut() {
                    d.toggle_file(name);
                }
            }),
            // The transfer runs off the window's thread; `poll_background` opens the new chat.
            on_submit: Box::new(|s, _tx| {
                s.peers.clone_submit_begin();
            }),
            on_stop: Box::new(|s, _tx| s.peers.clone_stop()),
            on_close: Box::new(|s, _tx| s.peers.close_clone_dialog()),
        },
        &look.m,
        &look.p,
        &look.t,
    )
}
