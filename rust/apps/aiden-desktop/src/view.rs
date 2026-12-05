//! The root view: routes (`/`, `/chat/:id`, `/settings`, not found) inside the chat shell, the
//! onboarding overlay, provider dialogs and toasts.

pub use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_providers::providers_overlays;
use aiden_shell::split::chat_shell;
use aiden_shell_core::route::Route;
use rune::{Cx, El, col, el};

use crate::app::App;
use crate::hosts::kit;
use aiden_ui::components::button::{Button, Size};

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
fn chat_column(content: El, pane_width: f32) -> El {
    use aiden_feature_transcript::list::{CHAT_COLUMN_MAX_W, column_gutter};
    content.w_full().max_w(CHAT_COLUMN_MAX_W).px(column_gutter(pane_width))
}

/// `CONNECT_PROVIDER_ACTION` (`provider-setup-copy.ts`).
pub const CONNECT_PROVIDER_ACTION: &str = "Connect a provider";
/// `PROVIDER_SETTINGS_LABEL` (`provider-setup-copy.ts`).
pub const PROVIDER_SETTINGS_LABEL: &str = "Settings → Providers";
/// The draft's "Connect a provider" button key.
pub const CONNECT_PROVIDER_KEY: &str = "connect-provider";

/// Whether a provider can answer: it has models and a key, or needs none (`chat-pane.tsx`).
fn provider_ready(s: &App) -> bool {
    s.providers.iter().any(|p| !p.models.is_empty() && (p.has_key || !p.needs_key))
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
    let pane_width = cx.layout("chat-body").map_or(1024.0, |r| r[2]);
    // Tailwind's `sm:` is the viewport width.
    let bottom = if s.viewport().0 >= 640.0 { 20.0 } else { 16.0 };
    col().key("chat-footer").w_full().items_center().child(chat_column(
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

/// The chat page: `main` with the "Conversation" region, then the composer dock. A chat that
/// could not be read shows the load-error state; a chat with no messages and nothing streaming
/// shows the new-chat headline, as the draft does.
fn chat_page(s: &App, cx: &Cx<App>) -> El {
    let empty = s.transcript.messages.is_empty() && s.transcript.streaming_text.is_none();
    let conversation = col().key("conversation").role("region").label("Conversation").w_full().grow(1.0).min_h(0.0);
    let conversation = if empty && s.chat_load_failed {
        conversation.items_center().justify_center().child(chat_load_error(s))
    } else if empty {
        conversation.items_center().justify_center().child(draft_empty_state(s))
    } else {
        conversation.child(aiden_feature_transcript::view(s, cx).grow(1.0).min_h(0.0))
    };
    col().key("chat-body").role("main").w_full().h_full().min_h(0.0).child(conversation).child(composer_dock(s, cx))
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

/// The window.
pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let cx: &Cx<App> = cx;
    let dark = cx.system_dark();
    if s.system_dark_seen.replace(Some(dark)) != Some(dark) && dark != s.env.dark {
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
        Route::Chat { .. } => chat_shell(s, cx, chat_page(s, cx)),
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
    if let Some(t) = toasts(s) {
        root = root.child(t);
    }
    root
}

/// A full-window layer above the page.
fn layer(child: El) -> El {
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(child)
}
