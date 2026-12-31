//! `canvas_arrange`, `canvas_page`, `canvas_duplicate`, and `canvas_build` handlers
//! (`main/services/design-canvas/canvas-tools.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_design_core::arrange::{
    ArrangeAlign, ArrangeDefaults, ArrangeLayout, LayoutBoxesOptions, default_arrange_layout, layout_boxes,
    reading_order, translate_frames,
};
use aiden_design_core::canvas_summary::{canvas_view, summarize_frame};
use aiden_design_core::chat_pages::{chats_on_canvas, claim_page, without_gone_claims};
use aiden_design_core::connectors::{DesignBox, DesignPoint, sync_connectors};
use aiden_design_core::pages::{add_page, can_add_page, delete_page, duplicate_page, move_page, rename_page};
use aiden_design_core::placement::{
    CopyFramesOptions, DESIGN_FRAME_GAP, GroupPadding, PlaceFrameInput, PlaceFrameResult, beside_box, clamp_coord,
    copy_frames, fit_group_to_members, grow_group_to_hold, place_frame, refit_groups,
};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignConnectorEnd, DesignFrame, DesignFrameKind,
    design_frame_by_id_or_path, is_design_container, is_design_line, is_design_printable,
};
use aiden_design_core::view::view_page_id;
use serde_json::{Map, Value, json};

use crate::canvas_tools::inspect::design_page_tweak_names;
use crate::canvas_tools::tools::{
    AbortToken, BUILD_REF_CHARS, CanvasToolExecError, DESIGN_BUILD_ITEMS, DESIGN_VARIANTS_PER_CALL, DrawnLook,
    EditOutcome, STYLES_ONE_PER_PAGE, ToolContext, ToolErr, ToolValue, VARIANT_LABEL_CHARS, apply_drawn_fields,
    apply_style, arrow_of, beside_of, blockers_on, box_for_width, box_json, clamp_size_axis, default_box_for,
    default_file_width, delete_refusal, design_width_arg, drawn_height, drawn_look, end_of, group_beside, group_of,
    has_tweak_values, obj_of, optional_boolean, optional_number, page_of, slice_chars, style_patch, text_arg,
};

/// Whether a chat is live, answered without waiting (`IsChatLive`).
type IsChatLive = Arc<dyn Fn(&str) -> bool + Send + Sync>;

impl ToolContext {
    /// Which chats that claim pages in `doc` are live. When the chats cannot be listed, the call fails: a
    /// chat taken for gone would lose its page.
    async fn liveness_of(
        &self,
        doc: &DesignCanvas,
        workspace_id: &str,
    ) -> Result<IsChatLive, Result<ToolErr, CanvasToolExecError>> {
        let checked: HashSet<String> =
            chats_on_canvas(doc).into_iter().filter(|cid| cid != &self.deps.chat_id).collect();
        let Some(ref is_live) = self.deps.is_live else {
            return Ok(Arc::new(|_| true));
        };
        if checked.is_empty() {
            return Ok(Arc::new(|_| true));
        }
        let ids: Vec<String> = checked.iter().cloned().collect();
        let live =
            is_live(ids, workspace_id.to_owned()).await.map_err(|error| Err(CanvasToolExecError::Fatal(error)))?;
        Ok(Arc::new(move |cid: &str| !checked.contains(cid) || live.contains(cid)))
    }
}

/// `canvas_arrange` handler.
pub(crate) async fn exec_canvas_arrange(
    ctx: Arc<ToolContext>,
    raw: Value,
    _signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let layout_val = match p.get("layout") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s == "row" => Some(ArrangeLayout::Row),
        Some(Value::String(s)) if s == "column" => Some(ArrangeLayout::Column),
        Some(Value::String(s)) if s == "grid" => Some(ArrangeLayout::Grid),
        _ => return Err(Ok(ToolErr::new("layout must be \"row\", \"column\" or \"grid\"."))),
    };
    let align = match p.get("align") {
        None | Some(Value::Null) => ArrangeAlign::Start,
        Some(Value::String(s)) if s == "start" => ArrangeAlign::Start,
        Some(Value::String(s)) if s == "center" => ArrangeAlign::Center,
        Some(Value::String(s)) if s == "end" => ArrangeAlign::End,
        _ => return Err(Ok(ToolErr::new("align must be \"start\", \"center\" or \"end\"."))),
    };
    let gap = optional_number(p.get("gap"), "gap").map_err(Ok)?.unwrap_or(ArrangeDefaults::GAP).clamp(0.0, 2000.0);
    let row_gap =
        optional_number(p.get("rowGap"), "rowGap").map_err(Ok)?.unwrap_or(ArrangeDefaults::ROW_GAP).clamp(0.0, 2000.0);
    let columns_val = optional_number(p.get("columns"), "columns").map_err(Ok)?;
    let anchor_x = optional_number(p.get("x"), "x").map_err(Ok)?;
    let anchor_y = optional_number(p.get("y"), "y").map_err(Ok)?;
    let focus = optional_boolean(p.get("focus"), "focus").map_err(Ok)?.unwrap_or(true);
    let requested: Option<Vec<Value>> = p.get("frameIds").and_then(Value::as_array).cloned();
    let fit_ids: Vec<Value> = p.get("fitGroupIds").and_then(Value::as_array).cloned().unwrap_or_default();
    let ungroup = p.get("groupId").is_some_and(|v| v.is_null() || v.as_str() == Some(""));
    let into_group = p.get("groupId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let page_val = p.get("page").cloned();
    let ctx_c = Arc::clone(&ctx);

    let answer = ctx
        .edit(
            move |doc, view| {
                let container_has_locked = |c: &DesignFrame| -> bool {
                    is_design_container(c.kind)
                        && doc
                            .frames
                            .iter()
                            .any(|e| e.group_id.as_deref() == Some(c.id.as_str()) && e.page_id == c.page_id && e.locked == Some(true))
                };
                let mut skipped_locked: Vec<String> = Vec::new();
                let (page_id, mut chosen): (String, Vec<DesignFrame>) = if let Some(ref req) = requested
                    && !req.is_empty()
                {
                    let mut seen_ids = HashSet::new();
                    let mut list = Vec::new();
                    for id_v in req {
                        let f = ctx_c.frame_in(doc, Some(id_v), &view.page_id)?;
                        if seen_ids.insert(f.id.clone()) {
                            list.push(f);
                        }
                    }
                    let pages: HashSet<&str> = list.iter().map(|f| f.page_id.as_str()).collect();
                    if pages.len() > 1 {
                        return Err(ToolErr::new("Arrange frames of one page at a time."));
                    }
                    let pid = list[0].page_id.clone();
                    let locked: Vec<&DesignFrame> =
                        list.iter().filter(|f| f.locked == Some(true) || container_has_locked(f)).collect();
                    if !locked.is_empty() {
                        let names = locked
                            .iter()
                            .map(|f| {
                                let label = if f.title.is_empty() { &f.id } else { &f.title };
                                serde_json::to_string(label).unwrap_or_else(|_| format!("\"{label}\""))
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(ToolErr::new(format!(
                            "{names} {} locked; leave {} out.",
                            if locked.len() == 1 { "is" } else { "are" },
                            if locked.len() == 1 { "it" } else { "them" }
                        )));
                    }
                    if list.iter().any(|f| f.kind == DesignFrameKind::Connector) {
                        return Err(ToolErr::new("Connectors follow their frames; leave them out of frameIds."));
                    }
                    (pid, list)
                } else {
                    let group = match into_group.as_deref() {
                        Some(gid) => Some(ctx_c.frame_in(doc, Some(&Value::String(gid.to_owned())), &view.page_id)?),
                        None => None,
                    };
                    let page_omitted = page_val.is_none()
                        || page_val == Some(Value::Null)
                        || page_val.as_ref().and_then(Value::as_str) == Some("");
                    let first_fit = if group.is_none() && page_omitted && !fit_ids.is_empty() {
                        Some(ctx_c.frame_in(doc, fit_ids.first(), &view.page_id)?)
                    } else {
                        None
                    };
                    let pid = if let Some(ref g) = group {
                        g.page_id.clone()
                    } else if let Some(ref ff) = first_fit {
                        ff.page_id.clone()
                    } else {
                        page_of(doc, page_val.as_ref(), &view.page_id)?
                    };
                    let arrange_nothing = into_group.is_none() && !fit_ids.is_empty() && layout_val.is_none();
                    let all_candidates: Vec<DesignFrame> = if arrange_nothing {
                        Vec::new()
                    } else {
                        doc.frames
                            .iter()
                            .filter(|f| {
                                f.page_id == pid
                                    && f.kind != DesignFrameKind::Connector
                                    && !ctx_c.hidden_styles(f)
                                    && match into_group.as_deref() {
                                        Some(gid) => f.group_id.as_deref() == Some(gid),
                                        None => f.group_id.is_none(),
                                    }
                            })
                            .cloned()
                            .collect()
                    };
                    let mut unlocked = Vec::new();
                    for f in all_candidates {
                        if f.locked == Some(true) || container_has_locked(&f) {
                            skipped_locked.push(f.id);
                        } else {
                            unlocked.push(f);
                        }
                    }
                    (pid, unlocked)
                };

                let target = match into_group.as_deref() {
                    Some(gid) => group_of(doc, Some(&Value::String(gid.to_owned())), &page_id, None)?,
                    None => None,
                };
                if target.is_some() && chosen.iter().any(|f| is_design_container(f.kind)) {
                    return Err(ToolErr::new("A group or frame (artboard) cannot be put inside another."));
                }
                let mut fit_targets: Vec<DesignFrame> = Vec::new();
                let mut fit_id_set: HashSet<String> = HashSet::new();
                for fid_v in &fit_ids {
                    let g = ctx_c.frame_in(doc, Some(fid_v), &view.page_id)?;
                    if !is_design_container(g.kind) {
                        return Err(ToolErr::new("fitGroupIds must name groups or artboards."));
                    }
                    if g.page_id != page_id {
                        return Err(ToolErr::new("Arrange frames of one page at a time."));
                    }
                    if g.locked == Some(true) {
                        let label = if g.title.is_empty() { &g.id } else { &g.title };
                        let q = serde_json::to_string(label).unwrap_or_else(|_| format!("\"{label}\""));
                        return Err(ToolErr::new(format!("{q} is locked.")));
                    }
                    if fit_id_set.insert(g.id.clone()) {
                        fit_targets.push(g);
                    }
                }
                if chosen.is_empty() && fit_targets.is_empty() {
                    return Err(ToolErr::new("There are no unlocked frames to arrange there."));
                }

                let mut frames = doc.frames.clone();
                let chosen_ids: HashSet<String> = chosen.iter().map(|f| f.id.clone()).collect();
                if target.is_none()
                    && !ungroup
                    && chosen.iter().any(|f| f.group_id.as_deref().is_some_and(|gid| chosen_ids.contains(gid)))
                {
                    return Err(ToolErr::new(
                        "A group or artboard moves with its frames; pass either the group or its members in frameIds, or pass groupId: null to ungroup them.",
                    ));
                }
                let layout = layout_val.unwrap_or_else(|| default_arrange_layout(chosen.len()));
                if requested.as_ref().is_none_or(Vec::is_empty) {
                    chosen = reading_order(&chosen, layout, |f| (f.x, f.y, f.w, f.h));
                }
                if !chosen.is_empty() {
                    let container = target.as_deref().and_then(|tid| doc.frames.iter().find(|f| f.id == tid));
                    let min_x = chosen.iter().map(|f| f.x).fold(f64::INFINITY, f64::min);
                    let min_y = chosen.iter().map(|f| f.y).fold(f64::INFINITY, f64::min);
                    let anchor = DesignPoint {
                        x: anchor_x.unwrap_or_else(|| container.map_or(min_x, |c| c.x + GroupPadding::LEFT)),
                        y: anchor_y.unwrap_or_else(|| container.map_or(min_y, |c| c.y + GroupPadding::TOP)),
                    };
                    let default_cols = (chosen.len() as f64).sqrt().ceil() as usize;
                    let cols = columns_val.map_or(default_cols, |c| c.round() as usize).clamp(1, 50);
                    let dims: Vec<(f64, f64)> = chosen.iter().map(|f| (f.w, f.h)).collect();
                    let spots = layout_boxes(
                        &dims,
                        LayoutBoxesOptions { layout, columns: cols, gap, row_gap, align, anchor },
                    );
                    for (frame, spot) in chosen.iter().zip(spots.iter()) {
                        let dx = clamp_coord(spot.x) - frame.x;
                        let dy = clamp_coord(spot.y) - frame.y;
                        frames = translate_frames(&frames, &frame.id, dx, dy, &chosen_ids);
                    }
                    if target.is_some() || ungroup {
                        for e in &mut frames {
                            if chosen_ids.contains(&e.id) {
                                e.group_id = target.clone();
                            }
                        }
                    }
                }
                let mut next = doc.clone();
                next.frames = frames;
                next = sync_connectors(&next);

                let mut affected: Vec<String> = Vec::new();
                let mut affected_set: HashSet<String> = HashSet::new();
                for f in &chosen {
                    if let Some(ref gid) = f.group_id
                        && affected_set.insert(gid.clone())
                    {
                        affected.push(gid.clone());
                    }
                }
                if let Some(ref tid) = target
                    && affected_set.insert(tid.clone())
                {
                    affected.push(tid.clone());
                }
                for gid in &affected {
                    if let Some(g) = next.frames.iter().find(|e| e.id == *gid)
                        && g.kind == DesignFrameKind::Group
                        && g.locked != Some(true)
                    {
                        next = fit_group_to_members(&next, gid);
                    }
                }
                for g in &fit_targets {
                    next = fit_group_to_members(&next, &g.id);
                }

                let mut fitted_ids = Vec::new();
                let mut seen_fit = HashSet::new();
                for gid in affected.iter().chain(fit_targets.iter().map(|g| &g.id)) {
                    if seen_fit.insert(gid.clone()) {
                        fitted_ids.push(gid.clone());
                    }
                }
                let fitted: Vec<&DesignFrame> = fitted_ids
                    .iter()
                    .filter_map(|id| next.frames.iter().find(|e| e.id == *id))
                    .filter(|e| e.kind == DesignFrameKind::Group || fit_id_set.contains(&e.id))
                    .collect();
                let arranged: Vec<&DesignFrame> =
                    chosen.iter().filter_map(|f| next.frames.iter().find(|e| e.id == f.id)).collect();
                let focus_ids: Vec<String> =
                    arranged.iter().map(|f| f.id.clone()).chain(fitted.iter().map(|f| f.id.clone())).collect();

                let mut val = Map::new();
                val.insert("status".to_owned(), Value::String("arranged".to_owned()));
                val.insert("units".to_owned(), Value::String("canvas".to_owned()));
                val.insert("page".to_owned(), Value::String(page_id.clone()));
                if !chosen.is_empty() {
                    val.insert("layout".to_owned(), serde_json::to_value(layout).unwrap_or(Value::String("row".to_owned())));
                }
                val.insert(
                    "frames".to_owned(),
                    Value::Array(
                        arranged
                            .iter()
                            .map(|f| {
                                let mut m = Map::new();
                                m.insert("id".to_owned(), Value::String(f.id.clone()));
                                m.insert("title".to_owned(), Value::String(f.title.clone()));
                                m.insert("box".to_owned(), box_json(f));
                                if let Some(ref gid) = f.group_id {
                                    m.insert("groupId".to_owned(), Value::String(gid.clone()));
                                }
                                Value::Object(m)
                            })
                            .collect(),
                    ),
                );
                if !fitted.is_empty() {
                    val.insert(
                        "groups".to_owned(),
                        Value::Array(
                            fitted
                                .iter()
                                .map(|f| {
                                    json!({
                                        "id": f.id,
                                        "title": f.title,
                                        "box": box_json(f)
                                    })
                                })
                                .collect(),
                        ),
                    );
                }
                if !skipped_locked.is_empty() {
                    val.insert("skippedLocked".to_owned(), json!(skipped_locked));
                }
                let show = if focus && (!focus_ids.is_empty() || page_id != view.page_id) {
                    Some((page_id, focus_ids))
                } else {
                    None
                };
                Ok(EditOutcome {
                    doc: next,
                    value: Value::Object(val),
                    show,
                    landed_none: false,
                    answer_from_saved: None,
                    unchanged: false,
                })
            },
            None,
        )
        .await?;
    Ok(ToolValue::Json(answer))
}

/// `canvas_page` handler.
pub(crate) async fn exec_canvas_page(
    ctx: Arc<ToolContext>,
    raw: Value,
    _signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let action = p.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
    let name = p.get("name").and_then(Value::as_str).map(|s| s.trim().to_owned());
    let page_val = p.get("page").cloned();
    let page_missing =
        page_val.is_none() || page_val == Some(Value::Null) || page_val.as_ref().and_then(Value::as_str) == Some("");

    let mut is_live: IsChatLive = Arc::new(|_| true);
    let mut read_ws = String::new();
    if matches!(action.as_str(), "show" | "use" | "delete") {
        if page_missing {
            return Err(Ok(ToolErr::new(format!("The {action} action needs page."))));
        }
        let (current, current_view, ws) = ctx.read().await?;
        read_ws = ws.clone();
        is_live = ctx.liveness_of(&current, &ws).await?;
        if action != "delete" {
            let page_id = page_of(&current, page_val.as_ref(), &current_view.page_id).map_err(Ok)?;
            let own = current.chat_pages.get(&ctx.deps.chat_id).map(String::as_str) == Some(page_id.as_str());
            if action == "show" || (action == "use" && own) {
                ctx.show_on_canvas(&ws, &page_id, Vec::new()).await;
                let page_name = current.pages.iter().find(|e| e.id == page_id).map(|e| e.name.clone());
                let pages = ctx.pages_answer(&current, &page_id, is_live.as_ref());
                return Ok(ToolValue::Json(json!({
                    "status": "done",
                    "action": action,
                    "page": { "id": page_id, "name": page_name },
                    "pages": pages,
                })));
            }
        }
    }

    let own_already: Arc<std::sync::Mutex<Option<(String, DesignCanvas)>>> = Arc::new(std::sync::Mutex::new(None));
    let own_already_flag = Arc::new(AtomicBool::new(false));
    let own_slot = Arc::clone(&own_already);
    let own_flag = Arc::clone(&own_already_flag);

    let ctx_c = Arc::clone(&ctx);
    let is_live_c = Arc::clone(&is_live);
    let action_c = action.clone();
    let force = p.get("force").and_then(Value::as_bool) == Some(true);
    let show_opt = optional_boolean(p.get("show"), "show").map_err(Ok)?;
    let step_val = p.get("step").and_then(Value::as_i64);

    let res = ctx
        .edit(
            move |doc, view| {
                let mut next;
                let page_id: String;
                let mut shown: Option<String> = None;
                match action_c.as_str() {
                    "add" => {
                        if !can_add_page(doc) {
                            return Err(ToolErr::new(format!(
                                "The canvas has its most pages ({}).",
                                DesignCanvasLimits::PAGES
                            )));
                        }
                        page_id = ctx_c.new_id();
                        next = add_page(doc, &page_id, name.as_deref(), Some(&view.page_id));
                        if show_opt != Some(false) {
                            shown = Some(page_id.clone());
                        }
                    }
                    "rename" => {
                        if page_missing {
                            return Err(ToolErr::new("The rename action needs page."));
                        }
                        page_id = page_of(doc, page_val.as_ref(), &view.page_id)?;
                        let Some(nm) = name.as_deref().filter(|s| !s.is_empty()) else {
                            return Err(ToolErr::new("rename needs a non-empty name."));
                        };
                        next = rename_page(doc, &page_id, nm);
                    }
                    "duplicate" => {
                        if page_missing {
                            return Err(ToolErr::new("The duplicate action needs page."));
                        }
                        let source = page_of(doc, page_val.as_ref(), &view.page_id)?;
                        if !can_add_page(doc) {
                            return Err(ToolErr::new(format!(
                                "The canvas has its most pages ({}).",
                                DesignCanvasLimits::PAGES
                            )));
                        }
                        page_id = ctx_c.new_id();
                        let dup = duplicate_page(doc, &source, &page_id, || ctx_c.new_id());
                        if dup == *doc {
                            return Err(ToolErr::new(format!(
                                "A copy would pass the canvas's {} frames.",
                                DesignCanvasLimits::FRAMES
                            )));
                        }
                        next = dup;
                        if let Some(nm) = name.as_deref().filter(|s| !s.is_empty()) {
                            next = rename_page(&next, &page_id, nm);
                        }
                        shown = Some(page_id.clone());
                    }
                    "delete" => {
                        if page_missing {
                            return Err(ToolErr::new("The delete action needs page."));
                        }
                        page_id = page_of(doc, page_val.as_ref(), &view.page_id)?;
                        if doc.pages.len() <= 1 {
                            return Err(ToolErr::new(
                                "The canvas keeps at least one page, so its only page cannot be deleted.",
                            ));
                        }
                        if !force
                            && let Some(refusal) = delete_refusal(doc, &page_id, is_live_c.as_ref(), &ctx_c.deps.chat_id)
                        {
                            return Err(ToolErr::new(refusal));
                        }
                        let pruned = without_gone_claims(doc, is_live_c.as_ref());
                        next = delete_page(&pruned, &page_id);
                        if page_id == view.page_id {
                            let at = doc.pages.iter().position(|e| e.id == page_id).unwrap_or(0);
                            if let Some(prev) = next.pages.get(at.saturating_sub(1)) {
                                shown = Some(prev.id.clone());
                            }
                        }
                    }
                    "move" => {
                        if page_missing {
                            return Err(ToolErr::new("The move action needs page."));
                        }
                        page_id = page_of(doc, page_val.as_ref(), &view.page_id)?;
                        let step = match step_val {
                            Some(-1) => -1,
                            Some(1) => 1,
                            _ => return Err(ToolErr::new("move needs step -1 (earlier) or 1 (later).")),
                        };
                        next = move_page(doc, &page_id, step);
                    }
                    "use" => {
                        page_id = page_of(doc, page_val.as_ref(), &view.page_id)?;
                        if doc.chat_pages.get(&ctx_c.deps.chat_id).map(String::as_str) == Some(page_id.as_str()) {
                            *own_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((page_id, doc.clone()));
                            own_flag.store(true, Ordering::SeqCst);
                            return Ok(EditOutcome {
                                doc: doc.clone(),
                                value: Value::Null,
                                show: None,
                                landed_none: false,
                                answer_from_saved: None,
                                unchanged: true,
                            });
                        }
                        let pruned = without_gone_claims(doc, is_live_c.as_ref());
                        next = claim_page(&pruned, &ctx_c.deps.chat_id, &page_id, Some(is_live_c.as_ref()))
                            .map_err(|e| ToolErr::new(e.to_string()))?;
                        shown = Some(page_id.clone());
                    }
                    _ => {
                        return Err(ToolErr::new(
                            "action must be \"add\", \"rename\", \"duplicate\", \"delete\", \"move\", \"show\" or \"use\".",
                        ));
                    }
                }
                let on_screen = shown
                    .clone()
                    .unwrap_or_else(|| view_page_id(&next.pages, Some(&view.page_id)).to_owned());
                let build_val = {
                    let action_v = action_c.clone();
                    let pid_v = page_id.clone();
                    let on_screen_v = on_screen.clone();
                    let ctx_v = Arc::clone(&ctx_c);
                    let live_v = Arc::clone(&is_live_c);
                    move |saved: &DesignCanvas| {
                        let page_obj = if action_v != "delete" {
                            let nm = saved.pages.iter().find(|e| e.id == pid_v).map(|e| e.name.clone());
                            json!({ "id": pid_v, "name": nm })
                        } else {
                            json!({ "id": pid_v })
                        };
                        json!({
                            "status": if action_v == "delete" { "deleted" } else { "done" },
                            "action": action_v,
                            "page": page_obj,
                            "pages": ctx_v.pages_answer(saved, &on_screen_v, live_v.as_ref()),
                        })
                    }
                };
                let initial = build_val(&next);
                Ok(EditOutcome {
                    doc: next,
                    value: initial,
                    show: shown.map(|pid| (pid, Vec::new())),
                    landed_none: action_c == "delete",
                    answer_from_saved: Some(Box::new(build_val)),
                    unchanged: false,
                })
            },
            None,
        )
        .await?;

    let own_already_target = if own_already_flag.load(Ordering::SeqCst) {
        own_already.lock().unwrap_or_else(|e| e.into_inner()).take()
    } else {
        None
    };
    if let Some((pid, doc)) = own_already_target {
        ctx.show_on_canvas(&read_ws, &pid, Vec::new()).await;
        let page_name = doc.pages.iter().find(|e| e.id == pid).map(|e| e.name.clone());
        let pages = ctx.pages_answer(&doc, &pid, is_live.as_ref());
        return Ok(ToolValue::Json(json!({
            "status": "done",
            "action": action,
            "page": { "id": pid, "name": page_name },
            "pages": pages,
        })));
    }
    Ok(ToolValue::Json(res))
}

struct VariantSpec {
    label: String,
    raw: Map<String, Value>,
}

fn variants_of(value: Option<&Value>) -> Result<Option<Vec<VariantSpec>>, ToolErr> {
    let Some(v) = value else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(arr) = v.as_array() else {
        return Err(ToolErr::new("variants must list one or more variants."));
    };
    if arr.is_empty() {
        return Err(ToolErr::new("variants must list one or more variants."));
    }
    if arr.len() > DESIGN_VARIANTS_PER_CALL {
        return Err(ToolErr::new(format!(
            "One call makes at most {DESIGN_VARIANTS_PER_CALL} variants; make the rest with another call."
        )));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (index, entry) in arr.iter().enumerate() {
        let Some(raw) = entry.as_object() else {
            return Err(ToolErr::new(format!("variants[{index}] must be {{ label, dark, designWidth, tweaks }}.")));
        };
        let label = text_arg(raw.get("label"), &format!("variants[{index}].label"), VARIANT_LABEL_CHARS)?;
        let no_tweaks =
            raw.get("tweaks").is_none() || raw.get("tweaks").and_then(Value::as_object).is_some_and(Map::is_empty);
        if raw.get("dark").is_none() && raw.get("designWidth").is_none() && no_tweaks {
            let q = serde_json::to_string(&label).unwrap_or_else(|_| format!("\"{label}\""));
            return Err(ToolErr::new(format!("The variant {q} changes nothing: give it dark, designWidth or tweaks.")));
        }
        out.push(VariantSpec { label, raw: raw.clone() });
    }
    Ok(Some(out))
}

/// `canvas_duplicate` handler.
pub(crate) async fn exec_canvas_duplicate(
    ctx: Arc<ToolContext>,
    raw: Value,
    _signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let side = beside_of(p.get("side"), "side").map_err(Ok)?;
    let variants = variants_of(p.get("variants")).map_err(Ok)?;
    let group_title = match p.get("title") {
        None | Some(Value::Null) => None,
        Some(v) => Some(text_arg(Some(v), "title", DesignCanvasLimits::TITLE_CHARS).map_err(Ok)?),
    };

    let declared: Option<(String, Option<Vec<String>>)> =
        if variants.as_ref().is_some_and(|list| list.iter().any(|v| has_tweak_values(v.raw.get("tweaks")))) {
            let (now, view, _) = ctx.read().await?;
            p.get("id")
                .and_then(Value::as_str)
                .and_then(|id_str| design_frame_by_id_or_path(&now, Some(id_str), Some(&view.page_id)))
                .and_then(|f| {
                    if f.kind == DesignFrameKind::File {
                        f.path.as_ref().map(|fp| (fp.clone(), design_page_tweak_names(&ctx.deps.workspace_root, fp)))
                    } else {
                        None
                    }
                })
        } else {
            None
        };

    let id_val = p.get("id").cloned();
    let ctx_c = Arc::clone(&ctx);

    let answer = ctx
        .edit(
            move |doc, view| {
                let source = ctx_c.frame_in(doc, id_val.as_ref(), &view.page_id)?;
                if source.kind == DesignFrameKind::Styles {
                    return Err(ToolErr::new(STYLES_ONE_PER_PAGE));
                }
                if is_design_line(source.kind) {
                    return Err(ToolErr::new(
                        "An arrow, line or drawing is copied with the frames it joins: duplicate the group they are in.",
                    ));
                }
                let full_err = || {
                    ToolErr::new(format!(
                        "The canvas is full ({} frames, {} on a page). Remove a frame first.",
                        DesignCanvasLimits::FRAMES,
                        DesignCanvasLimits::FRAMES_PER_PAGE
                    ))
                };
                if variants.is_none() && group_title.is_some() {
                    return Err(ToolErr::new("title names the group variants go in; pass variants, or leave title out."));
                }

                let Some(variants) = variants.as_ref() else {
                    let members: Vec<&DesignFrame> = if is_design_container(source.kind) {
                        doc.frames.iter().filter(|f| f.group_id.as_deref() == Some(source.id.as_str())).collect()
                    } else {
                        Vec::new()
                    };
                    let inside: HashSet<&str> = members.iter().map(|f| f.id.as_str()).collect();
                    let joining: Vec<&str> = doc
                        .frames
                        .iter()
                        .filter(|f| {
                            f.kind == DesignFrameKind::Connector
                                && !inside.contains(f.id.as_str())
                                && f.ends.as_ref().is_some_and(|ends| {
                                    ends.iter().all(|e| e.frame_id.as_deref().is_some_and(|fid| inside.contains(fid)))
                                })
                        })
                        .map(|f| f.id.as_str())
                        .collect();

                    let container = if !is_design_container(source.kind) {
                        source
                            .group_id
                            .as_deref()
                            .and_then(|gid| doc.frames.iter().find(|f| f.id == gid && f.locked != Some(true)))
                    } else {
                        None
                    };
                    let mut skip = HashSet::new();
                    skip.insert(source.id.as_str());
                    if let Some(c) = container {
                        skip.insert(c.id.as_str());
                    }
                    for mid in &inside {
                        skip.insert(*mid);
                    }
                    let blockers: Vec<DesignBox> = blockers_on(doc, &source.page_id, &skip)
                        .into_iter()
                        .map(|f| DesignBox { x: f.x, y: f.y, w: f.w, h: f.h })
                        .collect();
                    let src_box = DesignBox { x: source.x, y: source.y, w: source.w, h: source.h };
                    let mut at = beside_box(src_box, source.w, source.h, side, &blockers);
                    if let Some(c) = container
                        && c.kind == DesignFrameKind::Frame
                        && at.x + source.w > c.x + c.w - GroupPadding::RIGHT
                    {
                        let max_b = doc
                            .frames
                            .iter()
                            .filter(|f| f.group_id.as_deref() == Some(c.id.as_str()))
                            .map(|f| f.y + f.h)
                            .fold(c.y, f64::max);
                        at = DesignPoint { x: c.x + GroupPadding::LEFT, y: max_b + DESIGN_FRAME_GAP };
                    }
                    let mut seed_ids: Vec<&str> = vec![source.id.as_str()];
                    seed_ids.extend(joining);
                    let copied = copy_frames(
                        doc,
                        &seed_ids,
                        || ctx_c.new_id(),
                        CopyFramesOptions {
                            dx: at.x - source.x,
                            dy: at.y - source.y,
                            created_by: DesignAuthor::Aiden,
                            keep_group_lock: false,
                        },
                    )
                    .ok_or_else(full_err)?;
                    let copy_id = copied.copies.get(&source.id).cloned().ok_or_else(full_err)?;
                    let mut next = refit_groups(&copied.doc, [container.map(|c| c.id.as_str())]);
                    if let Some(c) = container
                        && c.kind == DesignFrameKind::Frame
                        && let Some(copy_f) = next.frames.iter().find(|f| f.id == copy_id).cloned()
                    {
                        for f in &mut next.frames {
                            if f.id == c.id {
                                f.h = grow_group_to_hold(f, &copy_f).h;
                            }
                        }
                    }
                    let summary = next.frames.iter().find(|e| e.id == copy_id).map(|f| summarize_frame(f, 0, 0));
                    let mut val = Map::new();
                    val.insert("status".to_owned(), Value::String("duplicated".to_owned()));
                    val.insert("units".to_owned(), Value::String("canvas".to_owned()));
                    val.insert("frame".to_owned(), serde_json::to_value(summary).unwrap_or(Value::Null));
                    if copied.copies.len() > 1 {
                        val.insert("withIt".to_owned(), json!(copied.copies.len() - 1));
                    }
                    return Ok(EditOutcome::simple(next, Value::Object(val)));
                };

                if !is_design_printable(source.kind) {
                    return Err(ToolErr::new(
                        "Variants are of a page (kind file), or of an artifact for a dark look. Duplicate other frames without variants.",
                    ));
                }
                let keep_source = source.locked != Some(true) && source.group_id.is_none();
                let container = source
                    .group_id
                    .as_deref()
                    .and_then(|gid| doc.frames.iter().find(|f| f.id == gid && f.locked != Some(true)))
                    .cloned();
                let added = variants.len() + usize::from(container.is_none());
                if doc.frames.len() + added > DesignCanvasLimits::FRAMES
                    || doc.frames.iter().filter(|f| f.page_id == source.page_id).count() + added
                        > DesignCanvasLimits::FRAMES_PER_PAGE
                {
                    return Err(full_err());
                }

                let source_width = source.design_width.unwrap_or_else(default_file_width);
                let mut base = source.clone();
                base.group_id = None;
                base.locked = None;
                base.tweak_versions = None;
                base.ready_for_dev = None;
                base.measures = None;

                let mut copies: Vec<DesignFrame> = Vec::with_capacity(variants.len());
                for variant in variants {
                    let width = design_width_arg(variant.raw.get("designWidth"))?;
                    if width.is_some() && source.kind != DesignFrameKind::File {
                        return Err(ToolErr::new("Only a page (kind file) has a design width."));
                    }
                    let decl_ref = declared.as_ref().and_then(|(fp, names)| {
                        (source.path.as_deref() == Some(fp.as_str())).then_some((fp.as_str(), names.as_deref()))
                    });
                    let style = style_patch(source.kind, None, &variant.raw, source.tweaks.as_ref(), decl_ref)?;
                    let (bw, bh) = match width {
                        Some(w) => box_for_width(&source, source_width, w),
                        None => (source.w, source.h),
                    };
                    let mut copy = base.clone();
                    copy.id = ctx_c.new_id();
                    copy.title = slice_chars(&format!("{} · {}", source.title, variant.label), DesignCanvasLimits::TITLE_CHARS);
                    if let Some(w) = width {
                        copy.design_width = Some(w);
                    }
                    copy.w = bw;
                    copy.h = bh;
                    copy.created_by = DesignAuthor::Aiden;
                    apply_style(&mut copy, &style);
                    copies.push(copy);
                }

                let row_w: f64 = copies.iter().map(|c| c.w).sum::<f64>()
                    + DESIGN_FRAME_GAP * ((copies.len().saturating_sub(1)) as f64);
                let row_h: f64 = copies.iter().map(|c| c.h).fold(0.0, f64::max);
                let (pad_l, pad_t, pad_r, pad_b) = if keep_source || container.is_some() {
                    (0.0, 0.0, 0.0, 0.0)
                } else {
                    (GroupPadding::LEFT, GroupPadding::TOP, GroupPadding::RIGHT, GroupPadding::BOTTOM)
                };
                let mut skip = HashSet::new();
                skip.insert(source.id.as_str());
                if let Some(ref c) = container {
                    skip.insert(c.id.as_str());
                }
                let blockers: Vec<DesignBox> = blockers_on(doc, &source.page_id, &skip)
                    .into_iter()
                    .map(|f| DesignBox { x: f.x, y: f.y, w: f.w, h: f.h })
                    .collect();
                let src_box = DesignBox { x: source.x, y: source.y, w: source.w, h: source.h };
                let mut block = beside_box(src_box, row_w + pad_l + pad_r, row_h + pad_t + pad_b, side, &blockers);

                if let Some(ref c) = container {
                    if c.kind == DesignFrameKind::Frame && block.x + row_w > c.x + c.w - GroupPadding::RIGHT {
                        let max_b = doc
                            .frames
                            .iter()
                            .filter(|f| f.group_id.as_deref() == Some(c.id.as_str()))
                            .map(|f| f.y + f.h)
                            .fold(c.y, f64::max);
                        block = DesignPoint { x: c.x + GroupPadding::LEFT, y: max_b + DESIGN_FRAME_GAP };
                    }
                    let mut cursor = block.x;
                    for copy in &mut copies {
                        copy.x = clamp_coord(cursor);
                        copy.y = clamp_coord(block.y);
                        copy.group_id = Some(c.id.clone());
                        cursor += copy.w + DESIGN_FRAME_GAP;
                    }
                    let mut next = doc.clone();
                    next.frames.extend(copies.iter().cloned());
                    next = refit_groups(&next, [Some(c.id.as_str())]);
                    if c.kind == DesignFrameKind::Frame {
                        let grown = copies.iter().fold(c.clone(), |board, copy| grow_group_to_hold(&board, copy));
                        for f in &mut next.frames {
                            if f.id == c.id {
                                *f = grown.clone();
                            }
                        }
                    }
                    let joined = next.frames.iter().find(|f| f.id == c.id).map(|f| summarize_frame(f, 0, 0));
                    let clabel = if c.title.is_empty() { &c.id } else { &c.title };
                    let qc = serde_json::to_string(clabel).unwrap_or_else(|_| format!("\"{clabel}\""));
                    let kind_word = if c.kind == DesignFrameKind::Frame { "artboard" } else { "group" };
                    let title_note = if group_title.is_some() { ", so title was not used" } else { "" };
                    let frames_json: Vec<Value> = copies
                        .iter()
                        .map(|copy| json!({ "id": copy.id, "title": copy.title, "box": box_json(copy) }))
                        .collect();
                    return Ok(EditOutcome::simple(
                        next,
                        json!({
                            "status": "duplicated",
                            "units": "canvas",
                            "group": joined,
                            "note": format!("The variants joined {qc}, the {kind_word} the page is in{title_note}."),
                            "frames": frames_json,
                        }),
                    ));
                }

                let mut cursor = block.x + pad_l;
                for copy in &mut copies {
                    copy.x = clamp_coord(cursor);
                    copy.y = clamp_coord(block.y + pad_t);
                    cursor += copy.w + DESIGN_FRAME_GAP;
                }
                let group_id = ctx_c.new_id();
                let gtitle = group_title
                    .clone()
                    .unwrap_or_else(|| slice_chars(&format!("{} variants", source.title), DesignCanvasLimits::TITLE_CHARS));
                let (gw, gh) = default_box_for(DesignFrameKind::Group);
                let mut group = DesignFrame::new(&group_id, DesignFrameKind::Group, &gtitle, &source.page_id);
                group.x = block.x;
                group.y = block.y;
                group.w = gw;
                group.h = gh;
                group.created_by = DesignAuthor::Aiden;

                let mut next = doc.clone();
                if keep_source {
                    for f in &mut next.frames {
                        if f.id == source.id {
                            f.group_id = Some(group_id.clone());
                        }
                    }
                }
                next.frames.push(group);
                for copy in &mut copies {
                    copy.group_id = Some(group_id.clone());
                    next.frames.push(copy.clone());
                }
                next = fit_group_to_members(&next, &group_id);
                let placed_group = next.frames.iter().find(|f| f.id == group_id).map(|f| summarize_frame(f, 0, 0));
                let mut listed_frames = Vec::new();
                if keep_source {
                    listed_frames.push(json!({ "id": source.id, "title": source.title, "original": true }));
                }
                for copy in &copies {
                    listed_frames.push(json!({
                        "id": copy.id,
                        "title": copy.title,
                        "box": box_json(copy)
                    }));
                }
                Ok(EditOutcome::simple(
                    next,
                    json!({
                        "status": "duplicated",
                        "units": "canvas",
                        "group": placed_group,
                        "frames": listed_frames,
                    }),
                ))
            },
            None,
        )
        .await?;
    Ok(ToolValue::Json(answer))
}

struct BuildBox {
    ref_name: Option<String>,
    kind: DesignFrameKind,
    title: String,
    look: DrawnLook,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

struct BuildLine {
    ref_name: Option<String>,
    title: Option<String>,
    look: DrawnLook,
    from: Map<String, Value>,
    to: Map<String, Value>,
    arrow: Option<aiden_design_core::schema::DesignArrow>,
    index: usize,
}

fn end_ref_trimmed(end: &Map<String, Value>) -> Option<String> {
    end.get("ref").map(|v| match v {
        Value::String(s) => s.trim().to_owned(),
        other => other.to_string().trim().to_owned(),
    })
}

/// `canvas_build` handler.
pub(crate) async fn exec_canvas_build(
    ctx: Arc<ToolContext>,
    raw: Value,
    _signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let Some(items) = p.get("items").and_then(Value::as_array) else {
        return Err(Ok(ToolErr::new("items must list one or more boxes or connectors.")));
    };
    if items.is_empty() {
        return Err(Ok(ToolErr::new("items must list one or more boxes or connectors.")));
    }
    if items.len() > DESIGN_BUILD_ITEMS {
        return Err(Ok(ToolErr::new(format!(
            "One call draws at most {DESIGN_BUILD_ITEMS} items; draw the rest with another call."
        ))));
    }
    let x = optional_number(p.get("x"), "x").map_err(Ok)?;
    let y = optional_number(p.get("y"), "y").map_err(Ok)?;
    if x.is_some() != y.is_some() {
        return Err(Ok(ToolErr::new("Pass both x and y, or neither.")));
    }
    let next_to: Option<Map<String, Value>> = match p.get("nextTo") {
        None | Some(Value::Null) => None,
        Some(Value::Object(obj)) => Some(obj.clone()),
        Some(_) => return Err(Ok(ToolErr::new("nextTo must be { frameId, side }."))),
    };
    if next_to.is_some() && x.is_some() {
        return Err(Ok(ToolErr::new("Pass nextTo or x and y, not both.")));
    }
    let side = match next_to.as_ref() {
        Some(nt) => Some(beside_of(nt.get("side"), "nextTo.side").map_err(Ok)?),
        None => None,
    };
    let group_title = match p.get("groupTitle") {
        None | Some(Value::Null) => None,
        Some(v) => Some(text_arg(Some(v), "groupTitle", DesignCanvasLimits::TITLE_CHARS).map_err(Ok)?),
    };
    if group_title.is_some() && p.get("groupId").is_some_and(|v| !v.is_null() && v.as_str() != Some("")) {
        return Err(Ok(ToolErr::new(
            "Pass groupId to draw in an existing group or groupTitle for a new one, not both.",
        )));
    }

    let mut boxes: Vec<BuildBox> = Vec::new();
    let mut lines: Vec<BuildLine> = Vec::new();
    let mut refs: HashSet<String> = HashSet::new();
    let mut flow: Option<(f64, f64)> = None;

    for (index, entry) in items.iter().enumerate() {
        let field = format!("items[{index}].");
        let Some(item) = entry.as_object() else {
            return Err(Ok(ToolErr::new(format!("items[{index}] must be an object."))));
        };
        let kind = match item.get("kind").and_then(Value::as_str) {
            Some("text") => DesignFrameKind::Text,
            Some("shape") => DesignFrameKind::Shape,
            Some("note") => DesignFrameKind::Note,
            Some("connector") => DesignFrameKind::Connector,
            _ => {
                return Err(Ok(ToolErr::new(format!(
                    "{field}kind must be \"text\", \"shape\", \"note\" or \"connector\"."
                ))));
            }
        };
        let ref_name = match item.get("ref") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(v) => {
                let r = text_arg(Some(v), &format!("{field}ref"), BUILD_REF_CHARS).map_err(Ok)?.trim().to_owned();
                if !refs.insert(r.clone()) {
                    let q = serde_json::to_string(&r).unwrap_or_else(|_| format!("\"{r}\""));
                    return Err(Ok(ToolErr::new(format!("{field}ref {q} is used twice; give each item its own."))));
                }
                Some(r)
            }
        };
        let look = drawn_look(kind, item, &field).map_err(Ok)?;
        let title = match item.get("title") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(v) => Some(text_arg(Some(v), &format!("{field}title"), DesignCanvasLimits::TITLE_CHARS).map_err(Ok)?),
        };
        if kind == DesignFrameKind::Connector {
            let Some(from_obj) = item.get("from").and_then(Value::as_object) else {
                return Err(Ok(ToolErr::new(format!("{field}from must be {{ ref }}, {{ frameId }} or {{ x, y }}."))));
            };
            let Some(to_obj) = item.get("to").and_then(Value::as_object) else {
                return Err(Ok(ToolErr::new(format!("{field}to must be {{ ref }}, {{ frameId }} or {{ x, y }}."))));
            };
            let arrow = arrow_of(item.get("arrow")).map_err(Ok)?;
            lines.push(BuildLine { ref_name, title, look, from: from_obj.clone(), to: to_obj.clone(), arrow, index });
            continue;
        }
        let (dw, dh) = default_box_for(kind);
        let w = clamp_size_axis(
            optional_number(item.get("w"), &format!("{field}w")).map_err(Ok)?.unwrap_or(dw),
            kind,
            None,
        );
        let h = clamp_size_axis(
            optional_number(item.get("h"), &format!("{field}h"))
                .map_err(Ok)?
                .unwrap_or_else(|| drawn_height(kind, &look, dh)),
            kind,
            None,
        );
        let ix = optional_number(item.get("x"), &format!("{field}x")).map_err(Ok)?;
        let iy = optional_number(item.get("y"), &format!("{field}y")).map_err(Ok)?;
        if ix.is_some() != iy.is_some() {
            return Err(Ok(ToolErr::new(format!("items[{index}]: pass both x and y, or neither."))));
        }
        let (ax, ay) = match (ix, iy) {
            (Some(vx), Some(vy)) => (vx, vy),
            _ => flow.unwrap_or((0.0, 0.0)),
        };
        flow = Some((ax + w + DESIGN_FRAME_GAP, ay));
        let kind_word = match kind {
            DesignFrameKind::Text => "text",
            DesignFrameKind::Shape => "shape",
            _ => "note",
        };
        let box_title = title.unwrap_or_else(|| {
            let trimmed = look.words.as_deref().map(str::trim).unwrap_or("");
            if trimmed.is_empty() {
                kind_word.to_owned()
            } else {
                slice_chars(trimmed.split('\n').next().unwrap_or(kind_word), DesignCanvasLimits::TITLE_CHARS)
            }
        });
        boxes.push(BuildBox { ref_name, kind, title: box_title, look, x: ax, y: ay, w, h });
    }

    let box_refs: HashSet<&str> = boxes.iter().filter_map(|b| b.ref_name.as_deref()).collect();
    for line in &lines {
        for end in [&line.from, &line.to] {
            if let Some(er) = end_ref_trimmed(end)
                && !box_refs.contains(er.as_str())
            {
                let raw_ref = end.get("ref").unwrap_or(&Value::Null);
                let q = serde_json::to_string(raw_ref).unwrap_or_else(|_| "\"\"".to_owned());
                return Err(Ok(ToolErr::new(format!(
                    "items[{}] names ref {q}, which is no box of this call.",
                    line.index
                ))));
            }
        }
    }

    let page_val = p.get("page").cloned();
    let group_id_val = p.get("groupId").cloned();
    let ctx_c = Arc::clone(&ctx);

    let answer = ctx
        .edit(
            move |doc, view| {
                let anchor = match next_to.as_ref() {
                    Some(nt) => Some(ctx_c.beside_frame(doc, nt.get("frameId"), &view.page_id)?),
                    None => None,
                };
                let page_omitted = page_val.is_none()
                    || page_val == Some(Value::Null)
                    || page_val.as_ref().and_then(Value::as_str) == Some("");
                let page_id = if let Some(ref anc) = anchor
                    && page_omitted
                {
                    anc.page_id.clone()
                } else {
                    page_of(doc, page_val.as_ref(), &view.page_id)?
                };
                if let Some(ref anc) = anchor
                    && anc.page_id != page_id
                {
                    return Err(ToolErr::new("nextTo must name a frame on the page it goes on."));
                }
                let added = boxes.len() + lines.len() + usize::from(group_title.is_some());
                if doc.frames.len() + added > DesignCanvasLimits::FRAMES
                    || doc.frames.iter().filter(|f| f.page_id == page_id).count() + added
                        > DesignCanvasLimits::FRAMES_PER_PAGE
                {
                    return Err(ToolErr::new(format!(
                        "This drawing would pass the canvas's limits ({} frames, {} on a page). Remove frames first or draw less.",
                        DesignCanvasLimits::FRAMES,
                        DesignCanvasLimits::FRAMES_PER_PAGE
                    )));
                }
                let named_group = if group_id_val.is_none()
                    && let Some(ref anc) = anchor
                {
                    group_beside(doc, anc).map(Value::String)
                } else {
                    group_id_val.clone()
                };
                let group_id = if group_title.is_some() {
                    None
                } else {
                    group_of(doc, named_group.as_ref(), &page_id, None)?
                };

                let left = if boxes.is_empty() { 0.0 } else { boxes.iter().map(|b| b.x).fold(f64::INFINITY, f64::min) };
                let top = if boxes.is_empty() { 0.0 } else { boxes.iter().map(|b| b.y).fold(f64::INFINITY, f64::min) };
                let bounds_w = if boxes.is_empty() {
                    1.0
                } else {
                    boxes.iter().map(|b| b.x + b.w).fold(f64::NEG_INFINITY, f64::max) - left
                };
                let bounds_h = if boxes.is_empty() {
                    1.0
                } else {
                    boxes.iter().map(|b| b.y + b.h).fold(f64::NEG_INFINITY, f64::max) - top
                };
                let (pad_l, pad_t, pad_r, pad_b) = if group_title.is_some() {
                    (GroupPadding::LEFT, GroupPadding::TOP, GroupPadding::RIGHT, GroupPadding::BOTTOM)
                } else {
                    (0.0, 0.0, 0.0, 0.0)
                };
                let padded_w = bounds_w + pad_l + pad_r;
                let padded_h = bounds_h + pad_t + pad_b;

                let (origin_x, origin_y) = if let (Some(xv), Some(yv)) = (x, y) {
                    (xv, yv)
                } else {
                    let (cx, cy) = if let Some(ref anc) = anchor {
                        let mut skip = HashSet::new();
                        skip.insert(anc.id.as_str());
                        if let Some(ref gid) = group_id {
                            skip.insert(gid.as_str());
                        }
                        let blockers: Vec<DesignBox> = blockers_on(doc, &page_id, &skip)
                            .into_iter()
                            .map(|f| DesignBox { x: f.x, y: f.y, w: f.w, h: f.h })
                            .collect();
                        let anc_box = DesignBox { x: anc.x, y: anc.y, w: anc.w, h: anc.h };
                        let pt = beside_box(
                            anc_box,
                            padded_w,
                            padded_h,
                            side.unwrap_or(aiden_design_core::placement::DesignBeside::Right),
                            &blockers,
                        );
                        (pt.x, pt.y)
                    } else {
                        let mut probe_f = DesignFrame::new("", DesignFrameKind::Shape, "", &page_id);
                        probe_f.w = padded_w;
                        probe_f.h = padded_h;
                        probe_f.created_by = DesignAuthor::Aiden;
                        probe_f.group_id = group_id.clone();
                        let cv = canvas_view(doc, Some(view), None, Some(&page_id));
                        let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                        match place_frame(doc, PlaceFrameInput { frame: probe_f, x: None, y: None }, view_box, || {
                            "probe".to_owned()
                        }) {
                            PlaceFrameResult::Placed { doc: probe_doc, .. } => probe_doc
                                .frames
                                .iter()
                                .find(|f| f.id == "probe")
                                .map(|f| (f.x, f.y))
                                .unwrap_or((0.0, 0.0)),
                            PlaceFrameResult::Limit => {
                                return Err(ToolErr::new("The canvas is full. Remove a frame first."));
                            }
                        }
                    };
                    (cx + pad_l - left, cy + pad_t - top)
                };

                if let Some(ref gid) = group_id
                    && let Some(board) = doc.frames.iter().find(|f| f.id == *gid && f.kind == DesignFrameKind::Frame)
                    && !boxes.is_empty()
                {
                    let drawn_x = origin_x + left;
                    let drawn_y = origin_y + top;
                    if drawn_x < board.x || drawn_y < board.y || drawn_x + bounds_w > board.x + board.w {
                        let room = board.w - GroupPadding::LEFT - GroupPadding::RIGHT;
                        let blabel = if board.title.is_empty() { &board.id } else { &board.title };
                        let qb = serde_json::to_string(blabel).unwrap_or_else(|_| format!("\"{blabel}\""));
                        let hint = if bounds_w > room {
                            format!(
                                "Draw it at most {} wide, or leave groupId out to draw it beside the artboard.",
                                room.round() as i64
                            )
                        } else {
                            "Leave x and y out so it goes inside, or pass a position inside the artboard.".to_owned()
                        };
                        return Err(ToolErr::new(format!(
                            "The drawing ({} x {}) would stick out of artboard {qb}, which keeps the width the person drew ({}). {hint}",
                            bounds_w.round() as i64,
                            bounds_h.round() as i64,
                            board.w.round() as i64
                        )));
                    }
                }

                let mut next = doc.clone();
                let mut ids_map: Map<String, Value> = Map::new();
                let mut ref_to_id: HashMap<String, String> = HashMap::new();
                let mut unnamed: Vec<String> = Vec::new();
                let mut made: Vec<String> = Vec::new();

                for bx in &boxes {
                    let mut f = DesignFrame::new("", bx.kind, &bx.title, &page_id);
                    f.w = bx.w;
                    f.h = bx.h;
                    f.created_by = DesignAuthor::Aiden;
                    f.group_id = group_id.clone();
                    apply_drawn_fields(&mut f, bx.kind, &bx.look);
                    let id = ctx_c.new_id();
                    let cv = canvas_view(&next, Some(view), None, Some(&page_id));
                    let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                    let id_c = id.clone();
                    match place_frame(
                        &next,
                        PlaceFrameInput { frame: f, x: Some(clamp_coord(origin_x + bx.x)), y: Some(clamp_coord(origin_y + bx.y)) },
                        view_box,
                        move || id_c.clone(),
                    ) {
                        PlaceFrameResult::Placed { doc: updated, .. } => {
                            next = updated;
                            made.push(id.clone());
                            if let Some(ref r) = bx.ref_name {
                                ref_to_id.insert(r.clone(), id.clone());
                                ids_map.insert(r.clone(), Value::String(id));
                            } else {
                                unnamed.push(id);
                            }
                        }
                        PlaceFrameResult::Limit => return Err(ToolErr::new("The canvas is full. Remove a frame first.")),
                    }
                }

                for line in &lines {
                    let resolve_end = |next_doc: &DesignCanvas, end: &Map<String, Value>, field: &str| -> Result<DesignConnectorEnd, ToolErr> {
                        if let Some(er) = end_ref_trimmed(end) {
                            let target_id = ref_to_id.get(&er).cloned().unwrap_or_default();
                            let mut synthetic = Map::new();
                            synthetic.insert("frameId".to_owned(), Value::String(target_id));
                            if let Some(s) = end.get("side") {
                                synthetic.insert("side".to_owned(), s.clone());
                            }
                            return end_of(&ctx_c.visible(next_doc), Some(&Value::Object(synthetic)), field, &page_id, None);
                        }
                        if end.get("frameId").is_some_and(|v| !v.is_null() && v.as_str() != Some("")) {
                            return end_of(&ctx_c.visible(next_doc), Some(&Value::Object(end.clone())), field, &page_id, None);
                        }
                        let ex = optional_number(end.get("x"), &format!("{field}.x"))?;
                        let ey = optional_number(end.get("y"), &format!("{field}.y"))?;
                        let (Some(ex), Some(ey)) = (ex, ey) else {
                            return Err(ToolErr::new(format!("{field} must be {{ ref }}, {{ frameId }} or {{ x, y }}.")));
                        };
                        let pt = json!({ "x": origin_x + ex, "y": origin_y + ey });
                        end_of(next_doc, Some(&pt), field, &page_id, None)
                    };
                    let from_end = resolve_end(&next, &line.from, &format!("items[{}].from", line.index))?;
                    let to_end = resolve_end(&next, &line.to, &format!("items[{}].to", line.index))?;
                    if from_end.frame_id.is_some() && from_end.frame_id == to_end.frame_id {
                        return Err(ToolErr::new(format!(
                            "items[{}] joins a frame to itself; a connector joins two different frames, or a frame and a point.",
                            line.index
                        )));
                    }
                    let title_of = |end: &DesignConnectorEnd| -> String {
                        end.frame_id
                            .as_deref()
                            .and_then(|fid| next.frames.iter().find(|f| f.id == fid))
                            .map(|f| f.title.clone())
                            .unwrap_or_else(|| "point".to_owned())
                    };
                    let ltitle = line.title.clone().unwrap_or_else(|| {
                        slice_chars(&format!("{} to {}", title_of(&from_end), title_of(&to_end)), DesignCanvasLimits::TITLE_CHARS)
                    });
                    let mut f = DesignFrame::new("", DesignFrameKind::Connector, &ltitle, &page_id);
                    f.w = 1.0;
                    f.h = 1.0;
                    f.created_by = DesignAuthor::Aiden;
                    f.group_id = group_id.clone();
                    f.arrow = line.arrow;
                    apply_drawn_fields(&mut f, DesignFrameKind::Connector, &line.look);
                    let fx = from_end.x;
                    let fy = from_end.y;
                    f.ends = Some([from_end, to_end]);
                    let id = ctx_c.new_id();
                    let cv = canvas_view(&next, Some(view), None, Some(&page_id));
                    let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                    let id_c = id.clone();
                    match place_frame(&next, PlaceFrameInput { frame: f, x: Some(fx), y: Some(fy) }, view_box, move || {
                        id_c.clone()
                    }) {
                        PlaceFrameResult::Placed { doc: updated, .. } => {
                            next = updated;
                            made.push(id.clone());
                            if let Some(ref r) = line.ref_name {
                                ref_to_id.insert(r.clone(), id.clone());
                                ids_map.insert(r.clone(), Value::String(id));
                            } else {
                                unnamed.push(id);
                            }
                        }
                        PlaceFrameResult::Limit => return Err(ToolErr::new("The canvas is full. Remove a frame first.")),
                    }
                }

                let made_set: HashSet<&str> = made.iter().map(String::as_str).collect();
                let mut created_group: Option<DesignFrame> = None;
                if let Some(ref gtitle) = group_title {
                    let new_gid = ctx_c.new_id();
                    for f in &mut next.frames {
                        if made_set.contains(f.id.as_str()) {
                            f.group_id = Some(new_gid.clone());
                        }
                    }
                    let (gw, gh) = default_box_for(DesignFrameKind::Group);
                    let mut g = DesignFrame::new(&new_gid, DesignFrameKind::Group, gtitle, &page_id);
                    g.x = origin_x;
                    g.y = origin_y;
                    g.w = gw;
                    g.h = gh;
                    g.created_by = DesignAuthor::Aiden;
                    next.frames.push(g);
                    next = fit_group_to_members(&next, &new_gid);
                    created_group = next.frames.iter().find(|f| f.id == new_gid).cloned();
                } else {
                    next = refit_groups(&next, [group_id.as_deref()]);
                }

                let placed_boxes: Vec<&DesignFrame> = next
                    .frames
                    .iter()
                    .filter(|f| made_set.contains(f.id.as_str()) && f.kind != DesignFrameKind::Connector)
                    .collect();
                let mut val = Map::new();
                val.insert("status".to_owned(), Value::String("built".to_owned()));
                val.insert("units".to_owned(), Value::String("canvas".to_owned()));
                val.insert("placed".to_owned(), json!(made.len()));
                val.insert("ids".to_owned(), Value::Object(ids_map));
                if !unnamed.is_empty() {
                    val.insert("unnamed".to_owned(), json!(unnamed));
                }
                if !placed_boxes.is_empty() {
                    let bx = placed_boxes.iter().map(|f| f.x).fold(f64::INFINITY, f64::min);
                    let by = placed_boxes.iter().map(|f| f.y).fold(f64::INFINITY, f64::min);
                    let bw = placed_boxes.iter().map(|f| f.x + f.w).fold(f64::NEG_INFINITY, f64::max) - bx;
                    let bh = placed_boxes.iter().map(|f| f.y + f.h).fold(f64::NEG_INFINITY, f64::max) - by;
                    val.insert("box".to_owned(), json!({ "x": bx, "y": by, "w": bw, "h": bh }));
                }
                if let Some(ref g) = created_group {
                    val.insert("group".to_owned(), serde_json::to_value(summarize_frame(g, 0, 0)).unwrap_or(Value::Null));
                } else if let Some(ref gid) = group_id {
                    val.insert("groupId".to_owned(), Value::String(gid.clone()));
                }
                Ok(EditOutcome::simple(next, Value::Object(val)))
            },
            None,
        )
        .await?;
    Ok(ToolValue::Json(answer))
}
