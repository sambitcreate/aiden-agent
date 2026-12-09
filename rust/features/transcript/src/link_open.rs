//! `LinkOpenDialog` (`renderer/components/link-open-dialog.tsx`) as `LinkOpenerProvider`
//! (`renderer/lib/link-opener.tsx`) shows it for a link a visual opens: `openLink(url,
//! { forcePrompt: true })` always asks first and never offers "Remember my choice". The Rust
//! app has no Aiden browser yet (plan §10 v0.4), so the panel can't show (`inApp` false) and
//! the only way on is the system browser, as TS offers when no browser surface is registered.

use aiden_markdown::MarkdownTheme;
use aiden_transcript_core::effects::TranscriptEffect;
use aiden_ui::Motion;
use aiden_ui::components::button::{Button, Variant};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use rune::{El, Tx, col, row, text};

use crate::host::TranscriptHost;

/// The dialog's key.
pub const LINK_OPEN_DIALOG_KEY: &str = "link-open-dialog";
/// The dialog's title (`title="Open this link?"`).
pub const LINK_OPEN_TITLE: &str = "Open this link?";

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

/// Asks before opening `url` (`forcePrompt`): the dialog shows until the reader picks.
pub fn ask_to_open<H: TranscriptHost + 'static>(h: &mut H, url: &str) {
    h.transcript_ui_mut().link_prompt = Some(url.to_owned());
}

/// The dialog while a link waits for the reader's choice.
pub fn link_open_overlay<H: TranscriptHost + 'static>(
    host: &H,
    theme: &MarkdownTheme,
    viewport: (f32, f32),
) -> Option<El> {
    let url = host.transcript_ui().link_prompt.clone()?;
    let (p, t) = (&theme.pal, &theme.ty);
    let description = host_of(&url);
    let frame = DialogFrame {
        key: LINK_OPEN_DIALOG_KEY,
        title: LINK_OPEN_TITLE,
        description: Some(&description),
        size: DialogSize::Default,
        layer: DialogLayer::Modal,
        viewport,
    };
    let copied = url.clone();
    let body = col()
        .w_full()
        .child(
            text(url.clone())
                .key(format!("{LINK_OPEN_DIALOG_KEY}-url"))
                .font(t.small)
                .color(p.text2)
                .wrap()
                .selectable(true),
        )
        .child(
            row().mt(12.0).gap(8.0).items_center().child(
                Button::new(format!("{LINK_OPEN_DIALOG_KEY}-copy"), "Copy link")
                    .variant(Variant::Transparent)
                    .icon(&aiden_icons::lucide::COPY)
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        h.transcript_effect(TranscriptEffect::CopyText(copied.clone()), tx)
                    })
                    .build(p, t),
            ),
        );
    let state = DialogState::new();
    let opening = url.clone();
    let footer = dialog_footer(
        DialogActions {
            key: LINK_OPEN_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Open in system browser"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| h.transcript_ui_mut().link_prompt = None),
            on_confirm: Box::new(move |h: &mut H, tx: &mut Tx| {
                h.transcript_ui_mut().link_prompt = None;
                h.transcript_effect(TranscriptEffect::OpenLink(opening.clone()), tx);
            }),
        },
        &state,
        p,
        t,
    );
    Some(dialog::<H>(
        frame,
        &state,
        body,
        Some(footer),
        |h: &mut H, _tx: &mut Tx| h.transcript_ui_mut().link_prompt = None,
        &Motion::new(theme.reduced_motion),
        p,
        t,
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
