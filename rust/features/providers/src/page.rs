//! `ProvidersSettings` (renderer/components/settings/providers-settings.tsx) and
//! `GuidedProviderChooser` (renderer/components/guided-provider-chooser.tsx).

use aiden_core::Platform;
use aiden_provider_prefs::pi_provider_display::{resolve_provider_icon_slug, split_pi_builtin_providers};
use aiden_provider_prefs::types::Provider;
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{info_hint_content, info_hint_trigger};
use aiden_ui::components::settings::{Chrome, settings_card_fill, settings_disclosure};
use aiden_ui::components::skeleton::page_skeleton;
use aiden_ui::components::text::{BadgeColor, badge_icon, separator};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, icon, row, text};

use crate::Look;
use crate::dialogs;
use crate::host::{ChooserMethod, ProvidersHost, ProvidersLoad, ProvidersRequest, Runtime};

/// Element keys.
pub const CONNECT_KEY: &str = "providers-connect";
pub const ADVANCED_KEY: &str = "providers-advanced";
pub const ADD_CUSTOM_KEY: &str = "providers-add-custom";
pub const UPDATE_CATALOGS_KEY: &str = "providers-update-catalogs";
pub const HINT_KEY: &str = "providers-hint";
pub const CODEX_ID: &str = "openai-codex";

/// `localComputerNoun`.
pub fn local_computer_noun(platform: Platform) -> &'static str {
    if platform == Platform::MacOs { "Mac" } else { "computer" }
}

/// `statusBadge`: (label, colour, check icon).
pub fn status_badge(p: &Provider) -> (&'static str, BadgeColor, bool) {
    if p.is_builtin == Some(true) {
        return if p.has_key {
            ("Configured", BadgeColor::Gray, false)
        } else {
            ("Needs attention", BadgeColor::Warning, false)
        };
    }
    if !p.needs_key {
        ("No key needed", BadgeColor::Blue, false)
    } else if p.has_key {
        ("Key saved", BadgeColor::Green, true)
    } else {
        ("Needs API key", BadgeColor::Warning, false)
    }
}

/// The page's connection lists: (configured built-ins, custom providers, all built-ins).
pub fn connections(list: &[Provider]) -> (Vec<Provider>, Vec<Provider>, Vec<Provider>) {
    let list: Vec<&Provider> = list.iter().filter(|p| p.id != CODEX_ID).collect();
    let builtins: Vec<Provider> = list.iter().filter(|p| p.is_builtin == Some(true)).map(|p| (*p).clone()).collect();
    let custom: Vec<Provider> = list.iter().filter(|p| p.is_builtin != Some(true)).map(|p| (*p).clone()).collect();
    let configured: Vec<Provider> =
        builtins.iter().filter(|p| p.has_key || p.can_logout == Some(true)).cloned().collect();
    (configured, custom, builtins)
}

/// A provider mark in a 32 px control tile (`size-8 rounded-control bg-control`).
pub fn provider_tile(provider: &Provider, p: &Pal) -> El {
    el().size(32.0, 32.0).radius(RADII.control).fill(p.control).items_center().justify_center().child(provider_mark(
        &provider.id,
        &provider.label,
        18.0,
        p,
    ))
}

/// [`provider_tile`] with the provider's own artwork when it has some.
fn artwork_tile<H: ProvidersHost>(host: &H, provider: &Provider, size: (f32, f32), p: &Pal) -> El {
    let (tile, mark) = size;
    let pixels = provider.artwork.as_ref().and_then(|artwork| host.provider_artwork(artwork));
    let mark = match &pixels {
        Some(pixels) => aiden_ui::components::marks::custom_provider_artwork(pixels, mark),
        None => provider_mark(&provider.id, &provider.label, mark, p),
    };
    el().size(tile, tile).radius(RADII.control).fill(p.control).items_center().justify_center().child(mark)
}

/// The editor's icon preview (`size-10`, mark `size-6`).
pub(crate) fn editor_artwork_tile<H: ProvidersHost>(host: &H, provider: &Provider, p: &Pal) -> El {
    artwork_tile(host, provider, (40.0, 24.0), p)
}

/// `ProviderIcon`: the provider's logo, else its initial (`MarkInitial`).
pub fn provider_mark(id: &str, label: &str, size: f32, p: &Pal) -> El {
    resolve_provider_icon_slug(id, None)
        .and_then(|slug| aiden_ui::components::marks::provider_icon(slug, size, p))
        .unwrap_or_else(|| {
            let initial: String = label.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            el().size(size, size)
                .radius(size * 0.28)
                .fill(p.control)
                .items_center()
                .justify_center()
                .child(text(initial).font(rune::TextStyle::new(size * 0.62, 600.0)).color(p.text2))
        })
}

fn status(provider: &Provider, p: &Pal, t: &Type) -> El {
    let (label, color, check) = status_badge(provider);
    badge_icon(label, check.then_some(&aiden_icons::lucide::CHECK), color, false, p, t)
}

fn setup_row<H: ProvidersHost>(host: &H, provider: &Provider, subtitle: String, action: El, p: &Pal, t: &Type) -> El {
    row()
        .key(format!("provider-row-{}", provider.id))
        .items_center()
        .gap(12.0)
        .px(16.0)
        .py(12.0)
        .child(artwork_tile(host, provider, (32.0, 18.0), p))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .min_w(0.0)
                        .items_center()
                        .gap(8.0)
                        .child(text(provider.label.clone()).font(t.strong).color(p.text).truncate().min_w(0.0))
                        .child(status(provider, p, t)),
                )
                .child(text(subtitle).font(t.small).color(p.text3).truncate().mt(2.0)),
        )
        .child(action)
}

fn settings_card(el: El, p: &Pal) -> El {
    let mut c = el.radius(SETTINGS.card_radius).fill(settings_card_fill(p));
    for s in p.elevation.control {
        c = c.box_shadow(aiden_ui::pal::to_shadow(s));
    }
    c
}

fn card(p: &Pal) -> El {
    settings_card(col().w_full(), p)
}

fn connect_toggle<H: ProvidersHost>(s: &mut H, _: &mut Tx) {
    let ui = s.providers_ui_mut();
    ui.chooser_open = !ui.chooser_open;
    ui.chooser = Default::default();
}

/// `refreshProviders`: one manual catalog update per press, never while one runs.
pub fn update_catalogs<H: ProvidersHost>(s: &mut H) {
    if s.providers_ui().catalog_pending.is_some() {
        return;
    }
    s.providers_ui_mut().catalog_outcome = None;
    let id = s.request(ProvidersRequest::UpdateCatalogs);
    s.providers_ui_mut().catalog_pending = Some(id);
}

/// The Model catalog field's live line.
pub fn catalog_line<H: ProvidersHost>(host: &H) -> String {
    if let Some(o) = &host.providers_ui().catalog_outcome {
        return o.clone();
    }
    let status = host.catalog_status();
    let source = if status.source == "device-cache" { "device cache" } else { "bundled snapshot" };
    match status.fetched_at {
        Some(at) => format!("Model details: {source} · updated {at}"),
        None => format!("Model details: {source}"),
    }
}

/// A `Field` on a Settings page (`.settings-page .settings-field-horizontal`): two equal
/// `minmax(0, 1fr)` columns, the label (`text-strong`, 400) with its hint and the description
/// (`mt-0.5 max-w-[34rem] text-small text-secondary`) on the left, and the control right-aligned
/// and centred (`.settings-field-control`: flex, `justify-content: flex-end`) on the right.
fn settings_split_field(
    key: &str,
    label: &str,
    hint: Option<El>,
    description: Option<El>,
    control: El,
    p: &Pal,
    t: &Type,
) -> El {
    let mut label_row =
        row().items_center().gap(6.0).child(text(label.to_owned()).font(t.strong_plain).color(p.text).min_w(0.0));
    if let Some(hint) = hint {
        label_row = label_row.child(hint);
    }
    let mut copy = col().w(0.0).grow(1.0).min_w(0.0).child(label_row);
    if let Some(d) = description {
        copy = copy.child(col().mt(2.0).max_w(544.0).child(d));
    }
    row()
        .key(key.to_owned())
        .role("group")
        .label(label.to_owned())
        .w_full()
        .items_center()
        .px(SETTINGS.row_inset)
        .py(12.0)
        .min_h(64.0)
        .gap(SETTINGS.row_gap)
        .child(copy)
        .child(row().w(0.0).grow(1.0).min_w(0.0).items_center().justify_end().child(control))
}

fn advanced<H: ProvidersHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.providers_ui();
    let custom = settings_split_field(
        "providers-custom-endpoints",
        "Custom endpoints",
        None,
        Some(
            text("Connect a self-hosted or private OpenAI- or Anthropic-compatible server.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        ),
        row().gap(8.0).child(
            Button::new(ADD_CUSTOM_KEY, "Add custom endpoint")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(|s: &mut H, tx| dialogs::open_custom_editor(s, Some(ADD_CUSTOM_KEY), tx))
                .build(p, t),
        ),
        p,
        t,
    )
    // `.settings-field::after` (`inset-x-4 bottom-0 h-px bg-separator`): drawn over the row,
    // taking no layout; the last field (`last:after:hidden`) has none.
    .child(el().pin(Some(SETTINGS.row_inset), None, Some(SETTINGS.row_inset), Some(0.0)).h(1.0).fill(p.separator));
    let updating = ui.catalog_pending.is_some();
    let mut update = Button::new(UPDATE_CATALOGS_KEY, if updating { "Updating…" } else { "Update model catalogs" })
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::REFRESH_CW)
        .disabled(updating)
        // The button turns `disabled` while it updates. Chromium then leaves nothing focused;
        // Rune would hand focus to the neighbouring Model catalog hint, which opens on focus.
        .on_press(|s: &mut H, tx| {
            update_catalogs(s);
            tx.blur();
        })
        .build(p, t);
    update = update.busy(updating);
    let catalog_hint_open = ui.catalog_hint.is_open();
    let catalog_hint = info_hint_trigger("providers-catalog-hint", "model catalogs", catalog_hint_open, p)
        .on_press(|s: &mut H| s.providers_ui_mut().catalog_hint.click())
        .on_hover_change(|s: &mut H, on, _| {
            let now = s.now_ms() as f64;
            if on {
                s.providers_ui_mut().catalog_hint.pointer_enter(false, now)
            } else {
                s.providers_ui_mut().catalog_hint.pointer_leave(now)
            }
        })
        .on_focus_change(|s: &mut H, on, _| {
            if on {
                s.providers_ui_mut().catalog_hint.focus_trigger()
            } else {
                s.providers_ui_mut().catalog_hint.focus_elsewhere()
            }
        })
        .on_key(|s: &mut H, ev, _| s.providers_ui_mut().catalog_hint.key(&ev.key));
    // The description is two block lines: the live catalog status, then what updating contacts.
    let description = col()
        .child(
            text(catalog_line(host))
                .key("providers-catalog-status")
                .font(t.small)
                .color(p.text2)
                .live_region(rune::LiveRegion::Polite)
                .wrap(),
        )
        .child(
            text("Updating contacts built-in catalog services and models.dev. It sends no prompts, chats or device identifier. A provider's own catalog service may use your sign-in for that provider; models.dev gets no credentials.")
                .font(t.small)
                .color(p.text2)
                .mt(2.0)
                .wrap(),
        );
    let catalog = settings_split_field(
        "providers-model-catalog",
        "Model catalog",
        Some(catalog_hint),
        Some(description),
        update,
        p,
        t,
    );
    let mut body = col()
        .children(host.title_provider_save_banner().map(|banner| col().mx(16.0).mt(12.0).child(banner)))
        .child(custom);
    let supported = host.apple_foundation_models_supported();
    if supported && let Some(status) = &ui.foundation_models {
        body = body.child(crate::foundation_models::card::<H>(ui, status, look));
    }
    // Until the connection has answered, a Mac shows neither the card nor the title row.
    let title_row_ready = !supported || ui.foundation_models.is_some();
    if let Some(title_provider_id) = host.chat_title_provider_id().filter(|_| title_row_ready) {
        let selected_label = match title_provider_id {
            "apple-foundation-models" if supported => "On-device only",
            "apple-foundation-models" => "On-device only (unavailable)",
            "chat-model" => "Selected chat model",
            _ => "Automatic",
        };
        let trigger = aiden_ui::components::field::select_trigger(
            "providers-chat-title-select",
            "Chat title provider",
            selected_label,
            ui.title_select_open,
            (aiden_ui::components::field::SelectSize::Small, false),
            |s: &mut H| {
                let ui = s.providers_ui_mut();
                ui.title_select_open = !ui.title_select_open;
            },
            p,
            t,
        );
        // React: `SelectTrigger className="w-full shrink-0 @[540px]:w-48"` (192 px).
        let mut control = col().gap(4.0).w(192.0).min_w(0.0).shrink().child(trigger.w_full());
        if ui.title_select_open {
            let mut options = col()
                .key("providers-chat-title-options")
                .role("listbox")
                .label("Chat title provider")
                .padding(4.0)
                .radius(RADII.popover)
                .fill(p.popover);
            let choices: Vec<(&'static str, &'static str, bool)> = if supported {
                vec![
                    ("automatic", "Automatic", false),
                    ("apple-foundation-models", "On-device only", false),
                    ("chat-model", "Selected chat model", false),
                ]
            } else {
                let mut list = Vec::new();
                if title_provider_id == "apple-foundation-models" {
                    list.push(("apple-foundation-models", "On-device only (unavailable)", true));
                }
                list.push(("automatic", "Automatic", false));
                list.push(("chat-model", "Selected chat model", false));
                list
            };
            for (val, label, disabled) in choices {
                let active = title_provider_id == val;
                let mut opt = row()
                    .key(format!("providers-chat-title-opt-{val}"))
                    .role("option")
                    .label(label)
                    .focus_selected(active)
                    .disabled(disabled)
                    .focusable(!disabled)
                    .px(10.0)
                    .py(6.0)
                    .radius(RADII.control)
                    .child(text(label).font(t.small).color(if disabled { p.text3 } else { p.text }));
                if !disabled {
                    let hover = aiden_ui::components::button::look(p, Variant::Transparent, false).hover;
                    opt = opt.hover_fill(hover).on_press(move |s: &mut H| {
                        s.set_chat_title_provider_id(val);
                        s.providers_ui_mut().title_select_open = false;
                    });
                }
                options = options.child(opt);
            }
            control = control.child(options);
        }
        let title_row = if supported {
            let title_hint = info_hint_trigger(
                "providers-title-hint",
                "chat title generation",
                ui.title_hint.is_open(),
                p,
            )
            .on_press(|s: &mut H| s.providers_ui_mut().title_hint.click())
            .on_hover_change(|s: &mut H, on, _| {
                let now = s.now_ms() as f64;
                if on {
                    s.providers_ui_mut().title_hint.pointer_enter(false, now)
                } else {
                    s.providers_ui_mut().title_hint.pointer_leave(now)
                }
            })
            .on_focus_change(|s: &mut H, on, _| {
                if on {
                    s.providers_ui_mut().title_hint.focus_trigger()
                } else {
                    s.providers_ui_mut().title_hint.focus_elsewhere()
                }
            })
            .on_key(|s: &mut H, ev, _| s.providers_ui_mut().title_hint.key(&ev.key));
            settings_split_field(
                "providers-chat-title",
                "Chat title generation",
                Some(title_hint),
                None,
                control,
                p,
                t,
            )
        } else {
            let desc_text = if title_provider_id == "apple-foundation-models" {
                format!(
                    "On-device titles are unavailable on this {}. Choose Automatic or Selected chat model to allow your selected model to generate titles.",
                    local_computer_noun(host.platform())
                )
            } else {
                "Automatic uses your selected chat model. Choose Selected chat model to make that preference explicit."
                    .to_owned()
            };
            let desc = text(desc_text).font(t.small).color(p.text2).wrap();
            settings_split_field(
                "providers-chat-title",
                "Chat title provider",
                None,
                Some(desc),
                control,
                p,
                t,
            )
        }
        .child(el().pin(Some(SETTINGS.row_inset), None, Some(SETTINGS.row_inset), Some(0.0)).h(1.0).fill(p.separator));
        body = body.child(title_row);
    }
    body = body.child(catalog);
    settings_disclosure(
        ADVANCED_KEY,
        "Advanced",
        Some("Custom endpoints, chat titles, and model catalogs"),
        None,
        ui.advanced_open,
        body,
        |s: &mut H| {
            let ui = s.providers_ui_mut();
            ui.advanced_open = !ui.advanced_open;
        },
        Chrome::Settings,
        p,
        t,
    )
}

/// Settings → Providers.
pub fn providers_page<H: ProvidersHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.providers_ui();
    let hint_open = ui.hint.is_open();
    let mut page = col().key("providers-settings").w_full().gap(24.0);
    // `SettingsPage` owns the single `<h1>` ("Models & Providers", #1137); keep the provider
    // connections `InfoHint` accessible on the Providers tab without drawing a second `<h1>`.
    let (list, loading, failed) = match host.provider_list() {
        ProvidersLoad::Loading => (&[][..], true, false),
        ProvidersLoad::Failed => (&[][..], false, true),
        ProvidersLoad::Ready(list) => (list, false, false),
    };
    let (configured, custom, _) = connections(list);
    let has_connections = !configured.is_empty() || !custom.is_empty() || ui.codex.has_connection();
    let heading = row()
        .key("providers-heading")
        .mx(4.0)
        .items_center()
        .gap(6.0)
        .child(
            text(if has_connections { "Your connections" } else { "Connections" })
                .role("heading")
                .level(2)
                .font(t.settings_group)
                .color(p.text),
        )
        .child(
            info_hint_trigger(HINT_KEY, "provider connections", hint_open, p)
                .on_press(|s: &mut H| s.providers_ui_mut().hint.click())
                .on_hover_change(|s: &mut H, on, _| {
                    let now = s.now_ms() as f64;
                    if on {
                        s.providers_ui_mut().hint.pointer_enter(false, now)
                    } else {
                        s.providers_ui_mut().hint.pointer_leave(now)
                    }
                })
                .on_focus_change(|s: &mut H, on, _| {
                    if on {
                        s.providers_ui_mut().hint.focus_trigger()
                    } else {
                        s.providers_ui_mut().hint.focus_elsewhere()
                    }
                })
                .on_key(|s: &mut H, ev, _| s.providers_ui_mut().hint.key(&ev.key)),
        );
    page = page.child(heading);
    // `useCodexProviderStatus()`: the ChatGPT sign-in is a query of its own.
    let codex = &ui.codex;
    let loading = loading || (codex.status.is_none() && !codex.status_failed && codex.checking.is_some());
    let failed = failed || codex.status_failed;
    if loading {
        page = page.child(page_skeleton("providers-loading", "Loading connections", &[2, 2], Chrome::Settings, p));
    } else if failed {
        page = page.child(
            settings_card(row().role("alert").items_center().gap(8.0).padding(16.0), p)
                .child(text("Couldn’t read all connections.").font(t.regular).color(p.text))
                .child(
                    Button::new("providers-retry", "Try again")
                        .size(Size::Small)
                        .on_press(|s: &mut H, _| {
                            s.refetch_providers();
                            crate::codex::refresh_status(s);
                        })
                        .build(p, t),
                ),
        );
    }
    if codex.visible() {
        page = page.child(card(p).child(crate::codex::card(host, look)));
    }
    if !configured.is_empty() {
        let mut c = card(p);
        for (i, provider) in configured.iter().enumerate() {
            if i > 0 {
                c = c.child(separator(p).mx(16.0));
            }
            let subtitle = if provider.id == "google" && host.gemini_usage_scope() == Some("transcription_only") {
                "Transcription only · chat models hidden".to_owned()
            } else {
                crate::available_chat_model(provider, host.hidden_models(), host.gemini_usage_scope())
                    .map_or_else(|| "No chat model available".to_owned(), str::to_owned)
            };
            let target = provider.clone();
            let opener_key = format!("provider-manage-{}", provider.id);
            let button_key = opener_key.clone();
            let action = Button::new(button_key, if provider.has_key { "Manage" } else { "Reconnect" })
                .size(Size::Small)
                .on_press(move |s: &mut H, tx| {
                    crate::gemini_access::open_connection_setup(s, &target, None, Some(&opener_key), tx)
                })
                .build(p, t);
            c = c.child(setup_row(host, provider, subtitle, action, p, t));
        }
        page = page.child(c);
    }
    if !custom.is_empty() {
        let mut c = card(p);
        for (i, provider) in custom.iter().enumerate() {
            if i > 0 {
                c = c.child(separator(p).mx(16.0));
            }
            let subtitle = crate::available_chat_model(provider, host.hidden_models(), host.gemini_usage_scope())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if provider.needs_key && !provider.has_key {
                        "Add an API key".into()
                    } else {
                        "No chat model available".into()
                    }
                });
            let (edit, remove) = (provider.clone(), provider.clone());
            let manage_key = format!("provider-manage-{}", provider.id);
            let remove_key = format!("provider-remove-{}", provider.id);
            let opener = manage_key.clone();
            let remove_opener = remove_key.clone();
            let actions = row()
                .items_center()
                .gap(12.0)
                .child(
                    Button::new(manage_key, "Manage")
                        .size(Size::Small)
                        .on_press(move |s: &mut H, tx| dialogs::open_editor(s, edit.clone(), Some(&opener), tx))
                        .build(p, t),
                )
                .child(
                    Button::new(remove_key, format!("Remove {}", provider.label))
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::TRASH_2)
                        .icon_only()
                        .on_press(move |s: &mut H, tx| {
                            dialogs::open_remove_at(s, remove.clone(), Some(&remove_opener), tx)
                        })
                        .build(p, t),
                );
            c = c.child(setup_row(host, provider, subtitle, actions, p, t));
        }
        page = page.child(c);
    }
    let mut connect = col().gap(12.0).items_start();
    if !has_connections {
        connect = settings_card(connect.key("providers-empty-card").padding(16.0).w_full(), p);
        if !loading && !failed {
            connect = connect.child(
                col()
                    .child(text("Give Aiden a way to reply").role("heading").level(2).font(t.strong).color(p.text))
                    .child(
                        text(format!(
                            "Connect an account, use an API key or run a model on your {}.",
                            local_computer_noun(host.platform())
                        ))
                        .font(t.small)
                        .color(p.text2),
                    ),
            );
        }
    }
    connect = connect.child(
        Button::new(CONNECT_KEY, if has_connections { "Connect another AI" } else { "Connect AI" })
            .variant(if has_connections { Variant::Filled } else { Variant::Accent })
            .size(Size::Small)
            .icon(&aiden_icons::lucide::PLUS)
            .expanded(ui.chooser_open)
            .on_press(connect_toggle::<H>)
            .build(p, t),
    );
    if ui.chooser_open {
        connect = connect.child(col().w_full().child(connection_chooser(host, false, look)));
    }
    page = page.child(connect).child(advanced(host, look));
    if hint_open {
        page = page.child(info_hint_content(
            "providers-hint-content",
            HINT_KEY,
            "Connect an account, an API key or a local model. Custom endpoints and catalog updates are in Advanced.",
            &look.m,
            p,
            t,
        ));
    }
    if ui.catalog_hint.is_open() {
        page = page.child(info_hint_content(
            "providers-catalog-hint-content",
            "providers-catalog-hint",
            "Downloaded models.dev data changes display details only, never which models can run or their runtime limits.",
            &look.m,
            p,
            t,
        ));
    }
    if ui.title_hint.is_open() {
        page = page.child(info_hint_content(
            "providers-title-hint-content",
            "providers-title-hint",
            "Automatic uses the on-device model when it can, then your chat model. On-device only never sends your message to a network provider.",
            &look.m,
            p,
            t,
        ));
    }
    if ui.foundation_models_hint.is_open() {
        page = page.child(info_hint_content(
            "providers-foundation-models-hint-content",
            crate::foundation_models::HINT_KEY,
            "This on-device connection is used only for background chat titles. It never appears in the chat model picker.",
            &look.m,
            p,
            t,
        ));
    }
    // Escape closes an open explanation and leaves focus on its button.
    page.on_key(|s: &mut H, ev, _| {
        if ev.key != rune::Key::Escape {
            return false;
        }
        let ui = s.providers_ui_mut();
        let mut handled = ui.hint.key(&ev.key);
        handled |= ui.catalog_hint.key(&ev.key);
        handled |= ui.title_hint.key(&ev.key);
        handled |= ui.foundation_models_hint.key(&ev.key);
        if ui.title_select_open {
            ui.title_select_open = false;
            handled = true;
        }
        handled
    })
}

/// The dialogs the page has open, to layer at the window root.
pub fn providers_overlays<H: ProvidersHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    dialogs::overlays(host, look)
}

fn choose_method<H: ProvidersHost>(s: &mut H, method: Option<ChooserMethod>, tx: &mut Tx) {
    let previous = s.providers_ui().chooser.method;
    {
        let providers_ui = s.providers_ui_mut();
        providers_ui.chooser.method = method;
        if method == Some(ChooserMethod::Other) {
            providers_ui.chooser.advanced_open = true;
        }
        if method != previous {
            providers_ui.codex.chosen = false;
        }
    }
    if method != previous {
        s.codex_surface_left();
    }
    match (method, previous) {
        (Some(_), _) => tx.focus("chooser-heading", true),
        (None, Some(m)) => tx.focus(method_key(m), true),
        _ => {}
    }
}

fn method_key(m: ChooserMethod) -> &'static str {
    match m {
        ChooserMethod::OAuth => "chooser-method-oauth",
        ChooserMethod::ApiKey => "chooser-method-api_key",
        ChooserMethod::Local => "chooser-method-local",
        ChooserMethod::Other => "chooser-method-other",
    }
}

fn auth_types(p: &Provider) -> Vec<String> {
    p.auth_methods
        .as_ref()
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter(|m| m.get("canLogin").and_then(|c| c.as_bool()) == Some(true))
                .filter_map(|m| m.get("type").and_then(|t| t.as_str()).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The providers one chooser method lists.
pub fn method_choices(providers: &[Provider], method: ChooserMethod) -> Vec<Provider> {
    let builtins: Vec<Provider> =
        providers.iter().filter(|p| p.is_builtin == Some(true) && p.id != CODEX_ID).cloned().collect();
    let (featured, more) = split_pi_builtin_providers(&builtins, |p: &Provider| p.id.as_str());
    featured
        .into_iter()
        .chain(more)
        .filter(|p| {
            let available = auth_types(p);
            match method {
                ChooserMethod::Other => available.is_empty() || p.id == "antigravity",
                ChooserMethod::OAuth => available.iter().any(|t| t == "oauth"),
                ChooserMethod::ApiKey => available.iter().any(|t| t == "api_key"),
                ChooserMethod::Local => false,
            }
        })
        .collect()
}

fn choice_button<H: ProvidersHost + 'static>(
    id: &str,
    label: &str,
    on: impl Fn(&mut H, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let l = aiden_ui::components::button::look(p, Variant::Muted, false);
    row()
        .key(format!("chooser-choice-{id}"))
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .items_center()
        .justify_start()
        .gap(6.0)
        .min_h(32.0)
        .px(16.0)
        .py(2.0)
        .radius(aiden_ui::shape::squircle_radius(RADII.button))
        .fill(l.rest)
        .hover_fill(l.hover)
        .press_fill(l.active)
        .focus_fill(l.focus)
        .focus_ring(2.0, 2.0, p.focus_ring)
        .child(provider_mark(id, label, 16.0, p))
        .child(text(label.to_owned()).font(t.button).color(l.ink))
        .on_press(on)
}

/// `GuidedProviderChooser`: three methods, then the providers for one.
pub fn connection_chooser<H: ProvidersHost + 'static>(host: &H, show_endpoints: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.providers_ui().chooser;
    let providers = match host.provider_list() {
        ProvidersLoad::Ready(list) => list,
        _ => &[][..],
    };
    let Some(method) = ui.method else {
        let mut methods = col().gap(8.0);
        for (m, label, hint, glyph) in [
            (
                ChooserMethod::OAuth,
                "I have an account",
                "Sign in with ChatGPT or another service.",
                &aiden_icons::lucide::USER_ROUND,
            ),
            (
                ChooserMethod::ApiKey,
                "I have an API key",
                "Use a key from your AI provider.",
                &aiden_icons::lucide::KEY_ROUND,
            ),
            (ChooserMethod::Local, "I run a local model", "Connect LM Studio or Ollama.", &aiden_icons::lucide::LAPTOP),
        ] {
            let l = aiden_ui::components::button::look(p, Variant::Muted, false);
            methods = methods.child(
                row()
                    .key(method_key(m))
                    .role("button")
                    .label(format!("{label} {hint}"))
                    .focusable(true)
                    .items_center()
                    .gap(12.0)
                    .px(16.0)
                    .py(12.0)
                    .radius(aiden_ui::shape::squircle_radius(RADII.button))
                    .fill(l.rest)
                    .hover_fill(l.hover)
                    .press_fill(l.active)
                    .focus_fill(l.focus)
                    .focus_ring(2.0, 2.0, p.focus_ring)
                    .child(icon(glyph, 20.0).color(p.text2))
                    .child(
                        col()
                            .min_w(0.0)
                            .child(text(label).font(t.small_strong).color(p.text))
                            .child(text(hint).font(t.small).color(p.text2).wrap()),
                    )
                    .on_press(move |s: &mut H, tx: &mut Tx| choose_method(s, Some(m), tx)),
            );
        }
        let mut advanced_body = col().gap(8.0).px(16.0).py(12.0);
        if show_endpoints {
            advanced_body = advanced_body.child(choice_button(
                "custom",
                "Custom endpoint",
                |s: &mut H, tx| dialogs::open_custom_editor_requiring_ready(s, None, tx),
                p,
                t,
            ));
        }
        advanced_body = advanced_body.child(
            row()
                .key(method_key(ChooserMethod::Other))
                .role("button")
                .label("Other setup methods")
                .focusable(true)
                .press_on_return()
                .w_full()
                .items_center()
                .gap(10.0)
                .px(12.0)
                .py(10.0)
                .radius(RADII.control)
                .fill(p.input)
                .hover_fill(p.list_hover)
                .press_fill(p.list_selection)
                .focus_default(p)
                .child(
                    el().size(20.0, 20.0)
                        .radius(5.6)
                        .fill(p.control)
                        .items_center()
                        .justify_center()
                        .child(icon(&aiden_icons::lucide::SLIDERS_HORIZONTAL, 12.0).color(p.text2).a11y_hidden()),
                )
                .child(text("Other setup methods").font(t.small_strong).color(p.text))
                .on_press(|s: &mut H, tx: &mut Tx| choose_method(s, Some(ChooserMethod::Other), tx)),
        );
        let advanced = settings_disclosure(
            "chooser-advanced",
            "Advanced connection",
            Some("Custom endpoints, Tailscale servers, and other setup methods"),
            None,
            ui.advanced_open,
            advanced_body,
            |s: &mut H| {
                let c = &mut s.providers_ui_mut().chooser;
                c.advanced_open = !c.advanced_open;
            },
            Chrome::Default,
            p,
            t,
        );
        return col().key("provider-chooser").min_w(0.0).gap(12.0).child(methods).child(advanced.mb(0.0));
    };
    let heading = match method {
        ChooserMethod::OAuth => "Choose your account",
        ChooserMethod::ApiKey => "Who issued your key?",
        ChooserMethod::Local => "Which app runs your model?",
        ChooserMethod::Other => "Other setup methods",
    };
    let head = row()
        .items_center()
        .gap(8.0)
        .child(
            Button::new("chooser-back", "Connection methods")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::CHEVRON_LEFT)
                .on_press(|s: &mut H, tx| choose_method(s, None, tx))
                .build(p, t),
        )
        .child(
            text(heading)
                .key("chooser-heading")
                .role("heading")
                .level(3)
                .focusable(true)
                .tab_index(-1)
                .no_focus_ring()
                .font(t.small_strong)
                .color(p.text),
        );
    let mut buttons: Vec<El> = Vec::new();
    let choices = method_choices(providers, method);
    if method == ChooserMethod::Local {
        for runtime in [Runtime::LmStudio, Runtime::Ollama] {
            let id = if runtime == Runtime::LmStudio { "lmstudio" } else { "ollama" };
            buttons.push(choice_button(
                id,
                runtime.label(),
                move |s: &mut H, tx| dialogs::open_local(s, runtime, tx),
                p,
                t,
            ));
        }
    } else {
        for provider in &choices {
            let label = if method == ChooserMethod::OAuth && provider.id == "openai" {
                "ChatGPT"
            } else {
                provider.label.as_str()
            };
            let (target, method_name, opener_key) = (
                provider.clone(),
                match method {
                    ChooserMethod::OAuth => Some("oauth"),
                    ChooserMethod::ApiKey => Some("api_key"),
                    _ => None,
                },
                // The chooser row's own key (`choice_button`), so a dismissed dialog returns there.
                format!("chooser-choice-{}", provider.id),
            );
            buttons.push(choice_button(
                &provider.id,
                label,
                move |s: &mut H, tx| dialogs::choose_builtin_from(s, &target, method_name, Some(&opener_key), tx),
                p,
                t,
            ));
        }
        if method == ChooserMethod::Other
            || (method == ChooserMethod::OAuth && !choices.iter().any(|provider| provider.id == "openai"))
        {
            buttons.push(choice_button(CODEX_ID, "ChatGPT / Codex", crate::codex::choose::<H>, p, t));
        }
    }
    let mut grid = col().gap(8.0);
    let empty_note = method != ChooserMethod::Local && method != ChooserMethod::OAuth && choices.is_empty();
    let mut iter = buttons.into_iter();
    while let Some(left) = iter.next() {
        let right = iter.next().unwrap_or_else(el);
        grid = grid.child(row().gap(8.0).child(left.w(0.0).grow(1.0)).child(right.w(0.0).grow(1.0)));
    }
    let mut body = col().key("provider-chooser").min_w(0.0).gap(12.0).child(head).child(grid);
    if empty_note {
        body = body.child(text("No providers offer this setup method.").font(t.small).color(p.text2));
    }
    body
}
