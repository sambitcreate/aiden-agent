//! On-device engine settings (`renderer/components/settings/local-voice-settings.tsx`): engine
//! status, the active model and its faster build, the model manager, Load in advance, Free
//! memory when idle and Trim silence.

use aiden_icons::lucide;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::settings::{Chrome, DisclosureOpenState, FieldLayout, field, field_set, settings_disclosure};
use aiden_ui::components::text::{BadgeColor, badge, callout};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{El, col, el, icon, row, text, text_input};

/// `motion-safe:animate-spin`: one linear turn a second (held still under Reduce Motion).
const SPIN: &[rune::Beat] = &[
    rune::Beat::new(0.0).rotate(0.0).easing(rune::Easing::LINEAR),
    rune::Beat::new(1.0).rotate(std::f32::consts::TAU).easing(rune::Easing::LINEAR),
];

/// One local voice model the host lists (`localModels:list`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalVoiceModelView {
    /// Catalog id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Catalog description.
    pub description: String,
    /// Size label (e.g. `"487 MB"`).
    pub size_label: String,
    /// Whether installed on disk.
    pub installed: bool,
    /// Whether recommended for this host.
    pub recommended: bool,
    /// `languagesLabel` (e.g. `"English"` or `"25 languages"`).
    pub languages_label: String,
    /// `accuracy` as a 0..=100 meter.
    pub accuracy_percent: u8,
    /// `speed` as a 0..=100 meter.
    pub speed_percent: u8,
    /// `capabilities.autoDetect`.
    pub auto_detect: bool,
    /// `capabilities.translateToEnglish`.
    pub translate: bool,
    /// `license.name`.
    pub license_name: String,
    /// `license.attribution`, when the licence requires one.
    pub license_attribution: Option<String>,
}

impl LocalVoiceModelView {
    /// The `localModels:list` row for a catalog model (`listLocalSpeechModels`).
    #[must_use]
    pub fn from_spec(
        spec: &aiden_voice::local_speech::catalog::SpeechModelSpec,
        installed: bool,
        recommended: bool,
    ) -> Self {
        let percent = |v: f64| (v * 100.0).round().clamp(0.0, 100.0) as u8;
        Self {
            id: spec.id.to_owned(),
            name: spec.name.to_owned(),
            description: spec.description.to_owned(),
            size_label: aiden_voice::local_speech::catalog::format_size_label(spec.archive.bytes),
            installed,
            recommended,
            languages_label: aiden_voice::local_speech::catalog::languages_label(spec.languages),
            accuracy_percent: percent(spec.accuracy),
            speed_percent: percent(spec.speed),
            auto_detect: spec.capabilities.auto_detect,
            translate: spec.capabilities.translate_to_english,
            license_name: spec.license.name.to_owned(),
            license_attribution: spec.license.attribution.map(str::to_owned),
        }
    }
}

/// `ModelDownloadProgress.phase`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelDownloadPhase {
    /// Streaming bytes.
    #[default]
    Download,
    /// Checking the SHA-256.
    Verify,
    /// Unpacking or staging the files.
    Extract,
}

impl ModelDownloadPhase {
    /// `PHASE_LABEL`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Download => "Downloading…",
            Self::Verify => "Verifying…",
            Self::Extract => "Installing…",
        }
    }
}

/// `localModels:progress` for one model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelDownloadProgressView {
    /// `percentage` (download 0–90, verify 90, extract 90–100).
    pub percentage: u8,
    /// `phase`.
    pub phase: ModelDownloadPhase,
}

/// Action emitted by [`local_voice_settings_view`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalVoiceAction {
    /// Save `localVoiceModel`.
    SelectModel(String),
    /// Download a model (manual user action only).
    DownloadModel {
        /// Catalog id to download.
        model_id: String,
        /// Whether to choose the model once it lands (a chosen model follows its faster build).
        select_after: bool,
    },
    /// Delete an installed model (after "Delete this model?").
    DeleteModel(String),
    /// Cancel a running download (`localVoice:cancelDownload`); the partial file stays for resume.
    CancelDownload(String),
    /// Save `voiceTrimSilence`.
    SetTrimSilence(bool),
    /// Save `localVoicePreload`.
    SetPreload(bool),
    /// Save `localVoiceIdleUnloadMinutes`.
    SetIdleUnloadMinutes(u32),
}

/// `LOCAL_VOICE_IDLE_UNLOAD_CHOICES`.
pub const IDLE_UNLOAD_CHOICES: [u32; 7] = [0, 2, 5, 10, 15, 30, 60];
/// `DEFAULT_LOCAL_VOICE_IDLE_UNLOAD_MINUTES`.
pub const DEFAULT_IDLE_UNLOAD_MINUTES: u32 = 10;
/// `FASTER_MODEL`: faster builds of a model that only some hosts list.
const FASTER_MODEL: [(&str, &str); 1] = [("parakeet-v3", "parakeet-v3-metal")];

/// State for the On-device engine section.
#[derive(Clone, Debug)]
pub struct LocalVoiceSettingsState {
    /// The saved `localVoiceModel` (`None` = automatic).
    pub selected_model_id: Option<String>,
    /// The host's catalog (`localModels:list`).
    pub models: Vec<LocalVoiceModelView>,
    /// `localVoice:status`: `None` when the engine is ready, else its error.
    pub engine_error: Option<String>,
    /// The status query is still loading (`status.isLoading`): "Checking…".
    pub engine_checking: bool,
    /// `voiceTrimSilence` (default on).
    pub trim_silence: bool,
    /// `localVoicePreload` (default on).
    pub preload: bool,
    /// `localVoiceIdleUnloadMinutes` (default 10, 0 = never).
    pub idle_unload_minutes: u32,
    /// Model ids downloading now.
    pub downloading: Vec<String>,
    /// Whether the model manager replaces the section.
    pub manager_open: bool,
    /// Whether the idle-unload select is open.
    pub idle_open: bool,
    /// The manager's search (`query`).
    pub query: rune::TextEdit,
    /// `progress`: the latest `localModels:progress` per downloading model.
    pub progress: std::collections::BTreeMap<String, ModelDownloadProgressView>,
    /// `deletingModel`: the model "Delete this model?" asks about.
    pub confirm_delete: Option<String>,
    /// `busy[id] === "delete"`: models whose delete is still running (Delete shows a spinner).
    pub deleting: Vec<String>,
    /// Disclosure fold for "Engine performance" (`#1136`).
    pub performance_fold: DisclosureOpenState,
}

impl Default for LocalVoiceSettingsState {
    fn default() -> Self {
        Self {
            selected_model_id: None,
            models: Vec::new(),
            engine_error: None,
            engine_checking: false,
            trim_silence: true,
            preload: true,
            idle_unload_minutes: DEFAULT_IDLE_UNLOAD_MINUTES,
            downloading: Vec::new(),
            manager_open: false,
            idle_open: false,
            query: rune::TextEdit::default(),
            progress: std::collections::BTreeMap::new(),
            confirm_delete: None,
            deleting: Vec::new(),
            performance_fold: DisclosureOpenState::default(),
        }
    }
}

impl LocalVoiceSettingsState {
    fn installed(&self) -> impl Iterator<Item = &LocalVoiceModelView> {
        self.models.iter().filter(|m| m.installed)
    }

    /// The explicitly chosen installed model.
    #[must_use]
    pub fn active(&self) -> Option<&LocalVoiceModelView> {
        let id = self.selected_model_id.as_deref()?;
        self.installed().find(|m| m.id == id)
    }

    /// With no usable choice, dictation falls back to the first installed model.
    #[must_use]
    pub fn fallback(&self) -> Option<&LocalVoiceModelView> {
        if self.active().is_some() {
            return None;
        }
        self.installed().next()
    }

    /// The model dictation uses now.
    #[must_use]
    pub fn in_use(&self) -> Option<&LocalVoiceModelView> {
        self.active().or_else(|| self.fallback())
    }

    /// The faster build of the model in use, when this host lists it and it is not downloaded.
    #[must_use]
    pub fn faster(&self) -> Option<&LocalVoiceModelView> {
        let in_use = self.in_use()?;
        let (_, faster_id) = FASTER_MODEL.iter().find(|(from, _)| *from == in_use.id)?;
        self.models.iter().find(|m| m.id == *faster_id && !m.installed)
    }

    /// The Active model row's value.
    #[must_use]
    pub fn active_model_label(&self) -> String {
        match (self.active(), self.fallback()) {
            (Some(m), _) => m.name.clone(),
            (None, Some(f)) => format!("{} (automatic)", f.name),
            (None, None) => "None selected".to_owned(),
        }
    }
}

/// `idleUnloadLabel`.
#[must_use]
pub fn idle_unload_label(minutes: u32) -> String {
    match minutes {
        0 => "Never".to_owned(),
        60 => "After 1 hour".to_owned(),
        m => format!("After {m} minutes"),
    }
}

/// Render the On-device engine section (`LocalVoiceSettings`), or the model manager.
#[allow(clippy::too_many_lines)]
pub fn local_voice_settings_view<S: 'static>(
    state: &LocalVoiceSettingsState,
    access: impl Fn(&mut S) -> &mut LocalVoiceSettingsState + Copy + 'static,
    on_action: impl Fn(&mut S, LocalVoiceAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    if state.manager_open {
        return model_manager_view(state, access, on_action, p, t);
    }
    let mut rows = Vec::new();

    // EngineStatus.
    match &state.engine_error {
        _ if state.engine_checking => rows.push(field(
            "local-engine-field",
            "Engine",
            Some("Checking the bundled on-device transcription engine."),
            badge("Checking…", BadgeColor::Gray, false, p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        )),
        None => rows.push(field(
            "local-engine-field",
            "Engine",
            Some("Transcription runs locally after you download a speech model."),
            badge("Ready", BadgeColor::Green, false, p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        )),
        Some(error) => rows.push(col().key("local-engine-unavailable").padding(16.0).child(callout(
            "On-device engine unavailable",
            Some(error.clone()),
            Some(Tone::Red),
            p,
            t,
        ))),
    }

    // ActiveModel.
    if state.installed().next().is_none() {
        rows.push(col().key("local-no-models").px(16.0).py(12.0).child(callout(
            "No on-device models yet. Download one to start transcribing locally.",
            None,
            Some(Tone::Accent),
            p,
            t,
        )));
    } else {
        rows.push(field(
            "local-active-model-field",
            "Active model",
            Some("Used when you dictate with the on-device provider."),
            text(state.active_model_label()).font(t.small_strong).color(p.text),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    if let Some(faster) = state.faster() {
        let control = if state.downloading.contains(&faster.id) {
            text("Downloading…").font(t.small).color(p.text2)
        } else {
            let id = faster.id.clone();
            let select_after = state.active().is_some();
            let cb = on_action.clone();
            Button::new("local-download-metal", "Download and Use")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| {
                    access(s).downloading.push(id.clone());
                    cb(s, LocalVoiceAction::DownloadModel { model_id: id.clone(), select_after });
                })
                .build(p, t)
        };
        rows.push(field(
            "local-faster-field",
            "Faster on this Mac",
            Some(&format!("{} {} download.", faster.description, faster.size_label)),
            control,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    rows.push(field(
        "local-models-field",
        "Models",
        Some("Download, remove, and choose your on-device transcription model."),
        Button::new("local-manage-models", "Manage Models")
            .icon(&lucide::SETTINGS_2)
            .variant(Variant::Filled)
            .size(Size::Small)
            .on_press(move |s: &mut S, _tx| access(s).manager_open = true)
            .build(p, t),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    // Engine performance fold (`#1136`): Load in advance, Free memory when idle, Trim silence.
    let mut perf_rows = Vec::new();

    // LoadInAdvance.
    let cb_pre = on_action.clone();
    perf_rows.push(field(
        "local-preload-field",
        "Load in advance",
        Some(
            "Loads the model when Aiden starts and when you choose one, so the first dictation starts instantly. Off loads it when you start dictating.",
        ),
        switch(
            "switch-local-preload",
            "Load in advance",
            state.preload,
            move |s: &mut S| {
                let st = access(s);
                st.preload = !st.preload;
                let next = st.preload;
                cb_pre(s, LocalVoiceAction::SetPreload(next));
            },
            p,
        ),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    // IdleUnload.
    let minutes = state.idle_unload_minutes;
    let mut choices = IDLE_UNLOAD_CHOICES.to_vec();
    if !choices.contains(&minutes) {
        choices.push(minutes);
        choices.sort_unstable();
    }
    let mut idle = col().gap(4.0).child(select_trigger(
        "local-idle-unload-trigger",
        "Unload the on-device model",
        &idle_unload_label(minutes),
        state.idle_open,
        (SelectSize::Small, false),
        move |s: &mut S| {
            let st = access(s);
            st.idle_open = !st.idle_open;
        },
        p,
        t,
    ));
    if state.idle_open {
        let mut menu = crate::with_shadows(
            col()
                .key("local-idle-menu")
                .role("listbox")
                .label("Unload the on-device model")
                .gap(2.0)
                .padding(4.0)
                .min_w(160.0)
                .radius(aiden_theme::generated::RADII.popover)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .anchored("local-idle-unload-trigger".to_owned(), rune::Side::Bottom, rune::Align::End, 4.0)
                .raise(),
            p.elevation.popover,
        );
        for choice in choices {
            let cb = on_action.clone();
            let selected = choice == minutes;
            let mut opt = row()
                .key(format!("idle-opt-{choice}"))
                .role("option")
                .label(idle_unload_label(choice))
                .checked(selected)
                .focusable(true)
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .hover_fill(p.list_hover)
                .on_press(move |s: &mut S| {
                    let st = access(s);
                    st.idle_unload_minutes = choice;
                    st.idle_open = false;
                    cb(s, LocalVoiceAction::SetIdleUnloadMinutes(choice));
                })
                .child(text(idle_unload_label(choice)).font(t.small).color(p.text));
            if selected {
                opt = opt.child(icon(&lucide::CHECK, 14.0).color(p.accent).a11y_hidden());
            }
            menu = menu.child(opt);
        }
        idle = idle.child(menu);
    }
    perf_rows.push(field(
        "local-idle-unload-field",
        "Free memory when idle",
        Some(if minutes == 0 {
            "The model stays loaded after first use for the fastest start. It is loaded again automatically when you dictate."
        } else {
            "Unloads the model after this long without dictation. It is loaded again automatically when you press the shortcut or start the mic."
        }),
        idle,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    // TrimSilence.
    let cb_trim = on_action;
    perf_rows.push(field(
        "local-trim-silence-field",
        "Trim silence",
        Some("Skips silence and splits long recordings so every model can transcribe them."),
        switch(
            "switch-trim-silence",
            "Trim silence",
            state.trim_silence,
            move |s: &mut S| {
                let st = access(s);
                st.trim_silence = !st.trim_silence;
                let next = st.trim_silence;
                cb_trim(s, LocalVoiceAction::SetTrimSilence(next));
            },
            p,
        ),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    let perf_summary = format!(
        "Load in advance {} · Idle unload: {} · Trim silence {}",
        if state.preload { "on" } else { "off" },
        idle_unload_label(minutes),
        if state.trim_silence { "on" } else { "off" },
    );
    let perf_open = state.performance_fold.is_open(false, false);

    col()
        .key("local-voice-root")
        .w_full()
        .child(field_set("local-voice-settings", "On-device engine", None, rows, Chrome::Settings, p, t))
        .child(settings_disclosure(
            "local-voice-performance-fold",
            "Engine performance",
            Some(&perf_summary),
            None,
            perf_open,
            col().w_full().children(perf_rows),
            move |s: &mut S| {
                access(s).performance_fold.toggle(false, false);
            },
            Chrome::Settings,
            p,
            t,
        ))
}

/// `Meter`: a tertiary label right-aligned in 56 pt, then a 6 pt bar on the well.
fn meter(key: String, label: &'static str, percent: u8, p: &Pal, t: &Type) -> El {
    row().items_center().gap(8.0).child(text(label).font(t.small).color(p.text3).w(56.0).align(rune::Align::End)).child(
        el().key(key.clone())
            .role("progressbar")
            .label(label)
            .range_value(f64::from(percent), 0.0, 100.0)
            .grow(1.0)
            .h(6.0)
            .circle()
            .fill(p.well)
            .clip_rounded(aiden_theme::generated::RADII.pill)
            .child(el().h(6.0).circle().fill(p.accent).w_frac(f32::from(percent) / 100.0)),
    )
}

/// `DownloadProgress`: the bar named for its phase, then the phase (and the percentage while
/// downloading).
fn download_progress(id: &str, progress: ModelDownloadProgressView, p: &Pal, t: &Type) -> El {
    let label = progress.phase.label();
    let caption = if progress.phase == ModelDownloadPhase::Download {
        format!("{label} {}%", progress.percentage)
    } else {
        label.to_owned()
    };
    col()
        .gap(4.0)
        .child(
            el().key(format!("model-progress-{id}"))
                .role("progressbar")
                .label(label)
                .range_value(f64::from(progress.percentage.min(100)), 0.0, 100.0)
                .w_full()
                .h(6.0)
                .circle()
                .fill(p.well)
                .clip_rounded(aiden_theme::generated::RADII.pill)
                .child(el().h(6.0).circle().fill(p.accent).w_frac(f32::from(progress.percentage.min(100)) / 100.0)),
        )
        .child(text(caption).key(format!("model-progress-label-{id}")).font(t.small).color(p.text3))
}

/// `ModelManagerView`: Back, the heading, the search, then Downloaded Models and Available to
/// Download as cards (name, Active / Recommended, description, languages · size, accuracy and
/// speed meters, capability chips, Use / Delete / Download / Cancel, the licence, progress).
#[allow(clippy::too_many_lines, reason = "one view, as the React component")]
fn model_manager_view<S: 'static>(
    state: &LocalVoiceSettingsState,
    access: impl Fn(&mut S) -> &mut LocalVoiceSettingsState + Copy + 'static,
    on_action: impl Fn(&mut S, LocalVoiceAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let active_id = state.selected_model_id.clone().unwrap_or_default();
    let card = |model: &LocalVoiceModelView| {
        let active = model.id == active_id;
        let downloading = state.downloading.contains(&model.id);
        let mut actions = row().items_center().gap(8.0);
        if downloading {
            let cb = on_action.clone();
            let id = model.id.clone();
            actions = actions.child(
                Button::new(format!("model-cancel-{}", model.id), "Cancel")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _tx| cb(s, LocalVoiceAction::CancelDownload(id.clone())))
                    .build(p, t),
            );
        } else if model.installed {
            if !active {
                let cb = on_action.clone();
                let id = model.id.clone();
                actions = actions.child(
                    Button::new(format!("model-use-{}", model.id), "Use")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| {
                            access(s).selected_model_id = Some(id.clone());
                            cb(s, LocalVoiceAction::SelectModel(id.clone()));
                        })
                        .build(p, t),
                );
            }
            let id = model.id.clone();
            let deleting = state.deleting.contains(&model.id);
            let delete = Button::new(format!("model-delete-{}", model.id), format!("Delete {}", model.name))
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(deleting)
                .on_press(move |s: &mut S, _tx| access(s).confirm_delete = Some(id.clone()));
            // `busy === "delete"`: a spinning Loader2 while the delete runs; Trash2 in
            // `text-status-red` otherwise.
            actions = actions.child(if deleting {
                delete.build(p, t).busy(true).child(
                    icon(&lucide::LOADER_CIRCLE, 16.0)
                        .key(format!("model-delete-{}-spinner", model.id))
                        .color(p.text)
                        .sequence(rune::Sequence::new(SPIN).repeating()),
                )
            } else {
                delete.icon(&lucide::TRASH_2).tint(p.status(Tone::Red).ink).build(p, t)
            });
        } else {
            let cb = on_action.clone();
            let id = model.id.clone();
            actions = actions.child(
                Button::new(format!("model-download-{}", model.id), "Download")
                    .icon(&lucide::DOWNLOAD)
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _tx| {
                        let st = access(s);
                        if !st.downloading.contains(&id) {
                            st.downloading.push(id.clone());
                        }
                        st.progress.insert(id.clone(), ModelDownloadProgressView::default());
                        cb(s, LocalVoiceAction::DownloadModel { model_id: id.clone(), select_after: false });
                    })
                    .build(p, t),
            );
        }

        let mut title = row()
            .gap(8.0)
            .items_center()
            .flex_wrap()
            .child(text(model.name.clone()).font(t.small_strong).color(p.text));
        if active {
            title = title.child(aiden_ui::components::text::badge_icon(
                "Active",
                Some(&lucide::CHECK),
                BadgeColor::Green,
                false,
                p,
                t,
            ));
        }
        if model.recommended && !model.installed {
            title = title.child(badge("Recommended", BadgeColor::Blue, false, p, t));
        }
        let head = row()
            .items_start()
            .justify_between()
            .gap(12.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(title)
                    .child(text(model.description.clone()).font(t.small).color(p.text3).wrap())
                    .child(
                        row().mt(4.0).gap(4.0).items_center().child(icon(&lucide::GLOBE, 14.0).color(p.text3)).child(
                            text(format!("{} · {}", model.languages_label, model.size_label))
                                .font(t.small)
                                .color(p.text2)
                                .wrap()
                                .min_w(0.0),
                        ),
                    ),
            )
            .child(
                col()
                    .w(144.0)
                    .gap(4.0)
                    .child(meter(format!("model-accuracy-{}", model.id), "accuracy", model.accuracy_percent, p, t))
                    .child(meter(format!("model-speed-{}", model.id), "speed", model.speed_percent, p, t)),
            );
        let mut chips = row().items_center().gap(6.0).flex_wrap().min_w(0.0);
        if model.auto_detect {
            chips = chips.child(badge("Auto-detect", BadgeColor::Gray, false, p, t));
        }
        if model.translate {
            chips = chips.child(badge("Translate", BadgeColor::Gray, false, p, t));
        }
        let licence = match &model.license_attribution {
            Some(attribution) => format!("License: {} — {attribution}", model.license_name),
            None => format!("License: {}", model.license_name),
        };
        let mut card = col()
            .key(format!("model-row-{}", model.id))
            .role("group")
            .label(model.name.clone())
            .gap(10.0)
            .padding(12.0)
            // `.settings-page .settings-card`: radius 16, the 72% popover fill and control
            // elevation; the active model uses `bg-list-selection`.
            .radius(aiden_theme::generated::SETTINGS.card_radius)
            .fill(if active { p.list_selection } else { aiden_ui::components::settings::settings_card_fill(p) })
            .child(head)
            .child(aiden_ui::components::text::separator(p))
            .child(row().items_center().justify_between().gap(12.0).child(chips).child(actions))
            .child(text(licence).font(t.small).color(p.text3).wrap());
        if downloading {
            card = card.child(download_progress(
                &model.id,
                state.progress.get(&model.id).copied().unwrap_or_default(),
                p,
                t,
            ));
        }
        for shadow in p.elevation.control {
            card = card.box_shadow(aiden_ui::pal::to_shadow(shadow));
        }
        card
    };

    let query = state.query.text.trim().to_lowercase();
    let filtered: Vec<&LocalVoiceModelView> = state
        .models
        .iter()
        .filter(|m| {
            query.is_empty() || m.name.to_lowercase().contains(&query) || m.description.to_lowercase().contains(&query)
        })
        .collect();
    let downloaded: Vec<&LocalVoiceModelView> = filtered.iter().copied().filter(|m| m.installed).collect();
    let available: Vec<&LocalVoiceModelView> = filtered.iter().copied().filter(|m| !m.installed).collect();

    // `ListSearchField noun="models" fullWidth clearable`.
    let mut search = row()
        .key("local-models-search")
        .items_center()
        .w_full()
        .min_h(32.0)
        .radius(aiden_theme::generated::RADII.control)
        .fill(p.input)
        .hover_fill(p.control)
        .focus_within_flat()
        .px(10.0)
        .py(4.0)
        .gap(8.0)
        .child(icon(&lucide::SEARCH, 16.0).color(p.text3))
        .child(
            text_input(&state.query, t.regular)
                .key("local-models-search-input")
                .role("searchbox")
                .label("Search models")
                .single_line()
                .placeholder("Search models by name…", p.text2)
                .caret(p.text, p.list_selection)
                .color(p.text)
                .no_focus_ring()
                .grow(1.0)
                .on_edit(move |s: &mut S| &mut access(s).query),
        );
    if !state.query.text.is_empty() {
        search = search.child(
            el().key("local-models-search-clear")
                .role("button")
                .label("Clear models search")
                .focusable(true)
                .size(20.0, 20.0)
                .items_center()
                .justify_center()
                .circle()
                .hover_fill(p.control_hover)
                .focus_default(p)
                .child(icon(&lucide::X, 14.0).color(p.text3))
                .on_press(move |s: &mut S, tx: &mut rune::Tx| {
                    access(s).query.clear();
                    tx.focus("local-models-search-input".to_owned(), false);
                }),
        );
    }

    let mut page = col()
        .key("local-models-list")
        .gap(16.0)
        .px(16.0)
        .py(8.0)
        .child(
            row().child(
                Button::new("local-models-back", "Back")
                    .icon(&lucide::CHEVRON_LEFT)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _tx| access(s).manager_open = false)
                    .build(p, t),
            ),
        )
        .child(
            col()
                .gap(4.0)
                .child(text("Transcription models").role("heading").level(1).font(t.heading1).color(p.text))
                .child(
                    text(
                        "Download and manage on-device models. Everything runs locally — no audio leaves your device.",
                    )
                    .font(t.small)
                    .color(p.text3)
                    .wrap(),
                ),
        )
        .child(search);
    for (heading, models) in [("Downloaded Models", downloaded), ("Available to Download", available)] {
        if models.is_empty() {
            continue;
        }
        let mut section = col().gap(8.0).child(text(heading).font(t.small_strong).color(p.text2));
        for model in models {
            section = section.child(card(model));
        }
        page = page.child(section);
    }
    if filtered.is_empty() {
        let message = if query.is_empty() {
            "No transcription models are available.".to_owned()
        } else {
            format!("No models match “{}”.", state.query.text)
        };
        page = page.child(text(message).key("local-models-empty").font(t.small).color(p.text3));
    }
    if let Some(model) = state.confirm_delete.as_ref().and_then(|id| state.models.iter().find(|m| &m.id == id)) {
        let id = model.id.clone();
        let cb = on_action;
        let dialog_card = crate::with_shadows(
            col()
                .key("model-delete-dialog")
                .role("alertdialog")
                .label("Delete this model?")
                .w(420.0)
                .max_w(460.0)
                .px(20.0)
                .py(16.0)
                .radius(aiden_theme::generated::RADII.dialog)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .child(text("Delete this model?").font(t.strong_plain).color(p.text))
                .child(
                    text(format!(
                        "“{}” will be removed from this device. You can download it again later.",
                        model.name
                    ))
                    .font(t.small)
                    .color(p.text2)
                    .mt(4.0)
                    .wrap(),
                )
                .child(
                    row()
                        .gap(8.0)
                        .mt(14.0)
                        .justify_end()
                        .child(
                            Button::new("model-delete-cancel", "Cancel")
                                .variant(Variant::Filled)
                                .size(Size::Small)
                                .on_press(move |s: &mut S, _tx| access(s).confirm_delete = None)
                                .build(p, t),
                        )
                        .child(
                            Button::new("model-delete-confirm", "Delete")
                                .variant(Variant::Destructive)
                                .size(Size::Small)
                                .on_press(move |s: &mut S, _tx| {
                                    access(s).confirm_delete = None;
                                    cb(s, LocalVoiceAction::DeleteModel(id.clone()));
                                })
                                .build(p, t),
                        ),
                ),
            p.elevation.modal,
        );
        page = page.child(
            el().key("model-delete-overlay")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .items_center()
                .justify_center()
                .paint_order(60)
                .child(dialog_card),
        );
    }
    page
}
