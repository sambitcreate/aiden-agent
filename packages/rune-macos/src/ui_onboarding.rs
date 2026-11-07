//! First-run presentation only. The controller owns progress, readiness and persistence.
use super::{UiAction, UiState, body, caption};
use crate::theme::{
    self, BODY, CAPTION, ONBOARDING_ACTION, ONBOARDING_ACTION_HEIGHT, ONBOARDING_HEADING,
    ONBOARDING_INPUT_HEIGHT, ONBOARDING_LABEL_HEIGHT, ONBOARDING_PROGRESS, ONBOARDING_SIDE_COPY,
    ONBOARDING_SIDE_INSET, ONBOARDING_SIDE_TOP, ONBOARDING_STEP_NUMBER, RADIUS_BUTTON, RADIUS_CARD,
    SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SUBHEADING,
};
use rune::{Cx, El, ScrollSpec, TextEdit, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput};
use std::sync::{Arc, Mutex, OnceLock};

struct BrandAsset {
    image: rune::Image,
    wake: Arc<Mutex<Option<rune::Waker>>>,
}

fn brand_asset() -> &'static BrandAsset {
    static BRAND: OnceLock<BrandAsset> = OnceLock::new();
    BRAND.get_or_init(|| {
        let wake = Arc::new(Mutex::new(None::<rune::Waker>));
        let notify = wake.clone();
        let cache = rune::ImageCache::new(Arc::new(move || {
            let wake = notify.lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(wake) = wake {
                wake();
            }
        }));
        let image = cache.load(&include_bytes!("../../../resources/app-icon.png")[..]);
        BrandAsset { image, wake }
    })
}

/// Offline fixtures explicitly wait for their embedded asset. Interactive views decode
/// asynchronously and wake the current app instead of blocking a render.
pub fn prepare_assets() -> Result<(), String> {
    brand_asset()
        .image
        .wait()
        .map(|_| ())
        .map_err(ToString::to_string)
}

pub(super) fn brand(s: &UiState, size: f32) -> El {
    let asset = brand_asset();
    *asset.wake.lock().unwrap_or_else(|p| p.into_inner()) = if asset.image.is_ready() {
        None
    } else {
        s.action_waker.clone()
    };
    el().w(size)
        .h(size)
        .pixels(asset.image.pixels())
        .key(format!("onboarding-brand-{size}"))
        .a11y_hidden()
}

static BACK_ICON: rune::Icon = rune::Icon {
    name: "onboarding-back",
    view: 24.0,
    body: r#"<path d="m15 18-6-6 6-6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static NEXT_ICON: rune::Icon = rune::Icon {
    name: "onboarding-next",
    view: 24.0,
    body: r#"<path d="m9 18 6-6-6-6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

fn separator(k: &Kit) -> El {
    el().w_full().h(1.0).fill(k.c.border_muted).a11y_hidden()
}

fn action_label(label: String, back: bool, forward: bool, ink: rune::Color) -> El {
    let mut content = row().gap(6.0).center();
    if back {
        content = content.child(
            icon(&BACK_ICON, 18.0)
                .color(ink)
                .key("onboarding-back-chevron"),
        );
    }
    content = content.child(text(label).font(ONBOARDING_ACTION).color(ink));
    if forward {
        content = content.child(
            icon(&NEXT_ICON, 18.0)
                .color(ink)
                .key("onboarding-next-chevron"),
        );
    }
    content
}

fn forward_button(label: &str, action: UiAction, enabled: bool, k: &Kit) -> El {
    let value = label.to_owned();
    theme::action_surface(
        Button::new(label)
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::ExtraLarge)
            .label_with(move |_, ink| action_label(value, false, true, ink))
            .disabled(!enabled)
            .on_press(move |s: &mut UiState| s.dispatch(action.clone()))
            .build(k)
            .h(ONBOARDING_ACTION_HEIGHT)
            .px(SPACE_LG),
    )
    .key("onboarding-next")
}

static PROFILE_ICON: rune::Icon = rune::Icon {
    name: "onboarding-profile",
    view: 24.0,
    body: r#"<circle cx="12" cy="8" r="4" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M4 21v-2a8 8 0 0 1 16 0v2" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#,
};
static PROVIDER_ICON: rune::Icon = rune::Icon {
    name: "onboarding-provider",
    view: 24.0,
    body: r#"<rect x="9" y="2" width="6" height="6" rx="1" fill="none" stroke="currentColor" stroke-width="1.7"/><rect x="2" y="16" width="6" height="6" rx="1" fill="none" stroke="currentColor" stroke-width="1.7"/><rect x="16" y="16" width="6" height="6" rx="1" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M12 8v4H5v4m7-4h7v4" fill="none" stroke="currentColor" stroke-width="1.7"/>"#,
};
static READY_ICON: rune::Icon = rune::Icon {
    name: "onboarding-ready",
    view: 24.0,
    body: r#"<path d="m4 12 5 5L21 5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static LOCK_ICON: rune::Icon = rune::Icon {
    name: "onboarding-lock",
    view: 24.0,
    body: r#"<rect x="4" y="10" width="16" height="12" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M8 10V6a4 4 0 0 1 8 0v4" fill="none" stroke="currentColor" stroke-width="1.8"/>"#,
};

fn heading(title: &str, subtitle: Option<&str>, glyph: &'static rune::Icon, k: &Kit) -> El {
    let mut copy = col().grow(1.0).shrink().gap(6.0).child(
        text(title)
            .font(ONBOARDING_HEADING)
            .color(k.c.text_base)
            .wrap(),
    );
    if let Some(subtitle) = subtitle {
        copy = copy.child(caption(subtitle, k));
    }
    row()
        .w_full()
        .gap(SPACE_MD)
        .items_start()
        .child(icon(glyph, 20.0).color(k.c.icon_accent))
        .child(copy)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingStep {
    Profile,
    Provider,
    Tour,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnboardingBusy {
    #[default]
    Idle,
    Loading,
    SavingProfile,
    ConnectingProvider,
    Finishing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingSnapshot {
    /// Fresh controller presentation identity for this authoritative revision and owner.
    pub binding: String,
    /// Opaque backend concurrency token. Never interpreted or incremented by the UI.
    pub revision: String,
    pub step: OnboardingStep,
    pub profile_name: String,
    pub profile_ready: bool,
    pub provider_ready: bool,
    pub selected_provider_id: Option<String>,
    pub usable_provider_ids: Vec<String>,
    pub provider_skipped: bool,
    pub requires_reload: bool,
    pub busy: OnboardingBusy,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OnboardingIntent {
    SaveProfile {
        name: String,
    },
    BeginProvider {
        provider_id: String,
        auth_type: String,
    },
    UseProvider {
        provider_id: String,
    },
    RespondAuth {
        flow_id: String,
        prompt_id: String,
    },
    CancelAuth {
        flow_id: String,
    },
    OpenAuthUrl {
        flow_id: String,
    },
    Finish {
        provider_skipped: bool,
    },
    Reload,
}

pub struct OnboardingPresentation {
    pub snapshot: OnboardingSnapshot,
    name: TextEdit,
    step: OnboardingStep,
    selected_provider_id: Option<String>,
    provider_skipped: bool,
    pending: bool,
}

impl OnboardingPresentation {
    pub fn new(snapshot: OnboardingSnapshot) -> Self {
        Self {
            name: TextEdit::new(&snapshot.profile_name),
            step: snapshot.step,
            selected_provider_id: snapshot.selected_provider_id.clone(),
            provider_skipped: snapshot.provider_skipped,
            pending: false,
            snapshot,
        }
    }

    /// Same revision refreshes status without destroying a person's in-progress draft.
    /// A replacement owner/revision starts from the controller's authoritative resume state.
    pub fn apply_snapshot(&mut self, snapshot: OnboardingSnapshot) {
        if self.snapshot.binding != snapshot.binding || self.snapshot.revision != snapshot.revision
        {
            *self = Self::new(snapshot);
        } else {
            self.snapshot = snapshot;
            self.pending = false;
        }
    }

    fn idle(&self) -> bool {
        self.snapshot.busy == OnboardingBusy::Idle
            && !self.pending
            && !self.snapshot.revision.is_empty()
            && !self.snapshot.requires_reload
    }

    pub(super) fn admits(&mut self, binding: &str, intent: &OnboardingIntent) -> bool {
        if self.snapshot.binding != binding {
            return false;
        }
        if matches!(
            intent,
            OnboardingIntent::CancelAuth { .. } | OnboardingIntent::OpenAuthUrl { .. }
        ) {
            return true;
        }
        if matches!(intent, OnboardingIntent::RespondAuth { .. }) {
            return !self.snapshot.requires_reload
                && !self.snapshot.revision.is_empty()
                && matches!(
                    self.snapshot.busy,
                    OnboardingBusy::Idle | OnboardingBusy::ConnectingProvider
                );
        }
        if matches!(intent, OnboardingIntent::Reload)
            && !self.pending
            && self.snapshot.busy == OnboardingBusy::Idle
        {
            self.pending = true;
            return true;
        }
        if !self.idle() {
            return false;
        }
        let valid = match intent {
            OnboardingIntent::SaveProfile { name } => {
                self.step == OnboardingStep::Profile
                    && !name.trim().is_empty()
                    && name == &self.name.text
            }
            OnboardingIntent::BeginProvider { provider_id, .. } => {
                self.step == OnboardingStep::Provider
                    && self.selected_provider_id.as_ref() == Some(provider_id)
            }
            OnboardingIntent::UseProvider { provider_id } => {
                self.step == OnboardingStep::Provider
                    && self.selected_provider_id.as_ref() == Some(provider_id)
                    && self.snapshot.usable_provider_ids.contains(provider_id)
            }
            OnboardingIntent::Finish { provider_skipped } => {
                self.step == OnboardingStep::Tour
                    && *provider_skipped == self.provider_skipped
                    && (*provider_skipped || self.snapshot.provider_ready)
            }
            _ => true,
        };
        if valid && !matches!(intent, OnboardingIntent::RespondAuth { .. }) {
            self.pending = true;
        }
        valid
    }
}

fn action(p: &OnboardingPresentation, intent: OnboardingIntent) -> UiAction {
    UiAction::Onboarding {
        binding: p.snapshot.binding.clone(),
        intent,
    }
}

fn button(label: &str, key: &str, action: UiAction, enabled: bool, primary: bool, k: &Kit) -> El {
    Button::new(label)
        .control_size(ControlSize::ExtraLarge)
        .variant(if primary {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Ghost
        })
        .disabled(!enabled)
        .on_press(move |s: &mut UiState| s.dispatch(action.clone()))
        .build(k)
        .key(key)
}

fn local_button(
    label: &str,
    key: &str,
    p: &OnboardingPresentation,
    step: OnboardingStep,
    skip: bool,
    k: &Kit,
) -> El {
    let binding = p.snapshot.binding.clone();
    let source_step = p.step;
    let value = label.to_owned();
    theme::action_surface(
        Button::new(label)
            .control_size(ControlSize::ExtraLarge)
            .variant(ButtonVariant::Ghost)
            .label_with(move |_, ink| action_label(value, !skip, false, ink))
            .disabled(!p.idle() || (!skip && p.step == OnboardingStep::Profile))
            .on_press(move |s: &mut UiState| {
                if s.auth_flow.is_some() {
                    return;
                }
                if let Some(p) = &mut s.onboarding {
                    if p.snapshot.binding == binding && p.idle() && p.step == source_step {
                        p.step = step;
                        p.provider_skipped = skip;
                        p.name.focused = false;
                    }
                }
            })
            .build(k)
            .h(if skip { 28.0 } else { ONBOARDING_ACTION_HEIGHT })
            .px(if skip { SPACE_SM } else { SPACE_LG }),
    )
    .key(key)
}

pub fn view(s: &UiState, cx: &mut Cx<UiState>, k: &Kit) -> El {
    let p = s
        .onboarding
        .as_ref()
        .expect("onboarding view requires presentation");
    let size = cx.layout_size("aiden-window").unwrap_or([1200.0, 800.0]);
    let compact = size[0] <= 760.0;
    let height = 600.0_f32.min((size[1] - 60.0).max(300.0));
    let width = 860.0_f32.min((size[0] - 32.0).max(300.0));
    let step = match p.step {
        OnboardingStep::Profile => 1,
        OnboardingStep::Provider => 2,
        OnboardingStep::Tour => 3,
    };
    let mut step_label = row().gap(SPACE_MD).items_center();
    if compact {
        step_label = step_label.child(brand(s, 32.0));
    }
    step_label = step_label.child(
        text(format!("Step {step} of 3"))
            .font(ONBOARDING_PROGRESS)
            .color(k.c.text_muted),
    );
    let mut header = row()
        .key("onboarding-header-row")
        .w_full()
        .h(55.0)
        .items_center()
        .px(SPACE_XL)
        .child(step_label)
        .child(el().grow(1.0));
    if p.step == OnboardingStep::Provider && s.auth_flow.is_none() {
        header = header.child(local_button(
            "Skip provider",
            "onboarding-skip-provider",
            p,
            OnboardingStep::Tour,
            true,
            k,
        ));
    }
    let mut content = col().w_full().gap(SPACE_LG);
    match p.step {
        OnboardingStep::Profile => {
            content = content.gap(SPACE_XL).child(heading(
                "What should Aiden call you?",
                Some("Choose the name shown in your profile on this device."),
                &PROFILE_ICON,
                k,
            ));
            let binding = p.snapshot.binding.clone();
            let submit_binding = p.snapshot.binding.clone();
            let input = theme::input_kit(k);
            let name = TextInput::new(&p.name)
                .plain()
                .height(ONBOARDING_INPUT_HEIGHT)
                .width(None)
                .placeholder("Your name")
                .disabled(!p.idle())
                .on_edit(move |s: &mut UiState| {
                    if s.onboarding.as_ref().is_some_and(|p| {
                        p.snapshot.binding == binding
                            && p.idle()
                            && p.step == OnboardingStep::Profile
                    }) {
                        &mut s.onboarding.as_mut().unwrap().name
                    } else {
                        &mut s.onboarding_rejected_edit
                    }
                })
                .on_submit(move |s: &mut UiState, _| {
                    if let Some(p) = &s.onboarding {
                        let intent = OnboardingIntent::SaveProfile {
                            name: p.name.text.clone(),
                        };
                        s.dispatch(UiAction::Onboarding {
                            binding: submit_binding.clone(),
                            intent,
                        });
                    }
                })
                .build(&input);
            content = content.child(
                col()
                    .w_full()
                    .gap(SPACE_LG)
                    .child(
                        col()
                            .key("onboarding-name")
                            .w_full()
                            .max_w(448.0)
                            .gap(SPACE_SM)
                            .child(
                                row()
                                    .w_full()
                                    .h(ONBOARDING_LABEL_HEIGHT)
                                    .items_center()
                                    .child(
                                        text("Name")
                                            .font(ONBOARDING_PROGRESS)
                                            .color(k.c.text_muted),
                                    ),
                            )
                            .child(
                                name.label("Name")
                                    .pl(4.0)
                                    .radius(RADIUS_CARD)
                                    .fill(k.c.layer_02),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(SPACE_SM)
                            .items_center()
                            .child(icon(&LOCK_ICON, 16.0).color(k.c.icon_accent))
                            .child(caption("Stored privately on this device.", k)),
                    ),
            );
        }
        OnboardingStep::Provider => {
            content = content.child(heading(
                "Connect your AI",
                Some("Choose one connection to get started."),
                &PROVIDER_ICON,
                k,
            ));
            if s.auth_flow.is_some() {
                content = content.child(super::auth_controls_for(s, k, Some(&p.snapshot.binding)));
            } else {
                if s.local_host.providers.is_empty() {
                    content = content.child(body("No providers are available yet. Reload setup after the local server is ready.", k))
                        .child(button("Try again", "onboarding-reload", action(p, OnboardingIntent::Reload), p.idle(), false, k));
                }
                let mut choices = col()
                    .w_full()
                    .gap(SPACE_SM)
                    .role("radiogroup")
                    .label("Model provider")
                    .focus_group();
                for provider in &s.local_host.providers {
                    let selected = p.selected_provider_id.as_deref() == Some(&provider.id);
                    let usable = p.snapshot.usable_provider_ids.contains(&provider.id);
                    let id = provider.id.clone();
                    let binding = p.snapshot.binding.clone();
                    choices = choices.child(
                        row()
                            .w_full()
                            .padding(SPACE_MD)
                            .gap(SPACE_MD)
                            .items_center()
                            .key(format!("onboarding-provider-{}", provider.id))
                            .role("radio")
                            .label(format!(
                                "{}. {}",
                                provider.label,
                                if usable {
                                    "Ready to use"
                                } else {
                                    "Connection required"
                                }
                            ))
                            .checked(selected)
                            .focus_selected(selected)
                            .focusable(p.idle())
                            .focus_ring(2.0, 2.0, k.c.border_focus)
                            .radius(RADIUS_CARD)
                            .fill(if selected { k.c.pressed } else { k.c.page })
                            .hover(k.c.hover)
                            .on_press(move |s: &mut UiState| {
                                if s.auth_flow.is_some() {
                                    return;
                                }
                                if let Some(p) = &mut s.onboarding {
                                    if p.snapshot.binding == binding
                                        && p.idle()
                                        && p.step == OnboardingStep::Provider
                                    {
                                        p.selected_provider_id = Some(id.clone());
                                        p.provider_skipped = false;
                                    }
                                }
                            })
                            .child(
                                text(if selected { "●" } else { "○" })
                                    .font(BODY)
                                    .color(k.c.text_base),
                            )
                            .child(
                                col()
                                    .grow(1.0)
                                    .shrink()
                                    .gap(SPACE_SM)
                                    .child(
                                        text(&provider.label)
                                            .font(BODY)
                                            .color(k.c.text_base)
                                            .wrap(),
                                    )
                                    .child(caption(
                                        if usable {
                                            "Ready to use"
                                        } else {
                                            "Connection required"
                                        },
                                        k,
                                    )),
                            ),
                    );
                }
                content = content.child(choices);
                if let Some(provider) = p
                    .selected_provider_id
                    .as_ref()
                    .and_then(|id| s.local_host.providers.iter().find(|row| &row.id == id))
                {
                    if !p.snapshot.usable_provider_ids.contains(&provider.id) {
                        let mut actions = row().w_full().gap(SPACE_SM).flex_wrap();
                        for (supported, kind, label) in [
                            (provider.supports_oauth, "oauth", "Sign in"),
                            (provider.supports_api_key, "api_key", "Add API key"),
                        ] {
                            if supported {
                                actions = actions.child(button(
                                    label,
                                    &format!("onboarding-auth-{kind}"),
                                    action(
                                        p,
                                        OnboardingIntent::BeginProvider {
                                            provider_id: provider.id.clone(),
                                            auth_type: kind.into(),
                                        },
                                    ),
                                    p.idle(),
                                    true,
                                    k,
                                ));
                            }
                        }
                        content = content.child(actions).child(caption(
                            "Connect this provider to continue, or skip provider setup for now.",
                            k,
                        ));
                        if !provider.supports_oauth && !provider.supports_api_key {
                            content = content.child(caption("Model discovery for this connection is not available here yet. Choose another provider or skip setup.", k));
                        }
                    }
                }
            }
        }
        OnboardingStep::Tour => {
            content = content.child(heading(
                "Everything Aiden brings together",
                None,
                &READY_ICON,
                k,
            ));
            if p.provider_skipped {
                content = content.child(super::notice("Provider setup skipped. Connect a provider in local host settings before sending a message.", false, k));
            }
            for (index, title, detail) in [
                (
                    0,
                    "Conversations",
                    "Write to your connected model and return to saved conversations.",
                ),
                (
                    1,
                    "Your workspace",
                    "Choose a local workspace after setup and keep each conversation with its project.",
                ),
                (
                    2,
                    "Questions and decisions",
                    "Answer the agent's questions, review approval requests and revisit saved question recaps.",
                ),
            ] {
                content = content.child(
                    col()
                        .w_full()
                        .padding(SPACE_LG)
                        .gap(SPACE_SM)
                        .radius(RADIUS_CARD)
                        .fill(k.c.bg_base)
                        .key(format!("onboarding-tour-{index}"))
                        .role("article")
                        .label(format!("{title}. {detail}"))
                        .focusable(true)
                        .focus_ring(2.0, 2.0, k.c.border_focus)
                        .child(tour_art(index, k))
                        .child(text(title).font(SUBHEADING).color(k.c.text_base).wrap())
                        .child(caption(detail, k)),
                );
            }
        }
    }
    if let Some(error) = &p.snapshot.error {
        content = content
            .child(super::notice(error, true, k).key("onboarding-error"))
            .child(button(
                "Try again",
                "onboarding-reload-error",
                action(p, OnboardingIntent::Reload),
                p.snapshot.busy == OnboardingBusy::Idle && !p.pending,
                false,
                k,
            ));
        if p.snapshot.revision.is_empty() || p.snapshot.requires_reload {
            content = content.child(button(
                "Stop local server",
                "onboarding-stop-server",
                UiAction::StopLocalHost,
                !matches!(
                    s.local_host.phase,
                    super::LocalHostPhase::Stopped | super::LocalHostPhase::Stopping
                ),
                false,
                k,
            ));
            if p.snapshot.revision.is_empty()
                && !s.local_host.owned
                && matches!(
                    s.local_host.phase,
                    super::LocalHostPhase::Stopped | super::LocalHostPhase::Failed
                )
            {
                let binding = p.snapshot.binding.clone();
                content = content.child(
                    Button::new("Choose another host")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut UiState| {
                            if s.onboarding.as_ref().is_some_and(|p| {
                                p.snapshot.binding == binding && p.snapshot.revision.is_empty()
                            }) && !s.local_host.owned
                                && matches!(
                                    s.local_host.phase,
                                    super::LocalHostPhase::Stopped | super::LocalHostPhase::Failed
                                )
                            {
                                s.onboarding = None;
                                s.host_mode = None;
                            }
                        })
                        .build(k)
                        .key("onboarding-choose-host"),
                );
            }
        }
    }
    if p.snapshot.busy != OnboardingBusy::Idle || p.pending {
        content = content.child(
            caption(
                match p.snapshot.busy {
                    OnboardingBusy::SavingProfile => "Saving your profile…",
                    OnboardingBusy::Finishing => "Finishing setup…",
                    _ => "Checking setup…",
                },
                k,
            )
            .role("status")
            .key("onboarding-busy"),
        );
    }
    let mut footer = row()
        .w_full()
        .px(SPACE_XL)
        .py(SPACE_LG)
        .gap(SPACE_SM)
        .items_center();
    if s.auth_flow.is_none() {
        footer = footer.child(local_button(
            "Back",
            "onboarding-back",
            p,
            if p.step == OnboardingStep::Tour {
                OnboardingStep::Provider
            } else {
                OnboardingStep::Profile
            },
            false,
            k,
        ));
    }
    footer = footer.child(el().grow(1.0));
    if s.auth_flow.is_none() {
        let (intent, enabled, label) = match p.step {
            OnboardingStep::Profile => (
                OnboardingIntent::SaveProfile {
                    name: p.name.text.clone(),
                },
                !p.name.text.trim().is_empty(),
                "Next",
            ),
            OnboardingStep::Provider => (
                OnboardingIntent::UseProvider {
                    provider_id: p.selected_provider_id.clone().unwrap_or_default(),
                },
                p.selected_provider_id
                    .as_ref()
                    .is_some_and(|id| p.snapshot.usable_provider_ids.contains(id)),
                "Next",
            ),
            OnboardingStep::Tour => (
                OnboardingIntent::Finish {
                    provider_skipped: p.provider_skipped,
                },
                p.provider_skipped || p.snapshot.provider_ready,
                "Start using Aiden",
            ),
        };
        footer = footer.child(forward_button(
            label,
            action(p, intent),
            p.idle() && enabled,
            k,
        ));
    }
    let main = col()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .h_full()
        .fill(k.c.bg_base)
        .child(
            col()
                .key("onboarding-header")
                .w_full()
                .h(56.0)
                .child(header)
                .child(separator(k)),
        )
        .child(
            col()
                .key("onboarding-scroll")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(content.px(SPACE_XL).py(20.0)),
        )
        .child(
            col()
                .key("onboarding-footer")
                .role("group")
                .label("Setup actions")
                .w_full()
                .child(separator(k))
                .child(footer),
        );
    let mut frame = row()
        .w(width)
        .h(height)
        .items_stretch()
        .radius(RADIUS_BUTTON)
        .clip_rounded(RADIUS_BUTTON)
        .fill(k.c.bg_base)
        .key("onboarding-window")
        .role("dialog")
        .label("Set up Aiden");
    if !compact {
        let top = col().w_full().child(brand(s, 56.0))
            .child(text("Set up Aiden").font(ONBOARDING_HEADING).color(k.c.text_base).wrap().pt(20.0))
            .child(text("Set your name and connect a model provider. You can connect another provider later in local host settings.")
                .font(ONBOARDING_SIDE_COPY).color(k.c.text_muted).wrap().pt(SPACE_SM));
        let mut progress = col()
            .key("onboarding-progress")
            .role("list")
            .label("Setup progress")
            .w_full()
            .gap(SPACE_SM);
        for (index, label) in ["Your profile", "Model provider", "Ready to go"]
            .iter()
            .enumerate()
        {
            let reached = index + 1 <= step;
            let ink = if reached {
                k.c.submit_fg
            } else {
                k.c.text_muted
            };
            let mut mark = el()
                .key(format!("onboarding-progress-mark-{index}"))
                .w(20.0)
                .h(20.0)
                .radius(10.0)
                .center()
                .fill(if reached {
                    k.c.bg_icon_button_contrast
                } else {
                    k.c.layer_03
                });
            mark = if index + 1 < step {
                mark.child(icon(&READY_ICON, 12.0).color(ink))
            } else {
                mark.child(
                    text((index + 1).to_string())
                        .font(ONBOARDING_STEP_NUMBER)
                        .color(ink),
                )
            };
            progress = progress.child(
                row()
                    .key(format!("onboarding-progress-{index}"))
                    .role("listitem")
                    .position_in_set(index + 1, 3)
                    .description(if index + 1 == step {
                        "Current step"
                    } else if reached {
                        "Previous step"
                    } else {
                        "Upcoming step"
                    })
                    .w_full()
                    .h(20.0)
                    .gap(SPACE_SM)
                    .items_center()
                    .child(mark.a11y_hidden())
                    .child(
                        text(*label)
                            .font(ONBOARDING_PROGRESS)
                            .color(if reached {
                                k.c.text_base
                            } else {
                                k.c.text_faint
                            })
                            .wrap(),
                    ),
            );
        }
        let sidebar = col()
            .w(219.0)
            .h_full()
            .px(ONBOARDING_SIDE_INSET)
            .pt(ONBOARDING_SIDE_TOP)
            .pb(ONBOARDING_SIDE_INSET)
            .fill(k.c.bg_deep)
            .child(top)
            .child(el().grow(1.0))
            .child(progress);
        frame = frame.child(
            row()
                .w(220.0)
                .h_full()
                .child(sidebar)
                .child(el().w(1.0).h_full().fill(k.c.border_muted).a11y_hidden()),
        );
    }
    col()
        .w_full()
        .h_full()
        .center()
        .child(theme::onboarding_surface(
            el().key("onboarding-surface")
                .w(width)
                .h(height)
                .radius(RADIUS_BUTTON)
                .fill(k.c.bg_base)
                .child(frame.child(main)),
            k,
        ))
}

fn tour_art(index: usize, k: &Kit) -> El {
    // Theme-aware, code-drawn excerpts. Skeleton bars carry no fabricated conversation text.
    let bar = |width| el().w(width).h(5.0).radius(3.0).fill(k.c.layer_03);
    let mut art = col()
        .w_full()
        .h(64.0)
        .padding(SPACE_MD)
        .gap(SPACE_SM)
        .radius(RADIUS_CARD)
        .fill(k.c.bg_deep);
    if index == 0 {
        art = art
            .child(row().w_full().child(el().grow(1.0)).child(bar(104.0)))
            .child(bar(180.0))
            .child(bar(136.0));
    } else if index == 1 {
        art = art
            .child(
                row()
                    .gap(SPACE_SM)
                    .child(el().w(18.0).h(14.0).radius(3.0).fill(k.c.layer_03))
                    .child(bar(112.0)),
            )
            .child(bar(154.0))
            .child(bar(94.0));
    } else {
        art = art
            .child(bar(184.0))
            .child(
                row()
                    .gap(SPACE_SM)
                    .child(el().w(8.0).h(8.0).radius(4.0).fill(k.c.icon_muted))
                    .child(bar(112.0)),
            )
            .child(bar(136.0));
    }
    art
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    fn snapshot(step: OnboardingStep) -> OnboardingSnapshot {
        OnboardingSnapshot {
            binding: "launch-a/revision-7".into(),
            revision: "opaque:7".into(),
            step,
            profile_name: if step == OnboardingStep::Profile {
                String::new()
            } else {
                "Avery".into()
            },
            profile_ready: step != OnboardingStep::Profile,
            provider_ready: step == OnboardingStep::Tour,
            selected_provider_id: None,
            usable_provider_ids: vec![],
            provider_skipped: false,
            requires_reload: false,
            busy: OnboardingBusy::Idle,
            error: None,
        }
    }
    fn state(step: OnboardingStep) -> UiState {
        let mut s = UiState::default();
        s.reduced_motion = true;
        s.onboarding = Some(OnboardingPresentation::new(snapshot(step)));
        s.local_host.providers = vec![super::super::LocalProviderRow {
            id: "fixture-provider".into(),
            label: "Fixture provider".into(),
            configured: true,
            supports_api_key: true,
            supports_oauth: true,
        }];
        s
    }
    fn runtime(s: UiState, size: (f32, f32)) -> Runtime<UiState> {
        prepare_assets().expect("bundled Aiden brand decodes for deterministic fixtures");
        let mut rt = Runtime::new(s, super::super::view, size, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }
    fn click(rt: &mut Runtime<UiState>, key: &str) {
        // Match the reference's declared300ms settled comparison time. Even reduced motion
        // keeps short opacity fades; a newly inserted transparent control is not hittable.
        rt.frame(0.3);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("Missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }
    fn send(s: &mut UiState, intent: OnboardingIntent) {
        let binding = s.onboarding.as_ref().unwrap().snapshot.binding.clone();
        s.dispatch(UiAction::Onboarding { binding, intent });
    }

    #[test]
    fn typing_and_enter_request_profile_save_without_advancing_or_forging_readiness() {
        let mut rt = runtime(state(OnboardingStep::Profile), (1200.0, 800.0));
        click(&mut rt, "onboarding-next");
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "onboarding-name");
        rt.key(KeyEvent {
            key: Key::Text("Avery 日本語".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::Onboarding {
                binding: "launch-a/revision-7".into(),
                intent: OnboardingIntent::SaveProfile {
                    name: "Avery 日本語".into()
                }
            }]
        );
        let p = rt.state.onboarding.as_ref().unwrap();
        assert_eq!(p.step, OnboardingStep::Profile);
        assert!(!p.snapshot.profile_ready);
        click(&mut rt, "onboarding-next");
        assert_eq!(
            rt.state.pending_actions.len(),
            1,
            "pending save admits only once"
        );
    }

    #[test]
    fn failed_profile_save_preserves_draft_and_same_revision_allows_retry() {
        let mut s = state(OnboardingStep::Profile);
        s.onboarding
            .as_mut()
            .unwrap()
            .name
            .replace_text("Keep this name");
        send(
            &mut s,
            OnboardingIntent::SaveProfile {
                name: "Keep this name".into(),
            },
        );
        let mut failed = snapshot(OnboardingStep::Profile);
        failed.error = Some("Could not save profile".into());
        s.onboarding.as_mut().unwrap().apply_snapshot(failed);
        assert_eq!(s.onboarding.as_ref().unwrap().name.text, "Keep this name");
        assert!(!s.onboarding.as_ref().unwrap().snapshot.profile_ready);
        send(
            &mut s,
            OnboardingIntent::SaveProfile {
                name: "Keep this name".into(),
            },
        );
        assert_eq!(s.pending_actions.len(), 2);
    }

    #[test]
    fn owner_revision_replacement_discards_transient_draft_and_rejects_old_callbacks() {
        let mut s = state(OnboardingStep::Profile);
        s.onboarding
            .as_mut()
            .unwrap()
            .name
            .replace_text("Unacknowledged draft");
        let mut resumed = snapshot(OnboardingStep::Provider);
        resumed.binding = "launch-b/revision-1".into();
        resumed.revision = "other-owner:1".into();
        s.onboarding.as_mut().unwrap().apply_snapshot(resumed);
        s.dispatch(UiAction::Onboarding {
            binding: "launch-a/revision-7".into(),
            intent: OnboardingIntent::SaveProfile {
                name: "Unacknowledged draft".into(),
            },
        });
        assert!(s.pending_actions.is_empty());
        let p = s.onboarding.as_ref().unwrap();
        assert_eq!(p.name.text, "Avery");
        assert_eq!(p.step, OnboardingStep::Provider);
    }

    #[test]
    fn configured_without_an_authoritative_catalog_cannot_be_used() {
        let mut rt = runtime(state(OnboardingStep::Provider), (1200.0, 800.0));
        click(&mut rt, "onboarding-provider-fixture-provider");
        click(&mut rt, "onboarding-next");
        assert!(rt.state.pending_actions.is_empty());
        assert!(rt.state.onboarding.as_ref().unwrap().idle());
        click(&mut rt, "onboarding-auth-api_key");
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::Onboarding {
                binding: "launch-a/revision-7".into(),
                intent: OnboardingIntent::BeginProvider {
                    provider_id: "fixture-provider".into(),
                    auth_type: "api_key".into()
                }
            }]
        );
        assert!(
            !rt.state
                .onboarding
                .as_ref()
                .unwrap()
                .snapshot
                .provider_ready
        );
    }

    #[test]
    fn usable_provider_requests_host_validation_and_waits_for_acknowledged_step() {
        let mut s = state(OnboardingStep::Provider);
        s.onboarding.as_mut().unwrap().snapshot.usable_provider_ids =
            vec!["fixture-provider".into()];
        let mut rt = runtime(s, (1200.0, 800.0));
        click(&mut rt, "onboarding-provider-fixture-provider");
        click(&mut rt, "onboarding-next");
        assert!(
            matches!(&rt.state.pending_actions[..], [UiAction::Onboarding { intent: OnboardingIntent::UseProvider { provider_id }, .. }] if provider_id == "fixture-provider")
        );
        assert_eq!(
            rt.state.onboarding.as_ref().unwrap().step,
            OnboardingStep::Provider
        );
        let mut ack = snapshot(OnboardingStep::Tour);
        ack.binding = "launch-a/revision-8".into();
        ack.revision = "opaque:8".into();
        rt.state.onboarding.as_mut().unwrap().apply_snapshot(ack);
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("onboarding-tour-0").is_some());
    }

    #[test]
    fn explicit_skip_and_back_are_presentation_only_and_finish_requests_deferred() {
        let mut rt = runtime(state(OnboardingStep::Provider), (1200.0, 800.0));
        click(&mut rt, "onboarding-skip-provider");
        assert!(rt.state.pending_actions.is_empty());
        assert!(
            !rt.state
                .onboarding
                .as_ref()
                .unwrap()
                .snapshot
                .provider_ready
        );
        click(&mut rt, "onboarding-back");
        assert_eq!(
            rt.state.onboarding.as_ref().unwrap().step,
            OnboardingStep::Provider
        );
        click(&mut rt, "onboarding-skip-provider");
        click(&mut rt, "onboarding-next");
        assert!(matches!(
            &rt.state.pending_actions[..],
            [UiAction::Onboarding {
                intent: OnboardingIntent::Finish {
                    provider_skipped: true
                },
                ..
            }]
        ));
        assert!(
            rt.state.onboarding.is_some(),
            "only the controller's acknowledged finish closes setup"
        );
    }

    #[test]
    fn loading_and_uncertain_write_block_mutations_but_idle_reload_recovers() {
        let mut s = state(OnboardingStep::Profile);
        {
            let p = s.onboarding.as_mut().unwrap();
            p.name.replace_text("Draft");
            p.snapshot.revision.clear();
            p.snapshot.busy = OnboardingBusy::Loading;
        }
        send(
            &mut s,
            OnboardingIntent::SaveProfile {
                name: "Draft".into(),
            },
        );
        send(&mut s, OnboardingIntent::Reload);
        assert!(s.pending_actions.is_empty());
        {
            let p = s.onboarding.as_mut().unwrap();
            p.snapshot.busy = OnboardingBusy::Idle;
            p.snapshot.requires_reload = true;
            p.snapshot.error = Some("Reload setup".into());
        }
        send(
            &mut s,
            OnboardingIntent::SaveProfile {
                name: "Draft".into(),
            },
        );
        assert!(s.pending_actions.is_empty());
        send(&mut s, OnboardingIntent::Reload);
        assert!(matches!(
            &s.pending_actions[..],
            [UiAction::Onboarding {
                intent: OnboardingIntent::Reload,
                ..
            }]
        ));
        assert_eq!(s.onboarding.as_ref().unwrap().name.text, "Draft");
    }

    fn auth_state() -> UiState {
        let mut s = state(OnboardingStep::Provider);
        s.onboarding.as_mut().unwrap().snapshot.busy = OnboardingBusy::ConnectingProvider;
        s.auth_flow = Some(super::super::LocalAuthFlow {
            flow_id: "owned-flow".into(),
            provider_id: "fixture-provider".into(),
            auth_type: "api_key".into(),
        });
        s.auth_prompt = Some(super::super::LocalAuthPrompt {
            prompt_id: "owned-prompt".into(),
            message: "API key".into(),
            secret: true,
            options: vec![],
        });
        s.auth_response.replace_text("synthetic-secret-never-send");
        s
    }

    #[test]
    fn secure_auth_during_connecting_emits_only_owned_ids_and_admits_once() {
        let mut rt = runtime(auth_state(), (1200.0, 800.0));
        assert!(
            !rt.accessibility_json()
                .to_string()
                .contains("synthetic-secret-never-send")
        );
        click(&mut rt, "respond-local-auth");
        assert!(
            matches!(&rt.state.pending_actions[..], [UiAction::Onboarding { intent: OnboardingIntent::RespondAuth { flow_id, prompt_id }, .. }] if flow_id == "owned-flow" && prompt_id == "owned-prompt")
        );
        assert!(!format!("{:?}", rt.state.pending_actions).contains("synthetic-secret-never-send"));
        click(&mut rt, "respond-local-auth");
        assert_eq!(rt.state.pending_actions.len(), 1);
        assert!(
            !rt.state
                .onboarding
                .as_ref()
                .unwrap()
                .snapshot
                .provider_ready
        );
    }

    #[test]
    fn stale_auth_prompt_and_cancel_cannot_target_a_replacement_flow() {
        let mut s = auth_state();
        send(
            &mut s,
            OnboardingIntent::RespondAuth {
                flow_id: "old-flow".into(),
                prompt_id: "owned-prompt".into(),
            },
        );
        send(
            &mut s,
            OnboardingIntent::CancelAuth {
                flow_id: "old-flow".into(),
            },
        );
        assert!(s.pending_actions.is_empty());
        send(
            &mut s,
            OnboardingIntent::CancelAuth {
                flow_id: "owned-flow".into(),
            },
        );
        assert!(
            matches!(&s.pending_actions[..], [UiAction::Onboarding { intent: OnboardingIntent::CancelAuth { flow_id }, .. }] if flow_id == "owned-flow")
        );
        assert_eq!(
            s.onboarding.as_ref().unwrap().step,
            OnboardingStep::Provider
        );
        assert!(!s.onboarding.as_ref().unwrap().snapshot.provider_ready);
    }

    #[test]
    fn uncertain_auth_retains_stop_recovery_and_rejects_hidden_unbound_controls() {
        let mut s = auth_state();
        s.local_host.phase = super::super::LocalHostPhase::Ready;
        s.local_host.owned = true;
        {
            let p = s.onboarding.as_mut().unwrap();
            p.snapshot.requires_reload = true;
            p.snapshot.error = Some(
                "Sign-in cancellation could not be confirmed. Stop the server to recover.".into(),
            );
        }
        s.dispatch(UiAction::RespondLocalAuth);
        s.dispatch(UiAction::CancelLocalAuth);
        s.dispatch(UiAction::OpenAuthUrl);
        assert!(!s.auth_submitting);
        assert!(s.pending_actions.is_empty());
        let mut rt = runtime(s, (720.0, 560.0));
        // The unknown result stays in the existing flow until root proves terminal cleanup.
        assert!(rt.state.auth_flow.is_some());
        rt.wheel(360.0, 280.0, -800.0);
        rt.frame(0.3);
        rt.settle_all();
        rt.frame(0.0);
        click(&mut rt, "onboarding-stop-server");
        assert_eq!(rt.state.pending_actions, vec![UiAction::StopLocalHost]);
        send(
            &mut rt.state,
            OnboardingIntent::RespondAuth {
                flow_id: "owned-flow".into(),
                prompt_id: "owned-prompt".into(),
            },
        );
        assert_eq!(rt.state.pending_actions, vec![UiAction::StopLocalHost]);
    }

    #[test]
    fn setup_rejects_old_local_conversation_navigation() {
        let mut s = state(OnboardingStep::Profile);
        s.host_mode = Some(super::super::HostMode::Local);
        s.local_host.phase = super::super::LocalHostPhase::Ready;
        s.connected = true;
        s.workspaces.push(super::super::WorkspaceRow {
            id: "workspace".into(),
            ..Default::default()
        });
        s.models.push(super::super::ModelRow {
            id: "model".into(),
            ..Default::default()
        });
        s.selected_workspace = Some("workspace".into());
        s.selected_model = Some("model".into());
        assert!(!s.show_local_conversations());
        s.onboarding = None;
        assert!(s.show_local_conversations());
    }

    fn auth_only(s: &UiState, _: &mut Cx<UiState>) -> El {
        let k = theme::kit(false);
        match &s.onboarding {
            Some(p) => super::super::auth_controls_for(s, k, Some(&p.snapshot.binding)),
            None => super::super::auth_controls(s, k),
        }
    }

    #[test]
    fn retained_auth_editor_cannot_write_after_mount_reload_submission_or_flow_replacement() {
        for transition in 0..5 {
            let mut s = auth_state();
            if transition == 0 {
                s.onboarding = None;
            }
            let mut rt = Runtime::new(s, auth_only, (720.0, 560.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            click(&mut rt, "local-auth-response");
            rt.key(KeyEvent {
                key: Key::Text("live edit".into()),
                mods: Mods::default(),
            });
            rt.frame(0.0);
            assert!(
                rt.state.auth_response.text.contains("live edit"),
                "the mounted editor must first demonstrate live edits"
            );
            // Retain the mounted input callback while an authoritative poll changes admission.
            rt.state
                .auth_response
                .replace_text("keep-authoritative-response");
            match transition {
                0 => {
                    rt.state.onboarding = Some(OnboardingPresentation::new(snapshot(
                        OnboardingStep::Provider,
                    )))
                }
                1 => {
                    rt.state
                        .onboarding
                        .as_mut()
                        .unwrap()
                        .snapshot
                        .requires_reload = true
                }
                2 => rt.state.auth_submitting = true,
                3 => rt.state.onboarding.as_mut().unwrap().snapshot.busy = OnboardingBusy::Loading,
                _ => rt.state.auth_flow.as_mut().unwrap().flow_id = "replacement-flow".into(),
            }
            rt.key(KeyEvent {
                key: Key::Text("stale edit".into()),
                mods: Mods::default(),
            });
            rt.frame(0.0);
            assert_eq!(
                rt.state.auth_response.text, "keep-authoritative-response",
                "transition {transition}"
            );
        }
    }

    #[test]
    fn retained_auth_radio_cannot_select_for_a_replacement_prompt() {
        let mut s = auth_state();
        s.onboarding = None;
        s.auth_response.replace_text("first");
        s.auth_prompt.as_mut().unwrap().options = vec![
            ("first".into(), "First".into()),
            ("second".into(), "Second".into()),
        ];
        let mut rt = Runtime::new(s, auth_only, (720.0, 560.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        click(&mut rt, "local-auth-options/items/item1");
        assert_eq!(
            rt.state.auth_response.text, "second",
            "the mounted radio must first demonstrate a live selection"
        );
        let (x, y) = rt.find("local-auth-options/items/item1").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.state.auth_prompt.as_mut().unwrap().prompt_id = "replacement-prompt".into();
        rt.state.auth_response.replace_text("replacement-response");
        rt.frame(0.0);
        assert_eq!(rt.state.auth_response.text, "replacement-response");
    }

    #[test]
    fn retained_pointer_cannot_create_chat_or_add_workspace_after_setup_covers_it() {
        for (key, expected) in [
            ("new-chat", UiAction::NewChat),
            ("add-local-workspace", UiAction::AddLocalWorkspace),
        ] {
            let mut s = UiState::default();
            s.reduced_motion = true;
            s.host_mode = Some(super::super::HostMode::Local);
            s.local_host.phase = super::super::LocalHostPhase::Ready;
            s.connected = true;
            s.workspaces.push(super::super::WorkspaceRow {
                id: "workspace".into(),
                name: "Fixture workspace".into(),
                ..Default::default()
            });
            s.models.push(super::super::ModelRow {
                id: "model".into(),
                name: "Fixture model".into(),
                ..Default::default()
            });
            s.selected_workspace = Some("workspace".into());
            s.selected_model = Some("model".into());
            s.workspace_path
                .replace_text("/synthetic/no-worker-or-filesystem-action");
            if key == "new-chat" {
                assert!(s.show_local_conversations());
            }
            let mut rt = runtime(s, (1200.0, 800.0));
            click(&mut rt, key);
            assert_eq!(rt.state.pending_actions, vec![expected]);
            rt.state.pending_actions.clear();
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.state.onboarding = Some(OnboardingPresentation::new(snapshot(
                OnboardingStep::Profile,
            )));
            rt.frame(0.0);
            assert!(
                rt.state.pending_actions.is_empty(),
                "retained {key} must be rejected before the covered layout is rebuilt"
            );
        }
    }

    #[test]
    fn setup_cover_immediately_blocks_a_previously_mounted_conversation() {
        let mut s = UiState::default();
        s.host_mode = Some(super::super::HostMode::Remote);
        s.connected = true;
        s.selected_workspace = Some("workspace".into());
        s.selected_model = Some("model".into());
        s.draft.replace_text("Unsent");
        let mut rt = runtime(s, (1200.0, 800.0));
        assert!(rt.state.conversation_interactive());
        assert!(rt.state.can_send());
        rt.state.onboarding = Some(OnboardingPresentation::new(snapshot(
            OnboardingStep::Profile,
        )));
        assert!(
            !rt.state.conversation_interactive(),
            "live guard invalidates old mounted metadata before layout"
        );
        assert!(!rt.state.can_send());
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("send").is_none());
        assert_eq!(rt.state.draft.text, "Unsent");
    }

    #[test]
    fn minimum_layout_keeps_footer_inside_the_dialog_for_each_step_and_theme() {
        for width in [680.0, 720.0] {
            for dark in [false, true] {
                for step in [
                    OnboardingStep::Profile,
                    OnboardingStep::Provider,
                    OnboardingStep::Tour,
                ] {
                    let mut s = state(step);
                    s.dark = Some(dark);
                    let rt = runtime(s, (width, 560.0));
                    let footer = rt
                        .elements()
                        .into_iter()
                        .find(|e| e.key.as_deref() == Some("onboarding-next"))
                        .unwrap();
                    assert!(
                        footer.rect[0] >= 16.0 && footer.rect[0] + footer.rect[2] <= width - 16.0,
                        "footer x bounds at{width}: {:?}",
                        footer.rect
                    );
                    assert!(
                        footer.rect[1] >= 0.0 && footer.rect[1] + footer.rect[3] <= 560.0,
                        "footer y bounds {:?}",
                        footer.rect
                    );
                    assert!(rt.accessibility_json().to_string().contains("Set up Aiden"));
                }
            }
        }
    }

    #[test]
    fn progress_is_a_compact_read_only_list_and_compact_header_keeps_the_brand() {
        let mut rt = runtime(state(OnboardingStep::Provider), (1200.0, 800.0));
        let progress = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("onboarding-progress"))
            .unwrap();
        assert!(progress.rect[3] <= 76.0, "three20px rows and two8px gaps");
        assert!(rt.accessibility_json().to_string().contains("Current step"));
        click(&mut rt, "onboarding-progress-2");
        assert_eq!(
            rt.state.onboarding.as_ref().unwrap().step,
            OnboardingStep::Provider
        );
        assert!(rt.state.pending_actions.is_empty());
        rt.set_viewport((720.0, 560.0), 1.0);
        rt.frame(0.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("onboarding-brand-32").is_some());
        assert!(rt.find("onboarding-progress").is_none());
    }

    #[test]
    fn tiny_progress_numerals_have_solid_label_contrast_in_both_themes() {
        for dark in [false, true] {
            let mut s = state(OnboardingStep::Profile);
            s.dark = Some(dark);
            let rt = runtime(s, (1200.0, 800.0));
            let nodes = rt.elements();
            let fill = nodes
                .iter()
                .find(|e| e.key.as_deref() == Some("onboarding-progress-mark-0"))
                .unwrap()
                .fill;
            let ink = nodes
                .iter()
                .find(|e| e.text.as_deref() == Some("1"))
                .unwrap()
                .text_color
                .unwrap();
            assert!(
                fill.a >= 0.99 && ink.a >= 0.99,
                "small progress labels must have solid fills"
            );
            let ratio = (fill.luminance().max(ink.luminance()) + 0.05)
                / (fill.luminance().min(ink.luminance()) + 0.05);
            assert!(
                ratio >= 4.5,
                "progress numeral contrast is{ratio}:1, dark={dark}"
            );
        }
    }

    #[test]
    fn retained_back_cannot_move_a_different_local_step() {
        let mut rt = runtime(state(OnboardingStep::Tour), (1200.0, 800.0));
        click(&mut rt, "onboarding-back");
        assert_eq!(
            rt.state.onboarding.as_ref().unwrap().step,
            OnboardingStep::Provider
        );
        assert!(rt.state.pending_actions.is_empty());
        rt.state.onboarding.as_mut().unwrap().step = OnboardingStep::Tour;
        rt.invalidate();
        rt.frame(0.3);
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find("onboarding-back").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.state.onboarding.as_mut().unwrap().step = OnboardingStep::Profile;
        rt.frame(0.0);
        assert_eq!(
            rt.state.onboarding.as_ref().unwrap().step,
            OnboardingStep::Profile
        );
        assert!(rt.state.pending_actions.is_empty());
    }

    #[test]
    fn retained_provider_choice_cannot_erase_skip_or_change_an_active_signin() {
        for during_auth in [false, true] {
            let mut s = state(OnboardingStep::Provider);
            s.local_host.providers.push(super::super::LocalProviderRow {
                id: "other-provider".into(),
                label: "Other provider".into(),
                supports_api_key: true,
                ..Default::default()
            });
            let mut rt = runtime(s, (1200.0, 800.0));
            click(&mut rt, "onboarding-provider-other-provider");
            assert_eq!(
                rt.state
                    .onboarding
                    .as_ref()
                    .unwrap()
                    .selected_provider_id
                    .as_deref(),
                Some("other-provider")
            );
            let (x, y) = rt.find("onboarding-provider-fixture-provider").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            if during_auth {
                rt.state.auth_flow = Some(super::super::LocalAuthFlow {
                    flow_id: "new-flow".into(),
                    provider_id: "other-provider".into(),
                    auth_type: "api_key".into(),
                });
            } else {
                let p = rt.state.onboarding.as_mut().unwrap();
                p.step = OnboardingStep::Tour;
                p.provider_skipped = true;
            }
            rt.frame(0.0);
            let p = rt.state.onboarding.as_ref().unwrap();
            assert_eq!(p.selected_provider_id.as_deref(), Some("other-provider"));
            assert_eq!(p.provider_skipped, !during_auth);
            assert!(rt.state.pending_actions.is_empty());
        }
    }

    #[test]
    fn initial_failure_preserves_retry_and_safe_host_recovery() {
        let mut s = state(OnboardingStep::Profile);
        {
            let p = s.onboarding.as_mut().unwrap();
            p.snapshot.revision.clear();
            p.snapshot.requires_reload = true;
            p.snapshot.error = Some("Could not load setup".into());
        }
        let mut rt = runtime(s, (1200.0, 800.0));
        click(&mut rt, "onboarding-next");
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "onboarding-choose-host");
        assert!(rt.state.onboarding.is_none());
        assert!(rt.state.host_mode.is_none());
        assert!(rt.find("choose-local").is_some());
    }
}
