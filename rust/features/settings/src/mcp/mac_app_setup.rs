//! The rows only a Mac app's connector has in its set up dialog (`mcp-mac-app-setup.tsx`).

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::settings::{
    Chrome, DisclosureVariant, FieldLayout, SettingsDisclosureExtras, field_rows, settings_disclosure_with,
};
use aiden_ui::components::text::{BadgeColor, badge};
use rune::{El, col, el, row, text};

use super::PresetSetupState;
use super::probe::check_mac_app;
use crate::widgets::dialog_field;
use crate::{Look, SettingsHost};

/// Install, Open, what Aiden may use, and the folded connection details.
#[allow(clippy::expect_used, reason = "dialog inputs only mount while setup state is Some")]
pub(super) fn rows<H: SettingsHost + 'static>(setup: &PresetSetupState, look: &Look) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let preset = &setup.state.preset;
    let name = preset.name.as_str();
    let Some(app) = &preset.mac_app else { return Vec::new() };
    let mac = setup.mac_app.clone().unwrap_or_default();
    let checking = setup.mac_app_check.is_some();

    let looked = setup.mac_app.is_some();
    let found = if !looked {
        format!("Looking for {name}…")
    } else if mac.installed {
        "Installed.".to_owned()
    } else {
        format!(
            "A free Mac app for macOS {} or later. Download it, move it to your Applications folder, then check again.",
            app.minimum_macos
        )
    };
    let install = if mac.installed {
        row().child(badge("Installed", BadgeColor::Green, false, p, t))
    } else if looked || !checking {
        let url = app.download_url.clone();
        row()
            .items_center()
            .gap(8.0)
            .flex_wrap()
            .children(mac.supported.then(|| {
                Button::new("mcp-mac-download", format!("Download {name}"))
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _tx| {
                        if let Err(err) = h.open_external(&url) {
                            h.toast_error(&err, None);
                        }
                    })
                    .build(p, t)
            }))
            .child(
                Button::new("mcp-mac-check-again", if checking { "Checking…" } else { "Check again" })
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(checking)
                    .on_press(|h: &mut H, _tx| check_mac_app(h, false))
                    .build(p, t),
            )
    } else {
        el()
    };

    let open_copy = if mac.open {
        format!("Running. Keep it open while you use it with Aiden, or turn on Launch at Login in {name}’s settings.")
    } else {
        format!("{name} must be open for Aiden to use it.")
    };
    let open = if mac.open {
        row().child(badge("Open", BadgeColor::Green, false, p, t))
    } else {
        row().child(
            Button::new("mcp-mac-open-app", format!("Open {name}"))
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(!mac.installed || checking)
                .on_press(|h: &mut H, _tx| check_mac_app(h, true))
                .build(p, t),
        )
    };

    let runs = mac.command.unwrap_or_else(|| format!("Found once {name} is installed"));
    let details = vec![
        dialog_field(
            "mcp-preset-name-field",
            ("Name", None),
            None,
            input(
                "mcp-preset-name",
                "Name",
                &setup.name,
                |h: &mut H| &mut h.settings_ui_mut().mcp.setup.as_mut().expect("setup").name,
                name,
                (false, false),
                Focus {
                    focused: setup.focused_field.as_deref() == Some("name"),
                    set: |h: &mut H, on| {
                        if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                            st.focused_field = on.then(|| "name".to_owned());
                        }
                    },
                },
                p,
                t,
            ),
            FieldLayout::Split,
            look,
        ),
        dialog_field(
            "mcp-preset-runs-field",
            ("Runs", None),
            Some(&format!("The server inside {}. Aiden runs nothing else for this connector.", app.bundle_name)),
            row().child(
                col()
                    .min_w(0.0)
                    .radius(RADII.control)
                    .fill(p.well)
                    .px(8.0)
                    .py(4.0)
                    .child(text(runs).font(t.small.mono()).color(p.text).wrap()),
            ),
            FieldLayout::Split,
            look,
        ),
    ];

    vec![
        dialog_field(
            "mcp-mac-install-field",
            (&format!("Install {name}"), None),
            Some(&found),
            install,
            FieldLayout::Split,
            look,
        ),
        dialog_field(
            "mcp-mac-open-field",
            (&format!("Open {name}"), None),
            Some(&open_copy),
            open,
            FieldLayout::Split,
            look,
        ),
        // Said in the row, not a hint: the hint's button would be the first thing the dialog focuses.
        dialog_field(
            "mcp-mac-access-field",
            ("Choose what Aiden can use", None),
            Some(&format!(
                "{} What those services return, such as messages or events, goes to the AI model you chat with.",
                app.choose_access
            )),
            el(),
            FieldLayout::Vertical,
            look,
        ),
        settings_disclosure_with(
            "mcp-preset-details",
            "Connection details",
            None,
            None,
            SettingsDisclosureExtras { variant: DisclosureVariant::Inset, ..SettingsDisclosureExtras::default() },
            setup.details_open,
            col().w_full().children(field_rows(details, p)),
            |h: &mut H| {
                if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                    st.details_open = !st.details_open;
                }
            },
            Chrome::Default,
            p,
            t,
        ),
    ]
}
