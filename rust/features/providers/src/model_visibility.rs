//! `ProviderModelVisibility` (`renderer/components/settings/provider-model-visibility.tsx`): which
//! of a provider's models the pickers offer.

use aiden_provider_prefs::model_picker_data::{InfoByValue, ModelEntry, create_model_entries};
use aiden_provider_prefs::types::Provider;
use aiden_shared::google_provider::GOOGLE_PROVIDER_ID;
use aiden_shared::model_visibility::is_model_hidden;
use aiden_theme::generated::RADII;
use aiden_ui::Pal;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::text::separator;
use rune::{El, ScrollSpec, TextEdit, col, row, text};

use crate::Look;
use crate::host::{ProvidersHost, ProvidersRequest, RequestId};

/// One change to which models the pickers offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisibilityChange {
    /// Shows or hides one model.
    Model { id: String, hidden: bool },
    /// Hides every model the provider lists now.
    HideAll { models: Vec<String> },
    /// Shows every model.
    ShowAll,
}

/// The section's state, for the provider whose dialog is open.
#[derive(Debug, Clone, Default)]
pub struct VisibilityUi {
    /// The provider this state is about; another provider starts afresh.
    pub provider_id: String,
    pub query: TextEdit,
    pub query_focused: bool,
    pub expanded: bool,
    pub pending: Option<(RequestId, VisibilityChange)>,
}

fn state_for<'a, H: ProvidersHost>(s: &'a mut H, provider_id: &str) -> &'a mut VisibilityUi {
    let ui = &mut s.providers_ui_mut().visibility;
    if ui.provider_id != provider_id {
        *ui = VisibilityUi { provider_id: provider_id.to_owned(), ..VisibilityUi::default() };
    }
    ui
}

fn change<H: ProvidersHost>(s: &mut H, provider_id: &str, change: VisibilityChange) {
    if state_for(s, provider_id).pending.is_some() {
        return;
    }
    let request = ProvidersRequest::SetVisibility { provider_id: provider_id.to_owned(), change: change.clone() };
    let id = s.request(request);
    state_for(s, provider_id).pending = Some((id, change));
}

/// The change is saved, or could not be.
pub(crate) fn done<H: ProvidersHost>(s: &mut H, result: Result<(), String>) {
    s.providers_ui_mut().visibility.pending = None;
    if let Err(error) = result {
        s.toast_error(&error, None);
    }
}

fn note(message: &str, look: &Look) -> El {
    text(message.to_owned()).role("status").font(look.t.small).color(look.p.text3).wrap()
}

fn hairline(p: &Pal) -> El {
    separator(p).mx(16.0)
}

/// The section for `provider`, `None` while it lists no chat model. `policy_hidden` overrides
/// whether transcription-only access hides this provider's models.
pub fn provider_model_visibility<H: ProvidersHost + 'static>(
    host: &H,
    provider: &Provider,
    policy_hidden: Option<bool>,
    look: &Look,
) -> Option<El> {
    provider_model_visibility_section(host, provider, policy_hidden, true, look)
}

/// Like [`provider_model_visibility`], with control over whether a leading hairline separator
/// is prepended above the section (omitted when Model visibility is the first item in a
/// disclosure).
pub fn provider_model_visibility_section<H: ProvidersHost + 'static>(
    host: &H,
    provider: &Provider,
    policy_hidden: Option<bool>,
    leading_separator: bool,
    look: &Look,
) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let entries = create_model_entries(std::slice::from_ref(provider), &InfoByValue::new());
    if entries.is_empty() {
        return None;
    }
    let fresh = VisibilityUi::default();
    let state = Some(&host.providers_ui().visibility).filter(|ui| ui.provider_id == provider.id).unwrap_or(&fresh);
    let pending = state.pending.as_ref().map(|(_, change)| change);
    let is_hidden = |entry: &ModelEntry| is_model_hidden(host.hidden_models(), &provider.id, &entry.model);
    let hidden = entries.iter().filter(|entry| is_hidden(entry)).count();
    let shown = entries.len() - hidden;
    let policy_hidden = policy_hidden.unwrap_or_else(|| {
        provider.id == GOOGLE_PROVIDER_ID && host.gemini_usage_scope() == Some("transcription_only")
    });

    let copy = col()
        .min_w(0.0)
        .grow(1.0)
        .w(0.0)
        .child(text("Model visibility").role("heading").level(3).font(t.small_strong).color(p.text))
        .child(
            text("Hidden models stay configured and keep working in existing chats, but disappear from model pickers on this device and paired Aiden clients. Models the provider adds later start shown.")
                .font(t.small)
                .color(p.text3)
                .mt(2.0)
                .wrap(),
        );
    let mut head = row().w_full().items_start().justify_between().gap(12.0).child(copy);
    let mut tally = row().w_full().items_center().justify_between().gap(8.0).mt(12.0).child(
        text(format!("{shown} shown · {hidden} hidden"))
            .key(format!("model-visibility-count-{}", provider.id))
            .font(t.small)
            .color(p.text3),
    );
    if !policy_hidden {
        let mut bulk = row()
            .role("group")
            .label(format!("{} model visibility actions", provider.label))
            .items_center()
            .justify_end()
            .gap(4.0);
        if shown > 0 {
            let hiding = matches!(pending, Some(VisibilityChange::HideAll { .. }));
            let (id, models) = (provider.id.clone(), provider.models.clone());
            bulk = bulk.child(
                Button::new(
                    format!("model-visibility-hide-all-{}", provider.id),
                    if hiding { "Hiding…" } else { "Hide all" },
                )
                .size(Size::Small)
                .variant(Variant::Transparent)
                .disabled(pending.is_some())
                .on_press(move |s: &mut H, _| change(s, &id, VisibilityChange::HideAll { models: models.clone() }))
                .build(p, t),
            );
        }
        if hidden > 0 {
            let showing = pending == Some(&VisibilityChange::ShowAll);
            let id = provider.id.clone();
            bulk = bulk.child(
                Button::new(
                    format!("model-visibility-show-all-{}", provider.id),
                    if showing { "Showing…" } else { "Show all" },
                )
                .size(Size::Small)
                .variant(Variant::Muted)
                .disabled(pending.is_some())
                .on_press(move |s: &mut H, _| change(s, &id, VisibilityChange::ShowAll))
                .build(p, t),
            );
        }
        head = head.child(bulk);
        let id = provider.id.clone();
        tally = tally.child(
            Button::new(format!("model-visibility-manage-{}", provider.id), "Manage individual models")
                .size(Size::Small)
                .variant(Variant::Transparent)
                .expanded(state.expanded)
                .on_press(move |s: &mut H, _| {
                    let ui = state_for(s, &id);
                    ui.expanded = !ui.expanded;
                })
                .build(p, t),
        );
    }
    let mut section = col()
        .key(format!("model-visibility-{}", provider.id))
        .role("region")
        .label("Model visibility")
        .w_full()
        .min_w(0.0);
    if leading_separator {
        section = section.child(separator(p).mb(16.0));
    }
    section = section.child(head).child(tally);
    if policy_hidden {
        section = section.child(
            note(
                "Google chat models are hidden by transcription-only access. Change Gemini access to Full models before managing model visibility.",
                look,
            )
            .mt(8.0),
        );
    } else if shown == 0 {
        section = section.child(
            note("All models are hidden from new model selections. Existing chats keep their configured model.", look)
                .mt(8.0),
        );
    }
    if !state.expanded || policy_hidden {
        return Some(section);
    }

    let noun = format!("{} models", provider.label);
    let search = ListSearch {
        key: "model-visibility-search",
        noun: &noun,
        placeholder: Some("Search models"),
        aria_label: None,
        edit: &state.query,
        access: |s: &mut H| &mut s.providers_ui_mut().visibility.query,
        full_width: true,
        clearable: true,
        clear_label: None,
        focus: Focus {
            focused: state.query_focused,
            set: |s: &mut H, on| s.providers_ui_mut().visibility.query_focused = on,
        },
    }
    .build(p, t);
    let query = state.query.text.trim().to_lowercase();
    let matching = entries
        .iter()
        .filter(|entry| query.is_empty() || format!("{} {}", entry.label, entry.model).to_lowercase().contains(&query));
    let mut list = col().w_full();
    let mut any = false;
    for entry in matching {
        if any {
            list = list.child(hairline(p));
        }
        any = true;
        let visible = !is_hidden(entry);
        let mut name =
            col().w(0.0).grow(1.0).min_w(0.0).child(text(entry.label.clone()).font(t.small).color(p.text).truncate());
        if entry.label != entry.model {
            name = name.child(text(entry.model.clone()).font(t.mini).color(p.text3).mt(2.0).truncate());
        }
        let (id, model) = (provider.id.clone(), entry.model.clone());
        let mut control = switch(
            &format!("model-visibility-switch-{}", entry.value),
            &format!("{} {} in model pickers", if visible { "Hide" } else { "Show" }, entry.label),
            visible,
            move |s: &mut H| change(s, &id, VisibilityChange::Model { id: model.clone(), hidden: visible }),
            p,
        );
        if pending.is_some() {
            control = control.disabled(true).opacity(DISABLED_OPACITY);
        }
        list =
            list.child(row().w_full().min_h(44.0).items_center().gap(12.0).px(16.0).py(8.0).child(name).child(control));
    }
    if !any {
        list = list.child(
            row()
                .w_full()
                .justify_center()
                .px(12.0)
                .py(16.0)
                .child(text("No matching models.").font(t.small).color(p.text3)),
        );
    }
    Some(section.child(
        col().key(format!("model-visibility-controls-{}", provider.id)).w_full().mt(8.0).gap(8.0).child(search).child(
            col().w_full().max_h(288.0).radius(RADII.card).fill(p.well).scroll(ScrollSpec::default()).child(list),
        ),
    ))
}
