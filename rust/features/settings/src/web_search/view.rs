//! Settings → Web Search page (`renderer/components/settings/web-search-settings.tsx`).

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{self, ChoiceCard, radio_cards};
use aiden_ui::components::field::{Focus, ListSearch, SelectSize, input, select_trigger};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_row_button_tx, field_set, settings_card_fill};
use aiden_ui::components::text::{BadgeColor, Ink, Step, badge, callout, empty_state, styled};
use aiden_ui::pal::Tone;
use aiden_web::search::key_pool::web_search_key_pool_supported;
use aiden_web::search::registry::{
    Capability, ConfigurationStatus, CostClass, CredentialKind, CredentialMode, ProviderConfig, RouteEntry, Selection,
};
use rune::{El, Key, TextEdit, Tx, col, icon, row, text};

use crate::web_search::key_pool::{KeyPoolSlot, web_search_key_pool_editor};
use crate::web_search::model::{
    DEFAULT_FALLBACK_ON, OPENAI_EXISTING_AUTH_CONSENT_COPY, WebSearchDialogUi, WebSearchFilter, WebSearchProviderView,
    WebSearchSettingsView, WebSearchSnapshot, cost_label, credential_label, credential_mode_label,
    default_credential_mode, fallback_label, parse_credential_mode, provider_matches_filter, provider_matches_search,
    provider_needs_api_key, provider_needs_endpoint, provider_needs_zone, provider_status, route_status_label,
};
use crate::web_search::web_page::web_page_settings;
use crate::{Look, SettingsHost};

pub const WEB_SEARCH_PAGE_KEY: &str = "settings-web-search-page";
pub const MASTER_SWITCH_KEY: &str = "settings-web-search-enabled";
pub const BROWSE_PROVIDERS_KEY: &str = "settings-web-search-browse";
pub const ROUTING_TOGGLE_KEY: &str = "settings-web-search-routing-toggle";
pub const BROWSER_HEADING_KEY: &str = "settings-web-search-browser-heading";
pub const DETAIL_HEADING_KEY: &str = "settings-web-search-detail-heading";
pub const BROWSER_SEARCH_KEY: &str = "settings-web-search-catalog-search";
pub const MORE_PROVIDERS_TOGGLE_KEY: &str = "settings-web-search-more-toggle";
pub const SETUP_DIALOG_KEY: &str = "settings-web-search-setup-dialog";
pub const DIALOG_KEY_INPUT_KEY: &str = "settings-web-search-dialog-key";
pub const DIALOG_ENDPOINT_INPUT_KEY: &str = "settings-web-search-dialog-endpoint";
pub const DIALOG_ZONE_INPUT_KEY: &str = "settings-web-search-dialog-zone";
pub const ADD_ROUTE_SELECT_KEY: &str = "settings-web-search-add-route";
pub const FIXED_PROVIDER_SELECT_KEY: &str = "settings-web-search-fixed-provider";
pub const EXISTING_AUTH_MODEL_SELECT_KEY: &str = "settings-web-search-existing-auth-model";

fn catalog_search_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().web_search.search
}

fn dialog_key_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().web_search.dialog.get_or_insert_with(WebSearchDialogUi::default).key_draft
}

fn dialog_endpoint_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().web_search.dialog.get_or_insert_with(WebSearchDialogUi::default).endpoint_draft
}

fn dialog_zone_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().web_search.dialog.get_or_insert_with(WebSearchDialogUi::default).zone_draft
}

fn provider_row_key(provider_id: &str) -> String {
    format!("settings-web-search-provider-row-{provider_id}")
}

fn open_setup_dialog<H: SettingsHost>(
    host: &mut H,
    snapshot: &WebSearchSnapshot,
    provider: &WebSearchProviderView,
    opener_key: String,
) {
    let route_entry = snapshot.route_entry_for(&provider.id);
    let route_mode = route_entry.map(|e| e.credential_mode).unwrap_or_else(|| default_credential_mode(provider));
    let config = snapshot.settings.config(&provider.id);
    let endpoint = config.and_then(|c| c.endpoint.as_deref()).unwrap_or("");
    let zone = config.and_then(|c| c.zone.as_deref()).unwrap_or("");
    let existing_opt = snapshot.existing_auth.options.iter().find(|o| o.source_provider_id == "openai");
    let model_id = snapshot
        .existing_auth
        .status
        .model_id
        .clone()
        .filter(|id| existing_opt.is_some_and(|o| o.models.iter().any(|m| &m.id == id)))
        .or_else(|| existing_opt.and_then(|o| o.models.first().map(|m| m.id.clone())))
        .unwrap_or_default();

    let ws = &mut host.settings_ui_mut().web_search;
    if web_search_key_pool_supported(&provider.id) {
        ws.dialog_key_pool.reset_for(&provider.id);
        if let Ok(pool_state) = host.web_search_key_pool_get(&provider.id) {
            host.settings_ui_mut().web_search.dialog_key_pool.state = Some(pool_state);
        }
    }
    host.settings_ui_mut().web_search.dialog = Some(WebSearchDialogUi {
        provider_id: provider.id.clone(),
        route_mode,
        // `type="password"`: the key is masked while typed.
        key_draft: TextEdit::default().secure(),
        key_focused: false,
        endpoint_draft: TextEdit::new(endpoint),
        endpoint_focused: false,
        zone_draft: TextEdit::new(zone),
        zone_focused: false,
        existing_auth_model_id: model_id,
        existing_auth_model_open: false,
        message: None,
        error: None,
        opener: Some(opener_key),
    });
}

fn close_setup_dialog<H: SettingsHost>(host: &mut H, tx: &mut Tx) {
    let opener = host.settings_ui_mut().web_search.dialog.take().and_then(|d| d.opener);
    if let Some(key) = opener {
        tx.return_focus(key, tx.focus_visible());
    }
}

/// Ensures the initial snapshot is loaded into `WebSearchUi`.
pub fn ensure_loaded<H: SettingsHost>(host: &mut H) {
    if host.settings_ui().web_search.initialized {
        return;
    }
    host.settings_ui_mut().web_search.initialized = true;
    match host.web_search_snapshot() {
        Ok(snap) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.snapshot = Some(snap);
            ws.load_error = None;
        }
        Err(err) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.snapshot = None;
            ws.load_error = Some(err);
        }
    }
    if let Some(wf) = host.web_fetch_snapshot() {
        crate::web_search::web_page::sync_web_page_ui(&mut host.settings_ui_mut().web_search.web_page, &wf);
        host.settings_ui_mut().web_search.web_fetch_snapshot = Some(wf);
    }
}

/// Renders Settings → Web Search (`WebSearchSettings`).
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().web_search;

    let snapshot = if ui.initialized {
        ui.snapshot.clone()
    } else {
        match host.web_search_snapshot() {
            Ok(s) => Some(s),
            Err(err) => {
                return load_error_view::<H>(&err, look);
            }
        }
    };

    let Some(snapshot) = snapshot else {
        if let Some(err) = &ui.load_error {
            return load_error_view::<H>(err, look);
        }
        return empty_state("Web Search is not configured", None, None, true, p, t).key(WEB_SEARCH_PAGE_KEY);
    };

    let mut root = match ui.view {
        WebSearchSettingsView::Providers => {
            if let Some(detail_id) = &ui.browser_provider_id
                && let Some(provider) = snapshot.shipped_providers().find(|p| &p.id == detail_id)
            {
                provider_detail_view(host, &snapshot, provider, look)
            } else {
                provider_browser_view(host, &snapshot, look)
            }
        }
        WebSearchSettingsView::Overview => overview_view(host, &snapshot, look),
    };

    if let Some(dialog_ui) = &ui.dialog
        && let Some(provider) = snapshot.providers.iter().find(|p| p.id == dialog_ui.provider_id)
    {
        root = root.child(provider_setup_dialog(host, &snapshot, provider, dialog_ui, look));
    }

    root
}

fn load_error_view<H: SettingsHost + 'static>(_err: &str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let red = p.status(Tone::Red);
    let retry = Button::<H>::new("settings-web-search-retry", "Try again")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::REFRESH_CW)
        .reduced(look.m.reduced)
        .on_press(|s: &mut H, _tx: &mut Tx| match s.web_search_snapshot() {
            Ok(snap) => {
                let ws = &mut s.settings_ui_mut().web_search;
                ws.initialized = true;
                ws.snapshot = Some(snap);
                ws.load_error = None;
            }
            Err(e) => {
                let ws = &mut s.settings_ui_mut().web_search;
                ws.initialized = true;
                ws.snapshot = None;
                ws.load_error = Some(e);
            }
        })
        .build(p, t);

    row()
        .key("settings-web-search-load-error")
        .role("alert")
        .w_full()
        .items_start()
        .gap(12.0)
        .padding(16.0)
        .radius(RADII.card)
        .fill(red.surface)
        .child(icon(&lucide::TRIANGLE_ALERT, 16.0).color(red.ink))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(styled("Web Search settings are unavailable", Step::SmallStrong, Ink::Primary, p, t))
                .child(
                    styled(
                        "Aiden could not read the device-local provider catalog. No provider was contacted.",
                        Step::Small,
                        Ink::Secondary,
                        p,
                        t,
                    )
                    .wrap(),
                )
                .child(retry),
        )
}

struct RouteSummary {
    mode_summary: String,
    route_ready_count: usize,
    route_total: usize,
    provider_labels: Vec<String>,
    recipient_summary: String,
    cost_summary: &'static str,
    status_color: BadgeColor,
}

fn summarize_route(snapshot: &WebSearchSnapshot) -> RouteSummary {
    let shipped: Vec<&WebSearchProviderView> = snapshot.shipped_providers().collect();
    let active_route = &snapshot.route;
    let route_ready_count = active_route
        .iter()
        .filter(|entry| {
            shipped.iter().any(|p| p.id == entry.provider_id)
                && snapshot.route_readiness.iter().find(|r| r.provider_id == entry.provider_id).is_some_and(|r| r.ready)
        })
        .count();
    let route_providers: Vec<&WebSearchProviderView> =
        active_route.iter().filter_map(|entry| shipped.iter().copied().find(|p| p.id == entry.provider_id)).collect();
    let provider_labels: Vec<String> = route_providers.iter().map(|p| p.label.clone()).collect();
    let recipient_summary = match provider_labels.len() {
        0 => "No ready destination is selected.".to_owned(),
        1 => format!("A derived query may be sent to {} only when search is used.", provider_labels[0]),
        _ => format!(
            "After an eligible failure, the same derived query may be sent sequentially to {}; Aiden never fans out.",
            provider_labels.join(", ")
        ),
    };
    let may_use_billing = route_providers.iter().any(|p| matches!(p.cost_class, CostClass::Paid | CostClass::Quota));
    let only_free = !route_providers.is_empty()
        && route_providers.iter().all(|p| matches!(p.cost_class, CostClass::BuiltInFree | CostClass::ProviderFree));
    let cost_summary = if may_use_billing {
        "May use provider quota or paid usage"
    } else if only_free {
        "Free route"
    } else if route_providers.iter().any(|p| p.cost_class == CostClass::SelfHosted) {
        "Uses your self-hosted service"
    } else {
        "Review provider cost before use"
    };
    let mode_summary = match &snapshot.selection {
        Selection::Automatic { .. } => {
            format!("Automatic · {} destination{}", active_route.len(), if active_route.len() == 1 { "" } else { "s" })
        }
        Selection::Fixed { .. } => {
            format!("Fixed · {}", provider_labels.first().map(String::as_str).unwrap_or("Unavailable provider"))
        }
    };
    let status_color = if route_ready_count == active_route.len() && !active_route.is_empty() {
        BadgeColor::Green
    } else if route_ready_count == 0 {
        BadgeColor::Red
    } else {
        BadgeColor::Gray
    };
    RouteSummary {
        mode_summary,
        route_ready_count,
        route_total: active_route.len(),
        provider_labels,
        recipient_summary,
        cost_summary,
        status_color,
    }
}

fn overview_view<H: SettingsHost + 'static>(host: &H, snapshot: &WebSearchSnapshot, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().web_search;
    let summary = summarize_route(snapshot);
    let enabled = snapshot.settings.enabled;

    let master_switch = controls::switch(
        MASTER_SWITCH_KEY,
        "Allow Web Search",
        enabled,
        move |s: &mut H| {
            let next_enabled = !enabled;
            match s.web_search_set_enabled(next_enabled) {
                Ok(next) => {
                    let ws = &mut s.settings_ui_mut().web_search;
                    ws.snapshot = Some(next);
                    ws.error = None;
                    ws.notice = Some(if next_enabled {
                        "Web Search is on. No request is made until an eligible chat uses search.".to_owned()
                    } else {
                        "Web Search is off. Your route and credentials are preserved.".to_owned()
                    });
                    if let Some(wf) = s.web_fetch_snapshot() {
                        s.settings_ui_mut().web_search.web_fetch_snapshot = Some(wf);
                    }
                }
                Err(e) => {
                    let ws = &mut s.settings_ui_mut().web_search;
                    ws.notice = None;
                    ws.error = Some(if e.is_empty() { "Couldn’t save Web Search settings.".to_owned() } else { e });
                }
            }
        },
        p,
    );

    let header = row()
        .w_full()
        .items_start()
        .justify_between()
        .gap(16.0)
        .mx(4.0)
        .mb(26.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text("Web Search").role("heading").level(1).label("Web Search").font(t.settings_h1).color(p.text),
                )
                .child(
                    styled(
                        "Search current information in attended conversations. No startup or background search occurs.",
                        Step::Regular,
                        Ink::Secondary,
                        p,
                        t,
                    )
                    .wrap(),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(styled(
                    if enabled { "On" } else { "Off" },
                    Step::SmallStrong,
                    if enabled { Ink::Primary } else { Ink::Secondary },
                    p,
                    t,
                ))
                .child(master_switch),
        );

    // Current search setup card
    let accent = p.status(Tone::Accent);
    let mut setup_card = col()
        .key("settings-web-search-current-setup")
        .role("region")
        .label("Current search setup")
        .w_full()
        .mb(28.0)
        .padding(16.0)
        .radius(aiden_theme::generated::SETTINGS.card_radius)
        .fill(settings_card_fill(p))
        .gap(14.0)
        .child(
            row()
                .items_start()
                .gap(12.0)
                .child(
                    row()
                        .w(40.0)
                        .h(40.0)
                        .items_center()
                        .justify_center()
                        .radius(RADII.control)
                        .fill(accent.surface)
                        .child(icon(&lucide::GLOBE, 20.0).color(accent.ink)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(6.0)
                        .child(styled("Current search setup", Step::Strong, Ink::Primary, p, t))
                        .child(
                            row()
                                .flex_wrap()
                                .items_center()
                                .gap(6.0)
                                .child(badge(
                                    if enabled { "Available" } else { "Turned off" },
                                    if enabled { BadgeColor::Green } else { BadgeColor::Gray },
                                    false,
                                    p,
                                    t,
                                ))
                                .child(badge(
                                    format!("{}/{} ready", summary.route_ready_count, summary.route_total),
                                    summary.status_color,
                                    false,
                                    p,
                                    t,
                                ))
                                .child(badge(summary.cost_summary, BadgeColor::Gray, false, p, t)),
                        ),
                ),
        );

    let mut route_box = col().w_full().px(14.0).py(12.0).radius(RADII.control).fill(p.well).gap(6.0);
    let mut mode_row = row().flex_wrap().items_center().gap(8.0).child(styled(
        summary.mode_summary.clone(),
        Step::SmallStrong,
        Ink::Primary,
        p,
        t,
    ));
    if !summary.provider_labels.is_empty() {
        mode_row = mode_row.child(styled(summary.provider_labels.join(" → "), Step::Small, Ink::Secondary, p, t));
    }
    route_box = route_box
        .child(mode_row)
        .child(styled(summary.recipient_summary.clone(), Step::Small, Ink::Secondary, p, t).wrap());
    setup_card = setup_card.child(route_box);

    if summary.route_ready_count == 0 {
        setup_card = setup_card.child(
            callout(
                "No listed provider is ready",
                Some("Open Routing options or browse providers to finish setup. Searches fail closed until a destination is ready.".to_owned()),
                Some(Tone::Red),
                p,
                t,
            )
            .role("alert"),
        );
    }

    let browse_btn = Button::<H>::new(BROWSE_PROVIDERS_KEY, "Browse providers")
        .variant(Variant::Filled)
        .size(Size::Small)
        .reduced(look.m.reduced)
        .on_press(|s: &mut H, tx: &mut Tx| {
            let ws = &mut s.settings_ui_mut().web_search;
            ws.view = WebSearchSettingsView::Providers;
            ws.browser_provider_id = None;
            tx.focus_when_shown(BROWSER_HEADING_KEY, true);
        })
        .build(p, t);

    let routing_label = format!(
        "Routing options {} · {}/{} ready",
        summary.mode_summary, summary.route_ready_count, summary.route_total
    );
    let routing_btn = Button::<H>::new(ROUTING_TOGGLE_KEY, routing_label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::CHEVRON_DOWN)
        .reduced(look.m.reduced)
        .on_press(|s: &mut H, _tx: &mut Tx| {
            let ws = &mut s.settings_ui_mut().web_search;
            ws.routing_expanded = !ws.routing_expanded;
            ws.add_route_select_open = false;
            ws.fixed_provider_select_open = false;
        })
        .build(p, t)
        .expanded(ui.routing_expanded);

    setup_card = setup_card.child(row().flex_wrap().items_center().gap(8.0).child(browse_btn).child(routing_btn));

    let mut page = col().key(WEB_SEARCH_PAGE_KEY).w_full().min_w(0.0).child(header).child(setup_card);

    if let Some(err) = &ui.error {
        let red = p.status(Tone::Red);
        page = page.child(
            row()
                .key("settings-web-search-error")
                .role("alert")
                .w_full()
                .mb(28.0)
                .items_start()
                .gap(8.0)
                .padding(12.0)
                .radius(RADII.card)
                .fill(red.surface)
                .child(icon(&lucide::TRIANGLE_ALERT, 16.0).color(red.ink))
                .child(styled(err.clone(), Step::Small, Ink::Red, p, t).grow(1.0).wrap())
                .child(
                    Button::<H>::new("settings-web-search-dismiss-error", "Dismiss Web Search error")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::X)
                        .icon_only()
                        .reduced(look.m.reduced)
                        .on_press(|s: &mut H, _tx: &mut Tx| {
                            s.settings_ui_mut().web_search.error = None;
                        })
                        .build(p, t),
                ),
        );
    }

    if let Some(notice) = &ui.notice {
        page = page
            .child(styled(notice.clone(), Step::Small, Ink::Secondary, p, t).role("status").mx(4.0).mb(16.0).wrap());
    }

    if ui.routing_expanded {
        page = page.child(routing_options_section(host, snapshot, look));
    }

    // Connected providers section
    let configured_providers: Vec<&WebSearchProviderView> = snapshot
        .shipped_providers()
        .filter(|pr| {
            pr.cost_class != CostClass::BuiltInFree && pr.configuration_status == ConfigurationStatus::Configured
        })
        .collect();
    if !configured_providers.is_empty() {
        let mut list_card =
            col().w_full().radius(aiden_theme::generated::SETTINGS.card_radius).fill(settings_card_fill(p));
        for pr in configured_providers.iter().take(3) {
            list_card = list_card.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(12.0)
                    .px(16.0)
                    .py(12.0)
                    .child(styled(pr.label.clone(), Step::SmallStrong, Ink::Primary, p, t).grow(1.0).truncate())
                    .child(styled(cost_label(pr.cost_class), Step::Small, Ink::Secondary, p, t))
                    .child(badge(
                        if pr.ready { "Ready" } else { "Connected" },
                        if pr.ready { BadgeColor::Green } else { BadgeColor::Gray },
                        false,
                        p,
                        t,
                    )),
            );
        }
        let manage_btn = Button::<H>::new("settings-web-search-connected-manage", "Manage")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(look.m.reduced)
            .on_press(|s: &mut H, tx: &mut Tx| {
                let ws = &mut s.settings_ui_mut().web_search;
                ws.view = WebSearchSettingsView::Providers;
                ws.browser_provider_id = None;
                tx.focus_when_shown(BROWSER_HEADING_KEY, true);
            })
            .build(p, t);
        page = page.child(
            col()
                .role("region")
                .label("Connected providers")
                .w_full()
                .mb(28.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .px(4.0)
                        .child(
                            row()
                                .items_center()
                                .gap(8.0)
                                .child(styled("Connected providers", Step::SmallStrong, Ink::Secondary, p, t))
                                .child(badge(format!("{}", configured_providers.len()), BadgeColor::Gray, false, p, t)),
                        )
                        .child(manage_btn),
                )
                .child(list_card),
        );
    }

    if let Some(web_pages) = web_page_settings(host, look) {
        page = page.child(web_pages);
    }

    // Privacy and access
    let bots_enabled = host.web_search_bots_enabled();
    let grant_copy = format!(
        "Turning Web Search off preserves routes and credentials. {} still require their own explicit Web Search grant.",
        if bots_enabled { "Bots and schedules" } else { "Schedules" }
    );
    let mut grant_buttons = row().flex_wrap().gap(8.0).mt(4.0);
    if bots_enabled {
        grant_buttons = grant_buttons.child(
            Button::<H>::new("settings-web-search-bot-grants", "Manage Bot grants")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(look.m.reduced)
                .on_press(|s: &mut H, tx: &mut Tx| s.web_search_navigate_grants("/bots", tx))
                .build(p, t),
        );
    }
    grant_buttons = grant_buttons.child(
        Button::<H>::new("settings-web-search-schedule-grants", "Manage schedule grants")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(look.m.reduced)
            .on_press(|s: &mut H, tx: &mut Tx| s.web_search_navigate_grants("/scheduled", tx))
            .build(p, t),
    );

    let privacy = row()
        .key("settings-web-search-privacy")
        .role("region")
        .label("Privacy and access")
        .w_full()
        .items_start()
        .gap(12.0)
        .padding(16.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(icon(&lucide::LOCK, 18.0).color(p.text2))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .child(styled("Privacy and access", Step::Strong, Ink::Primary, p, t))
                .child(
                    styled(
                        "Avoid private information. Provider keys remain encrypted on this device and are never passed to the model.",
                        Step::Small,
                        Ink::Secondary,
                        p,
                        t,
                    )
                    .wrap(),
                )
                .child(styled(grant_copy, Step::Small, Ink::Secondary, p, t).wrap())
                .child(grant_buttons),
        );

    page.child(privacy)
}

fn routing_options_section<H: SettingsHost + 'static>(host: &H, snapshot: &WebSearchSnapshot, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().web_search;
    let shipped: Vec<WebSearchProviderView> = snapshot.shipped_providers().cloned().collect();
    let mode_value = match &snapshot.selection {
        Selection::Automatic { .. } => "automatic",
        Selection::Fixed { .. } => "fixed",
    };

    let policy_cards = vec![
        ChoiceCard {
            value: "automatic".to_owned(),
            title: "Automatic".to_owned(),
            description: "Try listed destinations in order after an eligible failure.".to_owned(),
            badge: None,
        },
        ChoiceCard {
            value: "fixed".to_owned(),
            title: "Fixed provider".to_owned(),
            description: "Send only to one destination; failures stay visible.".to_owned(),
            badge: None,
        },
    ];

    let snap_for_policy = snapshot.clone();
    let policy_radios = radio_cards(
        "settings-web-search-policy",
        "Web Search routing policy",
        &policy_cards,
        mode_value,
        move |s: &mut H, val: &str| match val {
            "automatic" => apply_automatic_selection(s, &snap_for_policy),
            "fixed" => {
                let target_id = match &snap_for_policy.selection {
                    Selection::Fixed { provider_id, .. } => Some(provider_id.clone()),
                    Selection::Automatic { .. } => snap_for_policy.shipped_providers().next().map(|pr| pr.id.clone()),
                };
                if let Some(id) = target_id {
                    apply_fixed_selection(s, &snap_for_policy, &id);
                }
            }
            _ => {}
        },
        p,
        t,
    );

    let mut rows = vec![field(
        "web-search-policy-field",
        "Choose a routing policy",
        Some(
            "Automatic follows your ordered route and may continue only for the disclosed fallback categories. Fixed uses exactly one provider and never falls back.",
        ),
        policy_radios,
        FieldLayout::Vertical,
        Chrome::Settings,
        p,
        t,
    )];

    match &snapshot.selection {
        Selection::Automatic { fallback_on, .. } => {
            let active_route = &snapshot.route;
            let total = active_route.len();
            let mut list = col()
                .key("settings-web-search-route-list")
                .role("list")
                .label("Ordered automatic Web Search route")
                .w_full()
                .gap(8.0);

            for (index, entry) in active_route.iter().enumerate() {
                let provider = shipped.iter().find(|pr| pr.id == entry.provider_id);
                let readiness = snapshot.route_readiness.iter().find(|r| r.provider_id == entry.provider_id);
                let (status_label, status_color) = route_status_label(provider, readiness);
                let provider_label = provider.map(|pr| pr.label.as_str()).unwrap_or("Unavailable provider").to_owned();

                let route_up = active_route.clone();
                let route_down = active_route.clone();
                let route_key = active_route.clone();
                let route_remove = active_route.clone();
                let label_for_remove = provider_label.clone();

                let item = row()
                    .key(format!("settings-web-search-route-entry-{}", entry.provider_id))
                    .role("listitem")
                    .label(format!("{provider_label} {status_label}"))
                    .focusable(true)
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(8.0)
                    .px(10.0)
                    .py(8.0)
                    .radius(RADII.control)
                    .fill(p.well)
                    .hover_fill(p.list_hover)
                    .focus_default(p)
                    .child(
                        row()
                            .w(24.0)
                            .h(24.0)
                            .items_center()
                            .justify_center()
                            .radius(RADII.pill)
                            .fill(p.control)
                            .child(text(format!("{}", index + 1)).font(t.small_strong).color(p.text3)),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(6.0)
                                    .child(styled(provider_label.clone(), Step::SmallStrong, Ink::Primary, p, t))
                                    .child(badge(status_label, status_color, false, p, t)),
                            )
                            .child(styled(
                                credential_mode_label(entry.credential_mode),
                                Step::Small,
                                Ink::Tertiary,
                                p,
                                t,
                            )),
                    )
                    .child(
                        row()
                            .items_center()
                            .gap(2.0)
                            .child(
                                Button::<H>::new(
                                    format!("ws-route-up-{}", entry.provider_id),
                                    format!("Move {provider_label} up"),
                                )
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .icon(&lucide::ARROW_UP)
                                .icon_only()
                                .disabled(index == 0)
                                .reduced(look.m.reduced)
                                .on_press(move |s: &mut H, _tx: &mut Tx| move_route_entry(s, &route_up, index, -1))
                                .build(p, t),
                            )
                            .child(
                                Button::<H>::new(
                                    format!("ws-route-down-{}", entry.provider_id),
                                    format!("Move {provider_label} down"),
                                )
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .icon(&lucide::ARROW_DOWN)
                                .icon_only()
                                .disabled(index + 1 == total)
                                .reduced(look.m.reduced)
                                .on_press(move |s: &mut H, _tx: &mut Tx| move_route_entry(s, &route_down, index, 1))
                                .build(p, t),
                            )
                            .child(
                                Button::<H>::new(
                                    format!("ws-route-remove-{}", entry.provider_id),
                                    format!("Remove {provider_label} from automatic route"),
                                )
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .icon(&lucide::TRASH_2)
                                .icon_only()
                                .disabled(total <= 1)
                                .reduced(look.m.reduced)
                                .on_press(move |s: &mut H, _tx: &mut Tx| {
                                    remove_route_entry(s, &route_remove, index, &label_for_remove);
                                })
                                .build(p, t),
                            ),
                    )
                    .on_key(move |s: &mut H, ev: &rune::KeyEvent, _tx: &mut Tx| {
                        if !ev.mods.alt {
                            return false;
                        }
                        match ev.key {
                            Key::Up => {
                                move_route_entry(s, &route_key, index, -1);
                                true
                            }
                            Key::Down => {
                                move_route_entry(s, &route_key, index, 1);
                                true
                            }
                            _ => false,
                        }
                    });
                list = list.child(item);
            }

            let remaining: Vec<WebSearchProviderView> =
                shipped.iter().filter(|pr| !active_route.iter().any(|e| e.provider_id == pr.id)).cloned().collect();

            let mut add_block = col().w_full().gap(6.0);
            let add_trigger = select_trigger(
                ADD_ROUTE_SELECT_KEY,
                "Add provider to automatic route",
                "Add a provider to the route…",
                ui.add_route_select_open,
                (SelectSize::Small, remaining.is_empty()),
                |s: &mut H| {
                    let ws = &mut s.settings_ui_mut().web_search;
                    ws.add_route_select_open = !ws.add_route_select_open;
                },
                p,
                t,
            );
            add_block = add_block.child(add_trigger);

            if ui.add_route_select_open && !remaining.is_empty() {
                let mut listbox = col()
                    .key("settings-web-search-add-route-listbox")
                    .role("listbox")
                    .label("Add provider to automatic route")
                    .w_full()
                    .padding(4.0)
                    .radius(RADII.card)
                    .fill(p.popover)
                    .gap(2.0);
                for pr in &remaining {
                    let option_text = format!("{} · {}", pr.label, cost_label(pr.cost_class));
                    let pr_clone = pr.clone();
                    let route_clone = active_route.clone();
                    listbox = listbox.child(
                        row()
                            .key(format!("ws-add-route-opt-{}", pr.id))
                            .role("option")
                            .label(option_text.clone())
                            .focusable(true)
                            .w_full()
                            .px(10.0)
                            .py(6.0)
                            .radius(RADII.control)
                            .hover_fill(p.list_hover)
                            .focus_default(p)
                            .child(styled(option_text, Step::Small, Ink::Primary, p, t))
                            .on_press(move |s: &mut H| {
                                s.settings_ui_mut().web_search.add_route_select_open = false;
                                add_provider_to_route(s, &route_clone, &pr_clone);
                            }),
                    );
                }
                add_block = add_block.child(listbox);
            }

            if remaining.is_empty() {
                add_block = add_block.child(styled(
                    "All shipped providers are already listed.",
                    Step::Small,
                    Ink::Tertiary,
                    p,
                    t,
                ));
            }

            // Fallback conditions disclosure
            let mut fallback_badges = row().flex_wrap().gap(6.0);
            for kind in fallback_on {
                fallback_badges = fallback_badges.child(badge(fallback_label(kind), BadgeColor::Gray, false, p, t));
            }
            let fallback_box = col()
                .key("settings-web-search-fallback-details")
                .w_full()
                .px(12.0)
                .py(8.0)
                .radius(RADII.control)
                .fill(p.well)
                .gap(8.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text2))
                        .child(styled("Fallback conditions", Step::SmallStrong, Ink::Secondary, p, t)),
                )
                .child(
                    styled(
                        "Automatic can continue after these categories. Authentication, invalid configuration, cancellation, and policy failures stop immediately.",
                        Step::Small,
                        Ink::Secondary,
                        p,
                        t,
                    )
                    .wrap(),
                )
                .child(fallback_badges);

            rows.push(field(
                "web-search-route-field",
                "Ordered automatic route",
                Some("Aiden never fans out. Each destination receives the query only if it is listed here and the previous failure is eligible for fallback."),
                col().w_full().gap(12.0).child(list).child(add_block).child(fallback_box),
                FieldLayout::Vertical,
                Chrome::Settings,
                p,
                t,
            ));
        }
        Selection::Fixed { provider_id, credential_mode } => {
            let fixed_provider = shipped.iter().find(|pr| pr.id == *provider_id);
            let fixed_label = fixed_provider.map(|pr| pr.label.as_str()).unwrap_or("Unavailable provider");
            let readiness = snapshot.route_readiness.iter().find(|r| r.provider_id == *provider_id);
            let (status_label, status_color) = route_status_label(fixed_provider, readiness);
            let selected_mode = *credential_mode;

            let mut fixed_col = col().w_full().gap(10.0);
            fixed_col = fixed_col.child(select_trigger(
                FIXED_PROVIDER_SELECT_KEY,
                "Fixed Web Search provider",
                fixed_label,
                ui.fixed_provider_select_open,
                (SelectSize::Small, false),
                |s: &mut H| {
                    let ws = &mut s.settings_ui_mut().web_search;
                    ws.fixed_provider_select_open = !ws.fixed_provider_select_open;
                },
                p,
                t,
            ));

            if ui.fixed_provider_select_open {
                let mut listbox = col()
                    .key("settings-web-search-fixed-provider-listbox")
                    .role("listbox")
                    .label("Fixed Web Search provider")
                    .w_full()
                    .padding(4.0)
                    .radius(RADII.card)
                    .fill(p.popover)
                    .gap(2.0);
                for pr in &shipped {
                    let option_text = format!("{} · {}", pr.label, cost_label(pr.cost_class));
                    let snap_clone = snapshot.clone();
                    let pr_id = pr.id.clone();
                    listbox = listbox.child(
                        row()
                            .key(format!("ws-fixed-opt-{}", pr.id))
                            .role("option")
                            .label(option_text.clone())
                            .focusable(true)
                            .w_full()
                            .px(10.0)
                            .py(6.0)
                            .radius(RADII.control)
                            .hover_fill(p.list_hover)
                            .focus_default(p)
                            .child(styled(option_text, Step::Small, Ink::Primary, p, t))
                            .on_press(move |s: &mut H| {
                                s.settings_ui_mut().web_search.fixed_provider_select_open = false;
                                apply_fixed_selection(s, &snap_clone, &pr_id);
                            }),
                    );
                }
                fixed_col = fixed_col.child(listbox);
            }

            let detail_text = if status_color == BadgeColor::Red {
                "Finish provider setup or choose another shipped destination. Requests fail closed until this provider is ready.".to_owned()
            } else {
                format!("Uses {}.", credential_mode_label(selected_mode))
            };
            fixed_col = fixed_col.child(
                row().w_full().items_start().gap(10.0).padding(12.0).radius(RADII.control).fill(p.well).child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            row()
                                .flex_wrap()
                                .items_center()
                                .gap(8.0)
                                .child(styled(fixed_label, Step::SmallStrong, Ink::Primary, p, t))
                                .child(badge(status_label, status_color, false, p, t)),
                        )
                        .child(styled(detail_text, Step::Small, Ink::Secondary, p, t).wrap()),
                ),
            );

            rows.push(field(
                "web-search-fixed-field",
                "Fixed provider",
                Some("This destination receives every Web Search request while selected. Fixed mode never silently tries another provider."),
                fixed_col,
                FieldLayout::Vertical,
                Chrome::Settings,
                p,
                t,
            ));
        }
    }

    field_set("web-search-routing-options", "Routing options", None, rows, Chrome::Settings, p, t)
}

fn apply_automatic_selection<H: SettingsHost>(host: &mut H, snapshot: &WebSearchSnapshot) {
    let route = match &snapshot.selection {
        Selection::Automatic { route, .. } => route.clone(),
        Selection::Fixed { .. } => {
            if !snapshot.route.is_empty() {
                snapshot.route.clone()
            } else {
                let default_pr = snapshot
                    .shipped_providers()
                    .find(|pr| pr.automatic_by_default)
                    .or_else(|| snapshot.shipped_providers().next());
                default_pr
                    .map(|pr| {
                        vec![RouteEntry { provider_id: pr.id.clone(), credential_mode: default_credential_mode(pr) }]
                    })
                    .unwrap_or_default()
            }
        }
    };
    if route.is_empty() {
        return;
    }
    let fallback_on = match &snapshot.selection {
        Selection::Automatic { fallback_on, .. } => fallback_on.clone(),
        Selection::Fixed { .. } => DEFAULT_FALLBACK_ON.iter().map(|s| (*s).to_owned()).collect(),
    };
    let next_sel = Selection::Automatic { route, fallback_on };
    match host.web_search_set_selection(&next_sel) {
        Ok(next) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.snapshot = Some(next);
            ws.error = None;
            ws.notice = Some(
                "Automatic routing selected. Aiden will try only the destinations listed below, in order.".to_owned(),
            );
        }
        Err(e) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.notice = None;
            ws.error = Some(if e.is_empty() { "Couldn’t save Web Search settings.".to_owned() } else { e });
            ws.routing_expanded = true;
        }
    }
}

fn apply_fixed_selection<H: SettingsHost>(host: &mut H, snapshot: &WebSearchSnapshot, provider_id: &str) {
    let Some(provider) = snapshot.shipped_providers().find(|pr| pr.id == provider_id) else {
        return;
    };
    let mode = snapshot
        .route_entry_for(provider_id)
        .map(|e| e.credential_mode)
        .unwrap_or_else(|| default_credential_mode(provider));
    let next_sel = Selection::Fixed { provider_id: provider.id.clone(), credential_mode: mode };
    match host.web_search_set_selection(&next_sel) {
        Ok(next) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.snapshot = Some(next);
            ws.error = None;
            ws.notice = Some(format!("Fixed provider set to {}. Fixed mode never falls back.", provider.label));
        }
        Err(e) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.notice = None;
            ws.error = Some(if e.is_empty() { "Couldn’t save Web Search settings.".to_owned() } else { e });
            ws.routing_expanded = true;
        }
    }
}

fn add_provider_to_route<H: SettingsHost>(host: &mut H, active_route: &[RouteEntry], provider: &WebSearchProviderView) {
    let mut route = active_route.to_vec();
    if !route.iter().any(|e| e.provider_id == provider.id) {
        route.push(RouteEntry { provider_id: provider.id.clone(), credential_mode: default_credential_mode(provider) });
    }
    match host.web_search_set_automatic_route(&route) {
        Ok(next) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.snapshot = Some(next);
            ws.error = None;
            ws.notice = Some(format!("{} added to the automatic route.", provider.label));
        }
        Err(e) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.notice = None;
            ws.error = Some(if e.is_empty() { "Couldn’t save Web Search settings.".to_owned() } else { e });
            ws.routing_expanded = true;
        }
    }
}

fn move_route_entry<H: SettingsHost>(host: &mut H, active_route: &[RouteEntry], index: usize, delta: i32) {
    let next_index = index as i32 + delta;
    if next_index < 0 || (next_index as usize) >= active_route.len() {
        return;
    }
    let mut route = active_route.to_vec();
    let entry = route.remove(index);
    route.insert(next_index as usize, entry);
    match host.web_search_set_automatic_route(&route) {
        Ok(next) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.snapshot = Some(next);
            ws.error = None;
        }
        Err(e) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.notice = None;
            ws.error = Some(if e.is_empty() { "Couldn’t save Web Search settings.".to_owned() } else { e });
            ws.routing_expanded = true;
        }
    }
}

fn remove_route_entry<H: SettingsHost>(host: &mut H, active_route: &[RouteEntry], index: usize, provider_label: &str) {
    if active_route.len() <= 1 || index >= active_route.len() {
        return;
    }
    let mut route = active_route.to_vec();
    route.remove(index);
    match host.web_search_set_automatic_route(&route) {
        Ok(next) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.snapshot = Some(next);
            ws.error = None;
            ws.notice = Some(format!("{provider_label} removed from the automatic route."));
        }
        Err(e) => {
            let ws = &mut host.settings_ui_mut().web_search;
            ws.notice = None;
            ws.error = Some(if e.is_empty() { "Couldn’t save Web Search settings.".to_owned() } else { e });
            ws.routing_expanded = true;
        }
    }
}

fn provider_browser_view<H: SettingsHost + 'static>(host: &H, snapshot: &WebSearchSnapshot, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().web_search;
    let summary = summarize_route(snapshot);
    let fixed_provider_id = match &snapshot.selection {
        Selection::Fixed { provider_id, .. } => Some(provider_id.as_str()),
        Selection::Automatic { .. } => None,
    };

    let search_lower = ui.search.text.trim().to_lowercase();
    let filtering = !search_lower.is_empty() || ui.filter != WebSearchFilter::All;
    let filtered: Vec<&WebSearchProviderView> = snapshot
        .shipped_providers()
        .filter(|pr| provider_matches_search(pr, &search_lower) && provider_matches_filter(pr, ui.filter))
        .collect();

    let builtin: Vec<&WebSearchProviderView> = filtered
        .iter()
        .copied()
        .filter(|pr| pr.automatic_by_default || pr.cost_class == CostClass::BuiltInFree)
        .collect();
    let connected: Vec<&WebSearchProviderView> = filtered
        .iter()
        .copied()
        .filter(|pr| {
            !pr.automatic_by_default
                && pr.cost_class != CostClass::BuiltInFree
                && pr.configuration_status == ConfigurationStatus::Configured
        })
        .collect();
    let more: Vec<&WebSearchProviderView> = filtered
        .iter()
        .copied()
        .filter(|pr| !builtin.iter().any(|b| b.id == pr.id) && !connected.iter().any(|c| c.id == pr.id))
        .collect();
    let visible_more: &[&WebSearchProviderView] = if filtering || ui.show_more_providers { &more } else { &[] };

    let back_btn = Button::<H>::new("settings-web-search-back-overview", "Back to Web Search")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::CHEVRON_LEFT)
        .reduced(look.m.reduced)
        .on_press(|s: &mut H, tx: &mut Tx| {
            let ws = &mut s.settings_ui_mut().web_search;
            ws.view = WebSearchSettingsView::Overview;
            ws.browser_provider_id = None;
            tx.focus_when_shown(BROWSE_PROVIDERS_KEY, true);
        })
        .build(p, t);

    let heading = col()
        .mx(4.0)
        .gap(4.0)
        .child(
            text("Browse providers")
                .key(BROWSER_HEADING_KEY)
                .role("heading")
                .level(1)
                .label("Browse providers")
                .focusable(true)
                .font(t.settings_h1)
                .color(p.text),
        )
        .child(
            styled(
                "Compare reviewed search services, then open one to configure it. Saving credentials never selects a provider or makes a network request.",
                Step::Regular,
                Ink::Secondary,
                p,
                t,
            )
            .wrap(),
        );

    let route_banner = col()
        .role("region")
        .label("Current Web Search route")
        .w_full()
        .px(16.0)
        .py(12.0)
        .radius(RADII.card)
        .fill(p.well)
        .gap(6.0)
        .child(
            row()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .child(styled("Current route", Step::SmallStrong, Ink::Primary, p, t))
                .child(badge(summary.mode_summary, summary.status_color, false, p, t))
                .child(styled(
                    format!("{}/{} ready · {}", summary.route_ready_count, summary.route_total, summary.cost_summary),
                    Step::Small,
                    Ink::Secondary,
                    p,
                    t,
                )),
        )
        .child(styled(summary.recipient_summary, Step::Small, Ink::Secondary, p, t).wrap());

    let search_field = col()
        .w_full()
        .child(
            ListSearch {
                key: BROWSER_SEARCH_KEY,
                noun: "shipped Web Search providers",
                placeholder: Some("Search shipped providers…"),
                aria_label: Some("Search shipped Web Search providers"),
                edit: &ui.search,
                access: catalog_search_access::<H>,
                full_width: true,
                clearable: true,
                clear_label: None,
                focus: Focus {
                    focused: ui.search_focused,
                    set: |s: &mut H, on| {
                        s.settings_ui_mut().web_search.search_focused = on;
                    },
                },
            }
            .build(p, t),
        )
        .on_key_preview(|s: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key != Key::Escape {
                return false;
            }
            let ws = &mut s.settings_ui_mut().web_search;
            if !ws.search.text.is_empty() {
                ws.search.clear();
            } else {
                ws.view = WebSearchSettingsView::Overview;
                ws.browser_provider_id = None;
                tx.focus_when_shown(BROWSE_PROVIDERS_KEY, true);
            }
            true
        });

    let mut filter_group = row().role("group").label("Filter providers").flex_wrap().gap(6.0);
    for option in WebSearchFilter::ALL {
        let active = ui.filter == option;
        filter_group = filter_group.child(
            Button::<H>::new(format!("ws-filter-{}", option.id()), option.label())
                .variant(if active { Variant::Muted } else { Variant::Transparent })
                .size(Size::Small)
                .pressed(active)
                .reduced(look.m.reduced)
                .on_press(move |s: &mut H, _tx: &mut Tx| {
                    s.settings_ui_mut().web_search.filter = option;
                })
                .build(p, t),
        );
    }

    let count_line = styled(
        format!(
            "{} shipped provider{} · select one for details",
            filtered.len(),
            if filtered.len() == 1 { "" } else { "s" }
        ),
        Step::Small,
        Ink::Tertiary,
        p,
        t,
    );

    let mut groups = col().w_full().gap(20.0);
    if !builtin.is_empty() {
        groups = groups.child(provider_list_group::<H>("Built in", &builtin, &snapshot.route, fixed_provider_id, look));
    }
    if !connected.is_empty() {
        groups =
            groups.child(provider_list_group::<H>("Connected", &connected, &snapshot.route, fixed_provider_id, look));
    }
    if !visible_more.is_empty() {
        groups = groups.child(provider_list_group::<H>(
            "More providers",
            visible_more,
            &snapshot.route,
            fixed_provider_id,
            look,
        ));
    }
    if !more.is_empty() && !filtering {
        let label = if ui.show_more_providers {
            "Show fewer providers".to_owned()
        } else {
            format!("Show {} more providers", more.len())
        };
        groups = groups.child(
            Button::<H>::new(MORE_PROVIDERS_TOGGLE_KEY, label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::CHEVRON_DOWN)
                .reduced(look.m.reduced)
                .on_press(|s: &mut H, _tx: &mut Tx| {
                    let ws = &mut s.settings_ui_mut().web_search;
                    ws.show_more_providers = !ws.show_more_providers;
                })
                .build(p, t)
                .expanded(ui.show_more_providers),
        );
    }

    if filtered.is_empty() {
        let clear_btn = Button::<H>::new("ws-clear-filters", "Clear search and filters")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(look.m.reduced)
            .on_press(|s: &mut H, _tx: &mut Tx| {
                let ws = &mut s.settings_ui_mut().web_search;
                ws.search.clear();
                ws.filter = WebSearchFilter::All;
            })
            .build(p, t);
        groups = groups.child(empty_state(
            "No shipped providers match",
            Some("Clear the search and filters to browse every reviewed provider.".to_owned()),
            Some(clear_btn),
            true,
            p,
            t,
        ));
    }

    col()
        .key(WEB_SEARCH_PAGE_KEY)
        .w_full()
        .min_w(0.0)
        .gap(20.0)
        .child(row().w_full().justify_start().child(back_btn))
        .child(heading)
        .child(route_banner)
        .child(
            col()
                .w_full()
                .gap(12.0)
                .child(
                    text("Provider catalog")
                        .role("heading")
                        .level(2)
                        .label("Provider catalog")
                        .font(t.strong)
                        .color(p.text),
                )
                .child(search_field)
                .child(filter_group)
                .child(count_line)
                .child(groups),
        )
}

fn provider_list_group<H: SettingsHost + 'static>(
    title: &str,
    providers: &[&WebSearchProviderView],
    route: &[RouteEntry],
    fixed_provider_id: Option<&str>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut card = col().w_full().radius(aiden_theme::generated::SETTINGS.card_radius).fill(settings_card_fill(p));
    for pr in providers {
        let in_route = route.iter().any(|e| e.provider_id == pr.id);
        let is_fixed = fixed_provider_id == Some(pr.id.as_str());
        let (status_label, status_color) = provider_status(pr);
        let connection = if pr.cost_class == CostClass::BuiltInFree {
            "Built in"
        } else if pr.configuration_status == ConfigurationStatus::Configured {
            "Connected"
        } else {
            "Setup required"
        };
        let pr_id = pr.id.clone();
        let mut trailing_row = row().items_center().gap(8.0);
        if is_fixed {
            trailing_row = trailing_row.child(badge("Active", BadgeColor::Blue, false, p, t));
        } else if in_route {
            trailing_row = trailing_row.child(badge("In route", BadgeColor::Gray, false, p, t));
        }
        trailing_row = trailing_row
            .child(badge(status_label, status_color, false, p, t))
            .child(icon(&lucide::CHEVRON_RIGHT, 16.0).color(p.text3));
        let desc = format!("{connection} · {}", cost_label(pr.cost_class));
        card = card.child(field_row_button_tx(
            &provider_row_key(&pr.id),
            None,
            &pr.label,
            Some(&desc),
            Some((trailing_row, status_label)),
            move |s: &mut H, tx: &mut Tx| {
                s.settings_ui_mut().web_search.browser_provider_id = Some(pr_id.clone());
                tx.focus_when_shown(DETAIL_HEADING_KEY, true);
            },
            p,
            t,
        ));
    }

    col()
        .role("region")
        .label(format!("{title} {}", providers.len()))
        .w_full()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .px(4.0)
                .child(styled(title, Step::SmallStrong, Ink::Secondary, p, t))
                .child(badge(format!("{}", providers.len()), BadgeColor::Gray, false, p, t)),
        )
        .child(card)
}

fn policy_links<H: SettingsHost + 'static>(provider: &WebSearchProviderView, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let privacy_url = provider.privacy_url.clone();
    let terms_url = provider.terms_url.clone();
    row()
        .flex_wrap()
        .items_center()
        .gap(12.0)
        .child(
            row()
                .key(format!("ws-privacy-link-{}", provider.id))
                .role("link")
                .label("Privacy")
                .focusable(true)
                .items_center()
                .gap(4.0)
                .child(styled("Privacy", Step::Small, Ink::Secondary, p, t))
                .child(icon(&lucide::EXTERNAL_LINK, 14.0).color(p.text2))
                .on_press(move |s: &mut H| s.web_search_open_url(&privacy_url)),
        )
        .child(
            row()
                .key(format!("ws-terms-link-{}", provider.id))
                .role("link")
                .label("Terms")
                .focusable(true)
                .items_center()
                .gap(4.0)
                .child(styled("Terms", Step::Small, Ink::Secondary, p, t))
                .child(icon(&lucide::EXTERNAL_LINK, 14.0).color(p.text2))
                .on_press(move |s: &mut H| s.web_search_open_url(&terms_url)),
        )
}

fn provider_detail_view<H: SettingsHost + 'static>(
    _host: &H,
    snapshot: &WebSearchSnapshot,
    provider: &WebSearchProviderView,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let in_route = snapshot.route.iter().any(|e| e.provider_id == provider.id);
    let fixed_provider_id = match &snapshot.selection {
        Selection::Fixed { provider_id, .. } => Some(provider_id.as_str()),
        Selection::Automatic { .. } => None,
    };
    let is_fixed = fixed_provider_id == Some(provider.id.as_str());
    let (status_label, status_color) = provider_status(provider);
    let back_row_key = provider_row_key(&provider.id);

    let back_btn = Button::<H>::new("settings-web-search-back-all", "All providers")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::CHEVRON_LEFT)
        .reduced(look.m.reduced)
        .on_press(move |s: &mut H, tx: &mut Tx| {
            s.settings_ui_mut().web_search.browser_provider_id = None;
            tx.focus_when_shown(back_row_key.clone(), true);
        })
        .build(p, t);

    let heading = col()
        .mx(4.0)
        .gap(4.0)
        .child(
            text(provider.label.clone())
                .key(DETAIL_HEADING_KEY)
                .role("heading")
                .level(1)
                .label(provider.label.clone())
                .focusable(true)
                .font(t.settings_h1)
                .color(p.text),
        )
        .child(
            styled(
                "Review connection, cost, and privacy details. Configuration never sends a search or changes the active route by itself.",
                Step::Regular,
                Ink::Secondary,
                p,
                t,
            )
            .wrap(),
        );

    let configure_key = format!("ws-configure-{}", provider.id);
    let configure_label =
        if provider.configuration_status == ConfigurationStatus::Configured { "Manage" } else { "Configure" };
    let snap_for_cfg = snapshot.clone();
    let pr_for_cfg = provider.clone();
    let cfg_key_clone = configure_key.clone();
    let configure_btn = Button::<H>::new(configure_key, configure_label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .reduced(look.m.reduced)
        .on_press(move |s: &mut H, _tx: &mut Tx| {
            open_setup_dialog(s, &snap_for_cfg, &pr_for_cfg, cfg_key_clone.clone());
        })
        .build(p, t);

    let action_btn = if fixed_provider_id.is_some() {
        let snap_for_fix = snapshot.clone();
        let pid_for_fix = provider.id.clone();
        Button::<H>::new(
            format!("ws-use-fixed-{}", provider.id),
            if is_fixed { "Fixed provider" } else { "Use for search" },
        )
        .variant(if is_fixed { Variant::Muted } else { Variant::Filled })
        .size(Size::Small)
        .disabled(is_fixed)
        .pressed(is_fixed)
        .reduced(look.m.reduced)
        .on_press(move |s: &mut H, _tx: &mut Tx| apply_fixed_selection(s, &snap_for_fix, &pid_for_fix))
        .build(p, t)
    } else if in_route {
        Button::<H>::new(format!("ws-in-route-{}", provider.id), "In route")
            .variant(Variant::Muted)
            .size(Size::Small)
            .icon(&lucide::CHECK)
            .disabled(true)
            .pressed(true)
            .reduced(look.m.reduced)
            .build(p, t)
    } else {
        let route_for_add = snapshot.route.clone();
        let pr_for_add = provider.clone();
        Button::<H>::new(format!("ws-add-to-route-{}", provider.id), "Add to route")
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon(&lucide::PLUS)
            .reduced(look.m.reduced)
            .on_press(move |s: &mut H, _tx: &mut Tx| add_provider_to_route(s, &route_for_add, &pr_for_add))
            .build(p, t)
    };

    let mut card_badges = row()
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child(styled(provider.label.clone(), Step::Strong, Ink::Primary, p, t))
        .child(badge(status_label, status_color, false, p, t));
    if in_route {
        card_badges = card_badges.child(badge("In route", BadgeColor::Blue, false, p, t));
    }

    let kv = |k: &str, v: String| {
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(styled(k, Step::Small, Ink::Tertiary, p, t))
            .child(styled(v, Step::Small, Ink::Secondary, p, t))
    };

    let card = col()
        .key(format!("ws-provider-card-{}", provider.id))
        .w_full()
        .padding(16.0)
        .radius(aiden_theme::generated::SETTINGS.card_radius)
        .fill(settings_card_fill(p))
        .gap(12.0)
        .child(
            col()
                .gap(4.0)
                .child(card_badges)
                .child(styled(provider.description.clone(), Step::Small, Ink::Secondary, p, t).wrap()),
        )
        .child(
            col()
                .gap(6.0)
                .child(kv("Cost", cost_label(provider.cost_class).to_owned()))
                .child(kv("Setup", credential_label(provider.credential_kind).to_owned()))
                .child(kv("Data recipient", provider.label.clone())),
        )
        .child(policy_links::<H>(provider, look))
        .child(row().w_full().justify_end().gap(8.0).child(configure_btn).child(action_btn));

    let request_free = callout(
        "Setup is request-free",
        Some("Saving provider details stores them on this device. It does not test the connection, enable Web Search, or select this provider.".to_owned()),
        None,
        p,
        t,
    );

    col()
        .key(WEB_SEARCH_PAGE_KEY)
        .w_full()
        .min_w(0.0)
        .gap(20.0)
        .child(row().w_full().justify_start().child(back_btn))
        .child(heading)
        .child(card)
        .child(request_free)
}

fn provider_setup_dialog<H: SettingsHost + 'static>(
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
    let config_valid = (!provider_needs_endpoint(provider) || !dialog_ui.endpoint_draft.text.trim().is_empty())
        && (!provider_needs_zone(provider) || !dialog_ui.zone_draft.text.trim().is_empty());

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
            auth_box = auth_box
                .child(col().w_full().gap(8.0).child(model_trigger).child(row().items_center().child(approve_btn)));

            if dialog_ui.existing_auth_model_open {
                let mut listbox = col()
                    .role("listbox")
                    .label("OpenAI Web Search model")
                    .w_full()
                    .padding(4.0)
                    .radius(RADII.card)
                    .fill(p.popover)
                    .gap(2.0);
                for m in models {
                    let mid = m.id.clone();
                    listbox = listbox.child(
                        row()
                            .key(format!("ws-existing-model-{}", m.id))
                            .role("option")
                            .label(m.label.clone())
                            .focusable(true)
                            .w_full()
                            .px(10.0)
                            .py(6.0)
                            .radius(RADII.control)
                            .hover_fill(p.list_hover)
                            .child(styled(m.label.clone(), Step::Small, Ink::Primary, p, t))
                            .on_press(move |s: &mut H| {
                                if let Some(d) = s.settings_ui_mut().web_search.dialog.as_mut() {
                                    d.existing_auth_model_id = mid.clone();
                                    d.existing_auth_model_open = false;
                                }
                            }),
                    );
                }
                auth_box = auth_box.child(listbox);
            }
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

        body = body.child(field(
            "ws-dialog-existing-auth-field",
            "Saved OpenAI account",
            Some("Approval is provider-scoped and separate from route selection. It reads local encrypted state only; it does not send a request."),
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
            Some("Non-secret endpoint configuration is stored locally. Aiden accepts only the reviewed endpoint shape for this provider."),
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
        body = body.child(field(
            "ws-dialog-zone-field",
            "SERP zone",
            Some("The zone is non-secret provider configuration. Keep billing and quota implications in mind before adding this destination to an automatic route."),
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

    let pid_cfg = provider.id.clone();
    let needs_ep = provider_needs_endpoint(provider);
    let needs_zn = provider_needs_zone(provider);
    let footer = dialog_footer(
        DialogActions::<H> {
            key: SETUP_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Save provider settings"),
            confirm_hidden: !has_config_fields,
            confirm_disabled: !config_valid,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, tx: &mut Tx| close_setup_dialog(s, tx)),
            on_confirm: Box::new(move |s: &mut H, _tx: &mut Tx| {
                if !has_config_fields {
                    return;
                }
                let config = {
                    let Some(d) = s.settings_ui().web_search.dialog.as_ref() else { return };
                    ProviderConfig {
                        endpoint: needs_ep.then(|| d.endpoint_draft.text.trim().to_owned()),
                        zone: needs_zn.then(|| d.zone_draft.text.trim().to_owned()),
                    }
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
                            d.error =
                                Some(if e.is_empty() { "Couldn’t save provider settings.".to_owned() } else { e });
                        }
                    }
                }
            }),
        },
        &dlg_state,
        p,
        t,
    );

    dialog(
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
