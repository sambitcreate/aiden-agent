//! Inline generative visuals in the transcript: native (`render_ui`) visuals and HTML
//! (`render_artifact`) visual cards, matching `renderer/components/message-list.tsx` and
//! `renderer/components/aiden-ui/`.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use aiden_genui_core::aiden_ui::evaluate::display_string;
use aiden_genui_core::aiden_ui::{
    AIDEN_UI_LIMITS, AidenUiActionV1, AidenUiExprV1, AidenUiNodeV1, AidenUiScope, ChatUiVisualV1, evaluate,
    format_value, truthy,
};
use aiden_genui_core::bridge::MAX_GUEST_PROMPT_CHARS;
use aiden_icons::lucide;
use aiden_markdown::MarkdownTheme;
use aiden_protocol::{Attachment, AttachmentKind, ChatMessage};
use aiden_theme::Scheme;
use aiden_theme::generated::RADII;
use aiden_theme::statics::Cascade;
use aiden_transcript_core::effects::TranscriptEffect;
use aiden_ui::ShapeExt;
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, checkbox, progress, radio_dot, segmented, slider, switch, tabs};
use aiden_ui::components::data::{Column, data_table, disclosure, stat};
use aiden_ui::components::text::{BadgeColor, badge_icon, kbd, separator};
use aiden_ui::pal::{Tone, to_color};
use aiden_ui::space::{S0_5, S1, S1_5, S2, S2_5, S3, S4};
use aiden_ui::typo::weight;
use rune::{El, TextStyle, Tx, col, el, row, text};

use crate::host::{
    AttachmentImage, DesignModeSource, HtmlVisualDraft, HtmlVisualItem, PlaceDesignArtifactError,
    PlaceDesignArtifactResult, TranscriptActions, TranscriptHost, TranscriptSnapshot, TranscriptSource,
};
use crate::ui::TranscriptUi;

/// Evaluated action from an artifact page's `run()` or `compose()` button (`AidenUiAction`).
#[derive(Clone, Debug, PartialEq)]
pub enum AidenUiEvaluatedAction {
    /// `run(name, ...args)` with evaluated argument values.
    Run { name: String, args: Vec<serde_json::Value> },
    /// `compose(text)` with evaluated draft text.
    Compose { text: String },
}

/// Fallback error when `designCanvas:placeArtifact` rejects without a message.
pub const SEND_TO_CANVAS_FAILED: &str = "Aiden couldn't send that visual to the canvas.";

/// Settles a `place_design_artifact` call: clears the busy guard, turns design mode on when
/// placement succeeded and design mode was off, and stores the status/alert feedback.
pub fn settle_place_design_artifact<H: TranscriptHost>(
    h: &mut H,
    chat_id: &str,
    media_id: &str,
    design_mode_already_on: bool,
    result: Result<PlaceDesignArtifactResult, String>,
    tx: &mut Tx,
) {
    h.transcript_ui_mut().visual_canvas_busy.remove(media_id);
    let feedback = match result {
        Ok(reply) => {
            let outcome = send_to_canvas_outcome(&reply);
            if outcome.is_ok() && !design_mode_already_on {
                h.set_design_mode(chat_id, true, DesignModeSource::Toggle, tx);
            }
            outcome
        }
        Err(raw) => {
            let stripped = strip_ipc_error_prefix(&raw);
            Err(if stripped.is_empty() { SEND_TO_CANVAS_FAILED.to_owned() } else { stripped.to_owned() })
        }
    };
    h.transcript_ui_mut().visual_canvas_status.insert(media_id.to_owned(), feedback);
}

/// What the person is told once a Send to canvas request comes back (`sendToCanvasOutcome`).
pub fn send_to_canvas_outcome(result: &PlaceDesignArtifactResult) -> Result<String, String> {
    match result {
        PlaceDesignArtifactResult::Placed { .. } => Ok("Sent to the canvas.".to_owned()),
        PlaceDesignArtifactResult::Already { page: Some(page), .. } if !page.is_empty() => {
            Ok(format!("That visual is already on the canvas, on the page \u{201c}{page}\u{201d}."))
        }
        PlaceDesignArtifactResult::Already { .. } => Ok("That visual is already on the canvas.".to_owned()),
        PlaceDesignArtifactResult::Error(PlaceDesignArtifactError::Missing) => {
            Err("That visual is no longer in this chat.".to_owned())
        }
        PlaceDesignArtifactResult::Error(PlaceDesignArtifactError::Unsafe) => {
            Err("That visual can't go on the canvas because Aiden can't confirm it's safe.".to_owned())
        }
        PlaceDesignArtifactResult::Error(PlaceDesignArtifactError::Full) => {
            Err("The canvas has no room for another frame. Remove one and try again.".to_owned())
        }
    }
}

/// Strip Electron/IPC wrapper prefixes from a refused keep/artifact error message
/// (`stripIpcPrefix`).
pub fn strip_ipc_error_prefix(message: &str) -> &str {
    let mut s = message.trim();
    if let Some(rest) = s.strip_prefix("Error invoking remote method ")
        && let Some((_, after)) = rest.split_once(": ")
    {
        s = after.trim();
    }
    while let Some(rest) = s.strip_prefix("Error:") {
        s = rest.trim();
    }
    s
}

/// One reconciled HTML artifact entry in the transcript (`htmlArtifactTranscriptPlan`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlArtifactTranscriptEntry {
    /// Stable transcript key across live-to-persisted handoff (`"html:<media_id>"`).
    pub key: String,
    /// `"live"` while streaming owns the card, `"persisted"` once settled.
    pub source: &'static str,
    /// The active artifact metadata.
    pub artifact: HtmlVisualItem,
    /// `"streaming"` or `"message:<message_id>"`.
    pub anchor: String,
}

/// `htmlArtifactTranscriptPlan(messages, liveArtifacts, liveVisible)`: keeps one stable
/// `"html:<media_id>"` transcript key across the live-to-persisted handoff window, preferring
/// the live card while streaming is visible.
pub fn html_artifact_transcript_plan(
    messages: &[ChatMessage],
    live_artifacts: &[HtmlVisualItem],
    live_visible: bool,
) -> Vec<HtmlArtifactTranscriptEntry> {
    let mut entries = Vec::new();
    let live_ids: BTreeSet<&str> =
        if live_visible { live_artifacts.iter().map(|a| a.media_id.as_str()).collect() } else { BTreeSet::new() };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for msg in messages {
        let (items, _, _) = parse_message_html_visuals(msg);
        for artifact in items {
            if live_ids.contains(artifact.media_id.as_str()) {
                continue;
            }
            if !seen.insert(artifact.media_id.clone()) {
                continue;
            }
            entries.push(HtmlArtifactTranscriptEntry {
                key: format!("html:{}", artifact.media_id),
                source: "persisted",
                artifact,
                anchor: format!("message:{}", msg.id),
            });
        }
    }
    if live_visible {
        for artifact in live_artifacts {
            if !seen.insert(artifact.media_id.clone()) {
                continue;
            }
            entries.push(HtmlArtifactTranscriptEntry {
                key: format!("html:{}", artifact.media_id),
                source: "live",
                artifact: artifact.clone(),
                anchor: "streaming".to_owned(),
            });
        }
    }
    entries
}

/// Extract saved native (`render_ui`) visuals from a `ChatMessage`.
///
/// Reads both `extra["uiVisuals"]` (local persisted native visuals) and remote
/// `extra["visuals"]` entries (`kind == "ui"`, rendered as read-only fallback text lines).
pub fn parse_message_ui_visuals(message: &ChatMessage) -> Vec<ChatUiVisualV1> {
    if let Some(raw) = message.extra.get("uiVisuals")
        && let Ok(serde_json::Value::Array(items)) = serde_json::to_value(raw)
    {
        let parsed: Vec<ChatUiVisualV1> = items
            .into_iter()
            .filter_map(|v| serde_json::from_value::<ChatUiVisualV1>(v).ok())
            .filter(|v| v.version == 1 && v.kind == "ui" && !v.id.is_empty())
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    // Remote chat mapper shape: `extra["visuals"]` with `{ id, kind: "ui", title, toolCallId?, fallbackText }`.
    let mut remote = Vec::new();
    if let Some(raw) = message.extra.get("visuals")
        && let Ok(serde_json::Value::Array(items)) = serde_json::to_value(raw)
    {
        for item in items {
            let Some(obj) = item.as_object() else { continue };
            if obj.get("kind").and_then(|v| v.as_str()) != Some("ui") {
                continue;
            }
            let Some(id) = obj.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
                continue;
            };
            let title = obj.get("title").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("Visual");
            let fallback_text = obj.get("fallbackText").and_then(|v| v.as_str()).unwrap_or("").to_owned();
            let tool_call_id =
                obj.get("toolCallId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(ToString::to_string);
            remote.push(ChatUiVisualV1 {
                version: 1,
                kind: "ui".to_owned(),
                id: id.to_owned(),
                tool_call_id,
                title: title.to_owned(),
                catalog_version: 1,
                tree: AidenUiNodeV1 { t: "Visual".to_owned(), k: "0".to_owned(), p: None, c: None, e: None, s: None },
                data_json: None,
                state: None,
                fallback_text,
                layout: None,
            });
        }
    }
    remote
}

/// Extract saved HTML visuals, their `media_id -> tool_call_id` placements, and wide `media_id`s.
pub fn parse_message_html_visuals(
    message: &ChatMessage,
) -> (Vec<HtmlVisualItem>, BTreeMap<String, String>, BTreeSet<String>) {
    let mut items = Vec::new();
    let mut placements = BTreeMap::new();
    let mut wide = BTreeSet::new();

    if let Some(raw) = message.extra.get("htmlArtifacts")
        && let Ok(serde_json::Value::Array(arr)) = serde_json::to_value(raw)
    {
        for entry in arr {
            let Some(obj) = entry.as_object() else { continue };
            let Some(id) = obj.get("id").and_then(|v| v.as_str()) else { continue };
            let Some(media_id) = obj.get("mediaId").and_then(|v| v.as_str()) else { continue };
            let title = obj.get("title").and_then(|v| v.as_str()).unwrap_or("Visual");
            let size = obj.get("size").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            items.push(HtmlVisualItem {
                id: id.to_owned(),
                title: title.to_owned(),
                media_id: media_id.to_owned(),
                size,
            });
        }
    }

    if let Some(raw) = message.extra.get("htmlArtifactPlacements")
        && let Ok(serde_json::Value::Array(arr)) = serde_json::to_value(raw)
    {
        for entry in arr {
            let Some(obj) = entry.as_object() else { continue };
            let Some(media_id) = obj.get("mediaId").and_then(|v| v.as_str()) else { continue };
            if let Some(tool_call_id) = obj.get("toolCallId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                placements.insert(media_id.to_owned(), tool_call_id.to_owned());
            }
            if obj.get("layout").and_then(|v| v.as_str()) == Some("wide") {
                wide.insert(media_id.to_owned());
            }
        }
    }

    (items, placements, wide)
}

/// Partition HTML visuals and drafts by activity row key, mirroring `htmlArtifactPlacements`.
pub struct HtmlVisualSlots {
    pub by_row_key: BTreeMap<String, Vec<HtmlVisualItem>>,
    pub trailing: Vec<HtmlVisualItem>,
    pub drafts_by_row_key: BTreeMap<String, Vec<(String, HtmlVisualDraft)>>,
}

pub fn html_visual_slots(
    rows: Option<&[aiden_transcript_core::presentation::PresentationRow]>,
    items: &[HtmlVisualItem],
    placements: &BTreeMap<String, String>,
    drafts: &BTreeMap<String, HtmlVisualDraft>,
) -> HtmlVisualSlots {
    let mut row_key_by_call: BTreeMap<&str, &str> = BTreeMap::new();
    if let Some(rows) = rows {
        for row in rows {
            if let aiden_transcript_core::presentation::PresentationRow::Activity { key, steps, .. } = row {
                for step in steps {
                    if let aiden_protocol::AgentStep::Tool(tool) = step {
                        row_key_by_call.insert(tool.tool_call_id.as_str(), key.as_str());
                    }
                }
            }
        }
    }

    let mut presented_calls = BTreeSet::new();
    let mut by_row_key: BTreeMap<String, Vec<HtmlVisualItem>> = BTreeMap::new();
    let mut trailing = Vec::new();

    for item in items {
        let call_id = placements.get(&item.media_id).map(String::as_str);
        if let Some(cid) = call_id {
            presented_calls.insert(cid);
        }
        if let Some(row_key) = call_id.and_then(|cid| row_key_by_call.get(cid).copied()) {
            by_row_key.entry(row_key.to_owned()).or_default().push(item.clone());
        } else {
            trailing.push(item.clone());
        }
    }

    let mut drafts_by_row_key: BTreeMap<String, Vec<(String, HtmlVisualDraft)>> = BTreeMap::new();
    for (tool_call_id, draft) in drafts {
        if presented_calls.contains(tool_call_id.as_str()) {
            continue;
        }
        if let Some(&row_key) = row_key_by_call.get(tool_call_id.as_str()) {
            drafts_by_row_key.entry(row_key.to_owned()).or_default().push((tool_call_id.clone(), draft.clone()));
        }
    }

    HtmlVisualSlots { by_row_key, trailing, drafts_by_row_key }
}

/// `INITIAL_VISUAL_HEIGHT` (`html-artifact-frame.tsx`): a frame's height before its guest reports one.
pub const INITIAL_VISUAL_HEIGHT: f32 = crate::html_frame::INITIAL_VISUAL_HEIGHT;

/// `.aiden-inline-visual-caption`: `flex items-center gap-2px min-h-28 mt-2`, quiet at rest
/// (opacity .7) and clear while the visual is hovered or holds focus.
fn caption(key: String, title: &str, actions: Vec<El>, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    row()
        .key(key)
        .w_full()
        .items_center()
        .gap(S0_5)
        .min_h(28.0)
        .mt(S0_5)
        .group_opacity(0.7, 1.0)
        .child(text(title.to_owned()).font(t.small).color(p.text3).truncate().grow(1.0).min_w(0.0))
        .children(actions)
}

/// `.aiden-inline-visual-frame` (`rounded-card overflow-hidden`) at `height`.
fn visual_frame(key: String, height: f32) -> El {
    el().key(key).w_full().h(height).radius(RADII.card).clip_rounded(RADII.card)
}

/// `[data-guest-focused]`: `outline: 2px solid var(--focus-ring); outline-offset: -2px`.
fn guest_focus_ring(frame: El, focused: bool, p: &aiden_ui::Pal) -> El {
    if focused { frame.border(aiden_ui::focus::RING_WIDTH, p.focus_ring) } else { frame }
}

/// The guest page slot (`HtmlArtifactIframe`): the host's live sandboxed page, or — when this
/// host cannot draw one — why not, centred in secondary small text.
fn guest_slot<H: TranscriptHost + 'static>(
    host: &H,
    frame: crate::html_frame::HtmlGuestFrame,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let key = format!("html-guest-{}", frame.owner);
    match host.html_guest_surface(&frame) {
        Some(surface) => el().key(key).role("document").label(frame.title).w_full().h_full().child(surface),
        None => col().key(key).role("status").w_full().h_full().px(S4).items_center().justify_center().child(
            text(host.html_visual_unavailable().unwrap_or_else(|| "Loading visualization".to_owned()))
                .font(t.small)
                .color(p.text2)
                .wrap(),
        ),
    }
}

/// Render a streaming HTML visual draft (`HtmlArtifactDraftFrame`, `data-inline-visual-draft`):
/// "Visualizing <title>" with the scan-grid mark above its draft preview.
pub fn html_draft_view<H: TranscriptHost + 'static>(
    host: &H,
    tool_call_id: &str,
    draft: &HtmlVisualDraft,
    theme: &MarkdownTheme,
    now_s: f64,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let label = draft.title.as_deref().map_or_else(|| "Visualizing".to_owned(), |title| format!("Visualizing {title}"));
    let mark = activity_mark::view(
        MarkProps { mark: ActivityMark::ScanGrid, size: 14.0, active: true, level: None },
        p.text,
        theme.reduced_motion,
        now_s,
    );
    let key = if draft.wide {
        format!("inline-visual-draft-{tool_call_id}-wide")
    } else {
        format!("inline-visual-draft-{tool_call_id}")
    };
    let guest = crate::html_frame::HtmlGuestFrame {
        owner: format!("draft-{tool_call_id}"),
        src: draft.src.clone(),
        title: label.clone(),
        sandbox: aiden_genui_core::generative_ui::GENERATIVE_UI_IFRAME_SANDBOX,
    };
    col()
        .key(key.clone())
        .role("figure")
        .label(label.clone())
        .busy(true)
        .w_full()
        .min_w(0.0)
        .child(
            row()
                .items_center()
                .gap(S1_5)
                .mb(S1_5)
                .a11y_hidden()
                .child(mark)
                .child(text(label).font(t.small).color(p.text2).truncate().max_w(256.0).min_w(0.0)),
        )
        .child(visual_frame(format!("{key}-frame"), INITIAL_VISUAL_HEIGHT).child(guest_slot(host, guest, theme)))
}

fn html_frame_state<'a, H: TranscriptHost>(
    host: &'a H,
    media_id: &str,
) -> Option<&'a crate::html_frame::HtmlFrameState> {
    host.transcript_ui().html_frames.frames.get(media_id)
}

/// The frame body: `{src ? iframe : error ? <message> : loading well}`.
fn html_frame_body<H: TranscriptHost + 'static>(host: &H, item: &HtmlVisualItem, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let state = html_frame_state(host, &item.media_id);
    if let Some(src) = state.and_then(|s| s.src.clone()) {
        return guest_slot(
            host,
            crate::html_frame::HtmlGuestFrame {
                owner: item.media_id.clone(),
                src,
                title: item.title.clone(),
                sandbox: aiden_genui_core::generative_ui::GENERATIVE_UI_IFRAME_SANDBOX,
            },
            theme,
        );
    }
    if let Some(error) = state.and_then(|s| s.error.as_ref()) {
        return col()
            .key(format!("html-artifact-{}-unavailable", item.media_id))
            .role("status")
            .w_full()
            .h_full()
            .px(S4)
            .items_center()
            .justify_center()
            .child(text(error.message.clone()).font(t.small).color(p.text2).wrap());
    }
    col()
        .w_full()
        .h_full()
        .fill(p.well)
        .busy(true)
        .items_center()
        .justify_center()
        .child(text("Loading visualization").font(t.small).color(p.text3))
}

/// `Export <title>` (`VisualCaptionActions`' primary action).
fn export_button<H: TranscriptHost + 'static>(item: &HtmlVisualItem, key: &str, theme: &MarkdownTheme) -> El {
    let media_id = item.media_id.clone();
    let title = item.title.clone();
    Button::<H>::new(key.to_owned(), format!("Export {}", item.title))
        .icon(&lucide::DOWNLOAD)
        .icon_only()
        .variant(Variant::Transparent)
        .size(Size::Small)
        .reduced(theme.reduced_motion)
        .on_press(move |h, tx| h.export_html_visual(&media_id, &title, tx))
        .build(&theme.pal, &theme.ty)
}

/// Render a presented HTML visual (`HtmlArtifactFrame`, `data-html-artifact`): a named figure
/// with its frame at the guest's measured height, Aiden's follow-up confirmation and a caption
/// below the content with Expand and Export. While expanded the same frame shows in
/// [`html_visual_expanded_overlay`] instead.
pub fn html_visual_view<H: TranscriptHost + 'static>(
    host: &H,
    item: &HtmlVisualItem,
    is_wide: bool,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let ui = host.transcript_ui();
    let key = if is_wide {
        format!("html-artifact-{}-wide", item.media_id)
    } else {
        format!("html-artifact-{}", item.media_id)
    };
    let expanded = ui.visual_expanded_html.as_ref().is_some_and(|(m, _)| m == &item.media_id);
    if expanded {
        // The section is in the top layer; nothing stays in the reading flow.
        return el().key(format!("{key}-expanded-placeholder")).w_full();
    }
    let state = html_frame_state(host, &item.media_id);
    let expand_btn_key = format!("html-artifact-expand-{}", item.media_id);
    let close_btn_key = format!("html-artifact-close-{}", item.media_id);

    let media_id_expand = item.media_id.clone();
    let title_expand = item.title.clone();
    let expand = Button::<H>::new(expand_btn_key, format!("Expand {}", item.title))
        .icon(&lucide::MAXIMIZE_2)
        .icon_only()
        .variant(Variant::Transparent)
        .size(Size::Small)
        .reduced(theme.reduced_motion)
        .on_press(move |h, tx| {
            h.transcript_ui_mut().visual_expanded_html = Some((media_id_expand.clone(), title_expand.clone()));
            tx.focus(&close_btn_key, false);
        })
        .build(p, t);
    let snap = host.transcript();
    let design_controls = snap.design_mode.as_ref().filter(|c| c.chat_id == snap.chat_id).cloned();
    let menu_id = format!("html:{}", item.media_id);
    let menu_open = design_controls.is_some() && ui.visual_menu_open.as_deref() == Some(menu_id.as_str());

    let trailing_action = if design_controls.is_some() {
        let menu_id_toggle = menu_id.clone();
        Button::<H>::new(format!("html-artifact-actions-{}", item.media_id), format!("Actions for {}", item.title))
            .icon(&lucide::ELLIPSIS)
            .icon_only()
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(theme.reduced_motion)
            .on_press(move |h, _tx| {
                let ui = h.transcript_ui_mut();
                if ui.visual_menu_open.as_deref() == Some(menu_id_toggle.as_str()) {
                    ui.visual_menu_open = None;
                } else {
                    ui.visual_menu_open = Some(menu_id_toggle.clone());
                }
            })
            .build(p, t)
    } else {
        export_button::<H>(item, &format!("html-artifact-export-{}", item.media_id), theme)
    };

    let height = state.map_or(INITIAL_VISUAL_HEIGHT, |s| s.height);
    let focused = state.is_some_and(|s| s.guest_focused);
    let frame = guest_focus_ring(
        visual_frame(format!("{key}-frame"), height).child(html_frame_body(host, item, theme)),
        focused,
        p,
    );

    let mut card = col()
        .key(key.clone())
        .role("figure")
        .label(item.title.clone())
        .description(format!("data-html-artifact={}", item.media_id))
        .hover_group()
        .w_full()
        .min_w(0.0);

    // `{error && src ? <Callout color="red" role="alert">}`: a refresh or export failed while the
    // previous version still shows.
    let error = state.and_then(|s| s.error.clone().filter(|_| s.src.is_some())).or_else(|| {
        ui.visual_html_errors
            .get(&item.media_id)
            .map(|(kind, message)| crate::html_frame::FrameError { kind: kind.clone(), message: message.clone() })
    });
    if let Some(error) = error {
        let red = p.status[Tone::Red as usize];
        let message = if error.kind == "preview" {
            format!("Could not refresh this visualization. Showing the previous version. {}", error.message)
        } else {
            format!("Could not export this visualization. {}", error.message)
        };
        card = card.child(
            row()
                .key(format!("{key}-error"))
                .role("alert")
                .description(format!("data-html-artifact-error={}", error.kind))
                .w_full()
                .mb(S2)
                .px(S2)
                .py(S1)
                .radius(RADII.card)
                .fill(red.surface)
                .child(text(message).font(t.small).color(red.ink).wrap()),
        );
    }
    card = card.child(frame);

    // `.aiden-inline-visual-followup`: Aiden's own UI outside the guest, the only way a visual's
    // text is sent.
    if let Some(pending) = state.and_then(|s| s.pending_follow_up.clone()) {
        let busy = host.transcript().visual_follow_up_busy;
        let media_send = item.media_id.clone();
        let media_dismiss = item.media_id.clone();
        card = card.child(
            row()
                .key(format!("{key}-followup"))
                .role("group")
                .label(format!("Follow-up suggested by {}", item.title))
                .w_full()
                .items_center()
                .gap(S2)
                .mt(S1_5)
                .pt(S1_5)
                .pr(S1_5)
                .pb(S1_5)
                .pl(S3)
                .radius(RADII.card)
                .fill(p.well)
                .child(
                    text(format!("\u{201c}{pending}\u{201d}"))
                        .font(t.small)
                        .color(p.text2)
                        .wrap()
                        .max_lines(3)
                        .grow(1.0)
                        .min_w(0.0)
                        .label(format!("Suggested follow-up: {pending}")),
                )
                .child(
                    Button::<H>::new(format!("{key}-followup-send"), if busy { "Add to draft" } else { "Send" })
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, tx| crate::html_frame::confirm_follow_up(h, &media_send, tx))
                        .build(p, t),
                )
                .child(
                    Button::<H>::new(format!("{key}-followup-dismiss"), "Dismiss follow-up")
                        .icon(&lucide::X)
                        .icon_only()
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, _tx| crate::html_frame::dismiss_follow_up(h, &media_dismiss))
                        .build(p, t),
                ),
        );
    }

    card = card.child(caption(format!("{key}-caption"), &item.title, vec![expand, trailing_action], theme));
    if menu_open && let Some(controls) = design_controls {
        let media_export = item.media_id.clone();
        let title_export = item.title.clone();
        let media_canvas = item.media_id.clone();
        let view_size = snap.design_canvas_view_size;
        let canvas_busy = ui.visual_canvas_busy.contains(&item.media_id);
        let mut send_to_canvas_item = row()
            .key(format!("html-artifact-{}-menu-canvas", item.media_id))
            .role("menuitem")
            .label("Send to canvas")
            .disabled(canvas_busy)
            .focusable(!canvas_busy)
            .min_h(28.0)
            .items_center()
            .px(S2)
            .py(S1)
            .radius(RADII.control)
            .fill(aiden_ui::pal::CLEAR)
            .hover_fill(if canvas_busy { aiden_ui::pal::CLEAR } else { p.list_hover })
            .child(text("Send to canvas").font(t.small).color(p.text));
        if canvas_busy {
            send_to_canvas_item = send_to_canvas_item.opacity(DISABLED_OPACITY);
        } else {
            send_to_canvas_item = send_to_canvas_item.on_press_tx(move |h: &mut H, tx: &mut Tx| {
                if h.transcript_ui().visual_canvas_busy.contains(&media_canvas) {
                    return;
                }
                h.transcript_ui_mut().visual_menu_open = None;
                h.transcript_ui_mut().visual_canvas_busy.insert(media_canvas.clone());
                let result = h.place_design_artifact(&controls.chat_id, &media_canvas, view_size, tx);
                settle_place_design_artifact(h, &controls.chat_id, &media_canvas, controls.on, result, tx);
            });
        }
        card = card.child(
            col()
                .key(format!("html-artifact-{}-menu", item.media_id))
                .role("menu")
                .label(format!("Actions for {}", item.title))
                .padding(S1)
                .gap(S0_5)
                .radius(RADII.card)
                .fill(p.popover)
                .child(
                    row()
                        .key(format!("html-artifact-{}-menu-export", item.media_id))
                        .role("menuitem")
                        .label("Export\u{2026}")
                        .focusable(true)
                        .min_h(28.0)
                        .items_center()
                        .px(S2)
                        .py(S1)
                        .radius(RADII.control)
                        .fill(aiden_ui::pal::CLEAR)
                        .hover_fill(p.list_hover)
                        .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                            h.transcript_ui_mut().visual_menu_open = None;
                            h.export_html_visual(&media_export, &title_export, tx);
                        })
                        .child(text("Export\u{2026}").font(t.small).color(p.text)),
                )
                .child(send_to_canvas_item),
        );
    }
    if let Some(status) = ui.visual_canvas_status.get(&item.media_id) {
        let (msg, color, role, live) = match status {
            Ok(m) => (m.as_str(), p.text2, "status", rune::LiveRegion::Polite),
            Err(m) => (m.as_str(), p.status[Tone::Red as usize].ink, "alert", rune::LiveRegion::Assertive),
        };
        card = card.child(
            text(msg.to_owned())
                .key(format!("html-artifact-{}-canvas-status", item.media_id))
                .role(role)
                .live_region(live)
                .label(msg.to_owned())
                .font(t.small)
                .color(color)
                .mt(S0_5),
        );
    }
    card
}

/// `section.showPopover()` for an expanded HTML visual: the same frame in the top layer
/// (`.aiden-html-artifact-popover:popover-open`, inset `clamp(12px, 3vw, 40px)`, `rounded-dialog
/// bg-popover shadow-modal`), a modal dialog titled with the visual, its header (title, Export,
/// Close) above the frame filling the rest. Escape or Close returns to the inline figure.
pub fn html_visual_expanded_overlay<H: TranscriptHost + 'static>(
    host: &H,
    theme: &MarkdownTheme,
    viewport: (f32, f32),
) -> Option<El> {
    let p = &theme.pal;
    let t = &theme.ty;
    let (media_id, title) = host.transcript_ui().visual_expanded_html.clone()?;
    let item = HtmlVisualItem { id: String::new(), title: title.clone(), media_id: media_id.clone(), size: 0 };
    let expand_key = format!("html-artifact-expand-{media_id}");
    let close = Button::<H>::new(format!("html-artifact-close-{media_id}"), format!("Close {title}"))
        .icon(&lucide::X)
        .icon_only()
        .variant(Variant::Transparent)
        .size(Size::Small)
        .reduced(theme.reduced_motion)
        .on_press({
            let expand_key = expand_key.clone();
            move |h, tx| {
                h.transcript_ui_mut().visual_expanded_html = None;
                tx.focus(&expand_key, false);
            }
        })
        .build(p, t);
    let export = export_button::<H>(&item, &format!("html-artifact-expanded-export-{media_id}"), theme);
    let focused = html_frame_state(host, &media_id).is_some_and(|s| s.guest_focused);
    let inset = (viewport.0 * 0.03).clamp(12.0, 40.0);
    let mut section = col()
        .key(format!("html-artifact-{media_id}-dialog"))
        .role("dialog")
        .label(title.clone())
        .description(format!("data-html-artifact={media_id}"))
        .absolute(inset, inset)
        .size((viewport.0 - 2.0 * inset).max(0.0), (viewport.1 - 2.0 * inset).max(0.0))
        .radius(RADII.dialog)
        .clip_rounded(RADII.dialog)
        .fill(p.popover)
        .modal_tx(true, move |h: &mut H, tx: &mut Tx| {
            h.transcript_ui_mut().visual_expanded_html = None;
            tx.focus(&expand_key, false);
        })
        .child(
            row()
                .w_full()
                .min_h(56.0)
                .items_center()
                .gap(S2)
                .px(20.0)
                .py(S3)
                .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
                .child(
                    text(title.clone())
                        .role("heading")
                        .level(2)
                        .font(t.heading2)
                        .color(p.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(export)
                .child(close),
        )
        .child(guest_focus_ring(
            el().key(format!("html-artifact-{media_id}-dialog-frame"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(html_frame_body(host, &item, theme)),
            focused,
            p,
        ));
    for shadow in aiden_ui::components::overlay::DialogLayer::Modal.elevation(p) {
        section = section.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    Some(
        el().key(format!("html-artifact-{media_id}-top-layer"))
            .absolute(0.0, 0.0)
            .size(viewport.0, viewport.1)
            .child(section),
    )
}

/// Build evaluation scope for a `ChatUiVisualV1`: `{ ...data, ...state }` (`AidenUiVisualBody`).
fn build_scope(visual: &ChatUiVisualV1, override_state: Option<&BTreeMap<String, serde_json::Value>>) -> AidenUiScope {
    let mut scope = AidenUiScope::default();
    if let Some(raw) = visual.data_json.as_deref()
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(raw)
    {
        for (k, v) in map {
            scope.vars.insert(k, v);
        }
    }
    for (k, v) in initial_state(visual) {
        scope.vars.insert(k, v);
    }
    if let Some(ov) = override_state {
        for (k, v) in ov {
            scope.vars.insert(k.clone(), v.clone());
        }
    }
    scope
}

/// `initialState(visual)`: the saved state the visual starts from.
fn initial_state(visual: &ChatUiVisualV1) -> BTreeMap<String, serde_json::Value> {
    visual.state.as_ref().map(|s| s.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
}

/// `readProp`: a prop's expression evaluated in `scope`; actions and missing props read as nothing.
fn read(node: &AidenUiNodeV1, name: &str, scope: &AidenUiScope) -> Option<serde_json::Value> {
    let prop = node.p.as_ref()?.get(name)?.as_expr()?;
    evaluate(prop, scope)
}

/// `asString` (`shared/aiden-ui/props.ts`): strings, finite numbers as JavaScript prints them, and
/// booleans; anything else is empty.
pub(crate) fn as_string(value: Option<&serde_json::Value>) -> String {
    match value {
        Some(serde_json::Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()).map_or_else(String::new, js_number),
        other => display_string(other),
    }
}

pub(crate) fn js_number(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 { format!("{}", f as i64) } else { format!("{f}") }
}

fn read_str(node: &AidenUiNodeV1, name: &str, scope: &AidenUiScope) -> String {
    as_string(read(node, name, scope).as_ref())
}

/// `asNumber(value, fallback)`.
pub(crate) fn as_number(value: Option<&serde_json::Value>, fallback: f64) -> f64 {
    match value {
        Some(serde_json::Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()).unwrap_or(fallback),
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
            s.trim().parse::<f64>().ok().filter(|f| f.is_finite()).unwrap_or(fallback)
        }
        _ => fallback,
    }
}

fn read_num(node: &AidenUiNodeV1, name: &str, scope: &AidenUiScope, fallback: f64) -> f64 {
    as_number(read(node, name, scope).as_ref(), fallback)
}

/// `formatCell(value, format)` (`aiden-ui/chart.tsx`).
pub(crate) fn format_cell(value: Option<&serde_json::Value>, format: Option<&serde_json::Value>) -> String {
    let format = format.and_then(serde_json::Value::as_str);
    if let Some(f @ ("number" | "currency" | "percent" | "date")) = format {
        return format_value(value, f, None, "USD");
    }
    if matches!(value, Some(serde_json::Value::Number(_))) && format != Some("text") {
        return format_value(value, "number", None, "USD");
    }
    as_string(value)
}

/// `textContent(nodes)`: the literal text of a subtree.
fn text_content(nodes: Option<&[AidenUiNodeV1]>) -> String {
    nodes
        .unwrap_or(&[])
        .iter()
        .map(
            |node| if node.t == "#text" { node.s.clone().unwrap_or_default() } else { text_content(node.c.as_deref()) },
        )
        .collect()
}

/// Inline content (`#text`, `#expr` and nested inline components) as one string.
fn inline_text(nodes: Option<&[AidenUiNodeV1]>, scope: &AidenUiScope) -> String {
    let mut out = String::new();
    for child in nodes.unwrap_or(&[]) {
        match child.t.as_str() {
            "#text" => out.push_str(child.s.as_deref().unwrap_or("")),
            "#expr" => {
                if let Some(expr) = &child.e {
                    out.push_str(&as_string(evaluate(expr, scope).as_ref()));
                }
            }
            "If" => {
                let show = child.p.as_ref().and_then(|p| p.get("test")).and_then(|v| v.as_expr());
                if show.is_some_and(|e| truthy(evaluate(e, scope).as_ref())) {
                    out.push_str(&inline_text(child.c.as_deref(), scope));
                }
            }
            _ => out.push_str(&inline_text(child.c.as_deref(), scope)),
        }
    }
    out
}

/// `normalizeOptions`: `[{value,label}]`, strings or numbers; values keep their type.
struct UiOption {
    key: String,
    value: serde_json::Value,
    label: String,
}

fn normalize_options(raw: Option<&serde_json::Value>) -> Vec<UiOption> {
    let Some(serde_json::Value::Array(items)) = raw else { return Vec::new() };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for entry in items.iter().take(50) {
        let value = match entry {
            serde_json::Value::Object(o) => o.get("value").cloned().unwrap_or(serde_json::Value::Null),
            other => other.clone(),
        };
        let kind = match &value {
            serde_json::Value::String(_) => "string",
            serde_json::Value::Number(_) => "number",
            serde_json::Value::Bool(_) => "boolean",
            _ => continue,
        };
        let key = format!("{kind}:{}", as_string(Some(&value)));
        if !seen.insert(key.clone()) {
            continue;
        }
        let label = match entry {
            serde_json::Value::Object(o) => as_string(o.get("label").or(Some(&value))),
            other => as_string(Some(other)),
        };
        let label = if label.is_empty() { as_string(Some(&value)) } else { label };
        out.push(UiOption { key, value, label });
    }
    out
}

fn option_key_for(options: &[UiOption], value: Option<&serde_json::Value>) -> String {
    options.iter().find(|o| Some(&o.value) == value).map(|o| o.key.clone()).unwrap_or_default()
}

/// `ICONS`: the catalog icon names Aiden draws (`aiden-ui/components.tsx`).
fn icon_for(name: &str) -> Option<&'static rune::Icon> {
    use aiden_icons::lucide as l;
    Some(match name {
        "activity" => &l::ACTIVITY,
        "alert-triangle" => &l::TRIANGLE_ALERT,
        "archive" => &l::ARCHIVE,
        "arrow-down" => &l::ARROW_DOWN,
        "arrow-right" => &l::ARROW_RIGHT,
        "arrow-up" => &l::ARROW_UP,
        "bar-chart" => &l::CHART_BAR,
        "battery" => &l::BATTERY,
        "book-open" => &l::BOOK_OPEN,
        "bug" => &l::BUG,
        "calendar" => &l::CALENDAR,
        "camera" => &l::CAMERA,
        "check" => &l::CHECK,
        "circle-alert" => &l::CIRCLE_ALERT,
        "circle-check" => &l::CIRCLE_CHECK,
        "circle-x" => &l::CIRCLE_X,
        "clock" => &l::CLOCK,
        "cloud" => &l::CLOUD,
        "code" => &l::CODE,
        "coffee" => &l::COFFEE,
        "cpu" => &l::CPU,
        "credit-card" => &l::CREDIT_CARD,
        "database" => &l::DATABASE,
        "dollar-sign" => &l::DOLLAR_SIGN,
        "download" => &l::DOWNLOAD,
        "file-text" => &l::FILE_TEXT,
        "flag" => &l::FLAG,
        "folder" => &l::FOLDER,
        "git-branch" => &l::GIT_BRANCH,
        "globe" => &l::GLOBE,
        "graduation-cap" => &l::GRADUATION_CAP,
        "heart" => &l::HEART,
        "home" => &l::HOUSE,
        "image" => &l::IMAGE,
        "info" => &l::INFO,
        "leaf" => &l::LEAF,
        "lightbulb" => &l::LIGHTBULB,
        "line-chart" => &l::CHART_LINE,
        "link" => &l::LINK,
        "lock" => &l::LOCK,
        "mail" => &l::MAIL,
        "map-pin" => &l::MAP_PIN,
        "message-square" => &l::MESSAGE_SQUARE,
        "minus" => &l::MINUS,
        "moon" => &l::MOON,
        "music" => &l::MUSIC,
        "package" => &l::PACKAGE,
        "phone" => &l::PHONE,
        "pie-chart" => &l::CHART_PIE,
        "plus" => &l::PLUS,
        "rocket" => &l::ROCKET,
        "search" => &l::SEARCH,
        "server" => &l::SERVER,
        "settings" => &l::SETTINGS,
        "shield" => &l::SHIELD,
        "shopping-cart" => &l::SHOPPING_CART,
        "sparkles" => &l::SPARKLES,
        "star" => &l::STAR,
        "sun" => &l::SUN,
        "target" => &l::TARGET,
        "terminal" => &l::TERMINAL,
        "thumbs-down" => &l::THUMBS_DOWN,
        "thumbs-up" => &l::THUMBS_UP,
        "timer" => &l::TIMER,
        "trending-down" => &l::TRENDING_DOWN,
        "trending-up" => &l::TRENDING_UP,
        "truck" => &l::TRUCK,
        "upload" => &l::UPLOAD,
        "user" => &l::USER,
        "users" => &l::USERS,
        "video" => &l::VIDEO,
        "wifi" => &l::WIFI,
        "wrench" => &l::WRENCH,
        "x" => &l::X,
        "zap" => &l::ZAP,
        _ => return None,
    })
}

/// `TONE_CLASS`: `primary | secondary | tertiary` text inks.
fn tone_ink(tone: &str, p: &aiden_ui::Pal) -> Option<rune::Color> {
    match tone {
        "primary" => Some(p.text),
        "secondary" => Some(p.text2),
        "tertiary" => Some(p.text3),
        _ => None,
    }
}

/// `--chart-N` (1-based, cycling through 8) for the current scheme.
pub(crate) fn chart_color(index: usize, p: &aiden_ui::Pal) -> rune::Color {
    let scheme = if p.dark { Scheme::Dark } else { Scheme::Light };
    Cascade::fallback(scheme).color(&format!("--chart-{}", (index % 8) + 1)).map_or(p.accent, to_color)
}

/// `max-h-96`.
const IMAGE_MAX_H: f32 = 384.0;
/// A picture's box while its attachment decodes.
const IMAGE_PENDING_H: f32 = 160.0;

/// `attachmentSource(id)`: the message attachment an `<Image>` names, when it is a raster image
/// with inline bytes or a private stored link; never any other URL.
fn attachment_source(attachments: &[Attachment], id: &str) -> Option<Attachment> {
    let found = attachments.iter().find(|a| a.id == id)?;
    if !crate::attachments::is_raster_image_mime(&found.mime_type) {
        return None;
    }
    let inline = found.data.as_deref().is_some_and(|d| !d.is_empty());
    let stored = found.url.as_deref().is_some_and(|u| u.starts_with("aiden-attachment:"));
    if !inline && !stored {
        return None;
    }
    let mut source = found.clone();
    if !inline {
        source.data = None;
    }
    // Loaded as an image whatever kind the attachment was saved as.
    source.kind = AttachmentKind::Image;
    Some(source)
}

/// `gapStyle(value, fallback)`: whole spacing steps, clamped to 0..=8.
fn gap_steps(value: Option<serde_json::Value>, fallback: f64) -> f32 {
    (as_number(value.as_ref(), fallback).round().clamp(0.0, 8.0) as f32) * S1
}

/// Saves a native visual's full state after a local change (`onStateChange(next)`).
fn set_visual_state<H: TranscriptHost>(
    h: &mut H,
    visual_id: &str,
    message_id: Option<&str>,
    initial: &BTreeMap<String, serde_json::Value>,
    key: &str,
    value: serde_json::Value,
    tx: &mut Tx,
) {
    let entry = h.transcript_ui_mut().visual_states.entry(visual_id.to_owned()).or_insert_with(|| initial.clone());
    if entry.get(key) == Some(&value) {
        return;
    }
    entry.insert(key.to_owned(), value);
    let snapshot = entry.clone();
    if let Some(message_id) = message_id {
        h.save_ui_visual_state(message_id, visual_id, &snapshot, tx);
    }
}

/// What every catalog component reads while one visual renders (`AidenUiRenderContext`).
struct RenderCtx<'a> {
    visual_id: &'a str,
    message_id: Option<&'a str>,
    draft: bool,
    theme: &'a MarkdownTheme,
    initial: Rc<BTreeMap<String, serde_json::Value>>,
    disclosures: &'a BTreeSet<String>,
    /// `AIDEN_UI_RENDER_BUDGET`, shared by the whole render.
    budget: Cell<(usize, usize)>,
    /// The message's attachments, for `<Image attachment="…">` (none while streaming).
    attachments: &'a [Attachment],
    /// Decodes an attachment's picture (the host's attachment image loader).
    images: &'a dyn Fn(&Attachment) -> AttachmentImage,
    /// The chat's math engine, for `<Math>` and formulas in `<Markdown>`.
    math: Option<Rc<std::cell::RefCell<aiden_markdown::math::MathTypesetter>>>,
    /// The hovered chart marks (`TranscriptUi::chart_hover`).
    chart_hover: Option<&'a crate::ui::ChartHover>,
}

impl RenderCtx<'_> {
    fn children<H: TranscriptHost + 'static>(&self, nodes: Option<&[AidenUiNodeV1]>, scope: &AidenUiScope) -> Vec<El> {
        let mut out = Vec::new();
        let mut inline = String::new();
        let flush = |inline: &mut String, out: &mut Vec<El>| {
            if !inline.is_empty() {
                let p = &self.theme.pal;
                out.push(text(std::mem::take(inline)).font(self.theme.ty.regular).color(p.text).wrap().min_w(0.0));
            }
        };
        for node in nodes.unwrap_or(&[]) {
            match node.t.as_str() {
                "#text" | "#expr" => {
                    if !self.spend_node() {
                        break;
                    }
                    if node.t == "#text" {
                        inline.push_str(node.s.as_deref().unwrap_or(""));
                    } else if let Some(e) = &node.e {
                        inline.push_str(&as_string(evaluate(e, scope).as_ref()));
                    }
                }
                _ => {
                    flush(&mut inline, &mut out);
                    out.extend(self.node::<H>(node, scope));
                }
            }
        }
        flush(&mut inline, &mut out);
        out
    }

    fn spend_node(&self) -> bool {
        let (nodes, iterations) = self.budget.get();
        if nodes == 0 {
            return false;
        }
        self.budget.set((nodes - 1, iterations));
        true
    }

    fn spend_iteration(&self) -> bool {
        let (nodes, iterations) = self.budget.get();
        if iterations == 0 || nodes == 0 {
            return false;
        }
        self.budget.set((nodes, iterations - 1));
        true
    }

    /// `renderNode`: `If` and `Each` expand in place; every other name draws its catalog component.
    fn node<H: TranscriptHost + 'static>(&self, node: &AidenUiNodeV1, scope: &AidenUiScope) -> Vec<El> {
        if !self.spend_node() {
            return Vec::new();
        }
        match node.t.as_str() {
            "If" => {
                let show = node.p.as_ref().and_then(|p| p.get("test")).and_then(|v| v.as_expr());
                if show.is_some_and(|e| truthy(evaluate(e, scope).as_ref())) {
                    self.children::<H>(node.c.as_deref(), scope)
                } else {
                    Vec::new()
                }
            }
            "Each" => {
                let Some(serde_json::Value::Array(list)) = read(node, "in", scope) else { return Vec::new() };
                let name = Some(read_str(node, "as", scope)).filter(|s| !s.is_empty()).unwrap_or_else(|| "item".into());
                let mut out = Vec::new();
                for (index, item) in list.iter().take(AIDEN_UI_LIMITS.each_iterations).enumerate() {
                    if !self.spend_iteration() {
                        break;
                    }
                    let mut child = scope.clone();
                    child.vars.insert(name.clone(), item.clone());
                    child.vars.insert(format!("{name}Index"), serde_json::json!(index));
                    out.extend(self.children::<H>(node.c.as_deref(), &child));
                }
                out
            }
            _ => self.component::<H>(node, scope).into_iter().collect(),
        }
    }

    fn component<H: TranscriptHost + 'static>(&self, node: &AidenUiNodeV1, scope: &AidenUiScope) -> Option<El> {
        let p = &self.theme.pal;
        let t = &self.theme.ty;
        let key = format!("aiden-ui-{}-{}", self.visual_id, node.k);
        let kids = |s: &AidenUiScope| self.children::<H>(node.c.as_deref(), s);
        let bind = read_str(node, "bind", scope);
        let reduced = self.theme.reduced_motion;
        Some(match node.t.as_str() {
            "Stack" => {
                let align = read_str(node, "align", scope);
                let c = col().key(key).w_full().min_w(0.0).gap(gap_steps(read(node, "gap", scope), 3.0));
                let c = match align.as_str() {
                    "center" => c.items_center(),
                    "end" => c.items_end(),
                    "start" => c.items_start(),
                    _ => c,
                };
                c.children(kids(scope))
            }
            "Row" | "Grid" => {
                // `Grid` tracks wrap below their minimum width: a wrapping row of equal shares.
                let wrap = read(node, "wrap", scope) != Some(serde_json::Value::Bool(false)) || node.t == "Grid";
                let r = row().key(key).w_full().min_w(0.0).gap(gap_steps(read(node, "gap", scope), 3.0));
                let r = if wrap { r.flex_wrap() } else { r };
                let r = match read_str(node, "align", scope).as_str() {
                    "start" => r.items_start(),
                    "end" => r.items_end(),
                    "stretch" => r,
                    _ => r.items_center(),
                };
                let r = match read_str(node, "justify", scope).as_str() {
                    "center" => r.justify_center(),
                    "end" => r.justify_end(),
                    "between" => r.justify_between(),
                    _ => r,
                };
                r.children(kids(scope).into_iter().map(|c| c.grow(1.0).min_w(0.0)))
            }
            "Card" => {
                let fill = match read_str(node, "tone", scope).as_str() {
                    "accent" => p.status(Tone::Accent).surface,
                    "green" => p.status(Tone::Green).surface,
                    "red" => p.status(Tone::Red).surface,
                    "warning" => p.status(Tone::Warning).surface,
                    _ => p.well,
                };
                let title = read_str(node, "title", scope);
                let mut c = col().key(key).w_full().min_w(0.0).gap(S2).radius(RADII.card).fill(fill).padding(S3);
                if !title.is_empty() {
                    c = c.child(text(title).font(t.small_strong).color(p.text));
                }
                c.children(kids(scope))
            }
            "Section" => {
                let title = read_str(node, "title", scope);
                let description = read_str(node, "description", scope);
                let mut c = col().key(key).w_full().min_w(0.0).gap(S2);
                if !title.is_empty() || !description.is_empty() {
                    let mut header = col().gap(S0_5);
                    if !title.is_empty() {
                        header = header.child(text(title).font(t.large_strong).color(p.text).wrap());
                    }
                    if !description.is_empty() {
                        header = header.child(text(description).font(t.small).color(p.text2).wrap());
                    }
                    c = c.child(header);
                }
                c.children(kids(scope))
            }
            "Separator" => separator(p).key(key),
            "Spacer" => {
                let steps = read_num(node, "size", scope, 2.0).round().clamp(0.0, 12.0) as f32;
                el().key(key).h(steps * S1).a11y_hidden()
            }
            "Text" => {
                let font = match read_str(node, "size", scope).as_str() {
                    "small" => t.small,
                    "large" => t.large_strong,
                    _ => t.regular,
                };
                let font = if read_str(node, "weight", scope) == "strong" {
                    TextStyle { weight: weight::SEMIBOLD, ..font }
                } else {
                    font
                };
                let ink = tone_ink(&read_str(node, "tone", scope), p).unwrap_or(p.text);
                text(inline_text(node.c.as_deref(), scope)).key(key).font(font).color(ink).wrap().min_w(0.0)
            }
            "Heading" => {
                let level =
                    Some(read_str(node, "level", scope)).filter(|s| !s.is_empty()).unwrap_or_else(|| "2".into());
                let (font, aria) = match level.as_str() {
                    "1" => (t.heading1, 2),
                    "3" => (t.large_strong, 4),
                    _ => (t.heading2, 3),
                };
                let s = inline_text(node.c.as_deref(), scope);
                text(s.clone())
                    .key(key)
                    .font(TextStyle { weight: weight::SEMIBOLD, ..font })
                    .color(p.text)
                    .wrap()
                    .min_w(0.0)
                    .role("heading")
                    .level(aria)
                    .label(s)
            }
            "Markdown" => crate::visual_markdown::view::<H>(
                &key,
                &text_content(node.c.as_deref()),
                self.draft,
                false,
                self.math.clone(),
                self.theme,
            ),
            "Math" => {
                let tex = text_content(node.c.as_deref()).trim().to_owned();
                if tex.is_empty() {
                    return None;
                }
                if read(node, "display", scope) == Some(serde_json::Value::Bool(true)) {
                    crate::visual_markdown::view::<H>(
                        &key,
                        &format!("$$\n{tex}\n$$"),
                        self.draft,
                        false,
                        self.math.clone(),
                        self.theme,
                    )
                } else {
                    crate::visual_markdown::view::<H>(
                        &key,
                        &format!("${tex}$"),
                        self.draft,
                        true,
                        self.math.clone(),
                        self.theme,
                    )
                }
            }
            // `<CodeBlock code lang>`: the chat's own code renderer (header, copy, highlighting),
            // reached through a fenced block of the restricted Markdown.
            "Code" => {
                let code = text_content(node.c.as_deref());
                let lang = read_str(node, "lang", scope);
                match code_fence_source(&code, &lang) {
                    Some(source) => crate::visual_markdown::view::<H>(
                        &key,
                        &source,
                        self.draft,
                        false,
                        self.math.clone(),
                        self.theme,
                    ),
                    None => el()
                        .key(key)
                        .w_full()
                        .radius(RADII.card)
                        .fill(p.well)
                        .padding(S3)
                        .child(text(code).font(t.code).color(p.text).wrap()),
                }
            }
            "Kbd" => kbd(inline_text(node.c.as_deref(), scope), p, t).key(key),
            "Stat" => {
                let value = read(node, "value", scope);
                let format = read(node, "format", scope);
                let currency = read_str(node, "currency", scope);
                let display = if format.as_ref().and_then(serde_json::Value::as_str) == Some("currency")
                    && currency.len() == 3
                    && currency.bytes().all(|b| b.is_ascii_uppercase())
                {
                    format_value(Some(&serde_json::json!(as_number(value.as_ref(), 0.0))), "currency", None, &currency)
                } else {
                    format_cell(value.as_ref(), format.as_ref())
                };
                let trend = read(node, "trend", scope).and_then(|v| v.as_f64()).filter(|f| f.is_finite());
                let caption_text = read_str(node, "caption", scope);
                stat(
                    &read_str(node, "label", scope),
                    &display,
                    trend,
                    Some(caption_text.as_str()).filter(|s| !s.is_empty()),
                    p,
                    t,
                )
                .key(key)
            }
            "Table" => {
                let rows: Vec<serde_json::Map<String, serde_json::Value>> = match read(node, "rows", scope) {
                    Some(serde_json::Value::Array(rows)) => rows
                        .into_iter()
                        .take(200)
                        .map(|r| if let serde_json::Value::Object(o) = r { o } else { serde_json::Map::new() })
                        .collect(),
                    _ => Vec::new(),
                };
                let mut columns: Vec<(String, String, Option<serde_json::Value>, bool)> = Vec::new();
                if let Some(serde_json::Value::Array(raw)) =
                    read(node, "columns", scope).filter(|c| c.as_array().is_some_and(|a| !a.is_empty()))
                {
                    for c in raw {
                        let key = as_string(c.get("key"));
                        if key.is_empty() {
                            continue;
                        }
                        let label =
                            Some(as_string(c.get("label"))).filter(|s| !s.is_empty()).unwrap_or_else(|| key.clone());
                        let format = c.get("format").cloned();
                        let fmt = format.as_ref().and_then(serde_json::Value::as_str);
                        let end = c.get("align").and_then(serde_json::Value::as_str) == Some("end")
                            || format
                                .as_ref()
                                .is_some_and(|f| !f.is_null() && fmt != Some("text") && fmt != Some("date"));
                        columns.push((key, label, format, end));
                    }
                } else if let Some(first) = rows.first() {
                    for (k, v) in first {
                        columns.push((k.clone(), k.clone(), None, v.is_number()));
                    }
                }
                let cols: Vec<Column> = columns
                    .iter()
                    .map(|(k, l, _, end)| Column { key: k.clone(), label: l.clone(), align_end: *end })
                    .collect();
                let cells: Vec<Vec<String>> = rows
                    .iter()
                    .map(|r| columns.iter().map(|(k, _, f, _)| format_cell(r.get(k), f.as_ref())).collect())
                    .collect();
                data_table(&read_str(node, "caption", scope), &cols, &cells, p, t).key(key).w_full()
            }
            "KeyValue" => {
                let mut c = col().key(key.clone()).w_full().min_w(0.0).gap(S1_5);
                if let Some(serde_json::Value::Array(items)) = read(node, "items", scope) {
                    for (i, item) in items.iter().take(100).enumerate() {
                        c = c.child(
                            row()
                                .key(format!("{key}-{i}"))
                                .w_full()
                                .gap(S4)
                                .justify_between()
                                .child(text(as_string(item.get("label"))).font(t.small).color(p.text2))
                                .child(
                                    text(as_string(item.get("value")))
                                        .font(t.small.features(aiden_ui::typo::TABULAR))
                                        .color(p.text)
                                        .align(rune::Align::End),
                                ),
                        );
                    }
                }
                c
            }
            "List" => {
                let items = kids(scope);
                let n = items.len();
                let mut c = col().key(key).w_full().min_w(0.0).role("list");
                for (i, item) in items.into_iter().enumerate() {
                    c = c.child(item);
                    if i + 1 < n {
                        c = c.child(el().w_full().h(1.0).fill(p.separator).a11y_hidden());
                    }
                }
                c
            }
            "ListRow" => {
                let title = read_str(node, "title", scope);
                let description = read_str(node, "description", scope);
                let meta = read_str(node, "meta", scope);
                let mut body = row().w_full().items_center().gap(S3).px(S2).py(S2);
                if let Some(i) = icon_for(&read_str(node, "icon", scope)) {
                    body = body.child(rune::icon(i, 16.0).color(p.text2).a11y_hidden());
                }
                let mut texts =
                    col().grow(1.0).min_w(0.0).child(text(title.clone()).font(t.regular).color(p.text).truncate());
                if !description.is_empty() {
                    texts = texts.child(text(description).font(t.small).color(p.text2).truncate());
                }
                body = body.child(texts);
                if !meta.is_empty() {
                    body = body.child(text(meta).font(t.small).color(p.text3));
                }
                match node.p.as_ref().and_then(|props| props.get("action")).and_then(|v| v.as_action()) {
                    Some(action) => Button::<H>::new(key, title)
                        .content(body)
                        .variant(Variant::Transparent)
                        .disabled(self.draft)
                        .reduced(reduced)
                        .on_press(self.action::<H>(action, scope))
                        .build(p, t),
                    None => body.key(key).role("listitem"),
                }
            }
            "Badge" => {
                let color = match read_str(node, "color", scope).as_str() {
                    "green" => BadgeColor::Green,
                    "red" => BadgeColor::Red,
                    "blue" => BadgeColor::Blue,
                    "warning" => BadgeColor::Warning,
                    _ => BadgeColor::Gray,
                };
                badge_icon(
                    inline_text(node.c.as_deref(), scope),
                    icon_for(&read_str(node, "icon", scope)),
                    color,
                    false,
                    p,
                    t,
                )
                .key(key)
            }
            "Callout" => {
                let tone = match read_str(node, "color", scope).as_str() {
                    "red" => Some(Tone::Red),
                    "green" => Some(Tone::Green),
                    "warning" => Some(Tone::Warning),
                    "blue" | "accent" => Some(Tone::Accent),
                    _ => None,
                };
                let (fill, ink) = tone.map_or((p.well, p.text), |tn| (p.status(tn).surface, p.status(tn).ink));
                let title = read_str(node, "title", scope);
                let mut c = col().key(key).w_full().min_w(0.0).radius(RADII.card).fill(fill).padding(S3).gap(S1);
                if tone == Some(Tone::Red) {
                    c = c.role("alert");
                }
                if !title.is_empty() {
                    c = c.child(text(title).font(t.small_strong).color(ink));
                }
                c.child(col().w_full().min_w(0.0).gap(S1).children(kids(scope)))
            }
            "Progress" | "Meter" => {
                let label =
                    Some(read_str(node, "label", scope)).filter(|s| !s.is_empty()).unwrap_or_else(|| "Progress".into());
                let max = read_num(node, "max", scope, 100.0).max(1.0);
                let value = read_num(node, "value", scope, 0.0);
                col().key(key.clone()).w_full().min_w(0.0).gap(S1).children([
                    row()
                        .w_full()
                        .justify_between()
                        .gap(S2)
                        .child(text(label.clone()).font(t.small).color(p.text2))
                        .child(
                            text(format!(
                                "{} of {}",
                                format_cell(Some(&serde_json::json!(value)), Some(&serde_json::json!("number"))),
                                format_cell(Some(&serde_json::json!(max)), Some(&serde_json::json!("number")))
                            ))
                            .font(t.small.features(aiden_ui::typo::TABULAR))
                            .color(p.text),
                        ),
                    progress(&format!("{key}-bar"), &label, Some(value / max * 100.0), p),
                ])
            }
            "Checklist" => {
                let mut c = col().key(key.clone()).w_full().min_w(0.0).gap(S1_5).role("list");
                if let Some(serde_json::Value::Array(items)) = read(node, "items", scope) {
                    for (i, item) in items.iter().take(100).enumerate() {
                        let done = truthy(item.get("done"));
                        let label = as_string(item.get("label"));
                        c = c.child(
                            row()
                                .key(format!("{key}-{i}"))
                                .role("listitem")
                                .label(format!("{}{label}", if done { "Done: " } else { "To do: " }))
                                .items_start()
                                .gap(S2)
                                .child(
                                    rune::icon(if done { &lucide::CIRCLE_CHECK } else { &lucide::CIRCLE }, 16.0)
                                        .color(if done { p.status(Tone::Green).ink } else { p.text3 })
                                        .mt(S0_5)
                                        .a11y_hidden(),
                                )
                                .child(
                                    text(label)
                                        .font(t.regular)
                                        .color(if done { p.text2 } else { p.text })
                                        .wrap()
                                        .min_w(0.0),
                                ),
                        );
                    }
                }
                c
            }
            "Timeline" => {
                let mut c = col().key(key.clone()).w_full().min_w(0.0).role("list");
                if let Some(serde_json::Value::Array(items)) = read(node, "items", scope) {
                    let n = items.len().min(100);
                    for (i, item) in items.iter().take(100).enumerate() {
                        let mut rail = col()
                            .w(S3)
                            .items_center()
                            .a11y_hidden()
                            .child(el().mt(S1_5).size(S2, S2).radius(RADII.pill).fill(p.fill_accent.rest));
                        if i + 1 < n {
                            rail = rail.child(el().mt(S1).w(1.0).grow(1.0).fill(p.separator));
                        }
                        let mut title_row =
                            row().gap(S2).child(text(as_string(item.get("title"))).font(t.regular).color(p.text));
                        let time = as_string(item.get("time"));
                        if !time.is_empty() {
                            title_row = title_row.child(text(time).font(t.small).color(p.text3));
                        }
                        let mut body = col().min_w(0.0).child(title_row);
                        let description = as_string(item.get("description"));
                        if !description.is_empty() {
                            body = body.child(text(description).font(t.small).color(p.text2).wrap());
                        }
                        let mut li =
                            row().key(format!("{key}-{i}")).role("listitem").gap(S3).min_w(0.0).child(rail).child(body);
                        if i + 1 < n {
                            li = li.pb(S3);
                        }
                        c = c.child(li);
                    }
                }
                c
            }
            "Image" => {
                let alt = read_str(node, "alt", scope);
                let alt_text = |key: String| text(alt.clone()).key(key).font(t.small).color(p.text2).wrap();
                let Some(source) = attachment_source(self.attachments, &read_str(node, "attachment", scope)) else {
                    return Some(alt_text(key));
                };
                match (self.images)(&source) {
                    AttachmentImage::Ready(image) => {
                        // `block max-h-96 max-w-full rounded-card object-contain`.
                        let mut e = el()
                            .key(key)
                            .role("img")
                            .label(alt)
                            .w_full()
                            .max_h(IMAGE_MAX_H)
                            .squircle(RADII.card)
                            .pixels(image.pixels());
                        if let Some([w, h]) = image.size() {
                            let (w, h) = (w as f32, (h as f32).max(1.0));
                            let scale = (IMAGE_MAX_H / h).min(1.0);
                            e = e.max_w(w * scale).aspect_ratio(w / h);
                        }
                        e
                    }
                    // Still loading: the picture's box, named like the picture.
                    AttachmentImage::Pending => el()
                        .key(key)
                        .role("img")
                        .label(alt)
                        .w_full()
                        .h(IMAGE_PENDING_H)
                        .radius(RADII.card)
                        .fill(p.control),
                    // A picture that cannot be decoded shows its alt text, as a broken image does.
                    AttachmentImage::Failed => alt_text(key),
                }
            }
            "Icon" => {
                let i = icon_for(&read_str(node, "name", scope))?;
                let ink = tone_ink(&read_str(node, "tone", scope), p).unwrap_or(p.text2);
                rune::icon(i, 16.0).key(key).color(ink).a11y_hidden()
            }
            "LinkCard" => {
                let url = read_str(node, "url", scope);
                let title = read_str(node, "title", scope);
                let description = read_str(node, "description", scope);
                let host = url
                    .strip_prefix("https://")
                    .or_else(|| url.strip_prefix("http://"))
                    .map_or("", |rest| rest.split(['/', '?', '#']).next().unwrap_or(""));
                let sub = if description.is_empty() { host.to_owned() } else { description };
                let body = row()
                    .w_full()
                    .items_center()
                    .gap(S3)
                    .px(S3)
                    .py(S2_5)
                    .child(rune::icon(&lucide::LINK, 16.0).color(p.text2).a11y_hidden())
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(title.clone()).font(t.regular).color(p.text).truncate())
                            .child(text(sub).font(t.small).color(p.text2).truncate()),
                    );
                let open = AidenUiActionV1::Open { url: AidenUiExprV1::Lit { v: serde_json::json!(url) } };
                Button::<H>::new(key, title)
                    .content(body)
                    .variant(Variant::Muted)
                    .disabled(self.draft || !url.starts_with("https://"))
                    .reduced(reduced)
                    .on_press(self.action::<H>(&open, scope))
                    .build(p, t)
            }
            "BarList" => {
                let label_key =
                    Some(read_str(node, "label", scope)).filter(|s| !s.is_empty()).unwrap_or_else(|| "label".into());
                let value_key =
                    Some(read_str(node, "value", scope)).filter(|s| !s.is_empty()).unwrap_or_else(|| "value".into());
                let format = read(node, "format", scope);
                let rows: Vec<serde_json::Value> = match read(node, "items", scope) {
                    Some(serde_json::Value::Array(items)) => items.into_iter().take(50).collect(),
                    _ => Vec::new(),
                };
                let max = rows.iter().map(|r| as_number(r.get(&value_key), 0.0)).fold(0.0_f64, f64::max);
                let mut c = col().key(key.clone()).w_full().min_w(0.0).gap(S1_5).role("list");
                for (i, r) in rows.iter().enumerate() {
                    let value = as_number(r.get(&value_key), 0.0);
                    let frac = if max > 0.0 { (value / max).clamp(0.0, 1.0) as f32 } else { 0.0 };
                    c = c.child(
                        row()
                            .key(format!("{key}-{i}"))
                            .role("listitem")
                            .w_full()
                            .items_center()
                            .gap(S2)
                            .child(
                                text(as_string(r.get(&label_key)))
                                    .font(t.small)
                                    .color(p.text2)
                                    .truncate()
                                    .max_w(160.0)
                                    .w(160.0),
                            )
                            .child(
                                el().grow(1.0)
                                    .h(S2)
                                    .radius(RADII.pill)
                                    .clip_rounded(RADII.pill)
                                    .fill(p.control)
                                    .a11y_hidden()
                                    .child(el().h(S2).w_frac(frac).radius(RADII.pill).fill(chart_color(i, p))),
                            )
                            .child(
                                text(format_cell(r.get(&value_key), format.as_ref()))
                                    .font(t.small.features(aiden_ui::typo::TABULAR))
                                    .color(p.text),
                            ),
                    );
                }
                c
            }
            "Chart" => self.chart::<H>(node, scope, key),
            "Sparkline" => {
                let numbers: Vec<f64> = match read(node, "values", scope) {
                    Some(serde_json::Value::Array(v)) => {
                        v.iter().take(500).map(|x| as_number(Some(x), f64::NAN)).filter(|f| f.is_finite()).collect()
                    }
                    _ => Vec::new(),
                };
                let height = read_num(node, "height", scope, 32.0);
                crate::visual_chart::sparkline(&key, &numbers, height, &read_str(node, "label", scope), p)?
            }
            "Heatmap" => {
                let name = |prop: &str| Some(read_str(node, prop, scope)).filter(|s| !s.is_empty());
                let x = name("x").unwrap_or_else(|| "x".into());
                let y = name("y").unwrap_or_else(|| "y".into());
                let v = name("value").unwrap_or_else(|| "value".into());
                let cells: Vec<serde_json::Value> = match read(node, "rows", scope) {
                    Some(serde_json::Value::Array(cells)) => cells.into_iter().take(2000).collect(),
                    _ => Vec::new(),
                };
                crate::visual_chart::heatmap(&key, &cells, (&x, &y, &v), &read_str(node, "label", scope), self.theme)
            }
            "Segmented" => {
                let options = normalize_options(read(node, "options", scope).as_ref());
                let current = self.state_value(scope, &bind);
                let value = option_key_for(&options, current.as_ref());
                let choices: Vec<Choice> = options.iter().map(|o| Choice::new(&o.key, &o.label)).collect();
                let label =
                    Some(read_str(node, "label", scope)).filter(|s| !s.is_empty()).unwrap_or_else(|| bind.clone());
                let select = self.option_setter::<H>(&bind, options);
                let el = segmented::<H>(&key, &label, &choices, &value, select, p, t);
                if self.draft { el.disabled(true).opacity(DISABLED_OPACITY) } else { el }
            }
            "Tabs" => {
                let options = normalize_options(read(node, "options", scope).as_ref());
                let current = self.state_value(scope, &bind);
                let value = option_key_for(&options, current.as_ref());
                let choices: Vec<Choice> = options.iter().map(|o| Choice::new(&o.key, &o.label)).collect();
                let label =
                    Some(read_str(node, "label", scope)).filter(|s| !s.is_empty()).unwrap_or_else(|| bind.clone());
                let select = self.option_setter::<H>(&bind, options);
                tabs::<H>(&key, &label, &choices, &value, select, p, t)
            }
            "Switch" => {
                let on = truthy(self.state_value(scope, &bind).as_ref());
                let setter = self.bool_setter::<H>(&bind, !on);
                let label = read_str(node, "label", scope);
                let sw = switch::<H>(&format!("{key}-switch"), &label, on, move |h| setter(h), p);
                let sw = if self.draft { sw.disabled(true).opacity(DISABLED_OPACITY) } else { sw };
                row()
                    .key(key)
                    .items_center()
                    .gap(S2)
                    .min_w(0.0)
                    .child(sw)
                    .child(text(label).font(t.small).color(p.text))
            }
            "Checkbox" => {
                let on = truthy(self.state_value(scope, &bind).as_ref());
                let setter = self.bool_setter::<H>(&bind, !on);
                checkbox::<H>(&key, &read_str(node, "label", scope), on, self.draft, move |h| setter(h), p, t)
            }
            "RadioGroup" => {
                let options = normalize_options(read(node, "options", scope).as_ref());
                let current = option_key_for(&options, self.state_value(scope, &bind).as_ref());
                let label = read_str(node, "label", scope);
                let mut group = row()
                    .key(format!("{key}-group"))
                    .role("radiogroup")
                    .label(if label.is_empty() { bind.clone() } else { label.clone() })
                    .flex_wrap()
                    .gap(S2);
                let set = Rc::new(
                    self.option_setter::<H>(
                        &bind,
                        options
                            .iter()
                            .map(|o| UiOption { key: o.key.clone(), value: o.value.clone(), label: o.label.clone() })
                            .collect(),
                    ),
                );
                for o in &options {
                    let checked = o.key == current;
                    let set = Rc::clone(&set);
                    let v = o.key.clone();
                    let mut item = row()
                        .key(format!("{key}-{}", o.key))
                        .role("radio")
                        .label(o.label.clone())
                        .checked(checked)
                        .items_center()
                        .gap(S2)
                        .child(radio_dot(checked, p))
                        .child(text(o.label.clone()).font(t.small).color(p.text));
                    item = if self.draft {
                        item.disabled(true)
                    } else {
                        item.focusable(true).on_press(move |h: &mut H| set(h, &v))
                    };
                    group = group.child(item);
                }
                let mut c = col().key(key).min_w(0.0).gap(S1_5);
                if !label.is_empty() {
                    c = c.child(text(label).font(t.small).color(p.text2));
                }
                c.child(group)
            }
            "Select" | "TextInput" => {
                // v0.3 draws the field's current value; choosing and typing arrive with the shared
                // popover select and text field state for visuals (see transcript.md deviations).
                let label =
                    Some(read_str(node, "label", scope)).filter(|s| !s.is_empty()).unwrap_or_else(|| bind.clone());
                let current = self.state_value(scope, &bind);
                let shown = if node.t == "Select" {
                    let options = normalize_options(read(node, "options", scope).as_ref());
                    options
                        .iter()
                        .find(|o| Some(&o.value) == current.as_ref())
                        .map_or_else(|| label.clone(), |o| o.label.clone())
                } else {
                    as_string(current.as_ref())
                };
                let mut c = col().key(key.clone()).min_w(0.0).gap(S1);
                if node.t == "TextInput" {
                    c = c.child(text(label.clone()).font(t.small).color(p.text2));
                }
                c.child(
                    row()
                        .key(format!("{key}-field"))
                        .role(if node.t == "Select" { "combobox" } else { "textbox" })
                        .label(label)
                        .disabled(true)
                        .min_h(32.0)
                        .px(S3)
                        .items_center()
                        .radius(RADII.control)
                        .fill(p.control)
                        .child(text(shown).font(t.regular).color(p.text).truncate()),
                )
            }
            "Slider" => {
                let min = read_num(node, "min", scope, 0.0);
                let max = read_num(node, "max", scope, 100.0).max(min + 1.0);
                let step = read_num(node, "step", scope, 1.0).max(0.0001);
                let value = as_number(self.state_value(scope, &bind).as_ref(), min).clamp(min, max);
                let shown = format_cell(Some(&serde_json::json!(value)), read(node, "format", scope).as_ref());
                let label =
                    Some(read_str(node, "label", scope)).filter(|s| !s.is_empty()).unwrap_or_else(|| bind.clone());
                let (vid, mid, initial, k) = (
                    self.visual_id.to_owned(),
                    self.message_id.map(str::to_owned),
                    Rc::clone(&self.initial),
                    bind.clone(),
                );
                slider::<H>(
                    &key,
                    &label,
                    value,
                    (min, max, step),
                    Some(&shown),
                    self.draft,
                    move |h, next| {
                        let mut tx = Tx::default();
                        set_visual_state(h, &vid, mid.as_deref(), &initial, &k, serde_json::json!(next), &mut tx);
                    },
                    p,
                    t,
                )
            }
            "Button" => {
                let action = node.p.as_ref().and_then(|props| props.get("action")).and_then(|v| v.as_action());
                let variant = match read_str(node, "variant", scope).as_str() {
                    "accent" => Variant::Accent,
                    "muted" => Variant::Muted,
                    "transparent" => Variant::Transparent,
                    _ => Variant::Filled,
                };
                let mut b = Button::<H>::new(key, inline_text(node.c.as_deref(), scope))
                    .variant(variant)
                    .size(Size::Small)
                    .disabled(self.draft || action.is_none())
                    .reduced(reduced);
                if let Some(i) = icon_for(&read_str(node, "icon", scope)) {
                    b = b.icon(i);
                }
                if let Some(action) = action {
                    b = b.on_press(self.action::<H>(action, scope));
                }
                b.build(p, t).self_start()
            }
            "ButtonGroup" => row().key(key).min_w(0.0).flex_wrap().items_center().gap(S2).children(kids(scope)),
            "Disclosure" => {
                let default_open = read(node, "open", scope) == Some(serde_json::Value::Bool(true));
                let open = default_open != self.disclosures.contains(&key);
                let body = col().w_full().min_w(0.0).gap(S2).children(kids(scope));
                let k = key.clone();
                disclosure::<H>(
                    &key,
                    &read_str(node, "title", scope),
                    open,
                    body,
                    move |h| {
                        let set = &mut h.transcript_ui_mut().visual_disclosures_toggled;
                        if !set.remove(&k) {
                            set.insert(k.clone());
                        }
                    },
                    p,
                    t,
                )
            }
            "Tooltip" => row().key(key).min_w(0.0).label(read_str(node, "content", scope)).children(kids(scope)),
            // Only catalog names draw; anything else draws nothing.
            _ => return None,
        })
    }

    /// `AidenUiChart`: Chart.js's marks drawn natively over a screen-reader table; a kind Chart.js
    /// cannot draw shows the table itself, as React's failed chart does.
    fn chart<H: TranscriptHost + 'static>(&self, node: &AidenUiNodeV1, scope: &AidenUiScope, key: String) -> El {
        let p = &self.theme.pal;
        let t = &self.theme.ty;
        let label = read_str(node, "label", scope);
        let kind = read_str(node, "kind", scope);
        let rows: Vec<serde_json::Value> = match read(node, "data", scope) {
            Some(serde_json::Value::Array(rows)) => rows.into_iter().take(500).collect(),
            _ => Vec::new(),
        };
        let first = rows.first().and_then(serde_json::Value::as_object);
        let x = Some(read_str(node, "x", scope))
            .filter(|s| !s.is_empty())
            .or_else(|| first.and_then(|f| f.iter().find(|(_, v)| v.is_string()).map(|(k, _)| k.clone())))
            .unwrap_or_default();
        let series: Vec<(String, String)> = match (read(node, "series", scope), read(node, "y", scope)) {
            (Some(serde_json::Value::Array(s)), _) if !s.is_empty() => s
                .iter()
                .filter_map(|e| match e {
                    serde_json::Value::String(k) => Some((k.clone(), k.clone())),
                    serde_json::Value::Object(o) => {
                        let k = as_string(o.get("key"));
                        let l = Some(as_string(o.get("label"))).filter(|s| !s.is_empty()).unwrap_or_else(|| k.clone());
                        (!k.is_empty()).then_some((k, l))
                    }
                    _ => None,
                })
                .take(8)
                .collect(),
            (_, Some(serde_json::Value::Array(ys))) => {
                ys.iter().filter_map(|k| k.as_str()).take(8).map(|k| (k.to_owned(), k.to_owned())).collect()
            }
            (_, Some(serde_json::Value::String(y))) if !y.is_empty() => vec![(y.clone(), y)],
            _ => first
                .and_then(|f| f.iter().find(|(k, v)| **k != x && v.is_number()).map(|(k, _)| (k.clone(), k.clone())))
                .into_iter()
                .collect(),
        };
        let format = read(node, "format", scope);
        if matches!(kind.as_str(), "bar" | "line" | "area" | "pie" | "donut" | "scatter") {
            let spec = crate::visual_chart::ChartSpec {
                key: &key,
                kind: &kind,
                rows: &rows,
                x_key: &x,
                series: &series,
                stacked: read(node, "stacked", scope) == Some(serde_json::Value::Bool(true)),
                height: read_num(node, "height", scope, 220.0),
                format: format.as_ref(),
                label: &label,
            };
            return crate::visual_chart::chart::<H>(&spec, self.theme, self.chart_hover);
        }
        let mut c = col().key(key.clone()).w_full().min_w(0.0).gap(S1);
        let caption_text = if label.is_empty() { "Chart data".to_owned() } else { label };
        c = c.role("table").label(caption_text.clone()).child(text(caption_text).font(t.small).color(p.text2));
        let header = row().role("row").gap(S2).child(text(x.clone()).font(t.small_strong).color(p.text2).grow(1.0));
        c = c.child(
            series
                .iter()
                .fold(header, |r, (_, l)| r.child(text(l.clone()).font(t.small_strong).color(p.text2).grow(1.0))),
        );
        for (i, r) in rows.iter().enumerate() {
            let line = row()
                .key(format!("{key}-{i}"))
                .role("row")
                .gap(S2)
                .child(text(as_string(r.get(&x))).font(t.small).color(p.text2).grow(1.0));
            c = c.child(series.iter().fold(line, |line, (k, _)| {
                line.child(text(format_cell(r.get(k), format.as_ref())).font(t.small).color(p.text2).grow(1.0))
            }));
        }
        c
    }

    /// The bound key's current value: local state over the saved state over data.
    fn state_value(&self, scope: &AidenUiScope, key: &str) -> Option<serde_json::Value> {
        scope.vars.get(key).cloned()
    }

    fn option_setter<H: TranscriptHost + 'static>(
        &self,
        bind: &str,
        options: Vec<UiOption>,
    ) -> impl Fn(&mut H, &str) + 'static {
        let (vid, mid, initial, key, draft) = (
            self.visual_id.to_owned(),
            self.message_id.map(str::to_owned),
            Rc::clone(&self.initial),
            bind.to_owned(),
            self.draft,
        );
        move |h: &mut H, next: &str| {
            if draft {
                return;
            }
            if let Some(option) = options.iter().find(|o| o.key == next) {
                let mut tx = Tx::default();
                set_visual_state(h, &vid, mid.as_deref(), &initial, &key, option.value.clone(), &mut tx);
            }
        }
    }

    fn bool_setter<H: TranscriptHost + 'static>(&self, bind: &str, next: bool) -> impl Fn(&mut H) + Clone + 'static {
        let (vid, mid, initial, key, draft) = (
            self.visual_id.to_owned(),
            self.message_id.map(str::to_owned),
            Rc::clone(&self.initial),
            bind.to_owned(),
            self.draft,
        );
        move |h: &mut H| {
            if draft {
                return;
            }
            let mut tx = Tx::default();
            set_visual_state(h, &vid, mid.as_deref(), &initial, &key, serde_json::Value::Bool(next), &mut tx);
        }
    }

    /// `runAction`: `set` changes local state, `send` waits for the user's confirmation, `copy`
    /// copies; `open` asks the host to open an https link; `compose`/`run` hand evaluated values
    /// directly to the host (artifact pages).
    fn action<H: TranscriptHost + 'static>(
        &self,
        action: &AidenUiActionV1,
        scope: &AidenUiScope,
    ) -> impl Fn(&mut H, &mut Tx) + 'static {
        let vid = self.visual_id.to_owned();
        let mid = self.message_id.map(str::to_owned);
        let initial = Rc::clone(&self.initial);
        let draft = self.draft;
        enum Run {
            Set(String, serde_json::Value),
            Send(String),
            Copy(String),
            Open(String),
            Compose(String),
            ArtifactAction(String, Vec<serde_json::Value>),
        }
        let run = match action {
            AidenUiActionV1::Set { key, value } => {
                Run::Set(key.clone(), evaluate(value, scope).unwrap_or(serde_json::Value::Null))
            }
            AidenUiActionV1::Send { text } => Run::Send(as_string(evaluate(text, scope).as_ref()).trim().to_owned()),
            AidenUiActionV1::Copy { text } => Run::Copy(as_string(evaluate(text, scope).as_ref())),
            AidenUiActionV1::Open { url } => Run::Open(as_string(evaluate(url, scope).as_ref())),
            AidenUiActionV1::Compose { text } => Run::Compose(as_string(evaluate(text, scope).as_ref())),
            AidenUiActionV1::Run { name, a } => {
                let eval_args = a.iter().map(|expr| evaluate(expr, scope).unwrap_or(serde_json::Value::Null)).collect();
                Run::ArtifactAction(name.clone(), eval_args)
            }
        };
        move |h: &mut H, tx: &mut Tx| {
            if draft {
                return;
            }
            match &run {
                Run::Set(key, value) => set_visual_state(h, &vid, mid.as_deref(), &initial, key, value.clone(), tx),
                Run::Send(text) => {
                    if !text.is_empty() && text.chars().count() <= MAX_GUEST_PROMPT_CHARS {
                        h.transcript_ui_mut().visual_pending_prompts.insert(vid.clone(), text.clone());
                    }
                }
                Run::Copy(text) => {
                    if !text.is_empty() {
                        h.copy_visual_text(text, tx);
                    }
                }
                Run::Open(url) => {
                    // `openLink(url, { forcePrompt: true })`: a visual's link always asks first.
                    if url.starts_with("https://") {
                        crate::link_open::ask_to_open(h, url);
                    }
                }
                Run::Compose(text) => {
                    h.artifact_ui_action(&vid, AidenUiEvaluatedAction::Compose { text: text.clone() }, tx);
                }
                Run::ArtifactAction(name, args) => {
                    h.artifact_ui_action(
                        &vid,
                        AidenUiEvaluatedAction::Run { name: name.clone(), args: args.clone() },
                        tx,
                    );
                }
            }
        }
    }
}

/// What a visual draws from beyond its tree: the message's attachments and how to decode them,
/// and the chat's math engine.
struct VisualMedia<'a> {
    attachments: &'a [Attachment],
    images: &'a dyn Fn(&Attachment) -> AttachmentImage,
    math: Option<Rc<std::cell::RefCell<aiden_markdown::math::MathTypesetter>>>,
}

/// The visual's body (`flex min-w-0 flex-col gap-3`, inert at opacity .8 while drafting).
fn native_body<H: TranscriptHost + 'static>(
    ui: &TranscriptUi,
    message_id: Option<&str>,
    visual: &ChatUiVisualV1,
    is_draft: bool,
    theme: &MarkdownTheme,
    media: VisualMedia<'_>,
) -> El {
    let VisualMedia { attachments, images, math } = media;
    let scope = build_scope(visual, ui.visual_states.get(&visual.id));
    let ctx = RenderCtx {
        visual_id: &visual.id,
        message_id,
        draft: is_draft,
        theme,
        initial: Rc::new(initial_state(visual)),
        disclosures: &ui.visual_disclosures_toggled,
        budget: Cell::new((AIDEN_UI_LIMITS.nodes * 2, AIDEN_UI_LIMITS.each_iterations * 4)),
        attachments,
        images,
        math,
        chart_hover: ui.chart_hover.as_ref(),
    };
    let body = col()
        .key(format!("aiden-ui-{}-body", visual.id))
        .w_full()
        .min_w(0.0)
        .gap(S3)
        .children(ctx.children::<H>(visual.tree.c.as_deref(), &scope));
    if is_draft { body.opacity(0.8).inert() } else { body }
}

/// Render a native (`render_ui`) visual or its streaming draft in the transcript (`AidenUiBlock`):
/// no card chrome; the body, an inline follow-up confirmation, and the caption below.
/// `attachments` are the saved message's own (`message.attachments`), which `<Image>` draws from;
/// a streaming visual has none.
pub fn native_visual_view<H: TranscriptHost + 'static>(
    host: &H,
    message_id: Option<&str>,
    visual: &ChatUiVisualV1,
    is_draft: bool,
    attachments: &[Attachment],
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let ui = host.transcript_ui();
    let snap = host.transcript();

    let is_remote_text_only = visual.tree.c.as_deref().is_none_or(<[_]>::is_empty) && !visual.fallback_text.is_empty();

    let mut section = col()
        .key(format!("aiden-ui-{}", visual.id))
        .role("figure")
        .label(visual.title.clone())
        .busy(is_draft)
        .hover_group()
        .w_full()
        .min_w(0.0);

    if is_remote_text_only {
        // Remote chats draw another computer's native visual as its plain text with nothing
        // interactive inside.
        let mut lines = col().key(format!("aiden-ui-{}-fallback", visual.id)).w_full().gap(S1);
        for (i, line) in visual.fallback_text.lines().enumerate() {
            lines = lines.child(
                text(line.to_owned())
                    .key(format!("aiden-ui-{}-line-{i}", visual.id))
                    .font(t.regular)
                    .color(p.text)
                    .wrap(),
            );
        }
        section = section.child(lines);
    } else {
        let images = |a: &Attachment| host.attachment_image(a);
        section = section.child(native_body::<H>(
            ui,
            message_id,
            visual,
            is_draft,
            theme,
            VisualMedia { attachments, images: &images, math: host.math_typesetter() },
        ));
    }

    // `.aiden-inline-visual-followup`: Aiden's own UI, the only way a visual's text is sent.
    if !is_draft && let Some(pending) = ui.visual_pending_prompts.get(&visual.id) {
        let prompt_text = pending.clone();
        let vid_send = visual.id.clone();
        let vid_dismiss = visual.id.clone();
        let confirm_label = if snap.visual_follow_up_busy { "Add to draft" } else { "Send" };
        section = section.child(
            row()
                .key(format!("aiden-ui-{}-confirm", visual.id))
                .role("group")
                .label(format!("Follow-up suggested by {}", visual.title))
                .w_full()
                .items_center()
                .gap(S2)
                .mt(S1_5)
                .pt(S1_5)
                .pr(S1_5)
                .pb(S1_5)
                .pl(S3)
                .radius(RADII.card)
                .fill(p.well)
                .child(
                    text(format!("\u{201c}{prompt_text}\u{201d}"))
                        .font(t.small)
                        .color(p.text2)
                        .wrap()
                        .max_lines(3)
                        .grow(1.0)
                        .min_w(0.0)
                        .label(format!("Suggested follow-up: {prompt_text}")),
                )
                .child(
                    Button::<H>::new(format!("aiden-ui-{}-confirm-send", visual.id), confirm_label)
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, tx| {
                            h.transcript_ui_mut().visual_pending_prompts.remove(&vid_send);
                            h.send_visual_prompt(&prompt_text, tx);
                        })
                        .build(p, t),
                )
                .child(
                    Button::<H>::new(format!("aiden-ui-{}-confirm-dismiss", visual.id), "Dismiss follow-up")
                        .icon(&lucide::X)
                        .icon_only()
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, _tx| {
                            h.transcript_ui_mut().visual_pending_prompts.remove(&vid_dismiss);
                        })
                        .build(p, t),
                ),
        );
    }

    if !is_draft {
        let can_keep = !is_remote_text_only && message_id.is_some() && snap.keep_visual_chat_id.is_some();
        if can_keep {
            let vid_toggle = visual.id.clone();
            let menu_open = ui.visual_menu_open.as_deref() == Some(visual.id.as_str());
            let trigger =
                Button::<H>::new(format!("aiden-ui-{}-actions", visual.id), format!("Actions for {}", visual.title))
                    .icon(&lucide::ELLIPSIS)
                    .icon_only()
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .reduced(theme.reduced_motion)
                    .on_press(move |h, _tx| {
                        let ui = h.transcript_ui_mut();
                        if ui.visual_menu_open.as_deref() == Some(vid_toggle.as_str()) {
                            ui.visual_menu_open = None;
                        } else {
                            ui.visual_menu_open = Some(vid_toggle.clone());
                        }
                    })
                    .build(p, t);
            section =
                section.child(caption(format!("aiden-ui-{}-caption", visual.id), &visual.title, vec![trigger], theme));
            if menu_open {
                let copy_text = visual.fallback_text.clone();
                let vid_keep = visual.id.clone();
                let chat_id = snap.keep_visual_chat_id.clone().unwrap_or_default();
                let mid = message_id.unwrap_or_default().to_owned();
                section = section.child(
                    col()
                        .key(format!("aiden-ui-{}-menu", visual.id))
                        .role("menu")
                        .label(format!("Actions for {}", visual.title))
                        .padding(S1)
                        .gap(S0_5)
                        .radius(RADII.card)
                        .fill(p.popover)
                        .child(
                            row()
                                .key(format!("aiden-ui-{}-menu-copy", visual.id))
                                .role("menuitem")
                                .label("Copy as text")
                                .focusable(true)
                                .min_h(28.0)
                                .items_center()
                                .px(S2)
                                .py(S1)
                                .radius(RADII.control)
                                .fill(aiden_ui::pal::CLEAR)
                                .hover_fill(p.list_hover)
                                .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                                    h.transcript_ui_mut().visual_menu_open = None;
                                    h.copy_visual_text(&copy_text, tx);
                                })
                                .child(text("Copy as text").font(t.small).color(p.text)),
                        )
                        .child(
                            row()
                                .key(format!("aiden-ui-{}-menu-keep", visual.id))
                                .role("menuitem")
                                .label("Keep in Artifacts")
                                .focusable(true)
                                .min_h(28.0)
                                .items_center()
                                .px(S2)
                                .py(S1)
                                .radius(RADII.control)
                                .fill(aiden_ui::pal::CLEAR)
                                .hover_fill(p.list_hover)
                                .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                                    h.transcript_ui_mut().visual_menu_open = None;
                                    let res = h.keep_ui_visual(&chat_id, &mid, &vid_keep, tx);
                                    let feedback = match res {
                                        Ok(()) => Ok("Kept in Artifacts.".to_owned()),
                                        Err(raw) => Err(strip_ipc_error_prefix(&raw).to_owned()),
                                    };
                                    h.transcript_ui_mut().visual_keep_status.insert(vid_keep.clone(), feedback);
                                })
                                .child(text("Keep in Artifacts").font(t.small).color(p.text)),
                        ),
                );
            }
            if let Some(status) = ui.visual_keep_status.get(&visual.id) {
                let (msg, color) = match status {
                    Ok(m) => (m.as_str(), p.text2),
                    Err(m) => (m.as_str(), p.status[Tone::Red as usize].ink),
                };
                section = section.child(
                    text(msg.to_owned())
                        .key(format!("aiden-ui-{}-keep-status", visual.id))
                        .font(t.small)
                        .color(color)
                        .mt(S0_5),
                );
            }
        } else {
            let copy_text = visual.fallback_text.clone();
            let copy =
                Button::<H>::new(format!("aiden-ui-{}-copy", visual.id), format!("Copy {} as text", visual.title))
                    .icon(&lucide::COPY)
                    .icon_only()
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .reduced(theme.reduced_motion)
                    .on_press(move |h, tx| h.copy_visual_text(&copy_text, tx))
                    .build(p, t);
            section =
                section.child(caption(format!("aiden-ui-{}-caption", visual.id), &visual.title, vec![copy], theme));
        }
    }

    section
}

/// Render an artifact page's native visual body (`AidenUiBlock` inside `ArtifactsPanel`), reusing
/// the exact same native component renderer, expression evaluator, and `run()`/`compose()` dispatch.
pub fn artifact_page_visual_body<H: TranscriptHost + 'static>(
    host: &H,
    visual: &ChatUiVisualV1,
    theme: &MarkdownTheme,
) -> El {
    let images = |a: &Attachment| host.attachment_image(a);
    native_body::<H>(
        host.transcript_ui(),
        None,
        visual,
        false,
        theme,
        VisualMedia { attachments: &[], images: &images, math: host.math_typesetter() },
    )
}

/// `visual-snapshot-main.ts`: the column width a native visual snapshot draws at (wide: 1024).
pub const SNAPSHOT_COLUMN_WIDTH: f32 = 720.0;
/// Wide visuals' snapshot width.
pub const SNAPSHOT_WIDE_WIDTH: f32 = 1024.0;
/// Padding around the visual on the snapshot canvas.
pub const SNAPSHOT_PADDING: f32 = 16.0;
/// The tallest snapshot Aiden draws (`MAX_INLINE_VISUAL_HEIGHT`).
const SNAPSHOT_MAX_HEIGHT: f32 = 4000.0;

/// The offscreen host a native visual snapshot draws in: the default light tokens, no caption,
/// nothing to press (`renderer/visual-snapshot`).
struct SnapshotHost {
    visual: ChatUiVisualV1,
    /// The message images the visual may show, and each one's decoded picture.
    attachments: Vec<Attachment>,
    pictures: Vec<(String, rune::Image)>,
    ui: TranscriptUi,
    snapshot: TranscriptSnapshot,
    theme: MarkdownTheme,
}

impl TranscriptSource for SnapshotHost {
    fn transcript(&self) -> &TranscriptSnapshot {
        &self.snapshot
    }
}

impl TranscriptActions for SnapshotHost {
    fn transcript_effect(&mut self, _effect: TranscriptEffect, _tx: &mut Tx) {}
    fn provider_failure_action(
        &mut self,
        _message_id: &str,
        _action: aiden_shared::provider_failure::ProviderFailureAction,
        _tx: &mut Tx,
    ) {
    }
    fn switch_model(&mut self, _tx: &mut Tx) {}
}

impl crate::host::TranscriptClock for SnapshotHost {
    fn now_ms(&self) -> f64 {
        0.0
    }
}

impl TranscriptHost for SnapshotHost {
    fn transcript_ui(&self) -> &TranscriptUi {
        &self.ui
    }
    fn transcript_ui_mut(&mut self) -> &mut TranscriptUi {
        &mut self.ui
    }
    fn markdown_theme(&self) -> MarkdownTheme {
        self.theme
    }
}

fn snapshot_view(s: &SnapshotHost, _cx: &mut rune::Cx<SnapshotHost>) -> El {
    let width = if s.visual.layout.as_deref() == Some("wide") { SNAPSHOT_WIDE_WIDTH } else { SNAPSHOT_COLUMN_WIDTH };
    col().key("visual-snapshot").w_full().fill(s.theme.pal.window_base).padding(SNAPSHOT_PADDING).child(
        col().key("visual-snapshot-visual").w(width).role("figure").label(s.visual.title.clone()).child(native_body::<
            SnapshotHost,
        >(
            &s.ui,
            None,
            &s.visual,
            false,
            &s.theme,
            VisualMedia {
                attachments: &s.attachments,
                images: &|a: &Attachment| {
                    s.pictures
                        .iter()
                        .find(|(id, _)| *id == a.id)
                        .map_or(AttachmentImage::Failed, |(_, image)| AttachmentImage::Ready(image.clone()))
                },
                math: None,
            },
        )),
    )
}

/// A captured snapshot: `width` × `height` RGBA8 pixels.
pub struct VisualSnapshotPixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Draws a native visual offscreen the way `visual-snapshot-main.ts` captures it: the body alone
/// (no caption) on the light window base, `720` wide (`1024` wide layout) inside a 16 px padding,
/// as tall as its content. `pictures` are the message images the visual may show
/// (`visualSnapshotImages`), each with its decoded picture, so an `<Image attachment>` draws as it
/// does in the chat. `None` when no GPU adapter is available.
pub fn native_visual_snapshot(
    visual: &ChatUiVisualV1,
    pictures: &[(Attachment, rune::Image)],
) -> Option<VisualSnapshotPixels> {
    let width = if visual.layout.as_deref() == Some("wide") { SNAPSHOT_WIDE_WIDTH } else { SNAPSHOT_COLUMN_WIDTH };
    let canvas_w = width + SNAPSHOT_PADDING * 2.0;
    let host = SnapshotHost {
        visual: visual.clone(),
        attachments: pictures.iter().map(|(a, _)| a.clone()).collect(),
        pictures: pictures.iter().map(|(a, image)| (a.id.clone(), image.clone())).collect(),
        ui: TranscriptUi::default(),
        snapshot: TranscriptSnapshot::default(),
        theme: MarkdownTheme::fallback(Scheme::Light),
    };
    let mut rt = rune::Runtime::new(host, snapshot_view, (canvas_w, SNAPSHOT_MAX_HEIGHT), rune::Env::new(false, 1.0));
    rt.set_system_reduced_motion(true);
    rt.frame(0.0);
    let content = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.key.as_deref().is_some_and(|k| k == "visual-snapshot-visual" || k.ends_with("/visual-snapshot-visual"))
        })
        .map(|e| e.rect[3])?;
    let canvas_h = (content + SNAPSHOT_PADDING * 2.0).clamp(1.0, SNAPSHOT_MAX_HEIGHT).ceil();
    rt.set_viewport((canvas_w, canvas_h), 1.0);
    rt.frame(0.0);
    let gpu = rune::render::Gpu::try_new(rune::render::Gpu::instance(), None).ok()?;
    let mut renderer = rune::render::Renderer::new(&gpu.device, rune::render::OFFSCREEN_FORMAT);
    let (pw, ph) = (canvas_w.round() as u32, canvas_h as u32);
    let target = rune::render::Offscreen::new(&gpu.device, pw, ph);
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
    Some(VisualSnapshotPixels { width: pw, height: ph, rgba: target.read(&gpu.device) })
}

/// A fenced Markdown block carrying `code` in `lang` for the chat's code renderer, or `None` when
/// no fence can hold it (lines starting with both fence markers).
pub(crate) fn code_fence_source(code: &str, lang: &str) -> Option<String> {
    let starts = |marker: &str| code.lines().any(|line| line.trim_start().starts_with(marker));
    let fence = if !starts("```") {
        "```"
    } else if !starts("~~~") {
        "~~~"
    } else {
        return None;
    };
    let lang: String =
        lang.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '#' | '.')).collect();
    let body = code.strip_suffix('\n').unwrap_or(code);
    Some(format!("{fence}{lang}\n{body}\n{fence}"))
}

#[cfg(test)]
mod code_fence_tests {
    use super::code_fence_source;

    #[test]
    fn code_goes_to_the_chat_renderer_in_a_fence_it_cannot_close() {
        assert_eq!(code_fence_source("let a = 1;\n", "rust").as_deref(), Some("```rust\nlet a = 1;\n```"));
        assert_eq!(code_fence_source("```js\nx\n```", "md").as_deref(), Some("~~~md\n```js\nx\n```\n~~~"));
        assert_eq!(code_fence_source("```\n~~~", ""), None);
        assert_eq!(code_fence_source("x", "c++ <evil>").as_deref(), Some("```c++evil\nx\n```"));
    }
}
