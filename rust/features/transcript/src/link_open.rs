//! `LinkOpenDialog` (`renderer/components/link-open-dialog.tsx`) and `LinkOpenerProvider`
//! (`renderer/lib/link-opener.tsx`): routes chat, visual, and local-file links between the in-app
//! browser panel, the system browser, Files, the confirmation dialog, and the right-click menu.

use aiden_browser::link_opener::{
    LinkContextMenuItem, LinkOpenChoice, LinkOpenTarget, LinkOpenerEffect, OpenLinkOptions, PendingLinkPrompt,
};
use aiden_markdown::MarkdownTheme;
use aiden_transcript_core::effects::TranscriptEffect;
use aiden_ui::Motion;
use aiden_ui::components::button::{Button, Variant};
use aiden_ui::components::controls::checkbox;
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, dialog,
    dialog_footer, menu,
};
use rune::{El, Tx, col, row, text};

use crate::host::TranscriptHost;

/// The dialog's key.
pub const LINK_OPEN_DIALOG_KEY: &str = "link-open-dialog";
/// The dialog's title (`title="Open this link?"`).
pub const LINK_OPEN_TITLE: &str = "Open this link?";
/// The right-click link context menu key.
pub const LINK_CONTEXT_MENU_KEY: &str = "link-context-menu";
/// The right-click link context menu anchor key.
pub const LINK_CONTEXT_MENU_ANCHOR_KEY: &str = "link-context-menu-anchor";
/// The remember hint text (`renderer/components/link-open-dialog.tsx:77`).
pub const REMEMBER_HINT: &str = "You can change this in Settings → Preferences → Appearance.";

/// `hostOf`: the URL's host (with its port), or the URL itself when it does not parse.
pub fn host_of(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) => match (parsed.host_str(), parsed.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            _ => String::new(),
        },
        Err(_) => url.to_owned(),
    }
}

/// Routes a link click through the transcript's `LinkOpenerState` (`openLink`).
pub fn open_link<H: TranscriptHost + ?Sized>(h: &mut H, href: &str, options: OpenLinkOptions, tx: &mut Tx) -> bool {
    let (handled, effects) = {
        let ui = h.transcript_ui_mut();
        let (handled, effects) = ui.link_opener.open_link(href, options);
        if ui.link_opener.pending.is_some() {
            ui.link_prompt_remember = true;
            ui.link_prompt = ui.link_opener.pending.as_ref().map(|p| p.url.clone());
        }
        (handled, effects)
    };
    for effect in effects {
        h.link_opener_effect(effect, tx);
    }
    handled
}

/// Opens the right-click context menu for `href`.
pub fn open_context_menu<H: TranscriptHost + 'static>(
    h: &mut H,
    href: &str,
    force_external: bool,
    tx: &mut Tx,
) -> bool {
    open_context_menu_at(h, href, force_external, None, tx)
}

/// [`open_context_menu`] at the pointer, in window points (`event.clientX`/`clientY`).
pub fn open_context_menu_at<H: TranscriptHost + 'static>(
    h: &mut H,
    href: &str,
    force_external: bool,
    at: Option<(i32, i32)>,
    tx: &mut Tx,
) -> bool {
    let opened = h.transcript_ui_mut().link_opener.open_context_menu(href, force_external);
    if opened {
        h.transcript_ui_mut().link_menu_highlighted = Some(0);
        h.transcript_ui_mut().link_menu_at = at;
        tx.focus(LINK_CONTEXT_MENU_KEY, false);
    }
    opened
}

/// Asks before opening `url` (`forcePrompt`): the dialog shows until the reader picks.
pub fn ask_to_open<H: TranscriptHost + 'static>(h: &mut H, url: &str) {
    let ui = h.transcript_ui_mut();
    let in_app = ui.link_opener.browser_available_for(ui.link_opener.workspace_id.as_deref());
    let target = ui.link_opener.workspace_id.clone();
    let chat_id = ui.link_opener.presentation_chat_id.clone();
    ui.link_prompt_remember = true;
    ui.link_prompt = Some(url.to_owned());
    ui.link_opener.pending =
        Some(PendingLinkPrompt { chat_id, url: url.to_owned(), workspace_id: target, remember: false, in_app });
}

fn close_prompt<H: TranscriptHost + 'static>(h: &mut H) {
    let ui = h.transcript_ui_mut();
    ui.link_prompt = None;
    ui.link_opener.cancel_prompt();
}

fn choose_prompt<H: TranscriptHost + 'static>(h: &mut H, target: LinkOpenTarget, tx: &mut Tx) {
    let effects = {
        let ui = h.transcript_ui_mut();
        let remember = ui.link_prompt_remember;
        ui.link_prompt = None;
        if ui.link_opener.pending.is_some() {
            ui.link_opener.choose(LinkOpenChoice { target, remember })
        } else {
            Vec::new()
        }
    };
    for effect in effects {
        h.link_opener_effect(effect, tx);
    }
}

/// Standalone `LinkOpenDialog` component (`renderer/components/link-open-dialog.tsx`), usable both
/// by [`link_open_overlay`] and by isolated component tests.
#[allow(clippy::too_many_arguments, reason = "mirrors the React LinkOpenDialog props")]
pub fn link_open_dialog<S: 'static>(
    url: &str,
    rememberable: bool,
    in_app: bool,
    remember: bool,
    theme: &MarkdownTheme,
    viewport: (f32, f32),
    on_toggle_remember: impl Fn(&mut S) + Clone + 'static,
    on_choose: impl Fn(&mut S, LinkOpenChoice, &mut Tx) + Clone + 'static,
    on_copy: impl Fn(&mut S, String, &mut Tx) + Clone + 'static,
    on_cancel: impl Fn(&mut S, &mut Tx) + Clone + 'static,
) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let description = host_of(url);
    let frame = DialogFrame {
        key: LINK_OPEN_DIALOG_KEY,
        title: LINK_OPEN_TITLE,
        description: Some(description.as_str()).filter(|host| !host.is_empty()),
        size: DialogSize::Default,
        layer: DialogLayer::Modal,
        viewport,
    };
    let copied_url = url.to_owned();
    let copy_cb = on_copy;
    let mut body = col().w_full().child(
        text(url.to_owned())
            .key(format!("{LINK_OPEN_DIALOG_KEY}-url"))
            .font(t.small)
            .color(p.text2)
            .wrap()
            .selectable(true),
    );
    if rememberable {
        body = body
            .child(row().mt(12.0).child(checkbox::<S>(
                &format!("{LINK_OPEN_DIALOG_KEY}-remember"),
                "Remember my choice",
                remember,
                false,
                on_toggle_remember,
                p,
                t,
            )))
            .child(text(REMEMBER_HINT).key("link-open-remember-hint").mt(4.0).ml(24.0).font(t.small).color(p.text3));
    }
    let mut action_row = row().mt(12.0).gap(8.0).items_center().child(
        Button::new(format!("{LINK_OPEN_DIALOG_KEY}-copy"), "Copy link")
            .variant(Variant::Transparent)
            .icon(&aiden_icons::lucide::COPY)
            .on_press(move |s: &mut S, tx: &mut Tx| copy_cb(s, copied_url.clone(), tx))
            .build(p, t),
    );
    if in_app {
        let choose_ext = on_choose.clone();
        let rem = rememberable && remember;
        action_row = action_row.child(
            row().grow(1.0).justify_end().child(
                Button::new(format!("{LINK_OPEN_DIALOG_KEY}-external"), "Open in system browser")
                    .variant(Variant::Muted)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        choose_ext(s, LinkOpenChoice { target: LinkOpenTarget::External, remember: rem }, tx);
                    })
                    .build(p, t),
            ),
        );
    }
    body = body.child(action_row);

    let state = DialogState::new();
    let primary_target = if in_app { LinkOpenTarget::Browser } else { LinkOpenTarget::External };
    let primary_label = if url.starts_with("mailto:") {
        "Open in mail app"
    } else if in_app {
        "Open in Aiden browser"
    } else {
        "Open in system browser"
    };
    let rem = rememberable && remember;
    let cancel_footer = on_cancel.clone();
    let footer = dialog_footer(
        DialogActions {
            key: LINK_OPEN_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(primary_label),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(move |s: &mut S, tx: &mut Tx| cancel_footer(s, tx)),
            on_confirm: Box::new(move |s: &mut S, tx: &mut Tx| {
                on_choose(s, LinkOpenChoice { target: primary_target, remember: rem }, tx);
            }),
        },
        &state,
        p,
        t,
    );
    dialog::<S>(
        frame,
        &state,
        body,
        Some(footer),
        move |s: &mut S, tx: &mut Tx| on_cancel(s, tx),
        &Motion::new(theme.reduced_motion),
        p,
        t,
    )
}

/// The dialog while a link waits for the reader's choice.
pub fn link_open_overlay<H: TranscriptHost + 'static>(
    host: &H,
    theme: &MarkdownTheme,
    viewport: (f32, f32),
) -> Option<El> {
    let ui = host.transcript_ui();
    let prompt = if let Some(pending) = &ui.link_opener.pending {
        pending.clone()
    } else if let Some(url) = &ui.link_prompt {
        PendingLinkPrompt { chat_id: None, url: url.clone(), workspace_id: None, remember: false, in_app: false }
    } else {
        return None;
    };
    let remember = ui.link_prompt_remember;
    Some(link_open_dialog::<H>(
        &prompt.url,
        prompt.remember,
        prompt.in_app,
        remember,
        theme,
        viewport,
        |h: &mut H| {
            let ui = h.transcript_ui_mut();
            ui.link_prompt_remember = !ui.link_prompt_remember;
        },
        |h: &mut H, choice, tx| {
            if h.transcript_ui().link_opener.pending.is_some() {
                h.transcript_ui_mut().link_prompt_remember = choice.remember;
                choose_prompt(h, choice.target, tx);
            } else if let Some(url) = h.transcript_ui_mut().link_prompt.take() {
                h.transcript_effect(TranscriptEffect::OpenLink(url), tx);
            }
        },
        |h: &mut H, url, tx| {
            h.link_opener_effect(
                LinkOpenerEffect::CopyText { text: url, success_toast: "Link copied.".to_owned() },
                tx,
            );
        },
        |h: &mut H, _tx| close_prompt(h),
    ))
}

/// The right-click link context menu overlay (`renderer/lib/link-opener.tsx:358-403`).
pub fn link_context_menu_overlay<H: TranscriptHost + 'static>(
    host: &H,
    theme: &MarkdownTheme,
    _viewport: (f32, f32),
) -> Option<El> {
    let pending = host.transcript_ui().link_opener.menu.as_ref()?;
    let items: Vec<LinkContextMenuItem> = pending.items();
    let entries: Vec<MenuEntry> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let id = format!("link-menu-{i}");
            let mut entry = MenuItem::new(&id, &item.label);
            if item.disabled {
                entry = entry.disabled(true);
            }
            MenuEntry::Item(entry)
        })
        .collect();
    let actions: Vec<_> = items.iter().map(|i| (i.disabled, i.action.clone())).collect();
    let highlighted = host.transcript_ui().link_menu_highlighted;
    Some(menu::<H>(
        LINK_CONTEXT_MENU_KEY,
        LINK_CONTEXT_MENU_ANCHOR_KEY,
        &entries,
        highlighted,
        MenuHandlers {
            select: std::rc::Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
                let idx = id.strip_prefix("link-menu-").and_then(|s| s.parse::<usize>().ok());
                if let Some(i) = idx
                    && let Some((disabled, action)) = actions.get(i)
                {
                    if *disabled {
                        return;
                    }
                    let effects = h.transcript_ui_mut().link_opener.select_menu_item(action.clone());
                    h.transcript_ui_mut().link_menu_highlighted = None;
                    for effect in effects {
                        h.link_opener_effect(effect, tx);
                    }
                }
            }),
            highlight: std::rc::Rc::new(|h: &mut H, idx: Option<usize>| {
                h.transcript_ui_mut().link_menu_highlighted = idx;
            }),
            dismiss: Box::new(|h: &mut H, _tx: &mut Tx| {
                h.transcript_ui_mut().link_opener.close_menu();
                h.transcript_ui_mut().link_menu_highlighted = None;
            }),
        },
        &Motion::new(theme.reduced_motion),
        &theme.pal,
        &theme.ty,
    ))
}

#[cfg(test)]
mod tests {
    use super::host_of;

    #[test]
    fn host_of_names_the_host_and_port_or_falls_back_to_the_url() {
        assert_eq!(host_of("https://example.com/pricing"), "example.com");
        assert_eq!(host_of("https://Example.COM:8443/a?b#c"), "example.com:8443");
        assert_eq!(host_of("not a url"), "not a url");
    }
}
