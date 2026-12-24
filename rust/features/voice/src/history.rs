//! Dictation history controls and list (`renderer/components/settings/dictation-history-settings.tsx`).

use std::collections::BTreeSet;

use aiden_icons::lucide;
use aiden_limits::dates::medium_date_time;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::{Pal, Type};
use aiden_voice::history::{
    DictationHistoryAudioPolicy, DictationHistoryItem, DictationHistoryProvider, DictationHistoryRetention,
    DictationHistoryStatus,
};
use rune::{El, col, el, icon, row, text};

/// `<Star className="fill-current" />`: lucide's star, filled.
static STAR_FILLED: rune::Icon = rune::Icon {
    name: "star-filled",
    view: 24.0,
    body: r#"<g fill="currentColor" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.123 2.123 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.123 2.123 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.122 2.122 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.122 2.122 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.122 2.122 0 0 0 1.597-1.16z"/></g>"#,
};

/// Catalog entry pair `(id, display_name)` for resolving model names in history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelDisplayEntry {
    /// Model id.
    pub id: String,
    /// Human display name.
    pub name: String,
}

/// Format the dictation history count summary (e.g. `"1 dictation · 1 starred"` or `"2 dictations"`).
#[must_use]
pub fn dictation_history_summary(items: &[DictationHistoryItem]) -> String {
    let count = items.len();
    let noun = if count == 1 { "dictation" } else { "dictations" };
    let starred = items.iter().filter(|i| i.starred).count();
    if starred > 0 { format!("{count} {noun} · {starred} starred") } else { format!("{count} {noun}") }
}

/// Resolve the display name for a history item's model id.
#[must_use]
pub fn dictation_model_name(item: &DictationHistoryItem, catalog: &[ModelDisplayEntry]) -> String {
    if let Some(id) = item.model_id.as_deref() {
        if let Some(found) = catalog.iter().find(|m| m.id == id) {
            return found.name.clone();
        }
        return match id {
            "whisper-1" => "Whisper".to_string(),
            "gpt-4o-transcribe" => "GPT-4o Transcribe".to_string(),
            "gpt-4o-mini-transcribe" => "GPT-4o mini Transcribe".to_string(),
            other => other.to_string(),
        };
    }
    String::new()
}

fn provider_display_name(provider: DictationHistoryProvider) -> &'static str {
    match provider {
        DictationHistoryProvider::Local => "On-device",
        DictationHistoryProvider::Openai => "OpenAI",
        DictationHistoryProvider::Gemini => "Gemini",
    }
}

fn format_duration(seconds: u64) -> String {
    let mins = seconds / 60;
    let secs = seconds % 60;
    format!("{mins}:{secs:02}")
}

fn retention_label(r: DictationHistoryRetention) -> &'static str {
    match r {
        DictationHistoryRetention::Off => "Off",
        DictationHistoryRetention::OneDay => "1 day",
        DictationHistoryRetention::SevenDays => "7 days",
        DictationHistoryRetention::ThirtyDays => "30 days",
        DictationHistoryRetention::NinetyDays => "90 days",
    }
}

fn audio_label(a: DictationHistoryAudioPolicy) -> &'static str {
    match a {
        DictationHistoryAudioPolicy::None => "None",
        DictationHistoryAudioPolicy::Failed => "Failed only",
        DictationHistoryAudioPolicy::All => "All",
    }
}

/// Action emitted by a dictation history list row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DictationHistoryAction {
    /// Copy transcript text.
    Copy(String),
    /// Retry failed transcription.
    Retry(String),
    /// Toggle playback of recording.
    Play(String),
    /// Toggle star state `(id, next_starred)`.
    Star(String, bool),
    /// Delete entry.
    Delete(String),
    /// "Clear all" confirmed in "Clear dictation history?" (`dictationHistoryApi.clear()`).
    /// The host clears the store, then closes the confirmation (`confirm_clear = false`) and
    /// sets `clearing = false`; on failure it toasts [`HISTORY_CLEAR_FAILED`] and keeps it open.
    ClearAll,
}

/// `clearAll`'s failure toast.
pub const HISTORY_CLEAR_FAILED: &str = "Aiden couldn’t clear dictation history.";
/// `retry`'s success toast.
pub const HISTORY_RETRY_DONE: &str = "Transcribed and copied to the clipboard.";
/// `retry`'s fallback failure toast when the error has no message.
pub const HISTORY_RETRY_FAILED: &str = "Retry failed.";

/// State for the dictation history controls and list.
#[derive(Clone, Debug)]
pub struct DictationHistoryState {
    /// Retention preference.
    pub retention: DictationHistoryRetention,
    /// Audio recording retention preference.
    pub audio: DictationHistoryAudioPolicy,
    /// Whether a preference save is in flight.
    pub saving: bool,
    /// `None` while initial read is loading; `Some(vec)` once loaded.
    pub items: Option<Vec<DictationHistoryItem>>,
    /// Entry ids currently undergoing an async operation.
    pub busy_ids: BTreeSet<String>,
    /// Entry id currently playing audio, if any.
    pub playing_id: Option<String>,
    /// Model display catalog.
    pub catalog: Vec<ModelDisplayEntry>,
    /// Whether retention dropdown is open.
    pub retention_open: bool,
    /// Whether audio dropdown is open.
    pub audio_open: bool,
    /// Whether the history drawer/view is open.
    pub history_open: bool,
    /// "Turn off dictation history?" is asking (`confirmOff`).
    pub confirm_off: bool,
    /// "Clear dictation history?" is asking (`confirmClear`).
    pub confirm_clear: bool,
    /// The clear is in flight (`clearing`): the confirmation is busy.
    pub clearing: bool,
    /// This computer's offset from UTC at a moment, for the times rows show.
    pub utc_offset_ms: fn(i64) -> i64,
}

impl Default for DictationHistoryState {
    fn default() -> Self {
        Self {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::Failed,
            saving: false,
            items: Some(Vec::new()),
            busy_ids: BTreeSet::new(),
            playing_id: None,
            catalog: Vec::new(),
            retention_open: false,
            audio_open: false,
            history_open: false,
            confirm_off: false,
            confirm_clear: false,
            clearing: false,
            utc_offset_ms: |_| 0,
        }
    }
}

/// The failed preference save (its save banner).
pub const HISTORY_SETTINGS_SAVE_FAILED: &str = "Aiden couldn’t change dictation history settings.";

#[allow(clippy::too_many_arguments)]
fn history_select<S: 'static, V: Copy + PartialEq + 'static>(
    key: &str,
    label: &str,
    value: V,
    options: &[V],
    name: fn(V) -> &'static str,
    (open, saving): (bool, bool),
    toggle: impl Fn(&mut S) + 'static,
    choose: impl Fn(&mut S, V) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let trigger_key = format!("{key}-trigger");
    let mut c = col().gap(4.0).child(
        select_trigger(&trigger_key, label, name(value), open, (SelectSize::Small, false), toggle, p, t)
            .w(176.0)
            .busy(saving),
    );
    if open {
        let mut menu = crate::with_shadows(
            col()
                .key(format!("{key}-menu"))
                .role("listbox")
                .label(label.to_owned())
                .gap(2.0)
                .padding(4.0)
                .min_w(176.0)
                .radius(aiden_theme::generated::RADII.popover)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .anchored(trigger_key, rune::Side::Bottom, rune::Align::End, 4.0)
                .raise(),
            p.elevation.popover,
        );
        for &opt in options {
            let cb = choose.clone();
            let selected = opt == value;
            let mut item = row()
                .key(format!("{key}-opt-{}", name(opt)))
                .role("option")
                .label(name(opt))
                .checked(selected)
                .focusable(true)
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .hover_fill(p.list_hover)
                .on_press(move |s: &mut S| cb(s, opt))
                .child(text(name(opt)).font(t.small).color(p.text));
            if selected {
                item = item.child(icon(&lucide::CHECK, 14.0).color(p.accent).a11y_hidden());
            }
            menu = menu.child(item);
        }
        c = c.child(menu);
    }
    c
}

/// `DictationHistoryControls`: the History group's rows. Choosing Off asks first, because it
/// deletes everything saved.
pub fn dictation_history_controls<S: 'static>(
    state: &DictationHistoryState,
    access: impl Fn(&mut S) -> &mut DictationHistoryState + Copy + 'static,
    on_retention: impl Fn(&mut S, DictationHistoryRetention) + Clone + 'static,
    on_audio: impl Fn(&mut S, DictationHistoryAudioPolicy) + Clone + 'static,
    on_open: impl Fn(&mut S) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let off = state.retention == DictationHistoryRetention::Off;
    let mut rows = Vec::new();

    let retention_choice = {
        let cb = on_retention.clone();
        move |s: &mut S, value: DictationHistoryRetention| {
            let st = access(s);
            st.retention_open = false;
            if st.saving || st.retention == value {
                return;
            }
            if value == DictationHistoryRetention::Off {
                st.confirm_off = true;
                return;
            }
            st.saving = true;
            cb(s, value);
        }
    };
    rows.push(field(
        "history-retention-field",
        "Keep dictations",
        Some(if off {
            "New dictations aren’t saved."
        } else {
            "Saved only on this device. Starred dictations stay until you delete them."
        }),
        history_select(
            "history-retention",
            "Keep dictations",
            state.retention,
            &[
                DictationHistoryRetention::Off,
                DictationHistoryRetention::OneDay,
                DictationHistoryRetention::SevenDays,
                DictationHistoryRetention::ThirtyDays,
                DictationHistoryRetention::NinetyDays,
            ],
            retention_label,
            (state.retention_open, state.saving),
            move |s: &mut S| {
                let st = access(s);
                st.retention_open = !st.retention_open;
                st.audio_open = false;
            },
            retention_choice,
            p,
            t,
        ),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    if !off {
        let audio_choice = move |s: &mut S, value: DictationHistoryAudioPolicy| {
            let st = access(s);
            st.audio_open = false;
            if st.saving || st.audio == value {
                return;
            }
            st.saving = true;
            on_audio(s, value);
        };
        rows.push(field(
            "history-audio-field",
            "Keep recordings",
            Some(
                "Failed only keeps the audio of failed dictations so you can retry them. All keeps every recording, up to 1 GB.",
            ),
            history_select(
                "history-audio",
                "Keep recordings",
                state.audio,
                &[DictationHistoryAudioPolicy::None, DictationHistoryAudioPolicy::Failed, DictationHistoryAudioPolicy::All],
                audio_label,
                (state.audio_open, state.saving),
                move |s: &mut S| {
                    let st = access(s);
                    st.audio_open = !st.audio_open;
                    st.retention_open = false;
                },
                audio_choice,
                p,
                t,
            ),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));

        let open_btn = Button::new("history-open", "Open")
            .variant(Variant::Filled)
            .size(Size::Small)
            .on_press(move |s: &mut S, _tx| {
                on_open(s);
            })
            .build(p, t);
        rows.push(field(
            "history-open-field",
            "Dictation history",
            Some("Copy, retry, play, star or delete recent dictations."),
            open_btn,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }

    field_set("dictation-history-controls", "History", None, rows, Chrome::Settings, p, t)
}

/// Render the Dictation History entry list.
pub fn dictation_history_list<S: 'static>(
    state: &DictationHistoryState,
    on_action: impl Fn(&mut S, DictationHistoryAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(items) = &state.items else {
        // Row-shaped placeholders while the first read is in flight.
        let bar = |max: f32, h: f32| {
            pulsing(el().w_full().max_w(max).h(h).radius(aiden_theme::generated::RADII.pill).fill(p.control))
        };
        return col()
            .key("history-loading")
            .role("status")
            .label("Loading dictation history")
            .gap(4.0)
            .children((0..3).map(|_| col().padding(12.0).gap(8.0).child(bar(192.0, 10.0)).child(bar(448.0, 12.0))));
    };

    if items.is_empty() {
        return col()
            .key("history-empty")
            .padding(16.0)
            .gap(4.0)
            .child(text("No dictations yet").font(t.strong_plain).color(p.text))
            .child(
                text(
                    "Dictations from the global shortcut appear here. Failed ones keep their recording so you can retry them.",
                )
                .font(t.small)
                .color(p.text2)
                .wrap(),
            );
    }

    let mut list = col().key("history-list").role("list").label("Dictation history").gap(4.0);

    for item in items {
        let busy = state.busy_ids.contains(&item.id);
        let playing = state.playing_id.as_deref() == Some(item.id.as_str());
        let model = dictation_model_name(item, &state.catalog);
        let provider = provider_display_name(item.provider);
        let at = i64::try_from(item.created_at).unwrap_or_default();
        let mut meta = medium_date_time(at, (state.utc_offset_ms)(at));
        meta.push_str(" · ");
        meta.push_str(provider);
        if !model.is_empty() {
            meta.push_str(" · ");
            meta.push_str(&model);
        }
        if item.duration_seconds > 0.0 {
            meta.push_str(" · ");
            meta.push_str(&format_duration(item.duration_seconds.round() as u64));
        }

        let failed = item.status == DictationHistoryStatus::Failed;
        let words = if failed { item.raw_text.clone().unwrap_or_default() } else { item.text.clone() };
        let mut head = row().items_center().gap(8.0).grow(1.0).min_w(0.0);
        if failed {
            head = head.child(aiden_ui::components::text::badge(
                "Failed",
                aiden_ui::components::text::BadgeColor::Red,
                false,
                p,
                t,
            ));
        }
        head = head.child(text(meta).font(t.small).color(p.text2).wrap());

        // React `RowAction`: transparent small icon-only buttons, labelled for assistive tech and
        // named again on hover.
        let mut actions = row().items_center();
        let action = |name: &str, [label, hint]: [&str; 2], glyph: &'static rune::Icon, act: DictationHistoryAction| {
            let cb = on_action.clone();
            Button::new(format!("hist-{name}-{}", item.id), label.to_owned())
                .icon(glyph)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                // `text-secondary hover:text-primary`; a kept entry's star is primary.
                .tint(if matches!(act, DictationHistoryAction::Star(_, false)) { p.text } else { p.text2 })
                .hover_tint(p.text)
                .disabled(busy && !matches!(act, DictationHistoryAction::Copy(_) | DictationHistoryAction::Play(_)))
                .on_press(move |s: &mut S, _tx| cb(s, act.clone()))
                .build(p, t)
                .help(hint.to_owned())
        };
        let id = || item.id.clone();
        if !words.is_empty() {
            actions =
                actions.child(action("copy", ["Copy text"; 2], &lucide::COPY, DictationHistoryAction::Copy(id())));
        }
        if item.audio.is_some() {
            let play = if playing { "Stop playback" } else { "Play recording" };
            let glyph = if playing { &lucide::PAUSE } else { &lucide::PLAY };
            actions = actions
                .child(action(
                    "retry",
                    ["Retry transcription", "Transcribe again and copy"],
                    &lucide::ROTATE_CCW,
                    DictationHistoryAction::Retry(id()),
                ))
                .child(action("play", [play; 2], glyph, DictationHistoryAction::Play(id())));
        }
        let star = if item.starred { ["Unstar"; 2] } else { ["Star", "Star to keep it until you delete it"] };
        let glyph = if item.starred { &STAR_FILLED } else { &lucide::STAR };
        actions = actions
            .child(action("star", star, glyph, DictationHistoryAction::Star(id(), !item.starred)).checked(item.starred))
            .child(action("del", ["Delete"; 2], &lucide::TRASH_2, DictationHistoryAction::Delete(id())));

        let mut row_el = col()
            .key(format!("history-item-{}", item.id))
            .role("listitem")
            .busy(busy)
            .gap(4.0)
            .pl(12.0)
            .pr(6.0)
            .py(8.0)
            .radius(aiden_theme::generated::RADII.control)
            .hover_fill(p.list_hover)
            .child(row().items_center().gap(12.0).child(head).child(el().grow(1.0)).child(actions));
        if !words.is_empty() {
            row_el = row_el.child(text(words.clone()).font(t.small).color(p.text).max_lines(3).wrap().selectable(true));
        }
        if failed && let Some(err) = &item.error {
            row_el = row_el.child(
                text(err.clone()).font(t.small).color(p.status(aiden_ui::pal::Tone::Red).ink).max_lines(2).wrap(),
            );
        }

        list = list.child(row_el);
    }

    list
}
