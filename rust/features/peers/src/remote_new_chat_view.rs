//! 1:1 Rune port of `renderer/main/remote-new-chat-view.tsx`.

use std::collections::BTreeSet;

use aiden_peer::hosts::host_chat_adapter::{HostAvailability, HostChatCapability};
use aiden_peer::hosts::host_resources::{HostModelCatalog, HostModelChoice};
use aiden_peer::hosts::new_chat_targets::{NewChatMachine, RemoteProjectChoice};
use aiden_peer::hosts::remote_new_chat::RemoteNewChatSnapshot;
use aiden_peer::hosts::sidebar_remote_groups::local_computer_noun;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, icon, row, text};

use crate::sidebar_remote::{remote_host_chip, remote_host_status_row};

pub const REMOTE_NEW_CHAT_VIEW_KEY: &str = "remote-new-chat-view";
pub const SCRATCH_PROJECT: &str = "__scratch__";

/// Snapshot rendered by `remote_new_chat_view`.
#[derive(Debug, Clone)]
pub struct RemoteNewChatViewSnapshot {
    pub host: NewChatMachine,
    pub machines: Vec<NewChatMachine>,
    pub capabilities: BTreeSet<HostChatCapability>,
    pub snapshot: Option<RemoteNewChatSnapshot>,
    pub projects: Vec<RemoteProjectChoice>,
    pub project: String,
    pub models: Option<HostModelCatalog>,
    pub models_loading: bool,
    pub model: Option<HostModelChoice>,
    pub platform: Option<String>,
    pub reconnecting: bool,
}

/// `sendBlockedReason` (`renderer/main/remote-new-chat-view.tsx:88-101`).
pub fn remote_new_chat_send_blocked_reason(snap: &RemoteNewChatViewSnapshot) -> Option<String> {
    if let Some(reason) = &snap.host.disabled_reason {
        return Some(reason.clone());
    }
    let Some(ctrl_snap) = &snap.snapshot else {
        return Some(format!("Connecting to {}…", snap.host.host.label));
    };
    if ctrl_snap.unresolved.is_some() {
        return Some("Retry or dismiss the message above before sending another.".to_owned());
    }
    let chosen = snap.project == SCRATCH_PROJECT || snap.projects.iter().any(|p| p.id == snap.project);
    if !chosen {
        return if snap.capabilities.contains(&HostChatCapability::CreateWorkspace) || !snap.projects.is_empty() {
            Some(format!("Choose a project on {} first.", snap.host.host.label))
        } else {
            Some(format!(
                "{} has no projects this {} can use yet.",
                snap.host.host.label,
                local_computer_noun(snap.platform.as_deref())
            ))
        };
    }
    None
}

pub type RemoteNewChatActionFn<S> = Box<dyn Fn(&mut S, &mut Tx)>;
pub type RemoteNewChatStrActionFn<S> = Box<dyn Fn(&mut S, &str, &mut Tx)>;

/// Action handlers for `remote_new_chat_view`.
pub struct RemoteNewChatHandlers<S: 'static> {
    pub on_select_machine: RemoteNewChatStrActionFn<S>,
    pub on_select_project: RemoteNewChatStrActionFn<S>,
    pub on_browse: RemoteNewChatActionFn<S>,
    pub on_retry: RemoteNewChatActionFn<S>,
    pub on_dismiss: RemoteNewChatActionFn<S>,
    pub on_open_chat: RemoteNewChatStrActionFn<S>,
    pub on_reconnect: RemoteNewChatStrActionFn<S>,
    pub on_manage: RemoteNewChatActionFn<S>,
    /// NOTE O-peers7: opens `RemoteModelPicker` ("Model on {host}: {model}").
    pub on_model_menu: RemoteNewChatActionFn<S>,
    /// NOTE O-peers8: opens `RemoteMachinePicker` ("Run this chat on").
    pub on_machine_menu: RemoteNewChatActionFn<S>,
    /// NOTE O-peers8: opens `RemoteProjectPicker` ("Choose a project on {host}").
    pub on_project_menu: RemoteNewChatActionFn<S>,
}

/// Renders `/host/$hostId/new`: new chat on a paired computer.
pub fn remote_new_chat_view<S: 'static>(
    snap: &RemoteNewChatViewSnapshot,
    composer_slot: Option<El>,
    handlers: RemoteNewChatHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    remote_new_chat_view_in_frame(
        snap,
        composer_slot,
        handlers,
        crate::remote_chat_view::RemoteChatHeaderFrame::default(),
        p,
        t,
    )
}

/// [`remote_new_chat_view`] with its header (`title="New chat"`, `titleAccessory`) drawn as the
/// window's top bar.
pub fn remote_new_chat_view_in_frame<S: 'static>(
    snap: &RemoteNewChatViewSnapshot,
    composer_slot: Option<El>,
    handlers: RemoteNewChatHandlers<S>,
    frame: crate::remote_chat_view::RemoteChatHeaderFrame,
    p: &Pal,
    t: &Type,
) -> El {
    let mut header = row()
        .key("remote-new-chat-header")
        .role("banner")
        .w_full()
        .min_h(frame.min_h)
        .items_center()
        .gap(12.0)
        .pl(frame.left_pad)
        .pr(frame.right_pad)
        .py(if frame.min_h > 0.0 { 0.0 } else { 12.0 })
        .child(row().role("heading").level(1).label("New chat").child(text("New chat").font(t.strong).color(p.text)))
        .child(remote_host_chip(&snap.host.host, p, t));
    if frame.window_drag {
        header = header.window_drag();
    } else {
        header = header.border_sides([0.0, 0.0, 1.0, 0.0], p.separator);
    }

    // `EmptyState`, centred in the scroll area.
    let content = col().w_full().grow(1.0).justify_center().items_center().px(24.0).py(20.0).child(
        aiden_ui::components::text::empty_state(
            format!("What would you like to work on with {}?", snap.host.host.label),
            Some(format!("This chat, its files and its tools run on {}.", snap.host.host.label)),
            None,
            false,
            p,
            t,
        ),
    );
    let starting = snap.snapshot.as_ref().is_some_and(|s| s.starting);
    let RemoteNewChatHandlers {
        on_select_machine: _,
        on_select_project: _,
        on_browse: _,
        on_retry,
        on_dismiss,
        on_open_chat,
        on_reconnect,
        on_manage,
        on_model_menu,
        on_machine_menu,
        on_project_menu,
    } = handlers;

    // `aiden-dock-inset chat-content-column … empty:hidden`: the callout and status row; the
    // composer carries its own column inset, as in a local chat.
    let mut footer = col().w_full().gap(8.0).px(24.0);
    if let Some(unresolved) = snap.snapshot.as_ref().and_then(|s| s.unresolved.as_ref()) {
        let chat_id = unresolved.chat_id.clone();
        footer = footer.child(
            row()
                .key("remote-new-chat-unresolved")
                .role("alert")
                .w_full()
                .items_center()
                .gap(10.0)
                .radius(RADII.card)
                .fill(p.status(Tone::Warning).surface)
                .padding(12.0)
                .child(icon(&aiden_icons::lucide::TRIANGLE_ALERT, 16.0).color(p.status(Tone::Warning).ink))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(text(unresolved.message.clone()).font(t.small_strong).color(p.text))
                        .child(text(unresolved.text.clone()).font(t.small).color(p.text2).wrap())
                        .child(
                            text("Retry checks with that computer and never sends it twice.")
                                .font(t.mini)
                                .color(p.text3),
                        ),
                )
                .child(
                    // Dismiss, Open chat, then Retry (accent); Retry keeps its name while it checks.
                    row()
                        .gap(6.0)
                        .child(
                            Button::<S>::new("remote-new-dismiss", "Dismiss")
                                .variant(Variant::Muted)
                                .size(Size::Small)
                                .disabled(unresolved.retrying)
                                .on_press(on_dismiss)
                                .build(p, t),
                        )
                        .child(
                            Button::<S>::new("remote-new-open", "Open chat")
                                .variant(Variant::Muted)
                                .size(Size::Small)
                                .on_press(move |s: &mut S, tx: &mut Tx| on_open_chat(s, &chat_id, tx))
                                .build(p, t),
                        )
                        .child(
                            Button::<S>::new("remote-new-retry", "Retry")
                                .variant(Variant::Accent)
                                .size(Size::Small)
                                .disabled(
                                    unresolved.retrying || snap.host.host.availability != HostAvailability::Online,
                                )
                                .on_press(on_retry)
                                .build(p, t),
                        ),
                ),
        );
    }

    // `unavailable ? <RemoteHostStatusRow …/>`: anything but online offers its status actions.
    if snap.host.host.availability != HostAvailability::Online {
        footer =
            footer.child(remote_host_status_row(&snap.host.host, snap.reconnecting, on_reconnect, on_manage, p, t));
    }
    let composer = match composer_slot {
        // The app's composer carries the pickers in its context bar and action row
        // (`remoteContext`, `modelPicker`) and says why it cannot send (`readinessMessage`).
        Some(comp) => comp,
        None => col().w_full().px(24.0).pb(16.0).child(bare_composer(
            snap,
            starting,
            on_machine_menu,
            on_project_menu,
            on_model_menu,
            p,
            t,
        )),
    };

    col()
        .key(REMOTE_NEW_CHAT_VIEW_KEY)
        .w_full()
        .h_full()
        .fill(p.window_base)
        .child(header)
        .child(content)
        .child(footer)
        .child(composer)
}

/// The composer's remote parts when the pane is drawn without the app's composer: the context
/// bar's machine and project pickers, the attach control the host's grants allow, the model
/// picker, and the readiness message (`Composer remoteContext`, `modelPicker`,
/// `readinessMessage`).
fn bare_composer<S: 'static>(
    snap: &RemoteNewChatViewSnapshot,
    starting: bool,
    on_machine_menu: RemoteNewChatActionFn<S>,
    on_project_menu: RemoteNewChatActionFn<S>,
    on_model_menu: RemoteNewChatActionFn<S>,
    p: &Pal,
    t: &Type,
) -> El {
    use crate::remote_new_chat_pickers::{
        remote_machine_picker_trigger, remote_model_picker_trigger, remote_project_picker_trigger,
    };
    let host = &snap.host.host;
    let mut context = row().key("remote-new-chat-context").items_center().gap(2.0).min_w(0.0);
    let local = aiden_peer::hosts::sidebar_remote_groups::local_machine_label(snap.platform.as_deref());
    if let Some(machine) = remote_machine_picker_trigger::<S>(
        &snap.machines,
        &host.id,
        local,
        starting,
        false,
        0.0,
        move |s: &mut S, tx: &mut Tx| on_machine_menu(s, tx),
        p,
        t,
    ) {
        context = context.child(machine);
    }
    context = context.child(remote_project_picker_trigger::<S>(
        &host.label,
        &snap.projects,
        &snap.project,
        starting || snap.host.disabled_reason.is_some(),
        false,
        0.0,
        move |s: &mut S, tx: &mut Tx| on_project_menu(s, tx),
        p,
        t,
    ));
    let mut actions = row().items_center().justify_end().gap(6.0).w_full();
    if snap.capabilities.contains(&HostChatCapability::Attach) {
        actions = actions.child(
            Button::<S>::new("remote-new-attach", "Attach files or images")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::PAPERCLIP)
                .icon_only()
                .on_press(|_, _| {})
                .build(p, t),
        );
    }
    actions = actions.child(remote_model_picker_trigger::<S>(
        &host.label,
        snap.models.as_ref(),
        snap.models_loading,
        snap.model.as_ref(),
        starting,
        false,
        0.0,
        move |s: &mut S, tx: &mut Tx| on_model_menu(s, tx),
        p,
        t,
    ));
    let mut out = col().w_full().gap(8.0).child(context).child(actions);
    if let Some(reason) = remote_new_chat_send_blocked_reason(snap) {
        out = out.child(text(reason).role("status").font(t.small).color(p.text2));
    }
    out
}

/// `RemoteModelPicker`'s providers: each with its listed models, a hidden model only for the
/// chat already on it, and no provider left without a model.
pub fn remote_model_picker_providers(
    catalog: Option<&HostModelCatalog>,
    selected: Option<&HostModelChoice>,
) -> Vec<aiden_peer::hosts::host_resources::HostModelProvider> {
    catalog
        .map(|c| c.providers.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|provider| {
            let models: Vec<_> = provider
                .models
                .iter()
                .filter(|m| {
                    !m.hidden || selected.is_some_and(|sel| sel.provider_id == provider.id && sel.model_id == m.id)
                })
                .cloned()
                .collect();
            (!models.is_empty())
                .then(|| aiden_peer::hosts::host_resources::HostModelProvider { models, ..provider.clone() })
        })
        .collect()
}
