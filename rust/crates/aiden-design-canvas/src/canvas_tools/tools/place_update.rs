//! `canvas_place_frame`, `canvas_update_frame`, and `canvas_remove_frame` handlers
//! (`main/services/design-canvas/canvas-tools.ts`).

use std::collections::HashSet;
use std::sync::Arc;

use aiden_design_core::app_frame::{
    APP_DEFAULT_SCALE, APP_DEFAULT_VIEWPORT, AppViewport, app_frame_box, app_resize_scale, fit_app_scale,
    with_app_viewport,
};
use aiden_design_core::app_variants::{
    AppVariantInput, AppVariantRefusal, AppVariantStyle, join_app_variant, place_app_variant, variant_root_of,
};
use aiden_design_core::arrange::translate_frames;
use aiden_design_core::canvas_summary::{canvas_view, summarize_frame};
use aiden_design_core::comments::comments_without_frames;
use aiden_design_core::component_frame::{
    COMPONENT_DEFAULT_VIEWPORT, ComponentFrameLimits, is_component_canvas_file, is_component_export_name,
};
use aiden_design_core::connectors::{DesignBox, sync_connectors, translate_connector};
use aiden_design_core::layers::{
    DesignLayerDirection, DesignLayerPlace, bring_layer_to_front, reorder_layer, send_layer_to_back, step_layer,
};
use aiden_design_core::pages::move_frames_to_page;
use aiden_design_core::placement::{
    PlaceFrameInput, PlaceFrameResult, SizeAxis, beside_box, clamp_coord, place_frame, refit_groups,
};
use aiden_design_core::ready_for_dev::{can_mark_ready_for_dev, create_ready_for_dev};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvasLimits, DesignColorScheme, DesignCommentState, DesignFrame, DesignFrameKind,
    default_file_box, design_frame_by_id_or_path, is_design_container,
};
use serde_json::{Map, Value, json};

use crate::canvas_tools::inspect::design_page_tweak_names;
use crate::canvas_tools::styles_frames::{PlaceStylesInput, PlaceStylesResult, StylesBoxOverride, place_styles_frame};
use crate::canvas_tools::tools::inspect_format::{
    ComponentGridCardSpec, PlaceComponentCardGridInput, PlaceComponentCardGridResult, place_component_card_grid,
};
use crate::canvas_tools::tools::{
    AbortToken, CanvasToolExecError, EditOutcome, LOCKED_MESSAGE, ToolComponentDiscovery, ToolContext, ToolErr,
    ToolValue, app_device_arg, app_label_arg, app_roots_of, app_route_arg, app_scale_arg, app_viewport_side_arg,
    apply_drawn_fields, apply_style, arrow_of, beside_of, blockers_on, box_for_width, checked_path, clamp_size_axis,
    color_arg, default_box_for, default_file_width, default_viewport_for, design_width_arg, drawn_height, drawn_look,
    end_of, given_val, group_beside, group_of, has_tweak_values, join_refusal_message, obj_of, optional_boolean,
    optional_number, page_of, slice_chars, style_patch, takes_fill, text_arg, text_size_arg,
};

fn parse_placed_kind(raw: Option<&Value>, apps_on: bool) -> Result<DesignFrameKind, ToolErr> {
    let allowed: &[&str] = if apps_on {
        &["file", "image", "note", "group", "text", "shape", "connector", "frame", "app", "styles", "component"]
    } else {
        &["file", "image", "note", "group", "text", "shape", "connector", "frame"]
    };
    let s = raw.and_then(Value::as_str).unwrap_or("");
    if !allowed.contains(&s) {
        let list = allowed.iter().map(|k| format!("\"{k}\"")).collect::<Vec<_>>().join(", ");
        return Err(ToolErr::new(format!("kind must be one of {list}.")));
    }
    Ok(match s {
        "file" => DesignFrameKind::File,
        "image" => DesignFrameKind::Image,
        "note" => DesignFrameKind::Note,
        "group" => DesignFrameKind::Group,
        "text" => DesignFrameKind::Text,
        "shape" => DesignFrameKind::Shape,
        "connector" => DesignFrameKind::Connector,
        "frame" => DesignFrameKind::Frame,
        "app" => DesignFrameKind::App,
        "styles" => DesignFrameKind::Styles,
        _ => DesignFrameKind::Component,
    })
}

async fn place_app_frame(
    ctx: &Arc<ToolContext>,
    p: &Map<String, Value>,
    title: String,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let workspace_id = ctx.turn_for().await?;
    let Some(ref apps) = ctx.deps.apps else {
        return Err(Ok(ToolErr::new("Live apps are not enabled.")));
    };
    let roots = app_roots_of(&apps.snapshot(&workspace_id).await);
    if roots.is_empty() {
        return Err(Ok(ToolErr::new(
            "This workspace has no web app for a live frame yet. design_app finds and starts the workspace's app, and design_app scaffold adds a design app.",
        )));
    }
    let quoted = roots
        .iter()
        .map(|r| serde_json::to_string(r).unwrap_or_else(|_| format!("\"{r}\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let app_root = match p.get("appRoot") {
        None | Some(Value::Null) => {
            if roots.len() > 1 {
                return Err(Ok(ToolErr::new(format!(
                    "This workspace has several apps; name one with appRoot: {quoted}."
                ))));
            }
            roots[0].clone()
        }
        Some(Value::String(s)) if s.is_empty() => {
            if roots.len() > 1 {
                return Err(Ok(ToolErr::new(format!(
                    "This workspace has several apps; name one with appRoot: {quoted}."
                ))));
            }
            roots[0].clone()
        }
        Some(Value::String(s)) if roots.contains(s) => s.clone(),
        Some(other) => {
            let s = other.as_str().map(str::to_owned).unwrap_or_else(|| other.to_string());
            let q = slice_chars(&serde_json::to_string(&s).unwrap_or_else(|_| format!("\"{s}\"")), 80);
            return Err(Ok(ToolErr::new(format!(
                "appRoot {q} isn't an app in this workspace. Its apps are {quoted}."
            ))));
        }
    };

    let route = app_route_arg(p.get("route")).map_err(Ok)?;
    let device = app_device_arg(p.get("device")).map_err(Ok)?;
    let has_width = given_val(p.get("width"));
    let has_height = given_val(p.get("height"));
    let has_scale = given_val(p.get("scale"));
    let viewport = AppViewport {
        width: if has_width {
            app_viewport_side_arg(p.get("width"), "width").map_err(Ok)?
        } else {
            device.map_or(APP_DEFAULT_VIEWPORT.width, |d| d.width)
        },
        height: if has_height {
            app_viewport_side_arg(p.get("height"), "height").map_err(Ok)?
        } else {
            device.map_or(APP_DEFAULT_VIEWPORT.height, |d| d.height)
        },
    };
    let explicit_scale = app_scale_arg(p.get("scale")).map_err(Ok)?;
    let scale = fit_app_scale(viewport, explicit_scale, DesignCanvasLimits::MAX_SIZE as i64);
    let (box_w, box_h) = app_frame_box(viewport, scale);
    let label = app_label_arg(p.get("label")).map_err(Ok)?;
    let x = optional_number(p.get("x"), "x").map_err(Ok)?;
    let y = optional_number(p.get("y"), "y").map_err(Ok)?;
    let duplicate = optional_boolean(p.get("duplicate"), "duplicate").map_err(Ok)? == Some(true);

    let next_to: Option<Map<String, Value>> = match p.get("nextTo") {
        None | Some(Value::Null) => None,
        Some(Value::Object(obj)) => Some(obj.clone()),
        Some(_) => return Err(Ok(ToolErr::new("nextTo must be { frameId, side }."))),
    };
    if next_to.is_some() && (x.is_some() || y.is_some()) {
        return Err(Ok(ToolErr::new("Pass nextTo or x and y, not both.")));
    }
    let variant_of: Option<String> = match p.get("variantOf") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(Ok(ToolErr::new("variantOf must be the id of an app frame from canvas_read."))),
    };
    if variant_of.is_some() && (next_to.is_some() || x.is_some() || y.is_some() || given_val(p.get("groupId"))) {
        return Err(Ok(ToolErr::new(
            "A variant goes beside its original, in its group; leave out nextTo, x, y and groupId.",
        )));
    }
    let side = match next_to.as_ref() {
        Some(nt) => Some(beside_of(nt.get("side"), "nextTo.side").map_err(Ok)?),
        None => None,
    };
    let style = style_patch(DesignFrameKind::App, None, p, None, None).map_err(Ok)?;
    let id = ctx.new_id();
    let variant_group_id = variant_of.as_ref().map(|_| ctx.new_id());

    let p_clone = p.clone();
    let ctx_c = Arc::clone(ctx);
    let answer = ctx
        .edit(
            move |doc, view| {
                let anchor = match next_to.as_ref() {
                    Some(nt) => Some(ctx_c.beside_frame(doc, nt.get("frameId"), &view.page_id)?),
                    None => None,
                };
                let original = variant_of.as_deref().and_then(|vid| doc.frames.iter().find(|e| e.id == vid));
                if variant_of.is_some() && original.is_none_or(|o| o.kind != DesignFrameKind::App) {
                    return Err(ToolErr::new(
                        "variantOf must be the id of a live app frame on this canvas; canvas_read lists their ids.",
                    ));
                }
                if let Some(orig) = original
                    && orig.app_root.as_deref() != Some(app_root.as_str())
                {
                    let orig_root = orig.app_root.as_deref().unwrap_or(".");
                    let q = serde_json::to_string(orig_root).unwrap_or_else(|_| format!("\"{orig_root}\""));
                    return Err(ToolErr::new(format!(
                        "variantOf names a frame of {q}; a variant shows the same app."
                    )));
                }
                let named = match p_clone.get("page") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if s.is_empty() => None,
                    Some(v) => Some(page_of(doc, Some(v), &view.page_id)?),
                };
                if let Some(orig) = original
                    && let Some(ref named_pid) = named
                    && named_pid != &orig.page_id
                {
                    return Err(ToolErr::new("A variant goes on its original's page."));
                }
                let page_id = if let Some(orig) = original {
                    orig.page_id.clone()
                } else if let (Some(anc), None) = (anchor.as_ref(), named.as_ref()) {
                    anc.page_id.clone()
                } else {
                    named.unwrap_or_else(|| view.page_id.clone())
                };
                if let Some(ref anc) = anchor
                    && anc.page_id != page_id
                {
                    return Err(ToolErr::new("nextTo must name a frame on the page it goes on."));
                }

                let same: Vec<&DesignFrame> = doc
                    .frames
                    .iter()
                    .filter(|e| {
                        e.kind == DesignFrameKind::App
                            && e.page_id == page_id
                            && e.app_root.as_deref() == Some(app_root.as_str())
                            && e.route.as_deref() == Some(route.as_str())
                    })
                    .collect();
                let candidates: Vec<&DesignFrame> =
                    if duplicate { Vec::new() } else { same.iter().copied().filter(|e| e.locked != Some(true)).collect() };
                if !duplicate && !same.is_empty() && candidates.is_empty() {
                    let ids_str = same.iter().map(|e| format!("\"{}\"", e.id)).collect::<Vec<_>>().join(", ");
                    return Err(ToolErr::new(format!(
                        "{route} of {app_root} is already on this page in locked frame {ids_str}. Pass duplicate: true to show it again, or ask the person to unlock it."
                    )));
                }
                let adopted = candidates
                    .iter()
                    .copied()
                    .find(|e| e.created_by == DesignAuthor::Aiden)
                    .or_else(|| candidates.first().copied());
                if let Some(adopted) = adopted {
                    let adopted_id = adopted.id.clone();
                    let adopted_group = adopted.group_id.clone();
                    let mut next_doc = doc.clone();
                    for entry in &mut next_doc.frames {
                        if entry.id == adopted_id {
                            entry.title = title.clone();
                            if has_width || has_height || has_scale || device.is_some() {
                                let own = entry.viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
                                let merged = AppViewport {
                                    width: if has_width || device.is_some() { viewport.width } else { own.width },
                                    height: if has_height || device.is_some() { viewport.height } else { own.height },
                                };
                                let cur_scale = if has_scale { Some(explicit_scale) } else { entry.scale };
                                let upd = with_app_viewport(cur_scale, merged, DesignCanvasLimits::MAX_SIZE as i64);
                                entry.viewport = Some(upd.viewport);
                                entry.scale = Some(upd.scale);
                                entry.w = upd.w as f64;
                                entry.h = upd.h as f64;
                            }
                            if let Some(ref lbl) = label {
                                entry.label = Some(lbl.clone());
                            }
                            apply_style(entry, &style);
                        }
                    }
                    let mut next_doc = refit_groups(&sync_connectors(&next_doc), [adopted_group.as_deref()]);
                    let mut join_note = String::new();
                    if let Some(orig) = original {
                        let orig_id = orig.id.clone();
                        if let Some(orig_now) = next_doc.frames.iter().find(|e| e.id == orig_id).cloned() {
                            let root = variant_root_of(&next_doc, &orig_now).clone();
                            let gid = variant_group_id.clone().unwrap_or_else(|| ctx_c.new_id());
                            match join_app_variant(&next_doc, &root, &adopted_id, &gid, DesignAuthor::Aiden) {
                                Err(reason) => {
                                    join_note = format!(
                                        " It couldn't join the set of \"{}\": {}",
                                        root.id,
                                        join_refusal_message(reason)
                                    );
                                }
                                Ok(res) if res.joined => {
                                    next_doc = res.doc;
                                    join_note = format!(" It joined the set of \"{}\", right of it.", root.id);
                                }
                                Ok(_) => {}
                            }
                        }
                    }
                    let summary = next_doc
                        .frames
                        .iter()
                        .find(|e| e.id == adopted_id)
                        .map(|f| summarize_frame(f, 0, 0));
                    return Ok(EditOutcome::simple(
                        next_doc,
                        json!({
                            "status": "placed",
                            "placed": "reused",
                            "note": format!("{route} of {app_root} was already on this page, so its frame \"{adopted_id}\" was reused.{join_note} Pass duplicate: true for a second frame."),
                            "units": "canvas",
                            "frame": summary,
                        }),
                    ));
                }

                if let Some(orig) = original {
                    let gid = variant_group_id.clone().unwrap_or_else(|| ctx_c.new_id());
                    let placed_var = place_app_variant(
                        doc,
                        orig,
                        AppVariantInput {
                            id: id.clone(),
                            group_id: gid,
                            title: title.clone(),
                            route: route.clone(),
                            viewport,
                            scale,
                            label: label.clone(),
                            created_by: DesignAuthor::Aiden,
                            style: AppVariantStyle { guide: style.guide.flatten() },
                        },
                    );
                    let placed_var = match placed_var {
                        Ok(v) => v,
                        Err(AppVariantRefusal::Locked) => return Err(ToolErr::new(LOCKED_MESSAGE)),
                        Err(AppVariantRefusal::LockedGroup) => {
                            let orig_gid = orig.group_id.as_ref().map(|g| Value::String(g.clone()));
                            let _ = group_of(doc, orig_gid.as_ref(), &page_id, None)?;
                            return Err(ToolErr::new(LOCKED_MESSAGE));
                        }
                        Err(AppVariantRefusal::PageFull) => {
                            return Err(ToolErr::new(format!(
                                "That page is full ({} frames).",
                                DesignCanvasLimits::FRAMES_PER_PAGE
                            )));
                        }
                        Err(AppVariantRefusal::CanvasFull) => {
                            return Err(ToolErr::new(format!(
                                "The canvas is full ({} frames, {} on a page). Remove a frame first.",
                                DesignCanvasLimits::FRAMES,
                                DesignCanvasLimits::FRAMES_PER_PAGE
                            )));
                        }
                    };
                    let summary = placed_var
                        .doc
                        .frames
                        .iter()
                        .find(|e| e.id == id)
                        .map(|f| summarize_frame(f, 0, 0));
                    return Ok(EditOutcome::simple(
                        placed_var.doc,
                        json!({
                            "status": "placed",
                            "placed": if !same.is_empty() { "copy" } else { "new" },
                            "units": "canvas",
                            "frame": summary,
                        }),
                    ));
                }

                let named_group_val = if p_clone.get("groupId").is_none()
                    && let Some(ref anc) = anchor
                {
                    group_beside(doc, anc).map(Value::String)
                } else {
                    p_clone.get("groupId").cloned()
                };
                let group_id = group_of(doc, named_group_val.as_ref(), &page_id, None)?;
                let at = if let Some(ref anc) = anchor {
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
                        box_w as f64,
                        box_h as f64,
                        side.unwrap_or(aiden_design_core::placement::DesignBeside::Right),
                        &blockers,
                    );
                    Some((pt.x, pt.y))
                } else if let (Some(xv), Some(yv)) = (x, y) {
                    Some((xv, yv))
                } else {
                    None
                };

                let mut frame = DesignFrame::new("", DesignFrameKind::App, &title, &page_id);
                frame.w = box_w as f64;
                frame.h = box_h as f64;
                frame.created_by = DesignAuthor::Aiden;
                frame.app_root = Some(app_root.clone());
                frame.route = Some(route.clone());
                frame.viewport = Some(viewport);
                frame.scale = Some(scale);
                frame.label = label.clone();
                frame.group_id = group_id.clone();
                apply_style(&mut frame, &style);

                let cv = canvas_view(doc, Some(view), None, Some(&page_id));
                let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                let id_clone = id.clone();
                let placed = match place_frame(
                    doc,
                    PlaceFrameInput { frame, x: at.map(|p| p.0), y: at.map(|p| p.1) },
                    view_box,
                    move || id_clone.clone(),
                ) {
                    PlaceFrameResult::Placed { doc: d, .. } => d,
                    PlaceFrameResult::Limit => {
                        return Err(ToolErr::new(format!(
                            "The canvas is full ({} frames, {} on a page). Remove a frame first.",
                            DesignCanvasLimits::FRAMES,
                            DesignCanvasLimits::FRAMES_PER_PAGE
                        )));
                    }
                };
                let placed_doc = refit_groups(&placed, [group_id.as_deref()]);
                let summary = placed_doc.frames.iter().find(|e| e.id == id).map(|f| summarize_frame(f, 0, 0));
                Ok(EditOutcome::simple(
                    placed_doc,
                    json!({
                        "status": "placed",
                        "placed": if !same.is_empty() { "copy" } else { "new" },
                        "units": "canvas",
                        "frame": summary,
                    }),
                ))
            },
            Some(&workspace_id),
        )
        .await?;

    if matches!(answer.get("placed").and_then(Value::as_str), Some("new" | "copy"))
        && let Some(ref on_added) = ctx.deps.on_app_frame_added
    {
        on_added(viewport.width);
    }
    Ok(ToolValue::Json(answer))
}

async fn place_styles(
    ctx: &Arc<ToolContext>,
    p: &Map<String, Value>,
    title: String,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let workspace_id = ctx.turn_for().await?;
    let Some(ref apps) = ctx.deps.apps else {
        return Err(Ok(ToolErr::new("Live apps are not enabled.")));
    };
    let roots = app_roots_of(&apps.snapshot(&workspace_id).await);
    if roots.is_empty() {
        return Err(Ok(ToolErr::new(
            "This workspace has no web app for a Styles frame yet. design_app finds the workspace's app, and design_app scaffold adds a design app.",
        )));
    }
    let quoted = roots
        .iter()
        .map(|r| serde_json::to_string(r).unwrap_or_else(|_| format!("\"{r}\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let app_root = match p.get("appRoot") {
        None | Some(Value::Null) => return Err(Ok(ToolErr::new(format!("Pass appRoot: one of {quoted}.")))),
        Some(Value::String(s)) if s.is_empty() => {
            return Err(Ok(ToolErr::new(format!("Pass appRoot: one of {quoted}."))));
        }
        Some(Value::String(s)) if roots.contains(s) => s.clone(),
        Some(other) => {
            let s = other.as_str().map(str::to_owned).unwrap_or_else(|| other.to_string());
            let q = slice_chars(&serde_json::to_string(&s).unwrap_or_else(|_| format!("\"{s}\"")), 80);
            return Err(Ok(ToolErr::new(format!(
                "appRoot {q} isn't an app in this workspace. Its apps are {quoted}."
            ))));
        }
    };
    if given_val(p.get("nextTo")) {
        return Err(Ok(ToolErr::new("A Styles frame takes x and y, not nextTo.")));
    }
    if p.get("groupId").is_some_and(|v| !v.is_null() && v.as_str() != Some("")) {
        return Err(Ok(ToolErr::new("A Styles frame can't be placed into a group.")));
    }
    let _ = style_patch(DesignFrameKind::Styles, None, p, None, None).map_err(Ok)?;
    let x = optional_number(p.get("x"), "x").map_err(Ok)?;
    let y = optional_number(p.get("y"), "y").map_err(Ok)?;
    let w = optional_number(p.get("w"), "w").map_err(Ok)?;
    let h = optional_number(p.get("h"), "h").map_err(Ok)?;
    let id = ctx.new_id();
    let page_val = p.get("page").cloned();

    let answer = ctx
        .edit(
            move |doc, view| {
                let page_id = page_of(doc, page_val.as_ref(), &view.page_id)?;
                let cv = canvas_view(doc, Some(view), None, Some(&page_id));
                let id_clone = id.clone();
                let (next_doc, res) = place_styles_frame(
                    doc,
                    &PlaceStylesInput {
                        app_root: &app_root,
                        title: &title,
                        page_id: &page_id,
                        created_by: DesignAuthor::Aiden,
                        view: cv,
                        box_override: Some(StylesBoxOverride { x, y, w, h }),
                    },
                    move || id_clone.clone(),
                );
                match res {
                    PlaceStylesResult::Full | PlaceStylesResult::Unavailable => Err(ToolErr::new(format!(
                        "The canvas is full ({} frames, {} on a page). Remove a frame first.",
                        DesignCanvasLimits::FRAMES,
                        DesignCanvasLimits::FRAMES_PER_PAGE
                    ))),
                    PlaceStylesResult::Already { id: existing_id, .. } => {
                        let summary = doc
                            .frames
                            .iter()
                            .find(|e| e.id == existing_id)
                            .map(|f| summarize_frame(f, 0, 0));
                        Ok(EditOutcome {
                            doc: doc.clone(),
                            value: json!({
                                "status": "placed",
                                "placed": "already",
                                "note": format!("{app_root} already has a Styles frame on this page, \"{existing_id}\"; it's one per app on a page."),
                                "units": "canvas",
                                "frame": summary,
                            }),
                            show: None,
                            landed_none: false,
                            answer_from_saved: None,
                            unchanged: true,
                        })
                    }
                    PlaceStylesResult::Placed { id: placed_id, .. } => {
                        let summary = next_doc
                            .frames
                            .iter()
                            .find(|e| e.id == placed_id)
                            .map(|f| summarize_frame(f, 0, 0));
                        Ok(EditOutcome::simple(
                            next_doc,
                            json!({
                                "status": "placed",
                                "placed": "new",
                                "units": "canvas",
                                "frame": summary,
                            }),
                        ))
                    }
                }
            },
            Some(&workspace_id),
        )
        .await?;
    Ok(ToolValue::Json(answer))
}

async fn place_component_frame(
    ctx: &Arc<ToolContext>,
    p: &Map<String, Value>,
    title: String,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let Some(ref discover) = ctx.deps.discover_components else {
        return Err(Ok(ToolErr::new("Component cards are not available in this chat.")));
    };
    let workspace_id = ctx.turn_for().await?;
    let requested_root = match p.get("appRoot") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string()),
    };
    let Some(component_file) = p.get("componentFile").and_then(Value::as_str).filter(|s| is_component_canvas_file(s))
    else {
        return Err(Ok(ToolErr::new(
            "componentFile must be a relative *.canvas.tsx or *.canvas.jsx path such as \"src/Button.canvas.tsx\".",
        )));
    };
    let component_file = component_file.to_owned();
    let export_name = match p.get("exportName") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) if is_component_export_name(s) => Some(s.clone()),
        _ => return Err(Ok(ToolErr::new("exportName must be a PascalCase named export such as Primary."))),
    };
    let (app_root, files) = match discover(requested_root).await {
        ToolComponentDiscovery::Ok { app_root, files, .. } => (app_root, files),
        ToolComponentDiscovery::Error { message } => return Err(Ok(ToolErr::new(message))),
    };
    let Some(file_entry) = files.into_iter().find(|f| f.file == component_file) else {
        let q = serde_json::to_string(&component_file).unwrap_or_else(|_| format!("\"{component_file}\""));
        return Err(Ok(ToolErr::new(format!(
            "{q} wasn't found among {app_root}'s *.canvas.{{tsx,jsx}} files. Call design_app components to list them."
        ))));
    };
    if file_entry.problem.as_deref() == Some("unreadable") {
        let q = serde_json::to_string(&component_file).unwrap_or_else(|_| format!("\"{component_file}\""));
        return Err(Ok(ToolErr::new(format!(
            "{q} couldn't be parsed for component card exports. Fix its syntax first."
        ))));
    }
    let matching: Vec<_> = match export_name.as_deref() {
        Some(exp) => file_entry.cards.into_iter().filter(|c| c.export_name == exp).collect(),
        None => file_entry.cards,
    };
    if matching.is_empty() {
        let qf = serde_json::to_string(&component_file).unwrap_or_else(|_| format!("\"{component_file}\""));
        return Err(Ok(ToolErr::new(match export_name.as_deref() {
            Some(exp) => {
                let qe = serde_json::to_string(exp).unwrap_or_else(|_| format!("\"{exp}\""));
                format!("Export {qe} wasn't found in {qf}.")
            }
            None => format!("No PascalCase component exports were found in {qf}."),
        })));
    }
    let truncated = matching.len() > ComponentFrameLimits::MAX_PLACE_PER_CALL;
    let cards_to_place: Vec<_> = matching.into_iter().take(ComponentFrameLimits::MAX_PLACE_PER_CALL).collect();
    let duplicate = optional_boolean(p.get("duplicate"), "duplicate").map_err(Ok)? == Some(true);
    let custom_w = if given_val(p.get("width")) {
        let n = p.get("width").and_then(Value::as_f64).filter(|n| n.is_finite());
        let Some(n) = n else {
            return Err(Ok(ToolErr::new("width and height must be finite numbers.")));
        };
        Some((n.round() as i64).clamp(ComponentFrameLimits::MIN_WIDTH, ComponentFrameLimits::MAX_VIEWPORT))
    } else {
        None
    };
    let custom_h = if given_val(p.get("height")) {
        let n = p.get("height").and_then(Value::as_f64).filter(|n| n.is_finite());
        let Some(n) = n else {
            return Err(Ok(ToolErr::new("width and height must be finite numbers.")));
        };
        Some((n.round() as i64).clamp(ComponentFrameLimits::MIN_HEIGHT, ComponentFrameLimits::MAX_VIEWPORT))
    } else {
        None
    };
    let explicit_scale =
        if given_val(p.get("scale")) { app_scale_arg(p.get("scale")).map_err(Ok)? } else { APP_DEFAULT_SCALE };
    let page_val = p.get("page").cloned();
    let file_title = file_entry.title.clone();
    let ctx_c = Arc::clone(ctx);

    let answer = ctx
        .edit(
            move |doc, view| {
                let page_id = page_of(doc, page_val.as_ref(), &view.page_id)?;
                let mut reused_ids: Vec<String> = Vec::new();
                let mut to_create = Vec::new();
                for card in &cards_to_place {
                    let same: Vec<&DesignFrame> = doc
                        .frames
                        .iter()
                        .filter(|f| {
                            f.kind == DesignFrameKind::Component
                                && f.page_id == page_id
                                && f.app_root.as_deref().unwrap_or(".") == app_root
                                && f.component_file.as_deref() == Some(component_file.as_str())
                                && f.export_name.as_deref() == Some(card.export_name.as_str())
                        })
                        .collect();
                    let unlocked: Vec<&DesignFrame> = if duplicate {
                        Vec::new()
                    } else {
                        same.into_iter().filter(|f| f.locked != Some(true)).collect()
                    };
                    if let Some(first) = unlocked.first() {
                        reused_ids.push(first.id.clone());
                    } else {
                        to_create.push(card.clone());
                    }
                }
                if to_create.is_empty() {
                    let frames: Vec<Value> = reused_ids
                        .iter()
                        .filter_map(|id| doc.frames.iter().find(|f| f.id == *id))
                        .map(|f| serde_json::to_value(summarize_frame(f, 0, 0)).unwrap_or(Value::Null))
                        .collect();
                    let mut val = Map::new();
                    val.insert("status".to_owned(), Value::String("placed".to_owned()));
                    val.insert("placed".to_owned(), Value::String("reused".to_owned()));
                    val.insert("units".to_owned(), Value::String("canvas".to_owned()));
                    val.insert("frames".to_owned(), Value::Array(frames));
                    if truncated {
                        val.insert("truncated".to_owned(), Value::Bool(true));
                    }
                    return Ok(EditOutcome {
                        doc: doc.clone(),
                        value: Value::Object(val),
                        show: None,
                        landed_none: false,
                        answer_from_saved: None,
                        unchanged: true,
                    });
                }
                let specs: Vec<ComponentGridCardSpec> = to_create
                    .iter()
                    .map(|card| {
                        let vp = AppViewport {
                            width: custom_w.or(card.width).unwrap_or(COMPONENT_DEFAULT_VIEWPORT.width),
                            height: custom_h.or(card.height).unwrap_or(COMPONENT_DEFAULT_VIEWPORT.height),
                        };
                        let sc = fit_app_scale(vp, explicit_scale, DesignCanvasLimits::MAX_SIZE as i64);
                        let card_title = if to_create.len() == 1 && !title.is_empty() {
                            title.clone()
                        } else {
                            card.title.clone().unwrap_or_else(|| card.export_name.clone())
                        };
                        ComponentGridCardSpec {
                            app_root: app_root.clone(),
                            component_file: component_file.clone(),
                            export_name: card.export_name.clone(),
                            title: card_title,
                            viewport: vp,
                            scale: sc,
                        }
                    })
                    .collect();
                let cv = canvas_view(doc, Some(view), None, None);
                let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                let gtitle = if to_create.len() > 1 {
                    Some(if !title.is_empty() {
                        title.clone()
                    } else {
                        file_title.clone().unwrap_or_else(|| "Components".to_owned())
                    })
                } else {
                    None
                };
                let grid_res = place_component_card_grid(
                    doc,
                    PlaceComponentCardGridInput {
                        cards: &specs,
                        page_id: &page_id,
                        view: view_box,
                        created_by: DesignAuthor::Aiden,
                        group_title: gtitle.as_deref(),
                    },
                    || ctx_c.new_id(),
                );
                let (next_doc, placed_ids, grid_truncated) = match grid_res {
                    PlaceComponentCardGridResult::Placed { doc, placed_ids, truncated, .. } => {
                        (doc, placed_ids, truncated)
                    }
                    PlaceComponentCardGridResult::Full => {
                        return Err(ToolErr::new(format!(
                            "The canvas is full ({} frames, {} on a page). Remove a frame first.",
                            DesignCanvasLimits::FRAMES,
                            DesignCanvasLimits::FRAMES_PER_PAGE
                        )));
                    }
                };
                let all_ids: Vec<String> = placed_ids.into_iter().chain(reused_ids).collect();
                let frames: Vec<Value> = all_ids
                    .iter()
                    .filter_map(|id| next_doc.frames.iter().find(|f| f.id == *id))
                    .map(|f| serde_json::to_value(summarize_frame(f, 0, 0)).unwrap_or(Value::Null))
                    .collect();
                let mut val = Map::new();
                val.insert("status".to_owned(), Value::String("placed".to_owned()));
                val.insert("placed".to_owned(), Value::String(if duplicate { "copy" } else { "new" }.to_owned()));
                val.insert("units".to_owned(), Value::String("canvas".to_owned()));
                if frames.len() == 1 {
                    val.insert("frame".to_owned(), frames[0].clone());
                }
                val.insert("frames".to_owned(), Value::Array(frames));
                if truncated || grid_truncated {
                    val.insert("truncated".to_owned(), Value::Bool(true));
                }
                Ok(EditOutcome::simple(next_doc, Value::Object(val)))
            },
            Some(&workspace_id),
        )
        .await?;
    Ok(ToolValue::Json(answer))
}

/// `canvas_place_frame` handler.
pub(crate) async fn exec_canvas_place_frame(
    ctx: Arc<ToolContext>,
    raw: Value,
    _signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let kind = parse_placed_kind(p.get("kind"), ctx.apps_on).map_err(Ok)?;
    let title = text_arg(p.get("title"), "title", DesignCanvasLimits::TITLE_CHARS).map_err(Ok)?;

    if kind == DesignFrameKind::App {
        return place_app_frame(&ctx, &p, title).await;
    }
    if kind == DesignFrameKind::Styles {
        return place_styles(&ctx, &p, title).await;
    }
    if kind == DesignFrameKind::Component {
        return place_component_frame(&ctx, &p, title).await;
    }

    let path = if matches!(kind, DesignFrameKind::File | DesignFrameKind::Image) {
        Some(checked_path(&ctx.deps.workspace_root, p.get("path"), kind).map_err(Ok)?)
    } else {
        None
    };
    let x = optional_number(p.get("x"), "x").map_err(Ok)?;
    let y = optional_number(p.get("y"), "y").map_err(Ok)?;
    let look = drawn_look(kind, &p, "").map_err(Ok)?;
    let width = if kind == DesignFrameKind::File {
        Some(design_width_arg(p.get("designWidth")).map_err(Ok)?.unwrap_or_else(default_file_width))
    } else {
        None
    };
    let (box_w, box_h) = if kind == DesignFrameKind::Connector {
        (1.0, 1.0)
    } else if kind == DesignFrameKind::File {
        default_file_box(width.unwrap_or_else(default_file_width))
    } else {
        default_box_for(kind)
    };
    let given_w = optional_number(p.get("w"), "w").map_err(Ok)?;
    let given_h = optional_number(p.get("h"), "h").map_err(Ok)?;
    let w = given_w.unwrap_or(box_w);
    let h = given_h.unwrap_or_else(|| drawn_height(kind, &look, box_h));
    let duplicate = optional_boolean(p.get("duplicate"), "duplicate").map_err(Ok)? == Some(true);
    let next_to: Option<Map<String, Value>> = match p.get("nextTo") {
        None | Some(Value::Null) => None,
        Some(Value::Object(obj)) => Some(obj.clone()),
        Some(_) => return Err(Ok(ToolErr::new("nextTo must be { frameId, side }."))),
    };
    if next_to.is_some() && kind == DesignFrameKind::Connector {
        return Err(Ok(ToolErr::new("A connector goes between its ends; leave nextTo out.")));
    }
    if next_to.is_some() && (x.is_some() || y.is_some()) {
        return Err(Ok(ToolErr::new("Pass nextTo or x and y, not both.")));
    }
    let side = match next_to.as_ref() {
        Some(nt) => Some(beside_of(nt.get("side"), "nextTo.side").map_err(Ok)?),
        None => None,
    };
    let declared: Option<(String, Option<Vec<String>>)> = if kind == DesignFrameKind::File
        && let Some(ref fpath) = path
        && has_tweak_values(p.get("tweaks"))
    {
        Some((fpath.clone(), design_page_tweak_names(&ctx.deps.workspace_root, fpath)))
    } else {
        None
    };
    let id = ctx.new_id();
    let p_clone = p.clone();
    let ctx_c = Arc::clone(&ctx);

    let answer = ctx
        .edit(
            move |doc, view| {
                let anchor = match next_to.as_ref() {
                    Some(nt) => Some(ctx_c.beside_frame(doc, nt.get("frameId"), &view.page_id)?),
                    None => None,
                };
                let page_val = p_clone.get("page");
                let page_omitted = page_val.is_none() || page_val == Some(&Value::Null) || page_val.and_then(Value::as_str) == Some("");
                let page_id = if let Some(ref anc) = anchor
                    && page_omitted
                {
                    anc.page_id.clone()
                } else {
                    page_of(doc, page_val, &view.page_id)?
                };
                if let Some(ref anc) = anchor
                    && anc.page_id != page_id
                {
                    return Err(ToolErr::new("nextTo must name a frame on the page it goes on."));
                }
                let ends = if kind == DesignFrameKind::Connector {
                    let vis = ctx_c.visible(doc);
                    let from = end_of(&vis, p_clone.get("from"), "from", &page_id, None)?;
                    let to = end_of(&vis, p_clone.get("to"), "to", &page_id, None)?;
                    if from.frame_id.is_some() && from.frame_id == to.frame_id {
                        return Err(ToolErr::new("A connector joins two different frames, or a frame and a point."));
                    }
                    Some([from, to])
                } else {
                    None
                };
                let arrow = if kind == DesignFrameKind::Connector { arrow_of(p_clone.get("arrow"))? } else { None };

                let same_file: Vec<&DesignFrame> = if kind == DesignFrameKind::File {
                    doc.frames
                        .iter()
                        .filter(|e| e.kind == DesignFrameKind::File && e.path == path)
                        .collect()
                } else {
                    Vec::new()
                };
                let on_this_page: Vec<&DesignFrame> = same_file.iter().copied().filter(|e| e.page_id == page_id).collect();
                let candidates: Vec<&DesignFrame> = if duplicate {
                    Vec::new()
                } else {
                    on_this_page.iter().copied().filter(|e| e.locked != Some(true)).collect()
                };
                if !duplicate && !on_this_page.is_empty() && candidates.is_empty() {
                    let list = on_this_page.iter().map(|e| format!("\"{}\"", e.id)).collect::<Vec<_>>().join(", ");
                    let pstr = path.as_deref().unwrap_or("");
                    return Err(ToolErr::new(format!(
                        "{pstr} is already on this page in locked frame {list}, so it stays as it is. Pass duplicate: true to show it again in a new frame, or ask the person to unlock it."
                    )));
                }
                let adopted = candidates
                    .iter()
                    .copied()
                    .find(|e| e.design_width.unwrap_or_else(default_file_width) == width.unwrap_or_else(default_file_width))
                    .or_else(|| candidates.iter().copied().find(|e| e.created_by == DesignAuthor::Aiden))
                    .or_else(|| candidates.first().copied())
                    .cloned();

                if let (Some(anc), Some(ad)) = (anchor.as_ref(), adopted.as_ref())
                    && anc.id == ad.id
                {
                    return Err(ToolErr::new(format!(
                        "nextTo names \"{}\", the frame this page already has, which is the one it would move. Name another frame, or pass duplicate: true for a second frame beside it.",
                        ad.id
                    )));
                }

                let named_group_val = if p_clone.get("groupId").is_none()
                    && let Some(ref anc) = anchor
                {
                    group_beside(doc, anc).map(Value::String)
                } else {
                    p_clone.get("groupId").cloned()
                };
                let group_id = if is_design_container(kind) {
                    None
                } else {
                    group_of(doc, named_group_val.as_ref(), &page_id, adopted.as_ref().and_then(|a| a.group_id.as_deref()))?
                };

                let (next_w, next_h) = if let Some(ref ad) = adopted {
                    let (rw, rh) = box_for_width(
                        ad,
                        ad.design_width.unwrap_or_else(default_file_width),
                        width.unwrap_or_else(default_file_width),
                    );
                    (
                        given_w.map_or(rw, |v| clamp_size_axis(v, DesignFrameKind::File, None)),
                        given_h.map_or(rh, |v| clamp_size_axis(v, DesignFrameKind::File, None)),
                    )
                } else {
                    (clamp_size_axis(w, kind, Some(SizeAxis::W)), clamp_size_axis(h, kind, Some(SizeAxis::H)))
                };

                let at = if let Some(ref anc) = anchor {
                    let mut skip = HashSet::new();
                    skip.insert(anc.id.as_str());
                    if let Some(ref ad) = adopted {
                        skip.insert(ad.id.as_str());
                    }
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
                        next_w,
                        next_h,
                        side.unwrap_or(aiden_design_core::placement::DesignBeside::Right),
                        &blockers,
                    );
                    Some((pt.x, pt.y))
                } else if let (Some(xv), Some(yv)) = (x, y) {
                    Some((xv, yv))
                } else {
                    None
                };

                let others: Vec<Value> = same_file
                    .iter()
                    .filter(|e| adopted.as_ref().is_none_or(|ad| e.id != ad.id))
                    .take(10)
                    .map(|e| {
                        let mut m = Map::new();
                        m.insert("id".to_owned(), Value::String(e.id.clone()));
                        if e.page_id != page_id {
                            let pname = doc
                                .pages
                                .iter()
                                .find(|pg| pg.id == e.page_id)
                                .map(|pg| pg.name.clone())
                                .unwrap_or_else(|| e.page_id.clone());
                            m.insert("page".to_owned(), Value::String(pname));
                        }
                        Value::Object(m)
                    })
                    .collect();

                let declared_ref = declared.as_ref().map(|(fp, names)| (fp.as_str(), names.as_deref()));
                let style = style_patch(
                    kind,
                    look.shape,
                    &p_clone,
                    adopted.as_ref().and_then(|a| a.tweaks.as_ref()),
                    declared_ref,
                )?;

                if let Some(ad) = adopted {
                    let ad_id = ad.id.clone();
                    let ad_old_group = ad.group_id.clone();
                    let kept_group = group_id.clone().or_else(|| if anchor.is_some() { None } else { ad_old_group.clone() });
                    let build_merged = |bx: f64, by: f64, bw: f64, bh: f64, grp: Option<String>| {
                        let mut f = ad.clone();
                        f.title = title.clone();
                        f.design_width = width;
                        f.x = bx;
                        f.y = by;
                        f.w = bw;
                        f.h = bh;
                        f.group_id = grp;
                        apply_style(&mut f, &style);
                        f
                    };

                    let next_doc = if group_id.is_none() && at.is_none() {
                        let mut d = doc.clone();
                        for e in &mut d.frames {
                            if e.id == ad_id {
                                *e = build_merged(e.x, e.y, next_w, next_h, ad_old_group.clone());
                            }
                        }
                        refit_groups(&sync_connectors(&d), [kept_group.as_deref()])
                    } else {
                        let mut base = doc.clone();
                        base.frames.retain(|e| e.id != ad_id);
                        let mut frame_in = DesignFrame::new("", kind, &title, &page_id);
                        frame_in.w = next_w;
                        frame_in.h = next_h;
                        frame_in.created_by = DesignAuthor::Aiden;
                        frame_in.group_id = kept_group.clone();
                        frame_in.path = path.clone();
                        frame_in.design_width = width;
                        apply_drawn_fields(&mut frame_in, kind, &look);
                        apply_style(&mut frame_in, &style);
                        let cv = canvas_view(&base, Some(view), None, Some(&page_id));
                        let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                        let ad_id_c = ad_id.clone();
                        let mut placed_doc = match place_frame(
                            &base,
                            PlaceFrameInput { frame: frame_in, x: at.map(|p| p.0), y: at.map(|p| p.1) },
                            view_box,
                            move || ad_id_c.clone(),
                        ) {
                            PlaceFrameResult::Placed { doc: d, .. } => d,
                            PlaceFrameResult::Limit => {
                                return Err(ToolErr::new(format!(
                                    "The canvas is full ({} frames, {} on a page). Remove a frame first.",
                                    DesignCanvasLimits::FRAMES,
                                    DesignCanvasLimits::FRAMES_PER_PAGE
                                )));
                            }
                        };
                        for e in &mut placed_doc.frames {
                            if e.id == ad_id {
                                *e = build_merged(e.x, e.y, e.w, e.h, e.group_id.clone());
                            }
                        }
                        refit_groups(&sync_connectors(&placed_doc), [ad_old_group.as_deref(), kept_group.as_deref()])
                    };

                    let summary = next_doc.frames.iter().find(|e| e.id == ad_id).map(|f| summarize_frame(f, 0, 0));
                    let pstr = path.as_deref().unwrap_or("");
                    let mut val = Map::new();
                    val.insert("status".to_owned(), Value::String("placed".to_owned()));
                    val.insert("placed".to_owned(), Value::String("reused".to_owned()));
                    val.insert(
                        "note".to_owned(),
                        Value::String(format!(
                            "{pstr} was already on this page, so its frame \"{ad_id}\" was reused instead of adding a copy. Pass duplicate: true for a second frame."
                        )),
                    );
                    val.insert("units".to_owned(), Value::String("canvas".to_owned()));
                    if !others.is_empty() {
                        val.insert("otherFrames".to_owned(), Value::Array(others));
                    }
                    val.insert("frame".to_owned(), serde_json::to_value(summary).unwrap_or(Value::Null));
                    return Ok(EditOutcome::simple(next_doc, Value::Object(val)));
                }

                let mut frame = DesignFrame::new("", kind, &title, &page_id);
                frame.w = w;
                frame.h = h;
                frame.created_by = DesignAuthor::Aiden;
                frame.group_id = group_id.clone();
                frame.path = path.clone();
                frame.design_width = width;
                frame.arrow = arrow;
                apply_drawn_fields(&mut frame, kind, &look);
                apply_style(&mut frame, &style);
                let (px, py) = if let Some(ref e) = ends {
                    frame.ends = Some(e.clone());
                    (Some(e[0].x), Some(e[0].y))
                } else if let Some((ax, ay)) = at {
                    (Some(ax), Some(ay))
                } else {
                    (None, None)
                };

                let cv = canvas_view(doc, Some(view), None, Some(&page_id));
                let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                let id_clone = id.clone();
                let placed = match place_frame(doc, PlaceFrameInput { frame, x: px, y: py }, view_box, move || {
                    id_clone.clone()
                }) {
                    PlaceFrameResult::Placed { doc: d, .. } => d,
                    PlaceFrameResult::Limit => {
                        return Err(ToolErr::new(format!(
                            "The canvas is full ({} frames, {} on a page). Remove a frame first.",
                            DesignCanvasLimits::FRAMES,
                            DesignCanvasLimits::FRAMES_PER_PAGE
                        )));
                    }
                };
                let placed_doc = refit_groups(&placed, [group_id.as_deref()]);
                let summary = placed_doc.frames.iter().find(|e| e.id == id).map(|f| summarize_frame(f, 0, 0));

                let mut val = Map::new();
                val.insert("status".to_owned(), Value::String("placed".to_owned()));
                if kind == DesignFrameKind::File && !others.is_empty() {
                    let elsewhere = on_this_page.is_empty();
                    let pstr = path.as_deref().unwrap_or("");
                    val.insert("placed".to_owned(), Value::String("copy".to_owned()));
                    val.insert(
                        "note".to_owned(),
                        Value::String(if elsewhere {
                            format!("{pstr} is also on another canvas page; this is a new frame on this one.")
                        } else {
                            format!("This is a second frame for {pstr}, beside the one already on this page.")
                        }),
                    );
                    val.insert("otherFrames".to_owned(), Value::Array(others));
                } else if kind == DesignFrameKind::File {
                    val.insert("placed".to_owned(), Value::String("new".to_owned()));
                }
                val.insert("units".to_owned(), Value::String("canvas".to_owned()));
                val.insert("frame".to_owned(), serde_json::to_value(summary).unwrap_or(Value::Null));
                Ok(EditOutcome::simple(placed_doc, Value::Object(val)))
            },
            None,
        )
        .await?;
    Ok(ToolValue::Json(answer))
}

/// `canvas_update_frame` handler.
pub(crate) async fn exec_canvas_update_frame(
    ctx: Arc<ToolContext>,
    raw: Value,
    _signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let apps_on = ctx.apps_on;

    let color_scheme = if apps_on && given_val(p.get("colorScheme")) {
        match p.get("colorScheme").and_then(Value::as_str) {
            Some("light") => Some(DesignColorScheme::Light),
            Some("dark") => Some(DesignColorScheme::Dark),
            _ => return Err(Ok(ToolErr::new("colorScheme must be \"light\" or \"dark\"."))),
        }
    } else {
        None
    };

    let present = |key: &str| apps_on && given_val(p.get(key));
    let app_route_to = if present("route") { Some(app_route_arg(p.get("route")).map_err(Ok)?) } else { None };
    let app_width =
        if present("width") { Some(app_viewport_side_arg(p.get("width"), "width").map_err(Ok)?) } else { None };
    let app_height =
        if present("height") { Some(app_viewport_side_arg(p.get("height"), "height").map_err(Ok)?) } else { None };
    let app_preset = if present("device") { app_device_arg(p.get("device")).map_err(Ok)? } else { None };
    let clear_label = apps_on && p.get("label").and_then(Value::as_str) == Some("");
    let app_label_to = if present("label") && !clear_label { app_label_arg(p.get("label")).map_err(Ok)? } else { None };
    let viewport_change = app_width.is_some() || app_height.is_some() || app_preset.is_some();
    if viewport_change && (p.contains_key("w") || p.contains_key("h")) {
        return Err(Ok(ToolErr::new("Change the frame's size or its viewport, not both in one call.")));
    }

    let x = optional_number(p.get("x"), "x").map_err(Ok)?;
    let y = optional_number(p.get("y"), "y").map_err(Ok)?;
    let w = optional_number(p.get("w"), "w").map_err(Ok)?;
    let h = optional_number(p.get("h"), "h").map_err(Ok)?;
    let width = design_width_arg(p.get("designWidth")).map_err(Ok)?;
    let title = if p.contains_key("title") {
        Some(text_arg(p.get("title"), "title", DesignCanvasLimits::TITLE_CHARS).map_err(Ok)?)
    } else {
        None
    };
    let clear_fill = p.get("fill").and_then(Value::as_str) == Some("none");
    let fill = if clear_fill { None } else { color_arg(p.get("fill"), "fill").map_err(Ok)? };
    let outline = color_arg(p.get("color"), "color").map_err(Ok)?;
    let size = text_size_arg(p.get("size")).map_err(Ok)?;
    let hidden = optional_boolean(p.get("hidden"), "hidden").map_err(Ok)?;
    let locked = optional_boolean(p.get("locked"), "locked").map_err(Ok)?;
    let ready_for_dev = optional_boolean(p.get("readyForDev"), "readyForDev").map_err(Ok)?;

    let layer = match p.get("layer") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if matches!(s.as_str(), "front" | "back" | "forward" | "backward") => Some(s.clone()),
        _ => return Err(Ok(ToolErr::new("layer must be \"front\", \"back\", \"forward\" or \"backward\"."))),
    };
    let above_id = p.get("aboveFrameId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let below_id = p.get("belowFrameId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let layer_opts = usize::from(layer.is_some()) + usize::from(above_id.is_some()) + usize::from(below_id.is_some());
    if layer_opts > 1 {
        return Err(Ok(ToolErr::new("Pass only one of layer, aboveFrameId and belowFrameId.")));
    }

    let declared: Option<(String, Option<Vec<String>>)> = if has_tweak_values(p.get("tweaks")) {
        let (current, view, _) = ctx.read().await?;
        p.get("id")
            .and_then(Value::as_str)
            .and_then(|id_str| design_frame_by_id_or_path(&current, Some(id_str), Some(&view.page_id)))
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

    let p_clone = p.clone();
    let ctx_c = Arc::clone(&ctx);
    let now_iso = ctx.now_iso();
    let chat_id = ctx.deps.chat_id.clone();

    let answer = ctx
        .edit(
            move |doc, view| {
                let frame = ctx_c.frame_in(doc, p_clone.get("id"), &view.page_id)?;
                if frame.locked == Some(true) && locked != Some(false) {
                    return Err(ToolErr::new(LOCKED_MESSAGE));
                }
                if ready_for_dev.is_some() && !can_mark_ready_for_dev(frame.kind) {
                    return Err(ToolErr::new("Only an app, component card, or file frame can be marked ready for dev."));
                }
                let worded = matches!(frame.kind, DesignFrameKind::Note | DesignFrameKind::Text | DesignFrameKind::Shape);
                if p_clone.contains_key("text") && !worded {
                    return Err(ToolErr::new("Only a note, a text item or a shape has text."));
                }
                if width.is_some() && frame.kind != DesignFrameKind::File {
                    return Err(ToolErr::new("Only a file frame has a design width."));
                }
                if color_scheme.is_some() && frame.kind != DesignFrameKind::App && frame.kind != DesignFrameKind::Component {
                    return Err(ToolErr::new("Only a live app frame has a colorScheme."));
                }
                if frame.kind != DesignFrameKind::App && app_route_to.is_some() {
                    return Err(ToolErr::new("Only a live app frame has a route."));
                }
                if frame.kind != DesignFrameKind::App
                    && frame.kind != DesignFrameKind::Component
                    && (viewport_change || app_label_to.is_some() || clear_label)
                {
                    return Err(ToolErr::new(
                        "Only a live app or component card frame has a viewport, a device or a label.",
                    ));
                }
                if (fill.is_some() || clear_fill) && !takes_fill(frame.kind) {
                    return Err(ToolErr::new("Only a shape, a note or an artboard (kind frame) has a fill."));
                }
                if outline.is_some()
                    && !matches!(
                        frame.kind,
                        DesignFrameKind::Shape
                            | DesignFrameKind::Text
                            | DesignFrameKind::Note
                            | DesignFrameKind::Connector
                            | DesignFrameKind::Stroke
                    )
                {
                    return Err(ToolErr::new("Only a shape, text, note, connector or drawing has a color."));
                }
                if size.is_some() && frame.kind != DesignFrameKind::Text && frame.kind != DesignFrameKind::Note {
                    return Err(ToolErr::new("Only a text item or a note has a size."));
                }
                let connector = frame.kind == DesignFrameKind::Connector;
                if !connector
                    && (p_clone.contains_key("from") || p_clone.contains_key("to") || p_clone.contains_key("arrow"))
                {
                    return Err(ToolErr::new("Only a connector has from, to and arrow."));
                }
                if connector && (w.is_some() || h.is_some()) {
                    return Err(ToolErr::new("A connector's size follows its ends; move them with from and to."));
                }
                let declared_ref = declared.as_ref().map(|(fp, names)| (fp.as_str(), names.as_deref()));
                let style = style_patch(frame.kind, frame.shape, &p_clone, frame.tweaks.as_ref(), declared_ref)?;

                let target_page = match p_clone.get("page") {
                    Some(v) if !v.is_null() && v.as_str() != Some("") => page_of(doc, Some(v), &view.page_id)?,
                    _ => frame.page_id.clone(),
                };
                let moving_page = target_page != frame.page_id;
                let container_members: Vec<&DesignFrame> = if is_design_container(frame.kind) {
                    doc.frames
                        .iter()
                        .filter(|e| e.group_id.as_deref() == Some(frame.id.as_str()) && e.page_id == frame.page_id)
                        .collect()
                } else {
                    Vec::new()
                };
                let will_translate = is_design_container(frame.kind)
                    && (x.is_some_and(|xv| clamp_coord(xv) != frame.x) || y.is_some_and(|yv| clamp_coord(yv) != frame.y));
                if (will_translate || moving_page)
                    && let Some(locked_m) = container_members.iter().find(|e| e.locked == Some(true))
                {
                    let ml = if locked_m.title.is_empty() { &locked_m.id } else { &locked_m.title };
                    let fl = if frame.title.is_empty() { &frame.id } else { &frame.title };
                    let qm = serde_json::to_string(ml).unwrap_or_else(|_| format!("\"{ml}\""));
                    let qf = serde_json::to_string(fl).unwrap_or_else(|_| format!("\"{fl}\""));
                    return Err(ToolErr::new(format!("{qm} inside {qf} is locked; unlock or ungroup it first.")));
                }
                if moving_page {
                    let on_target = doc.frames.iter().filter(|e| e.page_id == target_page).count();
                    if on_target + 1 + container_members.len() > DesignCanvasLimits::FRAMES_PER_PAGE {
                        return Err(ToolErr::new(format!(
                            "That page is full ({} frames).",
                            DesignCanvasLimits::FRAMES_PER_PAGE
                        )));
                    }
                }
                let base_doc = if moving_page {
                    let moved = move_frames_to_page(doc, &[frame.id.as_str()], &target_page);
                    if let Some(kept_id) = moved.kept.first()
                        && let Some(ks) = doc.frames.iter().find(|e| e.id == *kept_id)
                    {
                        return Err(ToolErr::new(format!(
                            "That page already has a Styles frame for {}.",
                            ks.app_root.as_deref().unwrap_or(".")
                        )));
                    }
                    moved.doc
                } else {
                    doc.clone()
                };
                let current = base_doc
                    .frames
                    .iter()
                    .find(|e| e.id == frame.id)
                    .cloned()
                    .ok_or_else(|| ToolErr::new("Frame disappeared during update."))?;
                let mut next = current.clone();
                if let Some(ref t) = title {
                    next.title = t.clone();
                }
                if let Some(ts) = p_clone.get("text").and_then(Value::as_str) {
                    next.text = Some(slice_chars(ts, DesignCanvasLimits::NOTE_CHARS));
                }
                if !connector {
                    if let Some(xv) = x {
                        next.x = clamp_coord(xv);
                    }
                    if let Some(yv) = y {
                        next.y = clamp_coord(yv);
                    }
                }
                if let Some(dw) = width {
                    let (bw, bh) = box_for_width(&current, current.design_width.unwrap_or_else(default_file_width), dw);
                    next.w = bw;
                    next.h = bh;
                    next.design_width = Some(dw);
                }
                if let Some(wv) = w {
                    next.w = clamp_size_axis(wv, current.kind, Some(SizeAxis::W));
                }
                if let Some(hv) = h {
                    next.h = clamp_size_axis(hv, current.kind, Some(SizeAxis::H));
                }
                if let Some(fl) = fill {
                    next.fill = Some(fl);
                }
                if clear_fill {
                    next.fill = None;
                }
                if let Some(c) = outline {
                    next.color = Some(c);
                }
                if let Some(sz) = size {
                    next.size = Some(sz);
                }
                if let Some(hid) = hidden {
                    next.hidden = hid.then_some(true);
                }
                if let Some(lck) = locked {
                    next.locked = lck.then_some(true);
                }

                if matches!(current.kind, DesignFrameKind::App | DesignFrameKind::Component) && (w.is_some() || h.is_some()) {
                    let default_vp = default_viewport_for(current.kind);
                    let scale = app_resize_scale(current.viewport, w, h, DesignCanvasLimits::MAX_SIZE as i64);
                    let (bw, bh) = app_frame_box(current.viewport.unwrap_or(default_vp), scale);
                    next.scale = Some(scale);
                    next.w = bw as f64;
                    next.h = bh as f64;
                }
                if let Some(cs) = color_scheme {
                    next.color_scheme = Some(cs);
                }
                if matches!(current.kind, DesignFrameKind::App | DesignFrameKind::Component) && viewport_change {
                    let own = current.viewport.unwrap_or_else(|| default_viewport_for(current.kind));
                    let viewport = AppViewport {
                        width: app_width.or_else(|| app_preset.map(|d| d.width)).unwrap_or(own.width),
                        height: app_height.or_else(|| app_preset.map(|d| d.height)).unwrap_or(own.height),
                    };
                    let upd = with_app_viewport(current.scale, viewport, DesignCanvasLimits::MAX_SIZE as i64);
                    next.viewport = Some(upd.viewport);
                    next.scale = Some(upd.scale);
                    next.w = upd.w as f64;
                    next.h = upd.h as f64;
                }
                if current.kind == DesignFrameKind::App
                    && let Some(ref rt) = app_route_to
                {
                    if title.is_none() && current.route.as_deref() == Some(current.title.as_str()) {
                        next.title = slice_chars(rt, DesignCanvasLimits::TITLE_CHARS);
                    }
                    next.route = Some(rt.clone());
                }
                if let Some(ref lbl) = app_label_to {
                    next.label = Some(lbl.clone());
                }
                if clear_label {
                    next.label = None;
                }
                apply_style(&mut next, &style);

                if connector {
                    let dx = x.map_or(0.0, |xv| clamp_coord(xv) - current.x);
                    let dy = y.map_or(0.0, |yv| clamp_coord(yv) - current.y);
                    next = translate_connector(&next, dx, dy);
                    let cur_ends = next.ends.clone().unwrap_or([
                        aiden_design_core::schema::DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: None, side: None },
                        aiden_design_core::schema::DesignConnectorEnd { x: 0.0, y: 0.0, frame_id: None, side: None },
                    ]);
                    let vis_base = ctx_c.visible(&base_doc);
                    let from = if p_clone.contains_key("from") {
                        end_of(&vis_base, p_clone.get("from"), "from", &current.page_id, Some(&current.id))?
                    } else {
                        cur_ends[0].clone()
                    };
                    let to = if p_clone.contains_key("to") {
                        end_of(&vis_base, p_clone.get("to"), "to", &current.page_id, Some(&current.id))?
                    } else {
                        cur_ends[1].clone()
                    };
                    if from.frame_id.is_some() && from.frame_id == to.frame_id {
                        return Err(ToolErr::new("A connector joins two different frames, or a frame and a point."));
                    }
                    next.ends = Some([from, to]);
                    if p_clone.contains_key("arrow") {
                        next.arrow = arrow_of(p_clone.get("arrow"))?;
                    }
                }

                if p_clone.contains_key("groupId") {
                    if is_design_container(current.kind) {
                        return Err(ToolErr::new("A group or frame (artboard) cannot be put inside another."));
                    }
                    let gid = group_of(&base_doc, p_clone.get("groupId"), &current.page_id, current.group_id.as_deref())?;
                    next.group_id = gid;
                }
                if ready_for_dev == Some(true) {
                    next.ready_for_dev = Some(create_ready_for_dev(&next, DesignAuthor::Aiden, now_iso.clone()));
                } else if ready_for_dev == Some(false) {
                    next.ready_for_dev = None;
                }

                let dx = if is_design_container(current.kind) { next.x - current.x } else { 0.0 };
                let dy = if is_design_container(current.kind) { next.y - current.y } else { 0.0 };
                let mut frames: Vec<DesignFrame> = base_doc
                    .frames
                    .iter()
                    .map(|e| {
                        if e.id == current.id {
                            let mut tmp = next.clone();
                            tmp.x = current.x;
                            tmp.y = current.y;
                            tmp
                        } else {
                            e.clone()
                        }
                    })
                    .collect();
                frames = translate_frames(&frames, &current.id, dx, dy, &HashSet::new());
                for e in &mut frames {
                    if e.id == current.id {
                        *e = next.clone();
                    }
                }
                let mut updated_doc = base_doc.clone();
                updated_doc.frames = frames;
                updated_doc = refit_groups(&sync_connectors(&updated_doc), [frame.group_id.as_deref(), next.group_id.as_deref()]);

                if layer_opts == 1 {
                    if let Some(sibling_id) = above_id.as_ref().or(below_id.as_ref()) {
                        let target = ctx_c.frame_in(&updated_doc, Some(&Value::String(sibling_id.clone())), &view.page_id)?;
                        let cur_now = updated_doc
                            .frames
                            .iter()
                            .find(|e| e.id == frame.id)
                            .ok_or_else(|| ToolErr::new("Frame missing."))?;
                        if target.id == cur_now.id
                            || target.page_id != cur_now.page_id
                            || target.group_id != cur_now.group_id
                            || is_design_container(target.kind) != is_design_container(cur_now.kind)
                        {
                            return Err(ToolErr::new(
                                "aboveFrameId and belowFrameId must name a sibling: another frame in the same group (or none) on the same page, and a group or artboard only beside another.",
                            ));
                        }
                        let place = if above_id.is_some() { DesignLayerPlace::Above } else { DesignLayerPlace::Below };
                        updated_doc = reorder_layer(&updated_doc, &frame.id, &target.id, place);
                    } else if let Some(ref l) = layer {
                        updated_doc = match l.as_str() {
                            "front" => bring_layer_to_front(&updated_doc, &frame.id),
                            "back" => send_layer_to_back(&updated_doc, &frame.id),
                            "forward" => step_layer(&updated_doc, &frame.id, DesignLayerDirection::Forward),
                            "backward" => step_layer(&updated_doc, &frame.id, DesignLayerDirection::Backward),
                            _ => updated_doc,
                        };
                    }
                }

                let updated = updated_doc
                    .frames
                    .iter()
                    .find(|e| e.id == frame.id)
                    .ok_or_else(|| ToolErr::new("Updated frame missing."))?;
                let open = updated_doc
                    .comments
                    .iter()
                    .filter(|c| {
                        c.frame_id.as_deref() == Some(updated.id.as_str())
                            && c.chat_id.as_deref() == Some(chat_id.as_str())
                            && c.state == DesignCommentState::Open
                    })
                    .count();
                let unresolved = updated_doc
                    .comments
                    .iter()
                    .filter(|c| {
                        c.frame_id.as_deref() == Some(updated.id.as_str())
                            && c.chat_id.as_deref() == Some(chat_id.as_str())
                            && c.state != DesignCommentState::Resolved
                    })
                    .count();
                let summary = summarize_frame(updated, open, unresolved);
                Ok(EditOutcome::simple(
                    updated_doc,
                    json!({ "status": "updated", "units": "canvas", "frame": summary }),
                ))
            },
            None,
        )
        .await?;
    Ok(ToolValue::Json(answer))
}

/// `canvas_remove_frame` handler.
pub(crate) async fn exec_canvas_remove_frame(
    ctx: Arc<ToolContext>,
    raw: Value,
    _signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let ctx_c = Arc::clone(&ctx);
    let force = p.get("force").and_then(Value::as_bool) == Some(true)
        || p.get("confirm").and_then(Value::as_bool) == Some(true);
    let id_val = p.get("id").cloned();

    let answer = ctx
        .edit(
            move |doc, view| {
                let frame = ctx_c.frame_in(doc, id_val.as_ref(), &view.page_id)?;
                if frame.locked == Some(true) {
                    return Err(ToolErr::new(
                        "That frame is locked, so it cannot be removed. The person can unlock it first.",
                    ));
                }
                if frame.created_by == DesignAuthor::Person && !force {
                    return Err(ToolErr::new(
                        "The person added this frame. Remove it only if they asked you to delete it, and then pass force: true.",
                    ));
                }
                let mut next = doc.clone();
                next.frames.retain(|e| e.id != frame.id);
                for e in &mut next.frames {
                    if e.group_id.as_deref() == Some(frame.id.as_str()) {
                        e.group_id = None;
                    }
                }
                let removed_set = HashSet::from([frame.id.clone()]);
                next.comments = comments_without_frames(&doc.comments, &removed_set);
                let next = refit_groups(&sync_connectors(&next), [frame.group_id.as_deref()]);
                let mut val = Map::new();
                val.insert("status".to_owned(), Value::String("removed".to_owned()));
                val.insert("id".to_owned(), Value::String(frame.id));
                if frame.created_by == DesignAuthor::Person {
                    val.insert("personFrame".to_owned(), Value::Bool(true));
                }
                Ok(EditOutcome::simple(next, Value::Object(val)))
            },
            None,
        )
        .await?;
    Ok(ToolValue::Json(answer))
}
