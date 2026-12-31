//! The Settings page story: `SettingsCases` of `renderer/component-sink/component-sink.tsx`.

use aiden_icons::lucide;
use aiden_ui::components::button::{Size, Variant as ButtonVariant};
use aiden_ui::components::controls::{self, Choice};
use aiden_ui::components::field::{self, Density};
use aiden_ui::components::overlay;
use aiden_ui::components::settings::{self, Chrome, FieldLayout};
use aiden_ui::components::settings_subpage::{SettingsSubpage, SubpageBack};
use aiden_ui::components::text::{self, BadgeColor, Ink, Step};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, row};

use super::{SinkState, btn, dim, inline_metadata, no_focus, sink_motion, stack};
use crate::page::WORST;

pub(super) fn settings_page(s: &SinkState, p: &Pal, t: &Type) -> El {
    let chrome = Chrome::Settings;
    let group = settings::field_set_with(
        "group",
        "Group",
        settings::FieldSetHead {
            hint: Some(overlay::info_hint_trigger("group-hint", "this group", false, p)),
            action: Some(
                btn("group-action", "Group action").size(Size::Small).variant(ButtonVariant::Muted).build(p, t),
            ),
        },
        None,
        vec![
            settings::field(
                "trailing-switch",
                "Trailing switch",
                Some("A row with a direct switch keeps it on the right."),
                controls::switch("trailing-switch-control", "Trailing switch", true, |_: &mut SinkState| {}, p),
                FieldLayout::Trailing,
                chrome,
                p,
                t,
            ),
            settings::field_with(
                "text-field",
                "Text field",
                Some(overlay::info_hint_trigger("text-field-hint", "text field", false, p)),
                None,
                field::input(
                    "text-field-input",
                    "Text field",
                    &s.settings_text,
                    |s: &mut SinkState| &mut s.settings_text,
                    s.page.pick("Value", WORST.long_model),
                    (false, false),
                    no_focus(),
                    p,
                    t,
                ),
                FieldLayout::Split,
                chrome,
                p,
                t,
            ),
            settings::field(
                "disabled-row",
                "Disabled row",
                Some("Controls show their disabled state."),
                dim(controls::switch("disabled-row-control", "Disabled row", false, |_: &mut SinkState| {}, p)),
                FieldLayout::Trailing,
                chrome,
                p,
                t,
            ),
            settings::field(
                "vertical-row",
                "Vertical row",
                Some("Editors and lists stack under the label."),
                field::textarea(
                    "vertical-row-input",
                    "Vertical row",
                    &s.settings_notes,
                    |s: &mut SinkState| &mut s.settings_notes,
                    "Notes",
                    (false, false),
                    Density::Default,
                    no_focus(),
                    p,
                    t,
                ),
                FieldLayout::Vertical,
                chrome,
                p,
                t,
            ),
        ],
        chrome,
        p,
        t,
    );
    let row_buttons = settings::field_set(
        "row-buttons",
        "Interactive row buttons",
        None,
        vec![
            settings::field_row_button(
                "workspace-memory",
                Some(rune::icon(&aiden_icons::MEMORY_CARD, 16.0)),
                s.page.pick("Workspace memory", WORST.long_name),
                Some(s.page.pick("Inset focus ring and flush row hover inside a grouped card.", WORST.long_path)),
                Some((
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(text::badge("Active", BadgeColor::Green, true, p, t))
                        .child(text::glyph(&lucide::CHEVRON_RIGHT, 16.0, p.text3).a11y_hidden()),
                    "Active",
                )),
                |_: &mut SinkState| {},
                p,
                t,
            ),
            dim(settings::field_row_button(
                "disabled-row-button",
                Some(rune::icon(&lucide::FLASK_CONICAL, 16.0)),
                "Disabled row button",
                Some("Disabled rows dim cleanly without losing layout."),
                None,
                |_: &mut SinkState| {},
                p,
                t,
            )),
        ],
        chrome,
        p,
        t,
    );
    let fold = |key: &str, title: &str, summary: &str, badge: Option<(&str, BadgeColor)>, i: usize, body: El| {
        settings::settings_disclosure(
            key,
            title,
            Some(summary),
            badge,
            s.folds[i],
            body,
            move |s: &mut SinkState| s.folds[i] = !s.folds[i],
            Chrome::Settings,
            p,
            t,
        )
    };
    let subpage = SettingsSubpage {
        key: "subpage".into(),
        back: SubpageBack {
            key: "subpage-back",
            label: "Back to Settings",
            name: None,
            on_press: Box::new(|_: &mut SinkState, _: &mut Tx| {}),
        },
        heading_key: "subpage-heading",
        title: "Subpage detail",
        description: "Drill-down subpages replace the parent page heading and tab strip with a single h1.",
        truncate: false,
        leading: None,
        meta: None,
        action: Some(
            btn("subpage-action", "Subpage action").size(Size::Small).variant(ButtonVariant::Muted).build(p, t),
        ),
        gap: 24.0,
    }
    .build(
        vec![settings::field_set(
            "subpage-group",
            "Subpage group",
            None,
            vec![settings::field(
                "subpage-row",
                "Subpage row",
                Some("Grouped rows inside a subpage."),
                controls::switch("subpage-row-control", "Subpage row", true, |_: &mut SinkState| {}, p),
                FieldLayout::Trailing,
                chrome,
                p,
                t,
            )],
            chrome,
            p,
            t,
        )],
        &sink_motion(s),
        p,
        t,
    );
    stack(
        24.0,
        vec![
            col().gap(4.0).children([
                text::heading(s.page.pick("Settings page", "Narrow 360px Settings container"), 1, Step::Heading1, p, t),
                text::styled(
                    s.page.pick("The shared heading, grouped cards, rows and folds.", WORST.long_path),
                    Step::Regular,
                    Ink::Secondary,
                    p,
                    t,
                ),
            ]),
            // `SettingsPageTabs` for the first tabbed page (Models & Providers), as the React sink picks it.
            controls::tabs(
                "models-tabs",
                "Models & Providers",
                &[
                    Choice::new("providers", "Providers"),
                    Choice::new("agentslider", "Agent Slider"),
                    Choice::new("compaction", "Context & Limits"),
                ],
                "providers",
                |_: &mut SinkState, _: &str| {},
                p,
                t,
            ),
            col().role("tabpanel").label("Providers").child(inline_metadata("Panel for providers", p, t)),
            group,
            row_buttons,
            fold(
                "folded-group",
                "Folded group",
                "Two reference rows inside",
                None,
                0,
                settings::field(
                    "inside-fold",
                    "Inside the fold",
                    None,
                    btn("fold-action", "Action").size(Size::Small).build(p, t),
                    FieldLayout::Trailing,
                    chrome,
                    p,
                    t,
                ),
            ),
            fold(
                "badge-fold",
                "Fold with a badge",
                "Opens by default",
                Some(("Needs attention", BadgeColor::Warning)),
                1,
                settings::field(
                    "visible-row",
                    "Visible row",
                    None,
                    controls::switch("visible-row-control", "Visible row", false, |_: &mut SinkState| {}, p),
                    FieldLayout::Trailing,
                    chrome,
                    p,
                    t,
                ),
            ),
            col().mt(8.0).child(subpage),
        ],
    )
}
