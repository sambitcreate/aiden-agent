//! Saved connector tile and detail page (`renderer/components/settings/mcp-connector-detail.tsx`,
//! `mcp-exposure-controls.tsx`, and `ConnectorTile` in `mcp-settings.tsx`).
//!
//! Uses only existing `aiden-theme` / `aiden-ui` tokens and shared components; no invented colors,
//! spacing, radii, shadows or motion values; no decorative outlines.

use std::collections::BTreeSet;

use aiden_mcp::catalog::get_connector_catalog_entry;
use aiden_mcp::exposure::{McpExposure, mcp_server_exposure};
use aiden_mcp::handlers::McpPresetStateRecord;
use aiden_mcp::preset_state::{McpCardStatus, McpCardStatusColor};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status_events::{McpLiveState, McpLiveStatus, McpToolSummary};
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, segmented, switch};
use aiden_ui::components::data::disclosure;
use aiden_ui::components::settings::{FieldLayout, settings_card_fill};
use aiden_ui::components::text::badge;
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, el, row, text};

use crate::mcp::view::{
    badge_color, connector_tile_key, open_remove_dialog, open_server_editor, save_access, toggle_server,
};
use crate::mcp::{
    COMPOSIO_SERVICE_TOOL_NAME, McpHostCall, McpPendingLaunchApproval, composio_service_requires_review,
    is_composio_service_connection, mcp_preset_icon,
};
use crate::widgets::{field, settings_group};
use crate::{Look, SettingsHost};

/// Rune key for the Back to Connectors button on a connector's detail page.
pub const MCP_DETAIL_BACK_KEY: &str = "mcp-detail-back";
/// Rune key for the Advanced disclosure on a connector's detail page.
pub const MCP_DETAIL_ADVANCED_KEY: &str = "mcp-detail-advanced";
/// Rune key for the Fix button on a connector's detail page.
pub const MCP_DETAIL_FIX_KEY: &str = "mcp-detail-fix";

/// Tools shown per group before "Show all" (`TOOLS_SHOWN_FIRST`).
pub const TOOLS_SHOWN_FIRST: usize = 5;

/// One grouped section of tools on a connector's detail page (`ToolGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolGroup {
    pub key: &'static str,
    /// `None` for the one ungrouped list of a server that sends no read-only hints.
    pub title: Option<&'static str>,
    pub tools: Vec<McpToolSummary>,
}

/// Groups tools into "Look things up" (verified read-only) and "Make changes" when at least one
/// tool is marked read-only; servers without hints stay a single ungrouped list (`toolGroups`).
pub fn group_tools(rows: &[McpToolSummary]) -> Vec<ToolGroup> {
    if !rows.iter().any(|tool| tool.read_only == Some(true)) {
        return vec![ToolGroup { key: "all", title: None, tools: rows.to_vec() }];
    }
    let reads: Vec<McpToolSummary> = rows.iter().filter(|tool| tool.read_only == Some(true)).cloned().collect();
    let changes: Vec<McpToolSummary> = rows.iter().filter(|tool| tool.read_only != Some(true)).cloned().collect();
    let mut out = Vec::new();
    if !reads.is_empty() {
        out.push(ToolGroup { key: "read", title: Some("Look things up"), tools: reads });
    }
    if !changes.is_empty() {
        out.push(ToolGroup { key: "change", title: Some("Make changes"), tools: changes });
    }
    out
}

/// Whether the connector's exposure lets the model use its tools (`mcpServerOffersTools`).
pub fn server_offers_tools(server: &McpServer) -> bool {
    mcp_server_exposure(Some(server.exposure)) != McpExposure::Hidden
}

/// A saved connector tile on the overview (`ConnectorTile`): large mark, name, one status word.
pub fn connector_tile<H: SettingsHost + 'static>(
    server: &McpServer,
    status: Option<&McpCardStatus>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let name = if server.name.is_empty() { "Untitled connector" } else { &server.name };
    let aria_label = match status {
        Some(st) => format!("{name} {}", st.label),
        None => name.to_owned(),
    };
    let mut icon_box = el()
        .w(64.0)
        .h(64.0)
        .radius(RADII.dialog)
        .fill(p.control)
        .items_center()
        .justify_center()
        .child(mcp_preset_icon(server.preset_id.as_deref().unwrap_or(""), name, 32.0, look));
    if !server.enabled {
        icon_box = icon_box.opacity(0.5);
    }

    let mut meta =
        col().w_full().min_w(0.0).items_center().gap(6.0).child(text(name).font(t.strong).color(p.text).truncate());
    if let Some(st) = status {
        meta = meta.child(badge(&st.label, badge_color(st.color), true, p, t));
    }

    let server_id = server.id.clone();
    let tile = col()
        .key(connector_tile_key(&server.id))
        .role("button")
        .label(aria_label)
        .focusable(true)
        .min_w(0.0)
        .px(12.0)
        .pt(20.0)
        .pb(16.0)
        .gap(12.0)
        .items_center()
        .radius(SETTINGS.card_radius)
        .fill(settings_card_fill(p))
        .hover_fill(p.list_hover)
        .focus_default(p)
        .on_press(move |h: &mut H, tx: &mut Tx| {
            h.settings_ui_mut().mcp.open_detail(&server_id);
            tx.focus(MCP_DETAIL_BACK_KEY, true);
        })
        .child(icon_box)
        .child(meta);
    p.apply_shadows(tile, p.elevation.control)
}

/// A saved connector's own page (`McpConnectorDetail`).
#[allow(clippy::too_many_arguments)]
pub fn connector_detail<H: SettingsHost + 'static>(
    host: &H,
    server: &McpServer,
    status: Option<&McpCardStatus>,
    live: Option<&McpLiveStatus>,
    approval: Option<&McpPendingLaunchApproval>,
    catalog_ready: bool,
    presets: &[McpPresetStateRecord],
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().mcp;
    let name = if server.name.is_empty() { "Untitled connector" } else { &server.name };
    let description =
        server.preset_id.as_deref().and_then(get_connector_catalog_entry).map(|entry| entry.tagline).unwrap_or_else(
            || {
                if server.transport == McpTransport::Stdio {
                    let mut parts = Vec::new();
                    if let Some(cmd) = &server.command
                        && !cmd.is_empty()
                    {
                        parts.push(cmd.clone());
                    }
                    parts.extend(server.args.iter().cloned());
                    if parts.is_empty() { "No command".to_owned() } else { parts.join(" ") }
                } else {
                    server.url.clone().filter(|u| !u.is_empty()).unwrap_or_else(|| "No URL".to_owned())
                }
            },
        );

    let toggling = ui.toggling.contains(&server.id);
    let saving = ui.saving_access.contains(&server.id);
    let busy = saving || toggling;
    let manage_label = if server.preset_id.is_some() { "Manage" } else { "Edit" };
    let needs_fix = approval.is_none()
        && status.is_some_and(|st| matches!(st.color, McpCardStatusColor::Warning | McpCardStatusColor::Red));
    let failure = (server.enabled && approval.is_none())
        .then(|| live.filter(|l| l.state == Some(McpLiveState::Failed)).and_then(|l| l.error.as_deref()))
        .flatten();

    let back_server_id = server.id.clone();
    let back_btn = row().child(
        Button::new(MCP_DETAIL_BACK_KEY, "Connectors")
            .aria_label("Back to Connectors")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::CHEVRON_LEFT)
            .tint(p.text2)
            .on_press(move |h: &mut H, tx: &mut Tx| {
                h.settings_ui_mut().mcp.close_detail();
                tx.focus(connector_tile_key(&back_server_id), true);
            })
            .build(p, t),
    );

    let mut status_row = row()
        .key(format!("mcp-status-{}", server.id))
        .label(format!("{name} status"))
        .mt(6.0)
        .gap(8.0)
        .items_center()
        .flex_wrap();
    if let Some(st) = status {
        status_row = status_row.child(badge(&st.label, badge_color(st.color), true, p, t));
    }
    if needs_fix {
        let server_for_fix = server.clone();
        let presets_for_fix = presets.to_vec();
        status_row = status_row.child(
            Button::new(MCP_DETAIL_FIX_KEY, "Fix")
                .aria_label(format!("Fix {name}"))
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(busy || (server.preset_id.is_some() && !catalog_ready))
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    open_server_editor(h, &server_for_fix, catalog_ready, &presets_for_fix, tx);
                })
                .build(p, t),
        );
    }
    if let Some(count) = live.and_then(|l| l.tool_count) {
        let mut summary = if count == 1 { "1 tool".to_owned() } else { format!("{count} tools") };
        if live.is_some_and(|l| l.resources) {
            summary.push_str(" · Resources");
        }
        status_row = status_row.child(text(summary).font(t.small).color(p.text3));
    }

    let server_for_toggle = server.clone();
    let next_enabled = !server.enabled;
    let mut toggle_switch = switch(
        &format!("mcp-toggle-{}", server.id),
        &format!("Enable {}", if server.name.is_empty() { "connector" } else { &server.name }),
        server.enabled,
        move |h: &mut H| {
            if !busy {
                toggle_server(h, server_for_toggle.clone(), next_enabled, false);
            }
        },
        p,
    );
    if busy {
        toggle_switch = toggle_switch.disabled(true);
    }

    let header = row()
        .key("mcp-detail-heading")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(16.0)
        .child(
            el().w(64.0)
                .h(64.0)
                .radius(RADII.dialog)
                .fill(p.control)
                .items_center()
                .justify_center()
                .child(mcp_preset_icon(server.preset_id.as_deref().unwrap_or(""), name, 32.0, look)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(name).role("heading").level(2).label(name).font(t.settings_h1).color(p.text).truncate())
                .child(text(description).font(t.small).color(p.text2).truncate())
                .child(status_row),
        )
        .child(toggle_switch);

    let mut page =
        col().key(format!("mcp-detail-page-{}", server.id)).w_full().min_w(0.0).gap(24.0).child(back_btn).child(header);

    if let Some(err) = failure {
        page = page.child(
            col()
                .key(format!("mcp-detail-error-{}", server.id))
                .role("alert")
                .w_full()
                .padding(12.0)
                .gap(4.0)
                .radius(RADII.card)
                .fill(p.status(Tone::Red).surface)
                .child(text("Couldn’t connect").font(t.small_strong).color(p.status(Tone::Red).ink))
                .child(text(err).font(t.small).color(p.status(Tone::Red).ink).wrap()),
        );
    }

    if let Some(pending) = approval {
        page = page.child(launch_approval_callout::<H>(server, pending, look));
    } else {
        let body = if server_offers_tools(server) {
            tools_section(host, server, busy, look)
        } else {
            text("Off for the model. Chats, Bots and schedules can’t use it until you change Model access under Advanced.")
                .font(t.small)
                .color(p.text2)
                .wrap()
        };
        page = page.child(settings_group(
            "mcp-detail-capabilities",
            "What it can do",
            None,
            vec![col().w_full().min_w(0.0).px(16.0).py(12.0).child(body)],
            look,
        ));
    }

    // Advanced disclosure: Model access, Connection (Manage/Edit), Remove this connector.
    let mut adv_rows: Vec<El> = Vec::new();
    if approval.is_none() {
        adv_rows.push(field(
            "mcp-detail-model-access-field",
            "Model access",
            None,
            model_access_control::<H>(server, busy, look),
            FieldLayout::Vertical,
            look,
        ));
    }
    let conn_desc = if server.preset_id.is_some() {
        "Address, sign-in and keys"
    } else if server.transport == McpTransport::Stdio {
        "Command, arguments and environment"
    } else {
        "Address, headers and sign-in"
    };
    let server_for_edit = server.clone();
    let presets_for_edit = presets.to_vec();
    let edit_label =
        format!("{manage_label} {}", if server.name.is_empty() { "untitled connector" } else { &server.name });
    adv_rows.push(field(
        "mcp-detail-connection-field",
        "Connection",
        Some(conn_desc),
        Button::new(format!("mcp-edit-{}", server.id), manage_label)
            .aria_label(&edit_label)
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(busy || (server.preset_id.is_some() && !catalog_ready))
            .on_press(move |h: &mut H, tx: &mut Tx| {
                open_server_editor(h, &server_for_edit, catalog_ready, &presets_for_edit, tx);
            })
            .build(p, t),
        FieldLayout::Trailing,
        look,
    ));
    let server_for_remove = server.clone();
    let remove_label = format!("Remove {}", if server.name.is_empty() { "untitled connector" } else { &server.name });
    adv_rows.push(field(
        "mcp-detail-remove-field",
        "Remove this connector",
        Some("Disconnects it and deletes its saved settings."),
        Button::new(format!("mcp-remove-{}", server.id), "Remove")
            .aria_label(&remove_label)
            .variant(Variant::Destructive)
            .size(Size::Small)
            .on_press(move |h: &mut H, _tx: &mut Tx| {
                open_remove_dialog(h, server_for_remove.clone());
            })
            .build(p, t),
        FieldLayout::Trailing,
        look,
    ));

    let adv_open = ui.detail_advanced_open;
    let adv_card = if adv_open {
        let mut card = col().w_full().min_w(0.0).mt(8.0).radius(SETTINGS.card_radius).fill(settings_card_fill(p));
        for (idx, item) in adv_rows.into_iter().enumerate() {
            if idx > 0 {
                card = card.child(el().w_full().h(1.0).fill(p.separator));
            }
            card = card.child(item);
        }
        p.apply_shadows(card, p.elevation.control)
    } else {
        el()
    };

    page.child(disclosure(
        MCP_DETAIL_ADVANCED_KEY,
        "Advanced",
        adv_open,
        adv_card,
        |h: &mut H| {
            let mcp = &mut h.settings_ui_mut().mcp;
            mcp.detail_advanced_open = !mcp.detail_advanced_open;
        },
        p,
        t,
    ))
}

fn model_access_control<H: SettingsHost + 'static>(server: &McpServer, disabled: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let label = if server.name.is_empty() { "MCP server" } else { &server.name };
    let exposure = mcp_server_exposure(Some(server.exposure));
    let options = [
        Choice::new(McpExposure::Auto.as_str(), "On demand"),
        Choice::new(McpExposure::Direct.as_str(), "Always visible"),
        Choice::new(McpExposure::Hidden.as_str(), "Off for the model"),
    ];
    let server_id = server.id.clone();
    let fallback = server.clone();
    let mut radios = segmented(
        &format!("mcp-exposure-{}", server.id),
        &format!("Model access for {label}"),
        &options,
        exposure.as_str(),
        move |h: &mut H, value: &str| {
            if disabled {
                return;
            }
            let Some(next_exposure) =
                [McpExposure::Auto, McpExposure::Direct, McpExposure::Hidden].into_iter().find(|e| e.as_str() == value)
            else {
                return;
            };
            save_access(h, &server_id, &fallback, move |latest| {
                latest.exposure = next_exposure;
            });
        },
        p,
        t,
    );
    if disabled {
        radios = radios.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let help = match exposure {
        McpExposure::Auto => {
            "The model looks these tools up when it needs them, so they don’t take up room in every message."
        }
        McpExposure::Direct => {
            "Every message lists these tools to the model up front. Handy for tools you use constantly; uses more context."
        }
        McpExposure::Hidden => {
            "Chats, Bots, schedules and the Assistant can’t use this server. You can still test it and sign in here."
        }
    };
    col().w_full().min_w(0.0).gap(6.0).child(radios).child(text(help).font(t.small).color(p.text3).wrap())
}

fn tools_section<H: SettingsHost + 'static>(host: &H, server: &McpServer, disabled: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().mcp;
    let composio = is_composio_service_connection(server);
    let inventory = host.mcp_tool_list(&server.id).or_else(|| ui.loaded_tools.get(&server.id).cloned());
    let requires_review = composio && composio_service_requires_review(&server.hidden_tools);

    if inventory.is_none() && !composio {
        let server_for_load = server.clone();
        let mut box_el = col()
            .w_full()
            .gap(6.0)
            .child(text("Tools appear here once Aiden connects to this server.").font(t.small).color(p.text3).wrap())
            .child(
                row().child(
                    Button::new(format!("mcp-load-tools-{}", server.id), "Load tools")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(disabled)
                        .on_press(move |h: &mut H, _tx| match h.mcp_test_draft(&server_for_load, None) {
                            Ok(status) if status.connected => {
                                let summaries = status
                                    .tools
                                    .into_iter()
                                    .map(|name| McpToolSummary { name, title: None, read_only: None })
                                    .collect();
                                h.settings_ui_mut().mcp.tool_load_error.remove(&server_for_load.id);
                                h.settings_ui_mut().mcp.loaded_tools.insert(server_for_load.id.clone(), summaries);
                            }
                            Ok(status) => {
                                let err = status.error.unwrap_or_else(|| "Couldn’t connect to this server.".to_owned());
                                h.settings_ui_mut().mcp.tool_load_error.insert(server_for_load.id.clone(), err);
                            }
                            Err(err) => {
                                h.settings_ui_mut().mcp.tool_load_error.insert(server_for_load.id.clone(), err);
                            }
                        })
                        .build(p, t),
                ),
            );
        if let Some(err) = ui.tool_load_error.get(&server.id) {
            box_el = box_el.child(el().role("alert").child(
                text(format!("Couldn’t load tools: {err}")).font(t.small).color(p.status(Tone::Red).ink).wrap(),
            ));
        }
        return box_el;
    }

    let rows: Vec<McpToolSummary> = if composio {
        vec![McpToolSummary {
            name: COMPOSIO_SERVICE_TOOL_NAME.to_owned(),
            title: Some("Composio".to_owned()),
            read_only: None,
        }]
    } else {
        let mut combined = inventory.unwrap_or_default();
        let seen: BTreeSet<String> = combined.iter().map(|t| t.name.clone()).collect();
        for hidden_name in &server.hidden_tools {
            if !seen.contains(hidden_name) {
                combined.push(McpToolSummary { name: hidden_name.clone(), title: None, read_only: None });
            }
        }
        combined
    };

    if rows.is_empty() {
        return text("This server has no tools.").font(t.small).color(p.text3);
    }

    let mut outer = col().w_full().min_w(0.0).gap(16.0);
    if composio {
        let intro = if requires_review {
            "Your previous individual tool choices keep Composio off. Allow Composio to use the apps and tools you enable there."
        } else {
            "Manage enabled apps and tools in Composio. Aiden uses one Composio tool under its usual action rules."
        };
        outer = outer.child(text(intro).font(t.small).color(p.text3).wrap());
    }

    let server_name = if server.name.is_empty() { "MCP server" } else { &server.name };
    let groups = group_tools(&rows);
    for group in &groups {
        outer =
            outer.child(tool_group_view(host, server, server_name, group, composio, requires_review, disabled, look));
    }

    if composio {
        outer = outer.child(composio_checks(host, server, requires_review, disabled, look));
    }

    outer
}

#[allow(clippy::too_many_arguments)]
fn tool_group_view<H: SettingsHost + 'static>(
    host: &H,
    server: &McpServer,
    server_name: &str,
    group: &ToolGroup,
    composio: bool,
    requires_review: bool,
    disabled: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().mcp;
    let expand_key = format!("{}:{}", server.id, group.key);
    let expanded = ui.expanded_tool_groups.contains(&expand_key);
    let is_shown = |name: &str| !requires_review && !server.hidden_tools.iter().any(|h| h == name);
    let on_count = group.tools.iter().filter(|tool| is_shown(&tool.name)).count();
    let total = group.tools.len();
    let visible = if expanded { &group.tools[..] } else { &group.tools[..total.min(TOOLS_SHOWN_FIRST)] };

    let mut section = col().key(format!("mcp-tool-group-{}-{}", server.id, group.key)).w_full().min_w(0.0).gap(4.0);
    if let Some(title) = group.title {
        let all_on = on_count == total;
        let next_all = !all_on;
        let names: Vec<String> = group.tools.iter().map(|tool| tool.name.clone()).collect();
        let server_id = server.id.clone();
        let fallback = server.clone();
        let mut group_sw = switch(
            &format!("mcp-tool-group-switch-{}-{}", server.id, group.key),
            &format!("Let the model use every tool to {}", title.to_lowercase()),
            all_on,
            move |h: &mut H| {
                if disabled {
                    return;
                }
                let names_inner = names.clone();
                save_access(h, &server_id, &fallback, move |latest| {
                    apply_tool_visibility(latest, composio, &names_inner, next_all);
                });
            },
            p,
        );
        if disabled {
            group_sw = group_sw.disabled(true);
        }
        section = section.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(12.0)
                .pb(4.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(title).font(t.strong).color(p.text))
                        .child(text(format!("{on_count} of {total} on")).font(t.small).color(p.text3)),
                )
                .child(group_sw),
        );
    }

    let list_label = match group.title {
        Some(title) => format!("{server_name} tools to {}", title.to_lowercase()),
        None => format!("{server_name} tools"),
    };
    let mut list_el = col()
        .key(format!("mcp-tools-list-{}-{}", server.id, group.key))
        .role("list")
        .label(list_label)
        .w_full()
        .min_w(0.0);
    for tool in visible {
        let shown = is_shown(&tool.name);
        let label = tool.title.as_deref().unwrap_or(&tool.name);
        let server_id = server.id.clone();
        let fallback = server.clone();
        let tool_name = tool.name.clone();
        let next_shown = !shown;
        let mut sw = switch(
            &format!("mcp-tool-switch-{}-{}", server.id, tool.name),
            &format!("Let the model use {label}"),
            shown,
            move |h: &mut H| {
                if disabled {
                    return;
                }
                let single = vec![tool_name.clone()];
                save_access(h, &server_id, &fallback, move |latest| {
                    apply_tool_visibility(latest, composio, &single, next_shown);
                });
            },
            p,
        );
        if disabled {
            sw = sw.disabled(true);
        }
        let mut label_el = text(label).font(t.small).color(p.text).truncate();
        if !composio && tool.title.as_deref().is_some_and(|tt| tt != tool.name) {
            label_el = label_el.help(tool.name.clone()).label(format!("{label} ({})", tool.name));
        }
        let names_col = col().grow(1.0).min_w(0.0).child(label_el);
        list_el = list_el.child(
            row()
                .role("listitem")
                .w_full()
                .min_w(0.0)
                .min_h(44.0)
                .items_center()
                .py(4.0)
                .gap(12.0)
                .child(names_col)
                .child(sw),
        );
    }
    section = section.child(list_el);

    if total > TOOLS_SHOWN_FIRST {
        let btn_label = if expanded { "Show fewer".to_owned() } else { format!("Show all {total}") };
        let toggle_key = expand_key.clone();
        section = section.child(
            row().child(
                Button::new(format!("mcp-tools-show-all-{}-{}", server.id, group.key), btn_label)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .tint(p.text2)
                    .on_press(move |h: &mut H, _tx| {
                        let set = &mut h.settings_ui_mut().mcp.expanded_tool_groups;
                        if !set.remove(&toggle_key) {
                            set.insert(toggle_key.clone());
                        }
                    })
                    .build(p, t),
            ),
        );
    }

    section
}

fn apply_tool_visibility(server: &mut McpServer, composio: bool, names: &[String], shown: bool) {
    if composio {
        server.hidden_tools = if shown { Vec::new() } else { vec![COMPOSIO_SERVICE_TOOL_NAME.to_owned()] };
    } else if shown {
        server.hidden_tools.retain(|existing| !names.iter().any(|n| n == existing));
    } else {
        for name in names {
            if !server.hidden_tools.iter().any(|existing| existing == name) {
                server.hidden_tools.push(name.clone());
            }
        }
    }
}

fn composio_checks<H: SettingsHost + 'static>(
    host: &H,
    server: &McpServer,
    requires_review: bool,
    disabled: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().mcp;
    let service_off = requires_review || server.hidden_tools.iter().any(|n| n == COMPOSIO_SERVICE_TOOL_NAME);
    let busy = disabled || ui.composio_watch_busy || ui.composio_calendar_busy;
    let mut watch_box = col()
        .w_full()
        .gap(6.0)
        .child(
            text("Check whether this connection exposes the information connected-app watches need. This only inspects setup metadata.")
                .font(t.small)
                .color(p.text3)
                .wrap(),
        )
        .child(
            row().child(
                Button::new(
                    "mcp-composio-watch-check",
                    if ui.composio_watch_busy { "Checking watch support…" } else { "Check watch support" },
                )
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(busy || service_off)
                .on_press(|h: &mut H, _tx| {
                    h.settings_ui_mut().mcp.composio_watch_busy = true;
                    h.settings_ui_mut().mcp.composio_watch_status = None;
                    if let McpHostCall::Ready(res) = h.mcp_inspect_composio_watch(false) {
                        h.settings_ui_mut().mcp.finish_composio_watch(res);
                    }
                })
                .build(p, t),
            ),
        );
    if let Some(msg) = &ui.composio_watch_status {
        watch_box = watch_box.child(el().role("status").child(text(msg).font(t.small).color(p.text2).wrap()));
    }
    watch_box = watch_box
        .child(
            text("Check account selection, read your Calendar list and preview up to one day of events. Uses your existing Composio access.")
                .font(t.small)
                .color(p.text3)
                .wrap(),
        )
        .child(
            row().child(
                Button::new(
                    "mcp-composio-calendar-check",
                    if ui.composio_calendar_busy { "Checking Calendar reads…" } else { "Check Calendar reads" },
                )
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(busy || service_off)
                .on_press(|h: &mut H, _tx| {
                    h.settings_ui_mut().mcp.composio_calendar_busy = true;
                    h.settings_ui_mut().mcp.composio_calendar_status = None;
                    if let McpHostCall::Ready(res) = h.mcp_inspect_composio_watch(true) {
                        h.settings_ui_mut().mcp.finish_composio_calendar(res);
                    }
                })
                .build(p, t),
            ),
        );
    if let Some(msg) = &ui.composio_calendar_status {
        watch_box = watch_box.child(el().role("status").child(text(msg).font(t.small).color(p.text2).wrap()));
    }
    watch_box
}

/// Pending stdio launch approval callout (`McpLaunchApproval`).
pub fn launch_approval_callout<H: SettingsHost + 'static>(
    server: &McpServer,
    approval: &McpPendingLaunchApproval,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let label = if server.name.is_empty() { "this connector" } else { &server.name };
    let mut cmd_lines = vec![approval.command.clone()];
    cmd_lines.extend(approval.args.iter().cloned());
    let cmd_text = cmd_lines.join("\n");

    let mut card = col()
        .key(format!("mcp-launch-approval-{}", server.id))
        .role("group")
        .label(format!("{label} needs approval"))
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(RADII.card)
        .fill(p.status(Tone::Warning).surface)
        .child(text("Added outside Aiden — Approve to run").font(t.small_strong).color(p.status(Tone::Warning).ink))
        .child(
            text("This command was added or changed outside Aiden. Review opens the exact launch and saved environment values before you approve it.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        )
        .child(
            el().w_full()
                .px(8.0)
                .py(4.0)
                .radius(RADII.control)
                .fill(p.well)
                .child(text(cmd_text).font(t.code).color(p.text).wrap()),
        );

    if !approval.env.is_empty() {
        let env_text = approval
            .env
            .iter()
            .map(|entry| {
                let val = match (&entry.value, entry.unavailable) {
                    (Some(v), _) => v.as_str(),
                    (None, true) => "(not available — enter it again in Edit)",
                    (None, false) => "(saved value, not shown)",
                };
                format!("{}={val}", entry.name)
            })
            .collect::<Vec<_>>()
            .join("\n");
        card = card.child(
            col().w_full().gap(4.0).child(text("Environment").font(t.small).color(p.text2)).child(
                el().key(format!("mcp-launch-env-{}", server.id))
                    .label(format!("{label} environment"))
                    .w_full()
                    .px(8.0)
                    .py(4.0)
                    .radius(RADII.control)
                    .fill(p.well)
                    .child(text(env_text).font(t.code).color(p.text).wrap()),
            ),
        );
    }

    let server_id = approval.server_id.clone();
    let fingerprint = approval.fingerprint.clone();
    let label_owned = label.to_owned();
    card.child(
        row().child(
            Button::new(format!("mcp-approve-launch-{}", server.id), "Review and approve")
                .aria_label(format!("Review and approve {label} to run"))
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(move |h: &mut H, _tx| match h.mcp_approve_launch(&server_id, &fingerprint) {
                    Ok(_) => h.toast_success(&format!("{label_owned} can run now."), None),
                    Err(err) => h.toast_error(&format!("Couldn’t approve {label_owned}: {err}"), None),
                })
                .build(p, t),
        ),
    )
}
