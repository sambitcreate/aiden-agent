//! The dialog that sets up one web search provider: its key, address and existing sign-in.

use super::view::{
    DIALOG_ENDPOINT_INPUT_KEY, DIALOG_KEY_INPUT_KEY, DIALOG_ZONE_INPUT_KEY, EXISTING_AUTH_MODEL_SELECT_KEY,
    SETUP_DIALOG_KEY, close_setup_dialog, dialog_endpoint_access, dialog_key_access, dialog_zone_access, policy_links,
};
use crate::web_search::key_pool::{KeyPoolSlot, web_search_key_pool_editor};
use crate::web_search::model::{
    OPENAI_EXISTING_AUTH_CONSENT_COPY, WebSearchDialogUi, WebSearchProviderView, WebSearchSnapshot, cost_label,
    credential_label, parse_credential_mode, provider_needs_api_key, provider_needs_endpoint, provider_needs_zone,
    provider_status,
};
use crate::widgets::{info_hint, select_popup};
use crate::{Look, SettingsHost};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::ChoiceCard;
use aiden_ui::components::field::{Focus, SelectSize, input, select_trigger};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, SubmitOnEnter, dialog_footer_explained,
    dialog_submitting,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_with};
use aiden_ui::components::text::{BadgeColor, Ink, Step, badge, callout, styled};
use aiden_ui::pal::Tone;
use aiden_web::search::key_pool::web_search_key_pool_supported;
use aiden_web::search::registry::{Capability, CredentialKind, CredentialMode, ProviderConfig};
use rune::{El, Tx, col, icon, row};

/// `saveConfig`: the endpoint and zone the open provider needs.
fn save_config<H: SettingsHost + 'static>(s: &mut H) {
    let snapshot = s.settings_ui().web_search.snapshot.clone().or_else(|| s.web_search_snapshot().ok());
    let (Some(d), Some(snapshot)) = (s.settings_ui().web_search.dialog.as_ref(), snapshot) else { return };
    let Some(provider) = snapshot.providers.iter().find(|p| p.id == d.provider_id) else { return };
    let pid_cfg = provider.id.clone();
    let config = ProviderConfig {
        endpoint: provider_needs_endpoint(provider).then(|| d.endpoint_draft.text.trim().to_owned()),
        zone: provider_needs_zone(provider).then(|| d.zone_draft.text.trim().to_owned()),
    };
    match s.web_search_set_provider_config(&pid_cfg, &config) {
        Ok(next) => {
            let ws = &mut s.settings_ui_mut().web_search;
            ws.snapshot = Some(next);
            if let Some(d) = ws.dialog.as_mut() {
                d.error = None;
                d.message = Some("Provider settings saved. Setup does not send a test request.".to_owned());
            }
        }
        Err(e) => {
            if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                d.message = None;
                d.error = Some(if e.is_empty() { "Couldn’t save provider settings.".to_owned() } else { e });
            }
        }
    }
}

pub(super) fn provider_setup_dialog<H: SettingsHost + 'static>(
    host: &H,
    snapshot: &WebSearchSnapshot,
    provider: &WebSearchProviderView,
    dialog_ui: &WebSearchDialogUi,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let has_credential =
        provider_needs_api_key(provider) && provider.configured_credential_modes.contains(&CredentialMode::ApiKey);
    let supports_existing_auth =
        provider.id == "openai" && provider.capabilities.contains(&Capability::ExistingProviderAuth);
    let existing_auth_option = if supports_existing_auth {
        snapshot.existing_auth.options.iter().find(|o| o.source_provider_id == "openai")
    } else {
        None
    };
    let existing_auth_status = &snapshot.existing_auth.status;
    let existing_auth_ready = supports_existing_auth
        && existing_auth_status.state == "ready"
        && existing_auth_status.source_provider_id.as_deref() == Some("openai");
    let existing_auth_available = existing_auth_option.is_some_and(|o| o.available && !o.models.is_empty());

    let has_config_fields = provider_needs_endpoint(provider) || provider_needs_zone(provider);

    let mut body = col().w_full().gap(16.0);

    // Provider summary box
    let (_st_label, st_color) = provider_status(provider);
    body = body.child(
        col()
            .w_full()
            .padding(14.0)
            .radius(RADII.card)
            .fill(p.well)
            .gap(8.0)
            .child(styled(provider.label.clone(), Step::SmallStrong, Ink::Primary, p, t))
            .child(styled(provider.description.clone(), Step::Small, Ink::Secondary, p, t).wrap())
            .child(
                row()
                    .flex_wrap()
                    .gap(6.0)
                    .child(badge(cost_label(provider.cost_class), st_color, false, p, t))
                    .child(badge(credential_label(provider.credential_kind), BadgeColor::Gray, false, p, t))
                    .child(badge(
                        if provider.ready { "Ready" } else { "Not ready" },
                        if provider.ready { BadgeColor::Green } else { BadgeColor::Gray },
                        false,
                        p,
                        t,
                    )),
            )
            .child(
                row()
                    .flex_wrap()
                    .items_center()
                    .gap(12.0)
                    .child(
                        row().items_center().gap(6.0).child(icon(&lucide::SHIELD_CHECK, 14.0).color(p.text3)).child(
                            styled(format!("Queries go to {}", provider.label), Step::Small, Ink::Secondary, p, t),
                        ),
                    )
                    .child(policy_links::<H>(provider, look)),
            ),
    );

    // Connection method selector
    if provider.credential_kind == CredentialKind::OptionalApiKey || supports_existing_auth {
        let route_mode_desc = match dialog_ui.route_mode {
            CredentialMode::Anonymous => "No credential is needed for this provider’s free or anonymous connection.",
            CredentialMode::ExistingProviderAuth => {
                "Approve the saved OpenAI account below. Approval never changes the active route."
            }
            _ => "Save a provider-specific API key below. Saving it never activates or selects this provider.",
        };
        let mut method_cards = Vec::new();
        if provider.credential_kind == CredentialKind::OptionalApiKey {
            method_cards.push(ChoiceCard {
                value: "anonymous".to_owned(),
                title: "Built-in free route".to_owned(),
                description: "Use anonymous access where this provider supports it; provider rate limits may apply."
                    .to_owned(),
                badge: None,
            });
        }
        if provider.credential_kind == CredentialKind::OptionalApiKey || provider_needs_api_key(provider) {
            method_cards.push(ChoiceCard {
                value: "api-key".to_owned(),
                title: "Use my API key".to_owned(),
                description: "Store a provider-specific key encrypted on this device.".to_owned(),
                badge: None,
            });
        }
        if supports_existing_auth {
            method_cards.push(ChoiceCard {
                value: "existing-provider-auth".to_owned(),
                title: "Use approved OpenAI account".to_owned(),
                description: "Approve the saved account below; OpenAI quota and billing apply.".to_owned(),
                badge: None,
            });
        }

        // Build radiogroup manually if existing-provider-auth needs disabled state, or via radio_cards.
        let group_key = format!("ws-method-{}", provider.id);
        let group_label = format!("{} connection method", provider.label);
        let mut rg = col().key(group_key.clone()).role("radiogroup").label(group_label).gap(6.0).focus_group();
        for card in &method_cards {
            let checked = card.value == dialog_ui.route_mode.as_str();
            let disabled = card.value == "existing-provider-auth" && !existing_auth_available;
            let val = card.value.clone();
            let name = format!("{} {}", card.title, card.description);
            let mut opt =
                row()
                    .key(format!("{group_key}-{}", card.value))
                    .role("radio")
                    .label(name)
                    .checked(checked)
                    .focus_selected(checked)
                    .focusable(!disabled)
                    .gap(12.0)
                    .padding(12.0)
                    .radius(RADII.card)
                    .fill(if checked { p.list_selection } else { aiden_ui::pal::CLEAR })
                    .hover_fill(if checked { p.list_selection } else { p.list_hover })
                    .focus_default(p)
                    .child(aiden_ui::components::controls::radio_dot(checked, p))
                    .child(
                        col()
                            .gap(2.0)
                            .child(styled(card.title.clone(), Step::Strong, Ink::Primary, p, t))
                            .child(styled(card.description.clone(), Step::Small, Ink::Secondary, p, t)),
                    );
            if disabled {
                opt = opt.disabled(true).opacity(0.45);
            } else {
                opt = opt.on_press(move |s: &mut H| {
                    if let (Some(d), Some(mode)) =
                        (s.settings_ui_mut().web_search.dialog.as_mut(), parse_credential_mode(&val))
                    {
                        d.route_mode = mode;
                    }
                });
            }
            rg = rg.child(opt);
        }

        body = body.child(field(
            "ws-dialog-method-field",
            "Connection method",
            Some(route_mode_desc),
            rg,
            FieldLayout::Vertical,
            Chrome::Default,
            p,
            t,
        ));
    }

    // API key input or key pool editor
    let show_api_key = provider_needs_api_key(provider)
        && (!supports_existing_auth || dialog_ui.route_mode == CredentialMode::ApiKey)
        && (provider.credential_kind != CredentialKind::OptionalApiKey
            || dialog_ui.route_mode == CredentialMode::ApiKey);

    if show_api_key && web_search_key_pool_supported(&provider.id) {
        body = body.child(web_search_key_pool_editor(
            host,
            KeyPoolSlot::SearchDialog,
            &provider.id,
            &provider.label,
            look,
        ));
    } else if show_api_key {
        let key_empty = dialog_ui.key_draft.text.trim().is_empty();
        let pid_save = provider.id.clone();
        let pid_remove = provider.id.clone();
        let key_input = input(
            DIALOG_KEY_INPUT_KEY,
            &format!("{} API key", provider.label),
            &dialog_ui.key_draft,
            dialog_key_access::<H>,
            if has_credential { "Enter a new API key to replace the saved key" } else { "Paste your API key" },
            (false, false),
            Focus {
                focused: dialog_ui.key_focused,
                set: |s: &mut H, on| {
                    if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                        d.key_focused = on;
                    }
                },
            },
            p,
            t,
        );
        let save_btn = Button::<H>::new("ws-dialog-save-key", if has_credential { "Replace key" } else { "Save key" })
            .variant(Variant::Accent)
            .size(Size::Small)
            .icon(&lucide::KEY_ROUND)
            .disabled(key_empty)
            .reduced(look.m.reduced)
            .on_press(move |s: &mut H, _tx: &mut Tx| {
                let value = s
                    .settings_ui()
                    .web_search
                    .dialog
                    .as_ref()
                    .map(|d| d.key_draft.text.trim().to_owned())
                    .unwrap_or_default();
                if value.is_empty() {
                    return;
                }
                match s.web_search_set_credential(&pid_save, &value) {
                    Ok(next) => {
                        let ws = &mut s.settings_ui_mut().web_search;
                        ws.snapshot = Some(next);
                        if let Some(d) = ws.dialog.as_mut() {
                            d.key_draft.clear();
                            d.error = None;
                            d.message = Some(
                                "API key saved. This does not select the provider or send a test request.".to_owned(),
                            );
                        }
                    }
                    Err(e) => {
                        if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                            d.message = None;
                            d.error = Some(if e.is_empty() { "Couldn’t save the API key.".to_owned() } else { e });
                        }
                    }
                }
            })
            .build(p, t);
        let remove_btn = Button::<H>::new("ws-dialog-remove-key", "Remove saved key")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::TRASH_2)
            .disabled(!has_credential)
            .reduced(look.m.reduced)
            .on_press(move |s: &mut H, _tx: &mut Tx| match s.web_search_remove_credential(&pid_remove) {
                Ok(next) => {
                    let ws = &mut s.settings_ui_mut().web_search;
                    ws.snapshot = Some(next);
                    if let Some(d) = ws.dialog.as_mut() {
                        d.key_draft.clear();
                        d.error = None;
                        d.message = Some(
                            "API key removed. The provider’s route membership and Web Search switch are unchanged."
                                .to_owned(),
                        );
                    }
                }
                Err(e) => {
                    if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                        d.message = None;
                        d.error = Some(if e.is_empty() { "Couldn’t remove the API key.".to_owned() } else { e });
                    }
                }
            })
            .build(p, t);

        body = body.child(field(
            "ws-dialog-api-key-field",
            if provider.credential_kind == CredentialKind::OptionalApiKey { "Optional API key" } else { "API key" },
            Some(if has_credential {
                "A key is saved. Enter a new value to replace it, or remove it below. Keys are write-only."
            } else {
                "Stored encrypted on this device. Saving does not select the provider or verify the key."
            }),
            col()
                .w_full()
                .gap(8.0)
                .child(key_input)
                .child(row().flex_wrap().gap(8.0).child(save_btn).child(remove_btn)),
            FieldLayout::Vertical,
            Chrome::Default,
            p,
            t,
        ));
    }

    // OpenAI existing-account consent section
    if supports_existing_auth && (dialog_ui.route_mode == CredentialMode::ExistingProviderAuth || existing_auth_ready) {
        let mut auth_box = col().w_full().padding(12.0).radius(RADII.card).fill(p.well).gap(10.0).child(
            row().w_full().items_start().gap(10.0).child(icon(&lucide::LOCK, 16.0).color(p.text3)).child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(styled(
                        if existing_auth_ready { "OpenAI account approved" } else { "Approve this saved account" },
                        Step::SmallStrong,
                        Ink::Primary,
                        p,
                        t,
                    ))
                    .child(styled(OPENAI_EXISTING_AUTH_CONSENT_COPY, Step::Small, Ink::Secondary, p, t).wrap()),
            ),
        );

        if existing_auth_available {
            let models = existing_auth_option.map(|o| o.models.as_slice()).unwrap_or(&[]);
            let selected_label = models
                .iter()
                .find(|m| m.id == dialog_ui.existing_auth_model_id)
                .map(|m| m.label.as_str())
                .unwrap_or("Choose a Web Search model");
            let model_trigger = select_trigger(
                EXISTING_AUTH_MODEL_SELECT_KEY,
                "OpenAI Web Search model",
                selected_label,
                dialog_ui.existing_auth_model_open,
                (SelectSize::Small, false),
                |s: &mut H| {
                    if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                        d.existing_auth_model_open = !d.existing_auth_model_open;
                    }
                },
                p,
                t,
            );
            let approve_btn = Button::<H>::new(
                "ws-dialog-approve-existing",
                if existing_auth_ready { "Approve again" } else { "Approve for Web Search" },
            )
            .variant(Variant::Accent)
            .size(Size::Small)
            .icon(&lucide::SHIELD_CHECK)
            .disabled(dialog_ui.existing_auth_model_id.is_empty())
            .reduced(look.m.reduced)
            .on_press(|s: &mut H, _tx: &mut Tx| {
                let model_id = s
                    .settings_ui()
                    .web_search
                    .dialog
                    .as_ref()
                    .map(|d| d.existing_auth_model_id.clone())
                    .unwrap_or_default();
                if model_id.is_empty() {
                    return;
                }
                match s.web_search_consent_existing_auth("openai", &model_id) {
                    Ok(next) => {
                        let ws = &mut s.settings_ui_mut().web_search;
                        ws.snapshot = Some(next);
                        if let Some(d) = ws.dialog.as_mut() {
                            d.error = None;
                            d.message = Some(
                                "OpenAI account approved for Web Search. Route selection is unchanged.".to_owned(),
                            );
                        }
                    }
                    Err(e) => {
                        if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                            d.message = None;
                            d.error = Some(if e.is_empty() {
                                "Couldn’t approve the saved OpenAI account.".to_owned()
                            } else {
                                e
                            });
                        }
                    }
                }
            })
            .build(p, t);
            let mut model_select = row().w_full().min_w(0.0).child(model_trigger.grow(1.0).min_w(0.0));
            if dialog_ui.existing_auth_model_open {
                let chosen = &dialog_ui.existing_auth_model_id;
                model_select = model_select.child(select_popup(
                    host,
                    ("ws-existing-model", EXISTING_AUTH_MODEL_SELECT_KEY),
                    models.iter().map(|m| (m.id.clone(), m.label.clone(), m.id == *chosen)).collect(),
                    |ui| ui.web_search.dialog.as_mut().map(|dialog| &mut dialog.existing_auth_model_open),
                    |s: &mut H, id: &str| {
                        if let Some(dialog) = s.settings_ui_mut().web_search.dialog.as_mut() {
                            dialog.existing_auth_model_id = id.to_owned();
                        }
                    },
                    look,
                ));
            }
            auth_box = auth_box
                .child(col().w_full().gap(8.0).child(model_select).child(row().items_center().child(approve_btn)));
        } else {
            auth_box = auth_box.child(
                styled(
                    "No saved OpenAI API key is available to approve. Configure OpenAI in Provider Settings first; this panel will not contact OpenAI to check.",
                    Step::Small,
                    Ink::Tertiary,
                    p,
                    t,
                )
                .wrap(),
            );
        }

        if existing_auth_ready {
            let revoke_btn = Button::<H>::new("ws-dialog-revoke-existing", "Revoke approval")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(look.m.reduced)
                .on_press(|s: &mut H, _tx: &mut Tx| match s.web_search_revoke_existing_auth() {
                    Ok(next) => {
                        let ws = &mut s.settings_ui_mut().web_search;
                        ws.snapshot = Some(next);
                        if let Some(d) = ws.dialog.as_mut() {
                            d.error = None;
                            d.message = Some(
                                "OpenAI account approval revoked. The saved provider credential and route are unchanged."
                                    .to_owned(),
                            );
                        }
                    }
                    Err(e) => {
                        if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                            d.message = None;
                            d.error =
                                Some(if e.is_empty() { "Couldn’t revoke the saved OpenAI account.".to_owned() } else { e });
                        }
                    }
                })
                .build(p, t);
            auth_box = auth_box.child(
                row()
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .child(badge("Approved", BadgeColor::Green, false, p, t))
                    .child(styled(
                        format!("Model: {}", existing_auth_status.model_id.as_deref().unwrap_or("")),
                        Step::Small,
                        Ink::Secondary,
                        p,
                        t,
                    ))
                    .child(revoke_btn),
            );
        } else if existing_auth_status.state != "not-consented" {
            auth_box = auth_box.child(
                styled(
                    format!(
                        "This saved-account approval is unavailable ({}). Approve it again after checking the OpenAI credential above.",
                        existing_auth_status.state
                    ),
                    Step::Small,
                    Ink::Red,
                    p,
                    t,
                )
                .role("alert")
                .wrap(),
            );
        }

        body = body.child(field_with(
            "ws-dialog-existing-auth-field",
            "Saved OpenAI account",
            Some(info_hint(
                host,
                "ws-dialog-existing-auth-hint",
                "saved OpenAI account",
                "Reads local encrypted state only; never sends a request when checking.",
                look,
            )),
            Some("Approval is provider-scoped and separate from route selection."),
            auth_box,
            FieldLayout::Vertical,
            Chrome::Default,
            p,
            t,
        ));
    }

    // Endpoint field
    if provider_needs_endpoint(provider) {
        let endpoint_input = input(
            DIALOG_ENDPOINT_INPUT_KEY,
            &format!("{} endpoint", provider.label),
            &dialog_ui.endpoint_draft,
            dialog_endpoint_access::<H>,
            "https://search.example",
            (false, false),
            Focus {
                focused: dialog_ui.endpoint_focused,
                set: |s: &mut H, on| {
                    if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                        d.endpoint_focused = on;
                    }
                },
            },
            p,
            t,
        );
        body = body.child(field(
            "ws-dialog-endpoint-field",
            "Provider endpoint",
            Some("Required. Stored locally; Aiden only accepts the reviewed endpoint shape for this provider."),
            endpoint_input,
            FieldLayout::Vertical,
            Chrome::Default,
            p,
            t,
        ));
    }

    // Zone field
    if provider_needs_zone(provider) {
        let zone_input = input(
            DIALOG_ZONE_INPUT_KEY,
            &format!("{} zone", provider.label),
            &dialog_ui.zone_draft,
            dialog_zone_access::<H>,
            "serp_api",
            (false, false),
            Focus {
                focused: dialog_ui.zone_focused,
                set: |s: &mut H, on| {
                    if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                        d.zone_focused = on;
                    }
                },
            },
            p,
            t,
        );
        body = body.child(field_with(
            "ws-dialog-zone-field",
            "SERP zone",
            Some(info_hint(
                host,
                "ws-dialog-zone-hint",
                "SERP zone",
                "Non-secret provider configuration stored locally.",
                look,
            )),
            Some("Required. Check billing and quota limits before adding this zone to an automatic route."),
            zone_input,
            FieldLayout::Vertical,
            Chrome::Default,
            p,
            t,
        ));
    }

    if provider.credential_kind == CredentialKind::None {
        body = body.child(callout(
            "No credential required",
            Some("This provider is anonymous. Add it to an explicit route before it can receive a query.".to_owned()),
            None,
            p,
            t,
        ));
    }

    if provider.credential_kind == CredentialKind::ExistingProviderAuth {
        body = body.child(callout(
            "Existing account setup",
            Some("This release does not silently reuse an inference-provider login. Any account binding must be explicit and provider-scoped.".to_owned()),
            None,
            p,
            t,
        ));
    }

    if let Some(err) = &dialog_ui.error {
        body = body.child(callout(err.clone(), None, Some(Tone::Red), p, t).role("alert"));
    }
    if let Some(msg) = &dialog_ui.message {
        body = body.child(styled(msg.clone(), Step::Small, Ink::Secondary, p, t).role("status"));
    }

    let mut dlg_state = DialogState::new();
    dlg_state.open = true;
    dlg_state.opener = dialog_ui.opener.clone();

    let blocked = if provider_needs_endpoint(provider) && dialog_ui.endpoint_draft.text.trim().is_empty() {
        Some("Enter a provider endpoint to save.")
    } else if provider_needs_zone(provider) && dialog_ui.zone_draft.text.trim().is_empty() {
        Some("Enter a SERP zone to save.")
    } else {
        None
    };
    let footer = dialog_footer_explained(
        DialogActions::<H> {
            key: SETUP_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Save provider settings"),
            confirm_hidden: !has_config_fields,
            confirm_disabled: blocked.is_some(),
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, tx: &mut Tx| close_setup_dialog(s, tx)),
            on_confirm: Box::new(|s: &mut H, _tx: &mut Tx| save_config(s)),
        },
        blocked,
        &dlg_state,
        p,
        t,
    );

    // Enter in a field of the key pool adds its key.
    let submit = SubmitOnEnter::except(
        |s: &mut H, _: &mut Tx| save_config(s),
        |key| key.starts_with(KeyPoolSlot::SearchDialog.key_prefix()),
    );
    dialog_submitting(
        (has_config_fields && blocked.is_none()).then_some(submit),
        None,
        DialogFrame {
            key: SETUP_DIALOG_KEY,
            title: &format!("Set up {}", provider.label),
            description: Some(
                "Review what leaves this device, then save only the provider details you choose. Setup performs no network request.",
            ),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        &dlg_state,
        body,
        Some(footer),
        |s: &mut H, tx: &mut Tx| close_setup_dialog(s, tx),
        &look.m,
        p,
        t,
    )
}
