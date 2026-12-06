//! The root view: routes (`/`, `/chat/:id`, `/settings`, not found) inside the chat shell, the
//! onboarding overlay, provider dialogs and toasts.

pub use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_providers::providers_overlays;
use aiden_icons::lucide;
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_keymap::{CommandSurface, shortcut_sheet};
use aiden_shell::split::{chat_shell, chat_shell_with_top_bar};
use aiden_shell::top_bar_presence::CHOOSE_EDITOR_KEY;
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
    let max_width = s.appearance.chat_width.max_width_px();
    let el = content.w_full().px(column_gutter_for(pane_width, max_width));
    match max_width {
        Some(max_w) => el.max_w(max_w),
        None => el,
    }
}

/// `CONNECT_PROVIDER_ACTION` (`provider-setup-copy.ts`).
pub const CONNECT_PROVIDER_ACTION: &str = "Connect a provider";
/// `PROVIDER_SETTINGS_LABEL` (`provider-setup-copy.ts`).
pub const PROVIDER_SETTINGS_LABEL: &str = "Settings → Providers";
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
    let (p, t, m) = kit(s);
    let snap = aiden_feature_composer::ComposerHost::snapshot(s);
    let workspace = snap.active_workspace_id.as_deref().and_then(|id| snap.workspaces.iter().find(|w| w.id == id));
    let headline = aiden_feature_composer::new_chat_headline::<App>(
        workspace,
        Some(aiden_feature_composer::open_picker::<App>),
        &p,
        &t,
    );
    let mut state = col().key("draft-empty-state").items_center().justify_center().px(24.0).py(40.0).child(headline);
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
                            s.navigate(Route::Settings { section: Some("providers".to_owned()) });
                        })
                        .build(&p, &t),
                ),
            );
    }
    state
}

/// The composer dock on the transcript's column (`aiden-dock-inset chat-content-column pb-4
/// pt-3 sm:pb-5`), shared by the draft and the chat page.
fn composer_dock(s: &App, cx: &Cx<App>) -> El {
    let (p, t, m) = kit(s);
    let pane_width = cx.layout("chat-page").or_else(|| cx.layout("chat-body")).map_or(1024.0, |r| r[2]);
    // Tailwind's `sm:` is the viewport width.
    let bottom = if s.viewport().0 >= 640.0 { 20.0 } else { 16.0 };
    col().key("chat-footer").w_full().items_center().child(chat_column(
        s,
        col().key("chat-footer-column").pt(12.0).pb(bottom).child(aiden_feature_composer::composer(s, &m, &p, &t)),
        pane_width,
    ))
}

/// The draft chat (`/`): the same `main` landmark and "Conversation" region as a chat, whose
/// scroll body centres the empty state (`flex min-h-full items-center justify-center`), then
/// the composer dock on the chat column.
fn draft_page(s: &App, cx: &Cx<App>) -> El {
    col()
        .key("chat-body")
        .role("main")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .key("conversation")
                .role("region")
                .label("Conversation")
                .focusable(true)
                .tab_index(-1)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .justify_center()
                .child(draft_empty_state(s)),
        )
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

fn conversation_region() -> El {
    col()
        .key("conversation")
        .role("region")
        .label("Conversation")
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
}

/// Empty or failed-load chat page: `main` with the "Conversation" region, then the composer dock.
fn chat_page(s: &App, cx: &Cx<App>) -> El {
    let conversation = if s.chat_load_failed {
        conversation_region().items_center().justify_center().child(chat_load_error(s))
    } else {
        conversation_region().items_center().justify_center().child(draft_empty_state(s))
    };
    col().key("chat-body").role("main").w_full().h_full().min_h(0.0).child(conversation).child(composer_dock(s, cx))
}

/// Populated chat page: passes both the shell's top bar and the composer dock into
/// `view_with_chrome` so the transcript scrollport runs under both overlays with measured room.
fn chat_page_with_top_bar(s: &App, cx: &Cx<App>, top_bar: El) -> El {
    let chrome =
        aiden_feature_transcript::TranscriptChrome { toolbar: Some(top_bar), footer: Some(composer_dock(s, cx)) };
    let conversation =
        conversation_region().child(aiden_feature_transcript::view_with_chrome(s, cx, chrome).grow(1.0).min_h(0.0));
    col().key("chat-body").role("main").w_full().h_full().min_h(0.0).child(conversation)
}

fn toasts(s: &App) -> Option<El> {
    if s.toasts.ids().is_empty() {
        return None;
    }
    let (p, t, m) = kit(s);
    let on_action: aiden_ui::components::ToastActionHandler<App> =
        std::rc::Rc::new(|s: &mut App, id, _: &str, _: &mut rune::Tx| {
            let now = s.now() as f64;
            s.toasts.dismiss(id, now);
        });
    Some(
        el().key(TOASTS_KEY)
            .pin(Some(0.0), Some(0.0), Some(0.0), None)
            .child(aiden_ui::components::toast_view::toaster(&s.toasts, s.viewport().0, on_action, &m, &p, &t)),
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
            let glyph = if editor.id == "finder" || editor.id == "file-manager" {
                &lucide::FOLDER
            } else {
                &lucide::APP_WINDOW
            };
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
            match menu_state.key(&mut s.shell.layers, &ev.key, &rows) {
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
    let surface = CommandSurface::v0_1();
    let mut bindings = s.bindings().clone();
    for cmd in aiden_keymap::COMMANDS {
        if !surface.has(cmd.id) {
            bindings.set(cmd.id, None);
        }
    }
    let query = &state.query.text;
    let sections = shortcut_sheet(&bindings, |_| false, kp, query);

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

    let mut body = col().key("shortcuts-dialog-list").w_full().gap(16.0).child(search);
    if sections.is_empty() {
        body = body.child(
            text(format!("No keys match “{}”.", query.trim())).role("status").font(t.regular).color(p.text2).py(24.0),
        );
    } else {
        for section in sections {
            let mut sec_col = col()
                .key(format!("shortcuts-sec-{}", section.title))
                .w_full()
                .gap(6.0)
                .child(text(section.title).role("heading").level(3).font(t.small_strong).color(p.text2));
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
                sec_col = sec_col.child(
                    row()
                        .key(format!("shortcut-row-{}", entry.id))
                        .role("listitem")
                        .label(entry.title)
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .py(4.0)
                        .child(left)
                        .child(chips),
                );
            }
            body = body.child(sec_col);
        }
    }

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
                    s.navigate(target);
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

/// The window.
pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let cx: &Cx<App> = cx;
    let dark = cx.system_dark();
    if s.system_dark_seen.replace(Some(dark)) != Some(dark) && dark != s.env.dark {
        s.services.wake.wake();
    }
    let reduced = cx.system_reduced_motion();
    if s.system_reduced_motion_seen.replace(Some(reduced)) != Some(reduced) && reduced != s.system_reduced_motion {
        s.services.wake.wake();
    }
    // The root's size is the window's: the shell, Settings, onboarding and the toaster lay
    // out at it (`App::set_viewport` applies a change on the next poll).
    if let Some([w, h]) = cx.layout_size("app") {
        s.observe_viewport((w, h));
    }
    let page = match s.route() {
        Route::Settings { .. } => aiden_feature_settings::view(s, cx),
        Route::Home => chat_shell(s, cx, draft_page(s, cx)),
        Route::Chat { .. } => {
            if chat_is_empty(s) {
                chat_shell(s, cx, chat_page(s, cx))
            } else {
                chat_shell_with_top_bar(s, cx, |top_bar| chat_page_with_top_bar(s, cx, top_bar))
            }
        }
        // Retired and studio routes redirect home on navigation (`App::navigate`); anything
        // else unknown is the full-window not-found page.
        Route::NotFound { .. } | Route::Retired | Route::Studio { .. } => not_found(s),
    };
    let (p, _, _) = kit(s);
    let mut root = col().key("app").w_full().h_full().fill(p.window_base).child(page);
    if s.onboarding_ui.open {
        root = root.child(layer(aiden_feature_onboarding::view(s, cx)));
    }
    let (p, t, m) = kit(s);
    let look = aiden_feature_providers::Look { p, t, m };
    for overlay in providers_overlays(s, &look) {
        root = root.child(layer(overlay));
    }
    if let Some(m) = editor_menu(s) {
        root = root.child(m);
    }
    if let Some(d) = shortcuts_dialog(s) {
        root = root.child(layer(d));
    }
    if let Some(t) = toasts(s) {
        root = root.child(t);
    }
    if let Some(req) = &s.popup_menu {
        let mut menu_layer = Vec::new();
        let _open = rune_kit::Menu::from_popup_menu("app-popup-menu", req, |s: &mut App, picked, tx: &mut rune::Tx| {
            s.popup_menu = None;
            tx.resolve_popup_menu(picked);
        })
        .build(&rune_kit::Kit::neutral(s.applied.dark()), &mut menu_layer);
        root = root.children(menu_layer);
    }
    root
}

/// A full-window layer above the page.
fn layer(child: El) -> El {
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(child)
}
