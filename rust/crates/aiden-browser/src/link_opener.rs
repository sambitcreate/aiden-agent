//! `renderer/lib/link-opener.tsx`: stateful link opener provider controller
//! (surface/blocker refcounts, preference loading + event updates, dialog choice, context menu,
//! in-app open with external fallback, and local workspace file routing).

use crate::link_routing::{BrowserLinkOpening, LinkModifiers, LinkRoute, LinkRouteInput, resolve_link_open};

/// Choice returned by `LinkOpenDialog`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkOpenTarget {
    /// Open in Aiden's in-app browser panel.
    Browser,
    /// Open in the system browser.
    External,
}

/// `LinkOpenChoice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkOpenChoice {
    /// Chosen destination.
    pub target: LinkOpenTarget,
    /// Whether to persist the preference.
    pub remember: bool,
}

/// `OpenLinkOptions`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenLinkOptions {
    /// Modifier keys held during the click.
    pub modifiers: LinkModifiers,
    /// Explicit workspace override (`None` uses the provider's active workspace).
    pub workspace_id: Option<String>,
    /// Always prompt without offering "Remember my choice".
    pub force_prompt: bool,
    /// Always open externally (`data-link-target="external"`).
    pub force_external: bool,
    /// Click button / ignored modifiers (`altKey`, `shiftKey`, non-primary button).
    pub ignored_click: bool,
}

/// Pending confirmation prompt state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingLinkPrompt {
    /// Presentation chat id, when any.
    pub chat_id: Option<String>,
    /// URL waiting for confirmation.
    pub url: String,
    /// Target workspace id.
    pub workspace_id: Option<String>,
    /// Whether "Remember my choice" checkbox is offered.
    pub remember: bool,
    /// Whether "Open in Aiden browser" is offered.
    pub in_app: bool,
}

/// Kind of context menu opened on right-click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkContextMenuKind {
    /// Web or `mailto:` link.
    Link {
        /// Normalized URL.
        url: String,
        /// True for web http(s) links without `forceExternal` (shows "Open in Aiden browser").
        web: bool,
    },
    /// Local file or folder link.
    File {
        /// Decoded path.
        path: String,
        /// True for `.html`/`.htm`/`.pdf`.
        preview: bool,
        /// Workspace-relative path, or `None` when outside the workspace.
        workspace_path: Option<String>,
    },
}

/// Context menu entry descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkContextMenuItem {
    /// Exact menu label.
    pub label: String,
    /// Whether the item is disabled (`aria-disabled="true"`).
    pub disabled: bool,
    /// Action executed on select.
    pub action: LinkContextAction,
}

/// Action triggered by a context menu item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkContextAction {
    /// Open URL in Aiden browser.
    OpenInBrowser {
        /// Target workspace id.
        workspace_id: String,
        /// URL.
        url: String,
        /// Presentation chat id.
        chat_id: Option<String>,
    },
    /// Open URL in system browser.
    OpenExternal {
        /// URL.
        url: String,
    },
    /// Preview local HTML/PDF file in Aiden browser.
    PreviewFile {
        /// Target workspace id.
        workspace_id: String,
        /// File path.
        path: String,
        /// Presentation chat id.
        chat_id: Option<String>,
    },
    /// Open local workspace file in Files panel.
    OpenInFiles {
        /// Workspace-relative path.
        workspace_path: Option<String>,
        /// Target workspace id.
        workspace_id: String,
    },
    /// Open local HTML/PDF file externally in system browser / default app.
    OpenFileExternal {
        /// Target workspace id.
        workspace_id: String,
        /// Workspace-relative path.
        workspace_path: Option<String>,
    },
    /// Copy link or path to clipboard.
    Copy {
        /// Text to copy.
        text: String,
        /// Success toast copy.
        success_toast: String,
    },
}

/// Open right-click menu state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingLinkMenu {
    /// Presentation chat id.
    pub chat_id: Option<String>,
    /// Target workspace id (for web links, `None` when no unblocked surface is registered).
    pub workspace_id: Option<String>,
    /// Menu content kind.
    pub kind: LinkContextMenuKind,
}

impl PendingLinkMenu {
    /// Menu items in exact React order (`renderer/lib/link-opener.tsx:363-400`).
    pub fn items(&self) -> Vec<LinkContextMenuItem> {
        match &self.kind {
            LinkContextMenuKind::File { path, preview, workspace_path } => {
                let mut items = Vec::new();
                let ws = self.workspace_id.clone().unwrap_or_default();
                if *preview {
                    items.push(LinkContextMenuItem {
                        label: "Open in Aiden browser".to_owned(),
                        disabled: self.workspace_id.is_none(),
                        action: LinkContextAction::PreviewFile {
                            workspace_id: ws.clone(),
                            path: path.clone(),
                            chat_id: self.chat_id.clone(),
                        },
                    });
                    let ext_label = if path.to_ascii_lowercase().ends_with(".pdf") {
                        "Open in default app"
                    } else {
                        "Open in system browser"
                    };
                    items.push(LinkContextMenuItem {
                        label: ext_label.to_owned(),
                        disabled: workspace_path.is_none(),
                        action: LinkContextAction::OpenFileExternal {
                            workspace_id: ws,
                            workspace_path: workspace_path.clone(),
                        },
                    });
                } else {
                    items.push(LinkContextMenuItem {
                        label: "Open in Files".to_owned(),
                        disabled: false,
                        action: LinkContextAction::OpenInFiles {
                            workspace_path: workspace_path.clone(),
                            workspace_id: ws,
                        },
                    });
                }
                items.push(LinkContextMenuItem {
                    label: "Copy path".to_owned(),
                    disabled: false,
                    action: LinkContextAction::Copy { text: path.clone(), success_toast: "Path copied.".to_owned() },
                });
                items
            }
            LinkContextMenuKind::Link { url, web } => {
                let mut items = Vec::new();
                if *web {
                    items.push(LinkContextMenuItem {
                        label: "Open in Aiden browser".to_owned(),
                        disabled: self.workspace_id.is_none(),
                        action: LinkContextAction::OpenInBrowser {
                            workspace_id: self.workspace_id.clone().unwrap_or_default(),
                            url: url.clone(),
                            chat_id: self.chat_id.clone(),
                        },
                    });
                }
                items.push(LinkContextMenuItem {
                    label: "Open in system browser".to_owned(),
                    disabled: false,
                    action: LinkContextAction::OpenExternal { url: url.clone() },
                });
                items.push(LinkContextMenuItem {
                    label: "Copy link".to_owned(),
                    disabled: false,
                    action: LinkContextAction::Copy { text: url.clone(), success_toast: "Link copied.".to_owned() },
                });
                items
            }
        }
    }
}

/// Side effect emitted by [`LinkOpenerState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkOpenerEffect {
    /// `browser:command(workspaceId, { action: "open_link", url }, chatId)`.
    OpenInBrowser {
        /// Workspace id.
        workspace_id: String,
        /// URL to open.
        url: String,
        /// Presentation chat id.
        chat_id: Option<String>,
    },
    /// `browser:command(workspaceId, { action: "open_file", path }, chatId)`.
    PreviewFile {
        /// Workspace id.
        workspace_id: String,
        /// File path.
        path: String,
        /// Presentation chat id.
        chat_id: Option<String>,
    },
    /// `browser:open-file-external(workspaceId, workspacePath)`.
    OpenFileExternal {
        /// Workspace id.
        workspace_id: String,
        /// Workspace-relative file path.
        workspace_path: String,
    },
    /// `browser:open-external(url)`.
    OpenExternal {
        /// Normalized URL.
        url: String,
    },
    /// `onOpenWorkspaceFile(workspacePath)`.
    OpenInFiles {
        /// Workspace-relative path (`""` for root folder).
        workspace_path: String,
    },
    /// `browser:set-link-preference(target)`.
    SavePreference {
        /// Saved link opening preference.
        preference: BrowserLinkOpening,
    },
    /// Copy text to clipboard.
    CopyText {
        /// Text to copy.
        text: String,
        /// Toast shown on success.
        success_toast: String,
    },
    /// User-visible toast error.
    ToastError(String),
    /// User-visible informational toast.
    ToastMessage(String),
}

/// Headless state machine for `LinkOpenerProvider` (`renderer/lib/link-opener.tsx`).
#[derive(Debug, Clone, Default)]
pub struct LinkOpenerState {
    /// Current preference (`ask`, `browser`, `external`).
    pub preference: BrowserLinkOpening,
    /// True once initial preference has loaded (or fallen back to `ask`).
    pub preference_ready: bool,
    /// Number of mounted active browser surfaces (`useBrowserSurface`).
    pub surfaces: usize,
    /// Number of mounted whole-app blockers (`useBrowserSurfaceBlocker`, e.g. onboarding).
    pub blockers: usize,
    /// Active workspace id.
    pub workspace_id: Option<String>,
    /// Active workspace folder path.
    pub workspace_folder: Option<String>,
    /// Active presentation chat id.
    pub presentation_chat_id: Option<String>,
    /// Pending confirmation dialog, if open.
    pub pending: Option<PendingLinkPrompt>,
    /// Pending context menu, if open.
    pub menu: Option<PendingLinkMenu>,
    /// Deferred link clicks that arrived before `preference_ready`.
    queued: Vec<(String, OpenLinkOptions)>,
}

impl LinkOpenerState {
    /// Create a provider state with a known initial preference (already settled).
    pub fn new(workspace_id: Option<String>, preference: BrowserLinkOpening) -> Self {
        Self { preference, preference_ready: true, workspace_id, ..Self::default() }
    }

    /// Create a provider state whose preference is still loading asynchronously.
    pub fn loading(workspace_id: Option<String>) -> Self {
        Self { preference: BrowserLinkOpening::Ask, preference_ready: false, workspace_id, ..Self::default() }
    }

    /// Fallback `useLinkOpener()` outside any provider (`FALLBACK` in `link-opener.tsx`).
    pub fn open_link_outside_provider(href: &str, modifiers: LinkModifiers) -> Option<LinkOpenerEffect> {
        let route = resolve_link_open(&LinkRouteInput {
            href,
            modifiers,
            preference: BrowserLinkOpening::External,
            browser_available: false,
            force_external: false,
            force_prompt: false,
            workspace_folder: None,
        })?;
        match route {
            LinkRoute::External { url } => Some(LinkOpenerEffect::OpenExternal { url }),
            _ => None,
        }
    }

    /// Whether a browser surface is currently available for `target`.
    pub fn browser_available_for(&self, target: Option<&str>) -> bool {
        target.is_some_and(|t| !t.is_empty()) && self.surfaces > 0 && self.blockers == 0
    }

    /// Register one mounted browser surface (`useBrowserSurface(true)`).
    pub fn register_surface(&mut self) {
        self.surfaces += 1;
    }

    /// Unregister one browser surface (`useBrowserSurface` cleanup/deactivate).
    pub fn unregister_surface(&mut self) {
        self.surfaces = self.surfaces.saturating_sub(1);
    }

    /// Register one whole-app blocker (`useBrowserSurfaceBlocker(true)`).
    pub fn register_blocker(&mut self) {
        self.blockers += 1;
    }

    /// Unregister one blocker.
    pub fn unregister_blocker(&mut self) {
        self.blockers = self.blockers.saturating_sub(1);
    }

    /// Settle the initial preference load and replay any queued clicks.
    pub fn settle_preference(&mut self, preference: BrowserLinkOpening) -> Vec<LinkOpenerEffect> {
        self.preference = preference;
        self.preference_ready = true;
        let queued = std::mem::take(&mut self.queued);
        let mut effects = Vec::new();
        for (href, options) in queued {
            let (_, more) = self.open_link(&href, options);
            effects.extend(more);
        }
        effects
    }

    /// Apply a `browser:event` preference broadcast (`{ type: "link-preference", linkOpening }`).
    pub fn on_preference_event(&mut self, preference: BrowserLinkOpening) {
        self.preference = preference;
        self.preference_ready = true;
    }

    /// Resolve a link against current state without mutating.
    pub fn route(&self, href: &str, options: &OpenLinkOptions) -> (Option<LinkRoute>, Option<String>, Option<String>) {
        let target = options.workspace_id.as_deref().or(self.workspace_id.as_deref()).map(str::to_owned);
        let same_ws = target.as_deref() == self.workspace_id.as_deref();
        let resolved = resolve_link_open(&LinkRouteInput {
            href,
            modifiers: options.modifiers,
            preference: self.preference,
            browser_available: self.browser_available_for(target.as_deref()),
            force_external: options.force_external,
            force_prompt: options.force_prompt,
            workspace_folder: if same_ws { self.workspace_folder.as_deref() } else { None },
        });
        let chat_id = if same_ws { self.presentation_chat_id.clone() } else { None };
        (resolved, target, chat_id)
    }

    /// `openLink(href, options)`: returns `(handled, effects)`.
    pub fn open_link(&mut self, href: &str, options: OpenLinkOptions) -> (bool, Vec<LinkOpenerEffect>) {
        if options.ignored_click {
            return (false, Vec::new());
        }
        let (Some(resolved), target, chat_id) = self.route(href, &options) else {
            return (false, Vec::new());
        };
        if matches!(resolved, LinkRoute::Ask { .. }) && !self.preference_ready {
            self.queued.push((href.to_owned(), options));
            return (true, Vec::new());
        }
        let effects = self.perform(resolved, target, chat_id);
        (true, effects)
    }

    fn perform(&mut self, route: LinkRoute, target: Option<String>, chat_id: Option<String>) -> Vec<LinkOpenerEffect> {
        match route {
            LinkRoute::External { url } => vec![LinkOpenerEffect::OpenExternal { url }],
            LinkRoute::Ask { url, remember, in_app } => {
                self.pending = Some(PendingLinkPrompt {
                    chat_id,
                    url,
                    in_app: in_app && target.is_some(),
                    workspace_id: target,
                    remember,
                });
                Vec::new()
            }
            LinkRoute::Browser { url } => match target {
                Some(workspace_id) => vec![LinkOpenerEffect::OpenInBrowser { workspace_id, url, chat_id }],
                None => Vec::new(),
            },
            LinkRoute::File { path, preview, workspace_path } => match target {
                Some(workspace_id) => {
                    if preview {
                        vec![LinkOpenerEffect::PreviewFile { workspace_id, path, chat_id }]
                    } else if let Some(rel) = workspace_path
                        && self.workspace_id.as_deref() == Some(workspace_id.as_str())
                    {
                        vec![LinkOpenerEffect::OpenInFiles { workspace_path: rel }]
                    } else {
                        vec![LinkOpenerEffect::ToastError(
                            "Aiden can only open files inside this workspace.".to_owned(),
                        )]
                    }
                }
                None => Vec::new(),
            },
        }
    }

    /// Handle failure of `OpenInBrowser`: fall back to system browser + toast (`link-opener.tsx:180-186`).
    pub fn on_open_in_browser_failed(url: &str, reason: Option<&str>) -> Vec<LinkOpenerEffect> {
        let reason = reason.filter(|r| !r.is_empty()).unwrap_or("The Aiden browser couldn't open this link.");
        vec![
            LinkOpenerEffect::OpenExternal { url: url.to_owned() },
            LinkOpenerEffect::ToastMessage(format!("{reason} Opened it in your system browser.")),
        ]
    }

    /// Confirm a choice from `LinkOpenDialog`.
    pub fn choose(&mut self, choice: LinkOpenChoice) -> Vec<LinkOpenerEffect> {
        let Some(current) = self.pending.take() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        let target_pref = match choice.target {
            LinkOpenTarget::Browser => BrowserLinkOpening::Browser,
            LinkOpenTarget::External => BrowserLinkOpening::External,
        };
        if choice.remember && current.remember {
            self.preference = target_pref;
            effects.push(LinkOpenerEffect::SavePreference { preference: target_pref });
        }
        match choice.target {
            LinkOpenTarget::Browser => {
                if let Some(workspace_id) = current.workspace_id {
                    effects.push(LinkOpenerEffect::OpenInBrowser {
                        workspace_id,
                        url: current.url,
                        chat_id: current.chat_id,
                    });
                } else {
                    effects.push(LinkOpenerEffect::OpenExternal { url: current.url });
                }
            }
            LinkOpenTarget::External => {
                effects.push(LinkOpenerEffect::OpenExternal { url: current.url });
            }
        }
        effects
    }

    /// Cancel `LinkOpenDialog` (opens nothing).
    pub fn cancel_prompt(&mut self) {
        self.pending = None;
    }

    /// Open right-click context menu for an anchor (`onContextMenu` in `link-opener.tsx:267-290`).
    pub fn open_context_menu(&mut self, href: &str, force_external: bool) -> bool {
        let opts = OpenLinkOptions { force_external, ..OpenLinkOptions::default() };
        let (Some(resolved), target, chat_id) = self.route(href, &opts) else {
            return false;
        };
        match resolved {
            LinkRoute::File { path, preview, workspace_path } => {
                self.menu = Some(PendingLinkMenu {
                    chat_id,
                    workspace_id: target,
                    kind: LinkContextMenuKind::File { path, preview, workspace_path },
                });
                true
            }
            LinkRoute::Browser { url } | LinkRoute::External { url } | LinkRoute::Ask { url, .. } => {
                let web = !force_external && !url.starts_with("mailto:");
                let available_ws = if self.browser_available_for(target.as_deref()) { target } else { None };
                self.menu = Some(PendingLinkMenu {
                    chat_id,
                    workspace_id: available_ws,
                    kind: LinkContextMenuKind::Link { url, web },
                });
                true
            }
        }
    }

    /// Execute a selected context menu item and close the menu.
    pub fn select_menu_item(&mut self, action: LinkContextAction) -> Vec<LinkOpenerEffect> {
        self.menu = None;
        match action {
            LinkContextAction::OpenInBrowser { workspace_id, url, chat_id } => {
                if workspace_id.is_empty() {
                    Vec::new()
                } else {
                    vec![LinkOpenerEffect::OpenInBrowser { workspace_id, url, chat_id }]
                }
            }
            LinkContextAction::OpenExternal { url } => vec![LinkOpenerEffect::OpenExternal { url }],
            LinkContextAction::PreviewFile { workspace_id, path, chat_id } => {
                if workspace_id.is_empty() {
                    Vec::new()
                } else {
                    vec![LinkOpenerEffect::PreviewFile { workspace_id, path, chat_id }]
                }
            }
            LinkContextAction::OpenInFiles { workspace_path, workspace_id } => {
                if let Some(rel) = workspace_path
                    && self.workspace_id.as_deref() == Some(workspace_id.as_str())
                {
                    vec![LinkOpenerEffect::OpenInFiles { workspace_path: rel }]
                } else {
                    vec![LinkOpenerEffect::ToastError("Aiden can only open files inside this workspace.".to_owned())]
                }
            }
            LinkContextAction::OpenFileExternal { workspace_id, workspace_path } => match workspace_path {
                Some(rel) if !workspace_id.is_empty() => {
                    vec![LinkOpenerEffect::OpenFileExternal { workspace_id, workspace_path: rel }]
                }
                _ => vec![LinkOpenerEffect::ToastError("Aiden can only open files inside this workspace.".to_owned())],
            },
            LinkContextAction::Copy { text, success_toast } => {
                vec![LinkOpenerEffect::CopyText { text, success_toast }]
            }
        }
    }

    /// Close context menu without selecting anything.
    pub fn close_menu(&mut self) {
        self.menu = None;
    }
}
