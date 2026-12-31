//! Settings → Web Search → Web pages (`renderer/components/settings/web-page-settings.tsx`).
//!
//! Controls whether the agent may read public pages (`web_fetch`), and extract mode with its
//! extraction model's setup (Cloudflare account ID + write-only key pool).

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls;
use aiden_ui::components::field::{Focus, field_error, input_submitting};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set, field_with};
use aiden_ui::components::text::{Ink, Step, badge, styled};
use rune::{El, TextEdit, Tx, col, el, icon, row};

use crate::host::computer_noun;
use crate::web_search::key_pool::{KeyPoolSlot, web_search_key_pool_editor};
use crate::web_search::model::{
    CLOUDFLARE_CLAIRIC_MODEL, WebFetchSnapshot, normalize_web_extract_account_id, web_extract_status,
};
use crate::{Look, SettingsHost};

pub const WEB_PAGE_SECTION_KEY: &str = "settings-web-pages";
pub const WEB_PAGE_READ_SWITCH_KEY: &str = "settings-web-pages-read";
pub const WEB_PAGE_EXTRACT_SWITCH_KEY: &str = "settings-web-pages-extract";
pub const WEB_PAGE_SETUP_BUTTON_KEY: &str = "settings-web-pages-setup-open";
pub const WEB_PAGE_ACCOUNT_INPUT_KEY: &str = "settings-web-pages-account-id";
pub const WEB_PAGE_ACCOUNT_SAVE_KEY: &str = "settings-web-pages-account-save";
pub const WEB_PAGE_ACCOUNT_CANCEL_KEY: &str = "settings-web-pages-account-cancel";

fn account_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().web_search.web_page.account_draft
}

/// Syncs `WebPageUi` with a fresh `WebFetchSnapshot` (keeps setup open once anything is configured).
pub fn sync_web_page_ui(ui: &mut crate::web_search::model::WebPageUi, snapshot: &WebFetchSnapshot) {
    let saved = snapshot.settings.extract.account_id.clone();
    if ui.synced_account_id != saved {
        ui.synced_account_id = saved.clone();
        ui.account_draft = TextEdit::new(saved.as_deref().unwrap_or(""));
    }
    let configured =
        snapshot.extract.has_account_id || snapshot.extract.key_count > 0 || snapshot.settings.extract.enabled;
    if configured && !ui.setup_open {
        ui.setup_open = true;
    }
}

/// The account ID form's submit: Enter in the field, or its button.
fn save_account_id<H: SettingsHost + 'static>(s: &mut H) {
    let Some(now) = s.settings_ui().web_search.web_fetch_snapshot.clone().or_else(|| s.web_fetch_snapshot()) else {
        return;
    };
    if s.settings_ui().web_search.web_page.account_draft.text.trim()
        == now.settings.extract.account_id.as_deref().unwrap_or_default()
    {
        return;
    }
    let raw = s.settings_ui().web_search.web_page.account_draft.text.trim().to_owned();
    let next_arg = if raw.is_empty() { None } else { Some(raw) };
    if let Some(ref v) = next_arg
        && normalize_web_extract_account_id(v).is_none()
    {
        return;
    }
    let saved_msg = if next_arg.is_some() { "Account ID saved." } else { "Account ID removed." };
    match s.web_fetch_set_extract_account_id(next_arg.as_deref()) {
        Ok(next) => {
            sync_web_page_ui(&mut s.settings_ui_mut().web_search.web_page, &next);
            s.settings_ui_mut().web_search.web_page.notice = Some(saved_msg.to_owned());
            s.settings_ui_mut().web_search.web_page.error = None;
            s.settings_ui_mut().web_search.web_fetch_snapshot = Some(next);
        }
        Err(e) => {
            s.settings_ui_mut().web_search.web_page.notice = None;
            s.settings_ui_mut().web_search.web_page.error =
                Some(if e.is_empty() { "Couldn’t save the account ID.".to_owned() } else { e });
        }
    }
}

/// Renders the Web pages `FieldSet` (`WebPageSettings` + `WebPageSettingsView`).
pub fn web_page_settings<H: SettingsHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let snapshot = host.settings_ui().web_search.web_fetch_snapshot.clone().or_else(|| host.web_fetch_snapshot())?;

    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().web_search.web_page;
    let model = CLOUDFLARE_CLAIRIC_MODEL;
    let saved_account_id = snapshot.settings.extract.account_id.as_deref().unwrap_or("");
    let draft_text = if ui.synced_account_id == snapshot.settings.extract.account_id {
        ui.account_draft.text.as_str()
    } else {
        saved_account_id
    };
    let draft_trimmed = draft_text.trim();
    let draft_valid = draft_trimmed.is_empty() || normalize_web_extract_account_id(draft_text).is_some();
    let normalized_or_trimmed =
        normalize_web_extract_account_id(draft_text).unwrap_or_else(|| draft_trimmed.to_owned());
    let draft_changed = normalized_or_trimmed != saved_account_id;
    let (status_label, status_color) = web_extract_status(&snapshot);
    let reading = snapshot.settings.enabled;
    let configured =
        snapshot.extract.has_account_id || snapshot.extract.key_count > 0 || snapshot.settings.extract.enabled;
    let setup_open = ui.setup_open || configured;

    let read_description = if snapshot.web_search_enabled {
        format!(
            "Lets the agent open a public page and read its text in your chats. Pages on this {} or your local network are never opened.",
            computer_noun(host)
        )
    } else {
        "Turn on Web Search above to let the agent read pages.".to_owned()
    };

    let read_switch = controls::switch(
        WEB_PAGE_READ_SWITCH_KEY,
        "Read web pages",
        reading,
        move |s: &mut H| {
            let next_enabled = !reading;
            match s.web_fetch_set_enabled(next_enabled) {
                Ok(next) => {
                    sync_web_page_ui(&mut s.settings_ui_mut().web_search.web_page, &next);
                    s.settings_ui_mut().web_search.web_page.error = None;
                    s.settings_ui_mut().web_search.web_page.notice = None;
                    s.settings_ui_mut().web_search.web_fetch_snapshot = Some(next);
                }
                Err(e) => {
                    s.settings_ui_mut().web_search.web_page.notice = None;
                    s.settings_ui_mut().web_search.web_page.error =
                        Some(if e.is_empty() { "Couldn’t change page reading.".to_owned() } else { e });
                }
            }
        },
        p,
    );

    let mut rows = vec![field(
        "web-pages-read-row",
        "Read web pages",
        Some(&read_description),
        read_switch,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];

    if reading {
        let extract_desc = if snapshot.extract.ready {
            "When the agent needs a few facts, such as a price or a date, it gets just those values, each with the line of the page it came from. Values that are not on the page come back as guesses.".to_owned()
        } else if snapshot.settings.extract.enabled {
            format!("Paused until you add your {} and an API key below.", model.account_id_label)
        } else if setup_open {
            format!("Add your {} and an API key below to turn this on.", model.account_id_label)
        } else {
            format!("Gets just the values the agent asks for, through your own {} account.", model.vendor)
        };

        let extract_enabled = snapshot.settings.extract.enabled;
        let extract_disabled = !snapshot.extract.ready && !extract_enabled;
        let mut extract_controls = row().items_center().gap(12.0);
        if !setup_open {
            extract_controls = extract_controls.child(
                Button::<H>::new(WEB_PAGE_SETUP_BUTTON_KEY, format!("Set up {}…", model.vendor))
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .reduced(look.m.reduced)
                    .on_press(|s: &mut H, tx: &mut Tx| {
                        let wp = &mut s.settings_ui_mut().web_search.web_page;
                        wp.setup_open = true;
                        tx.focus_when_shown(WEB_PAGE_ACCOUNT_INPUT_KEY, true);
                    })
                    .build(p, t),
            );
        }
        let mut extract_switch = controls::switch(
            WEB_PAGE_EXTRACT_SWITCH_KEY,
            "Extract only the values asked for",
            extract_enabled,
            move |s: &mut H| {
                if extract_disabled {
                    return;
                }
                let next_enabled = !extract_enabled;
                match s.web_fetch_set_extract_enabled(next_enabled) {
                    Ok(next) => {
                        sync_web_page_ui(&mut s.settings_ui_mut().web_search.web_page, &next);
                        s.settings_ui_mut().web_search.web_page.error = None;
                        s.settings_ui_mut().web_search.web_page.notice = None;
                        s.settings_ui_mut().web_search.web_fetch_snapshot = Some(next);
                    }
                    Err(e) => {
                        s.settings_ui_mut().web_search.web_page.notice = None;
                        s.settings_ui_mut().web_search.web_page.error =
                            Some(if e.is_empty() { "Couldn’t change extract mode.".to_owned() } else { e });
                    }
                }
            },
            p,
        );
        if extract_disabled {
            extract_switch = extract_switch.disabled(true).opacity(0.45);
        }
        extract_controls = extract_controls.child(extract_switch);

        rows.push(
            field_with(
                "web-pages-extract-row",
                "Extract only the values asked for",
                Some(badge(status_label, status_color, false, p, t)),
                Some(&extract_desc),
                extract_controls,
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            )
            .role("group"),
        );

        if setup_open {
            let account_edit = if ui.synced_account_id == snapshot.settings.extract.account_id {
                ui.account_draft.clone()
            } else {
                TextEdit::new(saved_account_id)
            };
            let account_input = input_submitting(
                WEB_PAGE_ACCOUNT_INPUT_KEY,
                model.account_id_label,
                &account_edit,
                account_access::<H>,
                "0123456789abcdef0123456789abcdef",
                (!draft_valid, false),
                Focus {
                    focused: ui.account_focused,
                    set: |s: &mut H, on| {
                        s.settings_ui_mut().web_search.web_page.account_focused = on;
                    },
                },
                Some(|s: &mut H, _: &mut Tx| save_account_id(s)),
                p,
                t,
            );
            let save_label = if !draft_trimmed.is_empty() || saved_account_id.is_empty() { "Save" } else { "Remove" };
            let save_btn = Button::<H>::new(WEB_PAGE_ACCOUNT_SAVE_KEY, save_label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(!draft_valid || !draft_changed)
                .reduced(look.m.reduced)
                .on_press(|s: &mut H, _tx: &mut Tx| save_account_id(s))
                .build(p, t);

            let mut form_row =
                row().w_full().items_center().gap(8.0).child(account_input.grow(1.0).min_w(0.0)).child(save_btn);
            if !configured {
                let saved_for_cancel = saved_account_id.to_owned();
                form_row = form_row.child(
                    Button::<H>::new(WEB_PAGE_ACCOUNT_CANCEL_KEY, "Cancel")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .reduced(look.m.reduced)
                        .on_press(move |s: &mut H, tx: &mut Tx| {
                            let wp = &mut s.settings_ui_mut().web_search.web_page;
                            wp.account_draft = TextEdit::new(&saved_for_cancel);
                            wp.setup_open = false;
                            tx.focus_when_shown(WEB_PAGE_SETUP_BUTTON_KEY, true);
                        })
                        .build(p, t),
                );
            }

            let mut account_col = col().w_full().gap(6.0).child(form_row);
            if !draft_valid {
                account_col = account_col.child(field_error(
                    WEB_PAGE_ACCOUNT_INPUT_KEY,
                    "An account ID is 32 letters and digits (0–9, a–f).",
                    p,
                    t,
                ));
            }

            let help_url = model.key_help_url;
            let account_desc = format!(
                "Extract mode runs {} on your own Cloudflare account. The account ID is the 32-character ID on your Cloudflare dashboard.",
                model.label
            );
            let help_link = row()
                .key("web-pages-help-link")
                .role("link")
                .label("How to get an ID and a key")
                .focusable(true)
                .items_center()
                .gap(4.0)
                .child(styled("How to get an ID and a key", Step::Small, Ink::Secondary, p, t))
                .child(icon(&lucide::EXTERNAL_LINK, 14.0).color(p.text2))
                .on_press(move |s: &mut H| s.web_search_open_url(help_url));

            rows.push(field_with(
                "web-pages-account-row",
                model.account_id_label,
                Some(help_link),
                Some(&account_desc),
                account_col,
                FieldLayout::Vertical,
                Chrome::Settings,
                p,
                t,
            ));

            rows.push(col().px(16.0).py(12.0).child(web_search_key_pool_editor(
                host,
                KeyPoolSlot::WebPageExtract,
                model.credential_id,
                model.vendor,
                look,
            )));

            rows.push(field(
                "web-pages-privacy-row",
                "What leaves this device",
                Some(&format!(
                    "In extract mode the page's text and the field names go to {}; your chat does not. Keys stay encrypted on this device and are never passed to the model.",
                    model.vendor
                )),
                el(),
                FieldLayout::Vertical,
                Chrome::Settings,
                p,
                t,
            ));
        }
    }

    if let Some(notice) = &ui.notice {
        rows.push(
            col().px(16.0).pb(16.0).child(styled(notice.clone(), Step::Small, Ink::Secondary, p, t).role("status")),
        );
    }
    if let Some(err) = &ui.error {
        rows.push(col().px(16.0).pb(16.0).child(styled(err.clone(), Step::Small, Ink::Red, p, t).role("alert")));
    }

    Some(field_set(WEB_PAGE_SECTION_KEY, "Web pages", None, rows, Chrome::Settings, p, t))
}
