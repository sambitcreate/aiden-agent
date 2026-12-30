//! The root view: routes (`/`, `/chat/:id`, `/settings`, not found) inside the chat shell, the
//! onboarding overlay, provider dialogs and toasts.

pub use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_providers::providers_overlays;
use aiden_kernel::KernelHost;
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_keymap::shortcut_sheet;
use aiden_shell::split::{chat_shell, chat_shell_with_custom_sidebar, chat_shell_with_top_bar};
use aiden_shell::top_bar_presence::{CHOOSE_EDITOR_KEY, Editor};
use aiden_shell_core::route::Route;
use aiden_ui::components::button::{Button, Size};
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, MenuEntry, MenuHandlers, MenuItem, MenuKey, MenuNav, dialog,
    dialog_footer, menu,
};
use aiden_ui::components::text::kbd;
use rune::{Cx, El, Tx, col, el, row, text};

use crate::app::App;
use crate::hosts::kit;
use crate::kernel_features::{POPUP_MENU, POPUP_MENU_OVERLAY, slots};

/// The toasts' region key.
pub const TOASTS_KEY: &str = "toasts";

/// `notFoundComponent` (router.tsx): a full-window `EmptyState` titled "Route not found",
/// outside the chat shell.
fn not_found(s: &App) -> El {
    let (p, t, _) = kit(s);
    col()
        .key("not-found")
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .child(aiden_ui::components::text::empty_state("Route not found", None, None, false, &p, &t))
}

/// The chat column's width (`aiden-dock-inset chat-content-column`): the transcript, the
/// approval dock and the composer share it, so they cannot drift apart. The 52rem cap is
/// border-box (Tailwind preflight), so the gutter sits inside it.
fn chat_column(s: &App, content: El, pane_width: f32) -> El {
    use aiden_feature_transcript::list::column_gutter_for;
    let max_width = s.chat_column_max_width();
    let el = content.w_full().px(column_gutter_for(pane_width, max_width));
    match max_width {
        Some(max_w) => el.max_w(max_w),
        None => el,
    }
}

/// The same column for a chat of a paired computer, whose pane draws its own dock.
pub(crate) fn dock_column(s: &App, cx: &Cx<App>) -> aiden_feature_peers::remote_chat_view::DockColumn {
    use aiden_feature_transcript::list::column_gutter_for;
    // The transcript's scrollport, or the whole pane before its first layout.
    let pane = cx
        .layout(aiden_feature_peers::remote_chat_view::REMOTE_CHAT_VIEW_KEY)
        .or_else(|| cx.layout(aiden_feature_peers::remote_new_chat_view::REMOTE_NEW_CHAT_VIEW_KEY))
        .map_or(1024.0, |r| r[2]);
    let max_width = s.chat_column_max_width();
    aiden_feature_peers::remote_chat_view::DockColumn {
        gutter: column_gutter_for((pane - aiden_ui::components::shell::SCROLLBAR_GUTTER).max(0.0), max_width),
        max_width,
    }
}

/// `CONNECT_PROVIDER_ACTION` (`provider-setup-copy.ts`).
pub const CONNECT_PROVIDER_ACTION: &str = "Connect a provider";
/// `PROVIDER_SETTINGS_LABEL` (`provider-setup-copy.ts`).
pub const PROVIDER_SETTINGS_LABEL: &str = "Settings → Models & Providers → Providers";
/// The draft's "Connect a provider" button key.
pub const CONNECT_PROVIDER_KEY: &str = "connect-provider";

/// Whether a provider can answer: it has models and a key, or needs none (`chat-pane.tsx`).
fn provider_ready(s: &App) -> bool {
    s.providers.list.iter().any(|p| !p.models.is_empty() && (p.has_key || !p.needs_key))
}

/// The draft's `EmptyState` (`ui.tsx`: `px-6 py-10 text-center`, description `mt-1 max-w-sm`,
/// action `mt-4`), titled with the new-chat headline. With no ready provider it says how to
/// connect one and offers the filled "Connect a provider" button.
fn draft_empty_state(s: &App) -> El {
    // NOTE R-worktrees: a New worktree draft's first send shows the message and its progress or
    // failure in place of the empty state (`DraftWorktreeSendView`).
    if let Some(send) = crate::worktree_send::send_view(s) {
        return send;
    }
    let (p, t, m) = kit(s);
    let snap = aiden_feature_composer::ComposerHost::snapshot(s);
    let workspace = snap.active_workspace_id.as_deref().and_then(|id| snap.workspaces.iter().find(|w| w.id == id));
    let headline = aiden_feature_composer::new_chat_headline::<App>(
        workspace,
        &snap.workspaces,
        Some(aiden_feature_composer::open_picker::<App>),
        t.strong,
        &p,
        &t,
    );
    let mut state = col().key("draft-empty-state").items_center().justify_center().px(24.0).py(40.0).child(headline);
    if provider_ready(s)
        && let Some(hint) = crate::worktree_send::draft_hint(s)
    {
        state = state.child(hint);
    }
    if !provider_ready(s) {
        state = state
            .child(
                rune::text(format!("{CONNECT_PROVIDER_ACTION} in {PROVIDER_SETTINGS_LABEL} to start."))
                    .key("draft-empty-description")
                    .font(t.small)
                    .color(p.text2)
                    .wrap()
                    .align(rune::Align::Center)
                    .mt(4.0)
                    .max_w(384.0),
            )
            .child(
                rune::row().mt(16.0).items_center().justify_center().gap(8.0).child(
                    Button::new(CONNECT_PROVIDER_KEY, CONNECT_PROVIDER_ACTION)
                        .size(Size::Small)
                        .reduced(m.reduced)
                        .on_press(|s: &mut App, _| {
                            s.go_to(Route::Settings { section: Some("providers".to_owned()) });
                        })
                        .build(&p, &t),
                ),
            );
    }
    state
}

/// How far the centered chat column yields on the right when Quick View docks beside it
/// (`resolveChatCardInset` in `environment-panel-layout.ts`).
fn quick_view_chat_inset(s: &App, cx: &Cx<App>) -> f32 {
    let cw = s.environment_container_width();
    if !s.environment_ui.quick_view_visible(cw) {
        return 0.0;
    }
    let chat_width = cx.layout("chat-body").or_else(|| cx.layout("chat-page")).map_or(cw, |r| r[2]);
    let max_width = s.appearance.chat_width.max_width_px();
    let max_col = max_width.unwrap_or(chat_width);
    let content_gutter = 16.0;
    let card_inset = s.environment_ui.quick_view_card_inset(cw);
    crate::environment_ui::resolve_chat_card_inset(
        chat_width,
        max_col,
        card_inset,
        content_gutter,
        crate::environment_ui::SURFACE_GAP,
        crate::environment_ui::MIN_DOCKED_CHAT_COLUMN_WIDTH,
    )
}

/// The composer dock on the transcript's column (`aiden-dock-inset chat-content-column pb-4
/// pt-3 sm:pb-5`), shared by the draft and the chat page.
fn composer_dock(s: &App, cx: &Cx<App>) -> El {
    let (p, t, m) = kit(s);
    let pane_width = cx.layout("chat-page").or_else(|| cx.layout("chat-body")).map_or(1024.0, |r| r[2]);
    let qv_inset = quick_view_chat_inset(s, cx);
    // Tailwind's `sm:` is the viewport width.
    let bottom = if s.viewport().0 >= 640.0 { 20.0 } else { 16.0 };
    let mut column = col().key("chat-footer-column").shrink().min_h(0.0).justify_end().pt(12.0).pb(bottom);
    if s.is_open_chat_design_mode_on()
        && s.open_chat_id().is_some_and(|cid| !s.design_pane.composer_chips(cid).chips.is_empty())
    {
        column = column.child(aiden_feature_design_mode::panels::element_chips::design_element_chips_view::<App>(
            s,
            aiden_feature_design_mode::panels::element_chips::DesignElementChipsHooks {
                state: |app: &App| &app.design_pane.shell.element_chips_ui,
                state_mut: |app: &mut App| &mut app.design_pane.shell.element_chips_ui,
                on_focus_composer: |_app: &mut App, tx: &mut Tx| {
                    tx.focus(COMPOSER_INPUT_KEY, true);
                },
            },
            &p,
            &t,
        ));
    }
    // Post-onboarding `Get started` strip (`OnboardingGetStartedStrip`, `#1047`): shown above the
    // composer on empty new chats once onboarding is closed and until dismissed.
    let show_get_started = matches!(s.route(), Route::Home)
        && chat_is_empty(s)
        && s.composer_snap.question.is_none()
        && crate::worktree_send::first_send_status(s).is_none();
    if show_get_started {
        let onboarding_look = aiden_feature_onboarding::Look { p, t, m };
        if let Some(strip) = aiden_feature_onboarding::get_started::get_started_strip(s, &onboarding_look) {
            // The banner stack's 8 px and then the composer column's own `pt-3`, which sits
            // between the two in main (styles.css:3067).
            column = column.pt(0.0).child(col().w_full().pb(8.0 + 12.0).child(strip));
        }
    }
    // `useApprovalShortcuts`: ⌘↩ allows the waiting approval once and ⌘⌫ denies it while the
    // message box is empty (the card and the message box share this footer).
    column = column.child(aiden_feature_approvals::approval_keys::<crate::app::App>(
        // NOTE Fix-H1-live: the composer's Send slot swaps to Aiden Live when the draft is empty.
        crate::live::composer_with_primary(s, aiden_feature_composer::composer(s, &m, &p, &t), &p, &t),
    ));
    // The dock and the transcript above it share the width beside the scrollbar's gutter.
    let avail_w = (pane_width - qv_inset - aiden_ui::components::shell::SCROLLBAR_GUTTER).max(0.0);
    let mut main = col()
        .key("chat-footer-main")
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .justify_end()
        .items_center()
        .child(chat_column(s, column, avail_w));
    if qv_inset > 0.0 {
        main = main.w(avail_w).max_w(avail_w);
    } else {
        main = main.w_full();
    }
    let mut footer = row()
        .key("chat-footer")
        .role("group")
        .description_static(aiden_shell::focus_regions::AREA_HINT)
        .w_full()
        .shrink()
        .min_h(0.0)
        .child(main);
    if qv_inset > 0.0 {
        footer = footer.child(el().key("qv-dock-spacer").w(qv_inset).min_w(qv_inset).max_w(qv_inset));
    }
    footer
}

/// The draft chat (`/`): the same `main` landmark and "Conversation" region as a chat, whose
/// scroll body starts with the empty state, then the composer dock on the chat column. Main asks
/// for a centred one (`flex min-h-full items-center justify-center`), but the box around it has
/// only a minimum height, of which CSS takes no percentage: the state stays at the top.
fn draft_page(s: &App, cx: &Cx<App>) -> El {
    let qv_inset = quick_view_chat_inset(s, cx);
    let conv = col()
        .key("conversation")
        .role("region")
        .label("Conversation")
        .description_static(aiden_shell::focus_regions::AREA_HINT)
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .items_center()
        .child(draft_empty_state(s));
    let conv_slot = if qv_inset > 0.0 {
        row()
            .key("conversation-qv-row")
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .child(conv.min_w(0.0))
            .child(el().key("qv-conv-spacer").w(qv_inset).min_w(qv_inset).max_w(qv_inset))
    } else {
        conv
    };
    // NOTE O-peers4: the machine picker lives in the composer's workspace bar (chat-pane
    // `machinePicker`), drawn by `ComposerHost::context_bar_extra`.
    let temporary = s.draft_is_temporary(&s.draft_id).then(|| {
        let (p, t, _) = kit(s);
        temporary_bar(&p, &t)
    });
    // The scroll area keeps its scrollbar's room (`scrollbar-gutter: stable`), as a chat's does.
    col()
        .key("chat-body")
        .role("main")
        .w_full()
        .h_full()
        .min_h(0.0)
        .pr(aiden_ui::components::shell::SCROLLBAR_GUTTER)
        .children(temporary)
        .child(conv_slot)
        .child(composer_dock(s, cx))
}

/// `chat.isError` with no messages (chat-pane.tsx): "This chat couldn’t be loaded", whose
/// filled small "Try again" reads the chat again.
pub const CHAT_LOAD_ERROR_TITLE: &str = "This chat couldn’t be loaded";
/// The load-error state's description.
pub const CHAT_LOAD_ERROR_DESCRIPTION: &str = "Your messages are still saved. Try loading the chat again.";
/// The load-error state's "Try again" button key.
pub const CHAT_LOAD_RETRY_KEY: &str = "chat-load-retry";

fn chat_load_error(s: &App) -> El {
    let (p, t, m) = kit(s);
    let retry = Button::new(CHAT_LOAD_RETRY_KEY, "Try again")
        .size(Size::Small)
        .reduced(m.reduced)
        .on_press(|s: &mut App, _| s.retry_chat_load())
        .build(&p, &t);
    aiden_ui::components::text::empty_state(
        CHAT_LOAD_ERROR_TITLE,
        Some(CHAT_LOAD_ERROR_DESCRIPTION.to_owned()),
        Some(retry),
        false,
        &p,
        &t,
    )
    .key("chat-load-error")
    .role("alert")
}

fn chat_is_empty(s: &App) -> bool {
    s.transcript.messages.is_empty()
        && s.transcript.streaming_text.is_none()
        && s.transcript.timeline.is_none()
        && s.transcript.error.is_none()
        && s.transcript.interrupted.is_none()
}

pub(crate) fn conversation_region() -> El {
    col()
        .key("conversation")
        .role("region")
        .label("Conversation")
        .description_static(aiden_shell::focus_regions::AREA_HINT)
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .on_key(|app: &mut App, ev, tx| {
            if app.composer.focused || app.transcript_ui.find.open {
                return false;
            }
            aiden_feature_transcript::list::handle_edge_key(app, ev, tx)
        })
}

/// Cheap O(1) fingerprint of [`chat_empty_state`] without constructing a Rune `El`.
pub(crate) fn chat_empty_state_fingerprint(s: &App) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut h = DefaultHasher::new();
    if s.chat_load_failed {
        1u8.hash(&mut h);
        return h.finish();
    }
    if !chat_is_empty(s) {
        0u8.hash(&mut h);
        return h.finish();
    }
    2u8.hash(&mut h);
    let ready = provider_ready(s);
    ready.hash(&mut h);
    crate::worktree_send::empty_state_fingerprint(s).hash(&mut h);
    let snap = aiden_feature_composer::ComposerHost::snapshot(s);
    snap.active_workspace_id.hash(&mut h);
    snap.workspaces.len().hash(&mut h);
    if let Some(ws) = snap.active_workspace_id.as_deref().and_then(|id| snap.workspaces.iter().find(|w| w.id == id)) {
        ws.name.hash(&mut h);
    }
    h.finish()
}

/// The empty chat's `EmptyState`, or the load error, that `chat-pane.tsx` renders inside the
/// transcript's `[data-scroll-content]` (so ⌘F searches it); `None` once the chat has content.
pub(crate) fn chat_empty_state(s: &App) -> Option<El> {
    if s.chat_load_failed {
        Some(chat_load_error(s))
    } else if chat_is_empty(s) {
        Some(draft_empty_state(s))
    } else {
        None
    }
}

/// Empty or failed-load chat page: `main` with the "Conversation" region holding the transcript
/// scrollport, whose empty-state slot ([`chat_empty_state`]) starts at the top like the draft's,
/// and where ⌘F's bar searches it.
fn chat_page(s: &App, cx: &Cx<App>) -> El {
    if let Some(expanded) = crate::subagents_ui::expanded_helper_chat(s) {
        return col().key("chat-body").role("main").w_full().h_full().min_h(0.0).child(expanded);
    }
    let chrome =
        aiden_feature_transcript::TranscriptChrome { footer: Some(composer_dock(s, cx)), ..Default::default() };
    let conversation =
        conversation_region().child(aiden_feature_transcript::view_with_chrome(s, cx, chrome).grow(1.0).min_h(0.0));
    col().key("chat-body").role("main").w_full().h_full().min_h(0.0).child(conversation)
}

/// Ephemeral chat banner shown in the main window when an expanded Quick Chat is still Temporary.
fn ephemeral_chat_bar(s: &App) -> Option<El> {
    let chat_id = s.open_chat_id()?;
    let meta = s.services.chats.get_meta(chat_id).ok().flatten()?;
    if meta.get("ephemeral").and_then(aiden_json::Value::as_bool) != Some(true) {
        return None;
    }
    let (p, t, m) = kit(s);
    let save_id = chat_id.to_owned();
    // `promoteEphemeralChat` (`chat-pane.tsx`): "Save" keeps the chat and lists it in Chats.
    let save_btn = Button::new("main-chat-save-ephemeral", "Save")
        .variant(aiden_ui::components::button::Variant::Bar)
        .size(Size::Small)
        .reduced(m.reduced)
        .on_press(move |s: &mut App, _| {
            // `chatApplicationService.promoteEphemeral(id, { rejectFeatureOwned: true })`.
            match s.chat_application().promote_ephemeral(
                &save_id,
                &aiden_chats::application::ChatMutationOptions { reject_feature_owned: true, ..Default::default() },
            ) {
                Ok(_) => s.toast_now(aiden_ui::toast::ToastKind::Success, "Saved to Chats", None),
                Err(message) => {
                    let title =
                        if message.trim().is_empty() { "Could not save this temporary chat." } else { &message };
                    s.toast_now(aiden_ui::toast::ToastKind::Error, title, None);
                }
            }
            s.reload_chats();
            s.sync();
        })
        .build(&p, &t);
    let attach_id = chat_id.to_owned();
    let attach_blocked = crate::attach_workspace::blocked_reason(s, chat_id).is_some();
    // `chat-pane.tsx:4551-4560`: "Attach…" (`aria-label="Attach to workspace"`) opens workspace picker.
    let attach_btn = Button::new("main-chat-attach-ephemeral", "Attach…")
        .variant(aiden_ui::components::button::Variant::Bar)
        .size(Size::Small)
        .disabled(attach_blocked)
        .reduced(m.reduced)
        .on_press(move |s: &mut App, tx| {
            crate::attach_workspace::open(s, &attach_id, tx);
        })
        .build(&p, &t)
        .label("Attach to workspace");
    Some(temporary_bar(&p, &t).child(save_btn).child(attach_btn))
}

/// The bar that says a chat is Temporary.
fn temporary_bar(p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    row().key("main-chat-ephemeral-banner").w_full().items_center().justify_center().gap(8.0).py(6.0).px(12.0).child(
        el().key("main-chat-ephemeral-badge")
            .radius(aiden_theme::generated::RADII.button)
            .fill(p.status[3].surface)
            .px(10.0)
            .py(3.0)
            .child(text("Temporary").font(t.small_strong).color(p.status[3].ink)),
    )
}

/// Populated chat page: passes both the shell's top bar and the composer dock into
/// `view_with_chrome` so the transcript scrollport runs under both overlays with measured room.
fn chat_page_with_top_bar(s: &App, cx: &Cx<App>, top_bar: El) -> El {
    if let Some(expanded) = crate::subagents_ui::expanded_helper_chat(s) {
        return col().key("chat-body").role("main").w_full().h_full().min_h(0.0).child(top_bar).child(expanded);
    }
    let toolbar = match ephemeral_chat_bar(s) {
        Some(bar) => col().w_full().child(top_bar).child(bar),
        None => top_bar,
    };
    let chrome = aiden_feature_transcript::TranscriptChrome {
        toolbar: Some(toolbar),
        footer: Some(composer_dock(s, cx)),
        lead: None,
    };
    let conversation =
        conversation_region().child(aiden_feature_transcript::view_with_chrome(s, cx, chrome).grow(1.0).min_h(0.0));
    col().key("chat-body").role("main").w_full().h_full().min_h(0.0).child(conversation)
}

fn toasts(s: &App, cx: &Cx<App>) -> Option<El> {
    if s.toasts.ids().is_empty() {
        return None;
    }
    let (p, t, m) = kit(s);
    let on_action: aiden_ui::components::ToastActionHandler<App> =
        std::rc::Rc::new(|s: &mut App, id, action: &str, tx: &mut rune::Tx| {
            if !crate::dock_badge::toast_action(s, action)
                && !crate::browser_screenshot::toast_action(s, action, tx)
                && !crate::hosts::models::slider_toast_action(s, action)
                && !aiden_feature_settings::subagents::toast_action(s, action)
                && !crate::browser_recording_ui::toast_action(s, action)
                && !crate::github_pr::toast_action(s, action)
                && !crate::live::toast_action(s, action)
                && !crate::create_images::toast_action(s, action, tx)
                && !crate::bots::side_panel::memory::toast_action(s, action)
            {
                crate::image_actions::toast_action(s, action);
            }
            let now = s.now() as f64;
            s.toasts.dismiss(id, now);
        });
    let viewport = cx.layout_size("app").map_or_else(|| s.viewport(), |[w, h]| (w, h));
    let placement = aiden_ui::components::toast_view::ToasterPlacement {
        bottom: false,
        offset: aiden_theme::generated::SONNER.offset,
        mobile_offset: Some((aiden_theme::generated::SONNER.offset, 16.0, 16.0)),
    };
    Some(
        el().key(TOASTS_KEY)
            .pin(Some(0.0), Some(0.0), Some(0.0), None)
            .paint_order(PORTAL_PAINT_ORDER)
            .child(aiden_ui::components::toast_view::toaster_at(&s.toasts, viewport, placement, on_action, &m, &p, &t)),
    )
}

fn editor_menu(s: &App) -> Option<El> {
    let menu_state = s.editor_menu.as_ref()?;
    let workspace_id = s.top_bar_workspace_entry()?.id.clone();
    let editors = &s.external_editors.editors;
    if editors.is_empty() {
        return None;
    }
    let (p, t, m) = kit(s);
    let entries: Vec<MenuEntry> = editors
        .iter()
        .map(|editor| {
            let glyph = Editor::new(&editor.id, &editor.label).glyph();
            MenuEntry::Item(MenuItem::new(&editor.id, &editor.label).icon(glyph))
        })
        .collect();
    let ids: std::rc::Rc<Vec<String>> = std::rc::Rc::new(editors.iter().map(|e| e.id.clone()).collect());
    let labels: std::rc::Rc<Vec<String>> = std::rc::Rc::new(editors.iter().map(|e| e.label.clone()).collect());
    let nav_labels = labels.clone();
    let select_ids = ids.clone();
    let select_labels = labels.clone();
    let ws = std::rc::Rc::new(workspace_id);
    let pick_ws = ws.clone();
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(move |s: &mut App, id: &str, tx: &mut Tx| {
            s.close_editor_menu(tx);
            let label = select_ids
                .iter()
                .position(|candidate| candidate == id)
                .and_then(|i| select_labels.get(i))
                .map_or("this editor", String::as_str);
            if let Err(err) = s.open_workspace_in_editor(id, &pick_ws) {
                s.toast_error_now(&format!("Couldn't open this workspace in {label}."), Some(&err));
            }
        }),
        highlight: std::rc::Rc::new(|s: &mut App, row: Option<usize>| {
            if let Some(menu) = &mut s.editor_menu {
                menu.hover(row);
            }
        }),
        dismiss: Box::new(|s: &mut App, tx: &mut Tx| {
            s.close_editor_menu(tx);
        }),
    };
    let key_ws = ws;
    menu("editor-menu", CHOOSE_EDITOR_KEY, &entries, menu_state.highlighted, handlers, &m, &p, &t)
        .label("Choose editor")
        .min_w(224.0)
        .anchored(CHOOSE_EDITOR_KEY, rune::Side::Bottom, rune::Align::End, 6.0)
        .focusable(true)
        .no_focus_ring()
        .on_key(move |s: &mut App, ev, tx| {
            let rows: Vec<MenuNav<'_>> = nav_labels.iter().map(|l| MenuNav::new(l, false)).collect();
            let Some(menu_state) = &mut s.editor_menu else { return false };
            match menu_state.key(&mut s.shell.layers, &ev.key, &rows, tx.clock() * 1000.0) {
                MenuKey::Ignored => false,
                MenuKey::Moved => {
                    if let Some(id) = s.editor_menu.as_ref().and_then(|m| m.highlighted).and_then(|i| ids.get(i)) {
                        tx.focus(format!("editor-menu-{id}"), true);
                    }
                    true
                }
                MenuKey::Activate(i) => {
                    s.close_editor_menu(tx);
                    if let Some(id) = ids.get(i)
                        && let Err(err) = s.open_workspace_in_editor(id, &key_ws)
                    {
                        let label = labels.get(i).map_or("this editor", String::as_str);
                        s.toast_error_now(&format!("Couldn't open this workspace in {label}."), Some(&err));
                    }
                    true
                }
                MenuKey::Closed => {
                    s.close_editor_menu(tx);
                    true
                }
                MenuKey::Kept => true,
            }
        })
        .into()
}

fn shortcuts_dialog(s: &App) -> Option<El> {
    let state = s.shortcuts_dialog.as_ref()?;
    let (p, t, m) = kit(s);
    let kp = KeyboardPlatform::from_host(s.env.platform);
    let query = &state.query.text;
    let sections = shortcut_sheet(
        s.bindings(),
        |cap| match cap {
            aiden_keymap::CommandCapability::DesignMode => s.design_mode_enabled(),
            aiden_keymap::CommandCapability::DesignLive => s.design_live_enabled(),
            aiden_keymap::CommandCapability::CreateImages => s.create_images_enabled(),
        },
        kp,
        query,
    );

    let search = ListSearch {
        key: "shortcuts-dialog-search",
        noun: "keyboard shortcuts",
        placeholder: Some("Search keys…"),
        aria_label: Some("Search keyboard shortcuts"),
        edit: &state.query,
        access: |s: &mut App| &mut s.shortcuts_dialog.get_or_insert_with(Default::default).query,
        full_width: true,
        clearable: true,
        clear_label: Some("Clear search"),
        focus: Focus {
            focused: state.query_focused,
            set: |s: &mut App, on| {
                if let Some(d) = &mut s.shortcuts_dialog {
                    d.query_focused = on;
                }
            },
        },
    }
    .build(&p, &t);

    // `min-h-[min(52vh,26rem)]`: a steady height, so the dialog doesn't jump while search narrows it.
    let steady = (s.viewport().1 * 0.52).min(416.0);
    let mut list = col().key("shortcuts-dialog-list").w_full().min_h(steady);
    if sections.is_empty() {
        list = list.child(
            text(format!("No keys match “{}”.", query.trim()))
                .role("status")
                .font(t.regular)
                .color(p.text2)
                .align(rune::Align::Center)
                .w_full()
                .py(32.0),
        );
    } else {
        let two_columns = sections.len() > 1 && s.viewport().0 >= 640.0;
        let mut blocks = Vec::new();
        for section in sections {
            let mut rows = col().w_full();
            for entry in section.rows {
                let mut left = col().grow(1.0).min_w(0.0).child(text(entry.title.clone()).font(t.small).color(p.text));
                if let Some(desc) = &entry.description {
                    left = left.child(text(desc.clone()).font(t.mini).color(p.text3).wrap());
                }
                let mut chips = row().items_center().gap(4.0);
                let sep = if entry.range { "–" } else { "/" };
                for (i, key) in entry.keys.iter().enumerate() {
                    if i > 0 {
                        chips = chips.child(text(sep).font(t.mini).color(p.text3).a11y_hidden());
                    }
                    chips = chips.child(kbd(pretty_accelerator_for_platform(Some(key), kp), &p, &t));
                }
                if !entry.also_keys.is_empty() {
                    chips = chips.child(text("or").font(t.mini).color(p.text3));
                    for (i, key) in entry.also_keys.iter().enumerate() {
                        if i > 0 {
                            chips = chips.child(text("/").font(t.mini).color(p.text3).a11y_hidden());
                        }
                        chips = chips.child(kbd(pretty_accelerator_for_platform(Some(key), kp), &p, &t));
                    }
                }
                rows = rows.child(
                    row()
                        .key(format!("shortcut-row-{}", entry.id))
                        .role("listitem")
                        .label(entry.title)
                        .w_full()
                        .items_start()
                        .justify_between()
                        .gap(12.0)
                        .py(6.0)
                        .child(left)
                        .child(chips),
                );
            }
            blocks.push(
                col()
                    .key(format!("shortcuts-sec-{}", section.title))
                    .min_w(0.0)
                    .child(text(section.title).role("heading").level(3).font(t.small_strong).color(p.text2).mb(6.0))
                    .child(rows),
            );
        }
        // `grid gap-x-8 gap-y-5`, two columns from `sm` when there is more than one section.
        let mut grid = col().w_full().gap(20.0);
        if two_columns {
            let mut blocks = blocks.into_iter();
            while let Some(first) = blocks.next() {
                let mut pair = row().w_full().items_start().gap(32.0).child(first.w(0.0).grow(1.0));
                pair = match blocks.next() {
                    Some(second) => pair.child(second.w(0.0).grow(1.0)),
                    None => pair.child(col().w(0.0).grow(1.0)),
                };
                grid = grid.child(pair);
            }
        } else {
            for block in blocks {
                grid = grid.child(block.w_full());
            }
        }
        list = list.child(grid);
    }
    let body = col().w_full().child(search.mb(16.0)).child(list);

    let footer = dialog_footer(
        DialogActions {
            key: "shortcuts-dialog",
            cancel_label: Some("Close"),
            confirm_label: Some("Change keys…"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut App, tx: &mut Tx| s.close_shortcuts_dialog(tx)),
            on_confirm: Box::new(|s: &mut App, tx: &mut Tx| {
                s.close_shortcuts_dialog(tx);
                let target = Route::Settings { section: Some("shortcut".to_owned()) };
                if matches!(s.route(), Route::Settings { .. }) {
                    s.replace_route_in_history(target);
                    s.after_navigation();
                } else {
                    s.go_to(target);
                }
            }),
        },
        &state.dialog_state,
        &p,
        &t,
    );

    Some(dialog(
        DialogFrame {
            key: "shortcuts-dialog",
            title: "Keyboard shortcuts",
            description: Some("Keys you set in Settings show here as you set them."),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state.dialog_state,
        body,
        Some(footer),
        |s: &mut App, tx: &mut Tx| s.close_shortcuts_dialog(tx),
        &m,
        &p,
        &t,
    ))
}

fn design_app_chip_handlers(s: &App) -> Option<aiden_feature_design_mode::app_chrome::app_chip::ChipViewHandlers<App>> {
    use aiden_feature_design_mode::app_chrome::app_chip::{
        CHIP_TRIGGER_KEY, ChipMenuCommand, ChipViewHandlers, DesignAppAction, DesignBoardAction,
    };
    use aiden_feature_design_mode::app_chrome::app_logs::LogDrawerKind;
    use aiden_feature_design_mode::app_chrome::app_sheets::{ChooseSheetHandlers, ConnectSheetHandlers};
    use std::rc::Rc;

    if !s.design_live_enabled() {
        return None;
    }
    Some(ChipViewHandlers {
        on_toggle_menu: Rc::new(|app: &mut App, highlight_first: bool, tx: &mut Tx| {
            let open = !app.design_pane.app_chip.menu.open;
            if open {
                app.design_pane.app_chip.open_menu(&mut app.shell.layers, highlight_first);
            } else {
                let _ = app.design_pane.app_chip.close_menu(&mut app.shell.layers, false, tx);
            }
        }),
        on_dismiss_menu: Rc::new(|app: &mut App, tx: &mut Tx| {
            let _ = app.design_pane.app_chip.close_menu(&mut app.shell.layers, false, tx);
        }),
        on_command: Rc::new(|app: &mut App, cmd: ChipMenuCommand, tx: &mut Tx| {
            let Some(chat_id) = app.open_chat_id().map(str::to_owned) else { return };
            let ws_id = crate::workspaces::chat_workspace_id(app, &chat_id)
                .unwrap_or_else(|| aiden_chats::store::DEFAULT_WORKSPACE_ID.to_owned());
            let _ = app.design_pane.app_chip.close_menu(&mut app.shell.layers, false, tx);
            match cmd {
                ChipMenuCommand::AppAction { app_root, action } => {
                    if app.design_pane.app_chip.begin_action(&app_root, action) {
                        match action {
                            DesignAppAction::Start | DesignAppAction::Connect => {
                                app.design_pane.ipc().borrow().start_app_async(&ws_id, &chat_id, &app_root);
                            }
                            DesignAppAction::Retry => {
                                app.design_pane.ipc().borrow().retry_app_async(&ws_id, &chat_id, &app_root);
                            }
                            DesignAppAction::Stop | DesignAppAction::Disconnect => {
                                app.design_pane.ipc().borrow().stop_app_async(&ws_id, &app_root);
                            }
                            DesignAppAction::Restart => {
                                app.design_pane.ipc().borrow().restart_app_async(&ws_id, &chat_id, &app_root);
                            }
                        }
                    }
                }
                ChipMenuCommand::AppFixWithAiden { app_root } => {
                    app.design_pane.ipc().borrow().app_fix_logs_async(&ws_id, &app_root);
                }
                ChipMenuCommand::BoardAction { app_root, action } => {
                    let prev_phase = app
                        .design_pane
                        .app_chip
                        .board_snapshot
                        .as_ref()
                        .and_then(|s| s.boards.iter().find(|b| b.app_root == app_root))
                        .map_or(aiden_design_core::design_app::DesignAppPhase::Stopped, |b| b.phase);
                    app.design_pane.app_chip.begin_board_action(&app_root);
                    match action {
                        DesignBoardAction::Start | DesignBoardAction::Restart => {
                            app.design_pane.ipc().borrow().restart_board_async(&chat_id, &ws_id, &app_root, prev_phase);
                        }
                        DesignBoardAction::Stop => {
                            app.design_pane.ipc().borrow().stop_board_async(&ws_id, &app_root, prev_phase);
                        }
                        DesignBoardAction::Retry => {
                            app.design_pane.ipc().borrow().retry_board_async(&chat_id, &ws_id, &app_root, prev_phase);
                        }
                    }
                }
                ChipMenuCommand::BoardFixWithAiden { app_root } => {
                    app.design_pane.app_chip.fix_board_with_aiden(&app_root);
                }
                ChipMenuCommand::Scaffold => {
                    if app.design_pane.app_chip.begin_scaffold() {
                        let page_id = app.design_pane.app_chip.page_id.clone().unwrap_or_default();
                        app.design_pane.ipc().borrow().scaffold_app_async(&ws_id, &chat_id, &page_id);
                    }
                }
                ChipMenuCommand::OpenChoose => {
                    app.design_pane.app_chip.choose_sheet.open(&mut app.shell.layers, None);
                }
                ChipMenuCommand::OpenConnect { filter_root } => {
                    let read_id = app.design_pane.app_chip.connect_sheet.open(&mut app.shell.layers, None, filter_root);
                    app.design_pane.begin_connect_scan(&ws_id, read_id);
                }
                ChipMenuCommand::AppConnectAgain { app_root } => {
                    let read_id =
                        app.design_pane.app_chip.connect_sheet.open(&mut app.shell.layers, None, Some(app_root));
                    app.design_pane.begin_connect_scan(&ws_id, read_id);
                }
                ChipMenuCommand::AppShowLogs { app_root } => {
                    let now = app.now();
                    let reduced = app.applied.reduce_motion;
                    app.design_pane.open_logs_drawer(
                        &ws_id,
                        &app_root,
                        LogDrawerKind::App,
                        Some(CHIP_TRIGGER_KEY),
                        &mut app.shell.layers,
                        reduced,
                        now as f64,
                    );
                    tx.focus_when_shown(aiden_feature_design_mode::app_chrome::app_logs::LOGS_OUTPUT_KEY, false);
                }
                ChipMenuCommand::BoardShowLogs { app_root } => {
                    let now = app.now();
                    let reduced = app.applied.reduce_motion;
                    app.design_pane.open_logs_drawer(
                        &ws_id,
                        &app_root,
                        LogDrawerKind::Board,
                        Some(CHIP_TRIGGER_KEY),
                        &mut app.shell.layers,
                        reduced,
                        now as f64,
                    );
                    tx.focus_when_shown(aiden_feature_design_mode::app_chrome::app_logs::LOGS_OUTPUT_KEY, false);
                }
            }
        }),
        choose_handlers: ChooseSheetHandlers {
            on_run: Rc::new(|app: &mut App, app_root: &str, _tx: &mut Tx| {
                let Some(chat_id) = app.open_chat_id().map(str::to_owned) else { return };
                let ws_id = crate::workspaces::chat_workspace_id(app, &chat_id)
                    .unwrap_or_else(|| aiden_chats::store::DEFAULT_WORKSPACE_ID.to_owned());
                app.design_pane.app_chip.choose_sheet.close(&mut app.shell.layers);
                app.design_pane.ipc().borrow().choose_app_async(&ws_id, &chat_id, app_root, None);
            }),
            on_close: Rc::new(|app: &mut App, _tx: &mut Tx| {
                app.design_pane.app_chip.choose_sheet.close(&mut app.shell.layers);
            }),
        },
        connect_handlers: ConnectSheetHandlers {
            on_connect: Rc::new(|app: &mut App, server, _tx: &mut Tx| {
                let Some(chat_id) = app.open_chat_id().map(str::to_owned) else { return };
                let ws_id = crate::workspaces::chat_workspace_id(app, &chat_id)
                    .unwrap_or_else(|| aiden_chats::store::DEFAULT_WORKSPACE_ID.to_owned());
                let attempt = app.design_pane.app_chip.connect_sheet.begin_connect(&server);
                app.design_pane.ipc().borrow().connect_app_async(&ws_id, &chat_id, attempt);
            }),
            on_refresh: Rc::new(|app: &mut App, _tx: &mut Tx| {
                let Some(chat_id) = app.open_chat_id().map(str::to_owned) else { return };
                let ws_id = crate::workspaces::chat_workspace_id(app, &chat_id)
                    .unwrap_or_else(|| aiden_chats::store::DEFAULT_WORKSPACE_ID.to_owned());
                let read_id = app.design_pane.app_chip.connect_sheet.begin_scan();
                app.design_pane.begin_connect_scan(&ws_id, read_id);
                app.design_pane.ipc().borrow().refresh_snapshots_async(&ws_id);
            }),
            on_show_all: Rc::new(|app: &mut App, _tx: &mut Tx| {
                app.design_pane.app_chip.connect_sheet.show_all_servers();
            }),
            on_close: Rc::new(|app: &mut App, _tx: &mut Tx| {
                app.design_pane.app_chip.connect_sheet.close(&mut app.shell.layers);
            }),
        },
    })
}

fn design_top_bar_controls(s: &App, stacked: bool) -> Option<El> {
    if !s.design_mode_enabled() {
        return None;
    }
    let bar_chat_id = s.top.chat_id.as_deref()?;
    let (p, t, m) = kit(s);
    let platform = KeyboardPlatform::from_host(s.env.platform);
    let override_binding = s.bindings().get(aiden_keymap::CommandId::DesignToggle);
    let on_toggle: aiden_feature_design_mode::app_chrome::top_bar::DesignModeToggleHandler<App> =
        std::rc::Rc::new(|app: &mut App, enabled, source, _tx: &mut Tx| {
            if let Some(chat_id) = app.open_chat_id().map(str::to_owned) {
                app.set_chat_design_mode(&chat_id, enabled, source);
            }
        });
    let chip_handlers = design_app_chip_handlers(s);
    let controls = s.design_pane.top_bar_controls::<App>(
        Some(bar_chat_id),
        s.viewport(),
        platform,
        override_binding,
        on_toggle,
        chip_handlers,
        &p,
        &t,
        &m,
    );
    let pane_switch = if stacked {
        use aiden_feature_design_mode::panels::layout::{DesignPane as LayoutPane, LAYOUT_PANE_SWITCH_KEY};
        use aiden_ui::components::controls::{Choice, segmented};
        let chat_owned = bar_chat_id.to_owned();
        let pane = s.design_pane.stacked_pane(bar_chat_id);
        let choices = [
            Choice { value: "chat".to_owned(), label: "Chat".to_owned() },
            Choice { value: "canvas".to_owned(), label: "Canvas".to_owned() },
        ];
        Some(segmented::<App>(
            LAYOUT_PANE_SWITCH_KEY,
            "Design mode view",
            &choices,
            pane.as_str(),
            move |app: &mut App, val: &str| {
                let next = if val == "canvas" { LayoutPane::Canvas } else { LayoutPane::Chat };
                app.design_pane.set_stacked_pane(&chat_owned, next);
            },
            &p,
            &t,
        ))
    } else {
        None
    };
    match (pane_switch, controls) {
        (None, None) => None,
        (Some(sw), None) => Some(sw),
        (None, Some(c)) => Some(c),
        (Some(sw), Some(c)) => Some(row().key("design-top-bar-group").items_center().gap(6.0).child(sw).child(c)),
    }
}

/// The chat's header: the top bar with the Design controls, over the wider-window banner.
const CHAT_HEADER_KEY: &str = "chat-header";

fn attach_design_top_bar(s: &App, mut top_bar: El) -> El {
    let layout = crate::design::layout::resolved(s);
    let stacked = layout.mode == aiden_feature_design_mode::panels::layout::DesignLayoutMode::Stacked;
    if let Some(controls) = design_top_bar_controls(s, stacked) {
        top_bar = top_bar.child(controls);
    }
    let (p, t, _) = kit(s);
    let mut header = col().key(CHAT_HEADER_KEY).w_full().child(top_bar);
    if let Some(banner) = crate::design::layout::banner(s, &p, &t) {
        header = header.child(banner);
    }
    header
}

fn design_logs_drawer_overlay(s: &App, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> Option<El> {
    use aiden_feature_design_mode::app_chrome::app_chip::ChipSnapshotState;
    use aiden_feature_design_mode::app_chrome::app_logs::{LogsDrawerHandlers, design_app_logs_drawer_view};
    let target = s.design_pane.logs_drawer.shown.as_ref()?;
    let app_status = match &s.design_pane.app_chip.snapshot {
        ChipSnapshotState::Ready(snap) => snap.snapshot.apps.iter().find(|a| a.app_root == target.app_root),
        _ => None,
    };
    let board_status = s
        .design_pane
        .app_chip
        .board_snapshot
        .as_ref()
        .and_then(|snap| snap.boards.iter().find(|b| b.app_root == target.app_root));
    let drawer = design_app_logs_drawer_view::<App>(
        &s.design_pane.logs_drawer,
        app_status,
        board_status,
        LogsDrawerHandlers {
            on_close: std::rc::Rc::new(|app: &mut App, tx: &mut Tx| {
                let now = app.now();
                let reduced = app.applied.reduce_motion;
                let opener = app.design_pane.logs_drawer.opener_key.clone();
                app.design_pane.logs_drawer.close(&mut app.shell.layers, &[], reduced, now as f64);
                if let Some(key) = opener {
                    tx.focus(key, false);
                }
            }),
            on_jump: std::rc::Rc::new(|app: &mut App, _tx: &mut Tx| {
                app.design_pane.logs_drawer.jump_to_latest();
            }),
        },
        p,
        t,
    )?;
    // Over the canvas (`.design-app-logs`): 40% of its height, 160 px at least and 60% at most, with
    // 56 px below it so the bottom-right zoom controls stay visible and take clicks.
    let canvas_h = s.design_pane.canvas_size_seen.get().map_or(0.0, |(_, h)| h as f32);
    let height = (canvas_h * 0.4).max(160.0).min((canvas_h * 0.6).max(160.0));
    Some(
        col()
            .key("design-app-logs-host")
            .pin(Some(12.0), None, Some(12.0), Some(56.0))
            .h(height)
            .child(drawer.w_full().h_full()),
    )
}

fn wrap_chat_workspace(s: &App, cx: &Cx<App>, body: El) -> El {
    // The terminal drawer sits under the chat (`chat-pane.tsx`); its toggle lives in the top
    // bar's workspace tools, and Quick View is drawn by `environment_ui`.
    let body_slot = col().key("chat-workspace-body").grow(1.0).min_h(0.0).w_full().child(body);
    let mut main_col = col().key("chat-workspace-main").grow(1.0).min_w(0.0).h_full().min_h(0.0).child(body_slot);
    if !s.design_canvas_covers_chat()
        && let Some(drawer) = crate::terminal::drawer(s)
    {
        main_col = main_col.child(drawer);
    }
    use aiden_feature_design_mode::panels::layout::DesignLayoutMode;
    let layout = crate::design::layout::resolved(s);
    let stacked = layout.mode == DesignLayoutMode::Stacked;
    s.design_pane.stacked_seen.set(stacked);
    // The chat keeps one place in the tree in every layout, so entering, leaving or switching
    // panes never remounts the conversation (`DesignShell`).
    let chat = col().key("design-chat-column").min_w(0.0).h_full().min_h(0.0).child(main_col);
    let chat = if layout.mode == DesignLayoutMode::Split { chat.w(layout.chat_width) } else { chat.grow(1.0) };
    let frame = row().key("chat-workspace-frame").w_full().h_full().min_h(0.0).child(chat);
    if layout.mode == DesignLayoutMode::Off || (stacked && !s.design_canvas_covers_chat()) {
        return frame;
    }
    let (p, t, m) = kit(s);
    if let Some(r) = cx.window_layout(aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY)
        && s.design_pane.observe_canvas_size((f64::from(r[2]), f64::from(r[3])))
    {
        s.services.wake.wake();
    }
    if s.design_pane.shell.presentation.is_some() {
        // A presentation fills the window (`presentation_overlay`); its pane waits underneath.
        return frame;
    }
    let canvas_el = crate::design::DesktopDesignPane::view_with::<App>(s, &p, &t, &m);
    let mut canvas = col().key("design-canvas-column").min_w(0.0).min_h(0.0).child(canvas_el);
    if let Some(logs) = design_logs_drawer_overlay(s, &p, &t) {
        canvas = canvas.child(logs);
    }
    if stacked {
        // Below the header, so the Chat | Canvas switch and the banner stay in reach.
        let top = cx.layout_size(CHAT_HEADER_KEY).map_or(aiden_shell::look::HEADER_BAND, |size| size[1]);
        return frame.child(canvas.pin(Some(0.0), Some(top), Some(0.0), Some(0.0)).paint_order(1));
    }
    frame.child(crate::design::layout::divider(layout, &p)).child(canvas.grow(1.0).h_full())
}

/// The canvas over everything else in the window while it presents.
fn presentation_overlay(s: &App) -> Option<El> {
    use aiden_feature_design_mode::panels::layout::DesignLayoutMode;
    s.design_pane.shell.presentation.as_ref()?;
    if crate::design::layout::resolved(s).mode == DesignLayoutMode::Off {
        return None;
    }
    let (p, t, m) = kit(s);
    let canvas = crate::design::DesktopDesignPane::view_with::<App>(s, &p, &t, &m);
    let cover = col().key("design-presenting").w_full().h_full().fill(p.background);
    Some(cover.child(canvas.grow(1.0).min_h(0.0)))
}

/// `appearance.pointerCursors`: the pointing hand over controls (`renderer/styles.css`
/// `:root[data-pointer-cursors="true"]`). Every window that follows the app's look sets it on
/// each run of its view.
pub(crate) fn use_pointer_cursors<S>(cx: &mut Cx<S>, on: bool) {
    if on {
        cx.press_cursor(rune::Cursor::Pointer);
    }
}

/// The window.
pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    // Every control is a `<button>` in main, which Return presses as Space does.
    cx.press_on_return();
    let sizes_count = s.window_state.zoom.lay_out(cx);
    use_pointer_cursors(cx, s.appearance.pointer_cursors);
    let (p, t, _) = kit(s);
    cx.help_look(aiden_ui::tooltip::help_look(&p, &t));
    let cx: &Cx<App> = cx;
    let dark = cx.system_dark();
    crate::kernel_features::observe_system(
        s,
        dark,
        cx.system_reduced_motion(),
        cx.system_increased_contrast(),
        cx.system_contrast(),
        cx.render_tier(),
    );
    crate::kernel_features::observe_full_screen(s, cx.is_full_screen());
    // The root's size is the window's: the shell, Settings, onboarding and the toaster lay
    // out at it (`App::set_viewport` applies a change on the next poll).
    if let Some([w, h]) = cx.layout_size("app").filter(|_| sizes_count) {
        s.observe_viewport((w, h));
    }
    let is_chat_route = matches!(s.route(), Route::Home | Route::Chat { .. });
    let page = match s.route() {
        Route::Settings { .. } => aiden_feature_settings::view(s, cx),
        Route::Home => chat_shell(s, cx, wrap_chat_workspace(s, cx, draft_page(s, cx))),
        Route::Chat { .. } => {
            if chat_is_empty(s) {
                chat_shell_with_top_bar(s, cx, |top_bar| {
                    let header = attach_design_top_bar(s, top_bar);
                    let page = chat_page(s, cx).grow(1.0).min_h(0.0);
                    wrap_chat_workspace(s, cx, col().w_full().h_full().min_h(0.0).child(header).child(page))
                })
            } else {
                chat_shell_with_top_bar(s, cx, |top_bar| {
                    let top_bar = attach_design_top_bar(s, top_bar);
                    wrap_chat_workspace(s, cx, chat_page_with_top_bar(s, cx, top_bar))
                })
            }
        }
        // Retired and studio routes redirect home on navigation (`App::navigate`); anything
        // else unknown is the full-window not-found page.
        // NOTE R-sched-A2: `/scheduled` is the Scheduled tasks view, inside the chat shell.
        Route::NotFound { pathname } if pathname == crate::hosts::scheduled::SCHEDULED_PATH => {
            let l = aiden_feature_settings::Look::applied(&s.applied, s.applied.reduce_motion)
                .with_system_and_tier(cx.system_contrast(), cx.render_tier());
            let look = crate::hosts::scheduled::scheduled_view_look(s, l.p, l.t);
            // Its own title and buttons are the header (`scheduled-tasks-view.tsx:767`).
            chat_shell_with_top_bar(s, cx, |_local_top_bar| {
                aiden_feature_scheduled::task_view::render_scheduled_tasks_view(s, &look)
            })
        }
        // NOTE V7-10: `/profile`; its header replaces the local top bar, as on the host routes.
        Route::NotFound { pathname } if pathname == crate::profile_page::PROFILE_PATH => {
            aiden_shell::split::chat_shell_with_top_bar(s, cx, |_local_top_bar| crate::profile_page::view(s))
        }
        // NOTE G-peers: `/host/<hostId>/chat/<chatId>` and `/host/<hostId>/new` inside the chat shell.
        // NOTE O-peers2: the remote pane's header replaces the local top bar (React: the host
        // routes render `RemoteChatPane`/`RemoteNewChatView` with their own `ScrollArea` title).
        Route::NotFound { pathname } if crate::peers::parse_peer_route(pathname).is_some() => {
            aiden_shell::split::chat_shell_with_top_bar(s, cx, |_local_top_bar| {
                col().child(crate::peers::route_view(s, cx, pathname).grow(1.0).min_h(0.0))
            })
        }
        // NOTE H2H-desktop-bots-mount: `/bots`, `/bots/new`, `/bots/<botId>`, and paired Bot chats.
        // Electron replaces the workspace sidebar with `BotSidebar` whenever `sidebarShowsBotList`
        // holds (`renderer/components/chat-sidebar.tsx`, `renderer/lib/bot-routes.ts`).
        Route::NotFound { pathname } if crate::bots::ui::parse_bots_route(pathname).is_some() => {
            if crate::bots::sidebar::shows_bot_sidebar(s, pathname) {
                chat_shell_with_custom_sidebar(s, cx, crate::bots::sidebar::sidebar_view(s, cx), |inset| {
                    crate::bots::ui::route_view_with_inset(s, cx, pathname, inset)
                })
            } else {
                let content = crate::bots::ui::route_view(s, cx, pathname);
                chat_shell_with_top_bar(s, cx, |_local_top_bar| content)
            }
        }
        Route::Studio { feature: aiden_keymap::StudioFeature::CreateImages, .. } if s.create_images_enabled() => {
            chat_shell(s, cx, aiden_feature_images::views::view(s))
        }
        Route::NotFound { .. } | Route::Retired | Route::Studio { .. } => not_found(s),
    };
    let cw = s.environment_container_width();
    let page = if is_chat_route && !s.is_open_chat_design_mode_on() && s.environment_ui.is_docked(cw) {
        row()
            .key("environment-workbench")
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(page.grow(1.0).min_w(0.0).h_full())
            .child(crate::environment_ui::inline_tools_surface(s, cw))
    } else {
        page
    };
    let (p, _, _) = kit(s);
    let mut root = col()
        .key("app")
        .overlay_target(aiden_ui::components::overlay::INFO_HINTS)
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .h_full()
        .fill(p.window_base)
        .on_key(|s: &mut App, ev, tx| {
            if s.dispatch_overlay_key(ev, tx) || (ev.key == rune::Key::Escape && s.escape_overlay(tx).is_some()) {
                return true;
            }
            if s.is_open_chat_design_mode_on()
                && aiden_feature_design_mode::canvas_shell::design_canvas_view::handle_design_canvas_global_key(
                    s, ev, tx,
                )
            {
                return true;
            }
            if ev.key == rune::Key::Escape {
                if s.design_pane.logs_drawer.open {
                    let now = s.now();
                    let reduced = s.applied.reduce_motion;
                    if s.design_pane.logs_drawer.handle_escape(
                        &mut s.shell.layers,
                        aiden_ui::layers::EscapeKey::ESCAPE,
                        &[],
                        reduced,
                        now as f64,
                        tx,
                    ) {
                        return true;
                    }
                }
                return crate::environment_ui::handle_escape(s, tx);
            }
            // NOTE Gate-rest2: `BrowserPanel`'s window-level Shift+Cmd+G (bubble phase).
            let repeat = tx.key_repeat();
            crate::browser_grab::window_shortcut(s, ev, repeat, tx)
        })
        // A background or hidden window keeps the terminal cursor steady (no blink wakeups).
        .on_window_focus(|s: &mut App, focused, _tx| {
            s.terminal.set_window_active(focused);
            s.design_pane.set_window_focused(focused);
            s.services.subagents.notifications.set_window_focused(focused);
            s.services.bots.runtime.services.set_window_focused(focused);
            s.report_goal_view();
            crate::bots::chat_sync::window_focus(s, focused);
            // `InboxView` `blur`/`focus`: an inactive window never holds the Inbox in place.
            s.shell.inbox_state.window_active = focused;
            // NOTE DS-git: `onWindowActivated` restarts the Git safety-net reads and refetches
            // what went stale while the window was away (`subscribeGitQuerySync`).
            if focused {
                let now = s.now();
                s.git_queries.window_activated(now);
                s.expired_cache_window_focused();
                s.services
                    .github
                    .pr_follows
                    .nudge_all(aiden_github::follow_through::pull_request_follows::FollowNudgeKind::Ambient);
                crate::foundation_models::check_status(s);
                crate::providers::codex_sign_in::window_activated(s);
            }
        })
        .child(page);
    // NOTE O-subui7: `<SubagentLiveAnnouncer>` stays mounted outside panels that can turn inert.
    if is_chat_route && s.subagents_enabled() {
        root = root.child(aiden_feature_subagents::announcer::view(&s.subagents_ui.announcer));
    }
    // NOTE O-browser8: the browser floating over chat (z 48: under the floating Environment surfaces).
    if let Some(frame) = crate::browser_floating::overlay(s, cx) {
        root = root.child(frame);
    }
    let players = [crate::devices::mini_player_overlay(s), crate::bots::computer_screen::float_overlay(s)];
    root = root.children(players.into_iter().flatten());
    for surface in crate::environment_ui::environment_surfaces(s, cx) {
        root = root.child(surface);
    }
    for overlay in crate::app_controls::app_controls_overlays(s) {
        root = root.child(overlay);
    }
    if matches!(s.route(), Route::Home | Route::Chat { .. })
        && let Some(shown) = presentation_overlay(s)
    {
        root = root.child(layer(shown));
    }
    let mut win_controls = if s.window_chrome == aiden_shared::window_chrome::WindowChrome::Aiden {
        let look = aiden_shell::look::Look::of(
            s.shell.appearance.as_ref(),
            s.shell.dark,
            s.shell.host,
            s.shell.translucent_sidebar,
            cx.is_reduced_motion(),
        )
        .with_system_and_tier(cx.system_contrast(), cx.render_tier());
        aiden_shell::window_controls::window_controls(
            s.shell_cores.window.maximized,
            s.shell_cores.window.full_screen,
            |s: &mut App, action, tx| s.run_window_control_action(action, tx),
            &look,
        )
    } else {
        None
    };
    let (p, t, m) = kit(s);
    if s.onboarding_ui.open {
        // The window controls mount inside setup's topmost modal so they keep working over it.
        // Paint an opaque window-base backing behind onboarding's 94%-opaque `p.background` so
        // the live app shell never bleeds through.
        let ob = aiden_feature_onboarding::view::view_with_window_controls(s, cx, win_controls.take());
        root = root.child(layer(ob).fill(p.window_base));
    }
    let look = aiden_feature_providers::Look { p, t, m };
    for overlay in providers_overlays(s, &look) {
        root = root.child(layer(overlay));
    }
    if let Some(m) = editor_menu(s) {
        root = root.child(m);
    }
    if let Some(t_ov) = crate::terminal::overlay(s) {
        root = root.child(layer(t_ov));
    }
    if let Some(d) = shortcuts_dialog(s) {
        root = root.child(layer(d));
    }
    if let Some(p_dlg) = crate::command_palette::view(s) {
        root = root.child(layer(p_dlg));
    }
    if let Some(d) = crate::attach_workspace::view(s) {
        root = root.child(layer(d));
    }
    // NOTE V7-2: the Images studio's dialogs, viewer and menu, then what a close or quit asks.
    for d in aiden_feature_images::views::overlays(s) {
        root = root.child(layer(d));
    }
    if let Some(d) = crate::create_images::close_dialog(s) {
        root = root.child(layer(d));
    }
    // NOTE R-git-wt: the sidebar's Delete worktree… confirmation (`chat-sidebar.tsx`).
    if let Some(d) = crate::worktree_delete::dialog(s) {
        root = root.child(layer(d));
    }
    // Files' "Discard unsaved edits?" before another file opens.
    if let Some(d) = crate::environment_ui::files::open::dialog(s) {
        root = root.child(layer(d));
    }
    // The sidebar's Remove “name” confirmation.
    if let Some(d) = crate::workspace_remove::dialog(s) {
        root = root.child(layer(d));
    }
    // NOTE R-git: Environment → Review's Commit and Push dialogs (`git-commit-dialog.tsx`,
    // `git-push-dialog.tsx`, portaled above the docked tools panel).
    for d in crate::git_review_ui::dialogs(s).into_iter().chain(crate::github_pr::dialogs(s)) {
        root = root.child(layer(d));
    }
    // The composer's "Retry Gemini transcription?" question (`composer.tsx`).
    if let Some(d) = crate::dictation::recorded_retry_dialog(s) {
        root = root.child(layer(d));
    }
    if let Some(d) = crate::chat_copy_export::fork_picker_dialog(s) {
        root = root.child(layer(d));
    }
    if let Some(d) = crate::chat_copy_export::fork_summary_dialog(s) {
        root = root.child(layer(d));
    }
    // `/session`'s details and `/logout`'s provider list and question.
    for d in crate::composer::session_dialogs::dialogs(s) {
        root = root.child(layer(d));
    }
    // Settings → Memory's permanent-delete confirmation (`memory-facts-section.tsx`).
    let settings_look = aiden_feature_settings::Look::applied(&s.applied, s.applied.reduce_motion)
        .with_system_and_tier(cx.system_contrast(), cx.render_tier());
    if let Some(d) = aiden_feature_settings::memory::delete_dialog(s, &settings_look) {
        root = root.child(layer(d));
    }
    for d in crate::hosts::voice::voice_speech_overlays(s, &settings_look) {
        root = root.child(layer(d));
    }
    if let Some(d) = crate::profile_page::overlay(s) {
        root = root.child(layer(d));
    }
    // NOTE R-sched-A2: the Scheduled view's editor and delete confirmation, and Settings →
    // Scheduled tasks' delete confirmation.
    {
        let sched_look = crate::hosts::scheduled::scheduled_view_look(s, settings_look.p, settings_look.t);
        if matches!(s.route(), Route::NotFound { pathname } if pathname == crate::hosts::scheduled::SCHEDULED_PATH) {
            for d in aiden_feature_scheduled::task_view::scheduled_view_overlays(s, &sched_look) {
                root = root.child(layer(d));
            }
        }
        for d in aiden_feature_scheduled::settings_page::overlays(s, &sched_look) {
            root = root.child(layer(d));
        }
        // NOTE R-sched-B: Settings → Connections → Apps using Aiden's add, token and revoke dialogs.
        for d in aiden_feature_scheduled::mcp_apps_page::overlays(s, &sched_look) {
            root = root.child(layer(d));
        }
        // NOTE UI-02-02: Settings → Storage's review confirmation dialog centered at window root.
        for d in aiden_feature_scheduled::storage_page::overlays(s, &sched_look) {
            root = root.child(layer(d));
        }
    }
    // NOTE R-browser: `BrowserSettings` (Radix portals it to `<body>`) while the Browser tool is up.
    if let Some(d) = crate::browser::browser_settings_overlay(s) {
        root = root.child(layer(d));
    }
    // App-wide connection-request approval sheet (`PairingRequestSheet`).
    if let Some(d) = aiden_feature_settings::remote_access::pairing_request_overlay(s, &settings_look) {
        root = root.child(layer(d));
    }
    // NOTE G-peers: "Add project to another computer" dialog (`PeerProjectCloneDialog`).
    if let Some(d) = crate::peers::peer_clone_overlay(s, &settings_look) {
        root = root.child(layer(d));
    }
    // NOTE O-peers3: a remote chat's Chat actions / model menus and Rename / Delete dialogs.
    // NOTE O-peers4: the new chat's "Run this chat on" / project menus.
    if let Some(menu) = crate::peers::new_chat_menu_overlay(s) {
        root = root.child(layer(menu));
    }
    // NOTE O-peers8: the new remote chat's "Choose a folder on {host}" dialog.
    if let Some(d) = crate::peers::folder_browser_overlay(s) {
        root = root.child(layer(d));
    }
    for overlay in crate::remote_chat::overlays(s) {
        root = root.child(layer(overlay));
    }
    // The open chat's own dialogs. A Bot's chat brings the ones it has below.
    let shows_transcript = match s.route() {
        Route::Home | Route::Chat { .. } => true,
        Route::NotFound { pathname } => crate::peers::parse_peer_route(pathname).is_some(),
        _ => false,
    };
    if shows_transcript {
        let theme = aiden_feature_transcript::host::TranscriptHost::markdown_theme(s);
        for dialog in aiden_feature_transcript::list::window_dialogs(s, &theme, s.viewport()) {
            root = root.child(layer(dialog));
        }
    }
    // NOTE H2H-desktop-bots-mount: Bot create dialog, window-level delete confirmation, and floating bubble heads.
    for overlay in crate::bots::ui::overlays(s, cx) {
        root = root.child(layer(overlay));
    }
    // NOTE Fix-H1-live: floating Live ribbon, setup dialog and Linux screen source picker.
    // Only a showing Live surface follows the composer, so other screens don't redraw as it moves.
    let composer = crate::live::shows_over_composer(s)
        .then(|| {
            cx.window_layout(aiden_feature_composer::COMPOSER_KEY)
                .or_else(|| cx.window_layout(crate::peers::REMOTE_COMPOSER_KEY))
        })
        .flatten();
    for overlay in crate::live::overlays(s, composer, &p, &t) {
        root = root.child(layer(overlay));
    }
    // Post-onboarding `CapabilityStudioDialog` opened from the `Get started` strip (`#1047`).
    {
        let onboarding_look = aiden_feature_onboarding::Look { p, t, m };
        if let Some(d) = aiden_feature_onboarding::get_started::capabilities_dialog(s, &onboarding_look) {
            root = root.child(layer(d));
        }
    }
    if let Some(d) = crate::updates_ui::whats_new_overlay(s, cx) {
        root = root.child(layer(d));
    }
    if let Some(t) = crate::updates_ui::toast_overlay(s) {
        root = root.child(t);
    }
    if let Some(t) = toasts(s, cx) {
        root = root.child(t);
    }
    if let Some(req) = slots(s).get(&POPUP_MENU).and_then(Option::as_ref) {
        let mut menu_layer = Vec::new();
        let _open = rune_kit::Menu::from_popup_menu("app-popup-menu", req, |s: &mut App, picked, tx: &mut rune::Tx| {
            drop(crate::kernel_features::close(s, POPUP_MENU_OVERLAY, &POPUP_MENU));
            tx.resolve_popup_menu(picked);
        })
        .build(&rune_kit::Kit::neutral(s.applied.dark()), &mut menu_layer);
        root = root.children(menu_layer);
    }
    if let Some(controls) = win_controls {
        root = root.child(controls);
    }
    // NOTE Review-H1-live-2: the user's own press or key takes the window back from Live.
    crate::live::user_input::hear_user_input(s, root)
}

/// NOTE R-git: Radix portals dialogs (z-50) and the toaster (z-70) to `<body>`, above every in-app
/// surface; the floating Environment panel and its popovers paint at 55–70 here, so a root layer
/// takes an order above them (and below the window controls' 80).
pub const PORTAL_PAINT_ORDER: i16 = 75;

/// A full-window layer above the page.
fn layer(child: El) -> El {
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).paint_order(PORTAL_PAINT_ORDER).child(child)
}
