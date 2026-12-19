//! `canvas_read`, `canvas_focus`, `canvas_inspect`, `design_inspect`, and `canvas_comment`
//! handlers (`main/services/design-canvas/canvas-tools.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT;
use aiden_design_core::app_frame_errors::{DESIGN_APP_ERRORS_DATA_NOTE, server_stopped_sentence};
use aiden_design_core::canvas_summary::{
    CanvasFrameSummary, DescribeCanvasOptions, canvas_read_cursor_page, describe_canvas, parse_canvas_read_cursor,
};
use aiden_design_core::comments::{reply_to_comment, resolve_comment};
use aiden_design_core::component_frame::component_card_path;
use aiden_design_core::design_app::DesignAppPhase;
use aiden_design_core::measures::{DESIGN_MEASURES_DATA_NOTE, measures_on_page};
use aiden_design_core::schema::{
    DesignCanvas, DesignCanvasLimits, DesignCommentState, DesignFrame, DesignFrameKind, design_page_path,
    frame_showing_design_page, frames_on_page,
};
use serde_json::{Map, Value, json};

use crate::canvas_tools::tools::inspect_format::{
    APP_INSPECT_LIMITS, format_design_inspect_answer, read_app_inspect_args,
};
use crate::canvas_tools::tools::{
    AbortToken, CanvasToolExecError, EditOutcome, InspectAppInput, ToolContext, ToolErr, ToolImage, ToolValue, obj_of,
    optional_boolean, optional_number, page_of, text_arg,
};

fn own_comments(doc: &DesignCanvas, chat_id: &str) -> DesignCanvas {
    let mut out = doc.clone();
    out.comments.retain(|c| c.chat_id.as_deref() == Some(chat_id));
    out
}

async fn with_app_liveness(
    ctx: &ToolContext,
    answer: &mut Map<String, Value>,
    in_view: &[CanvasFrameSummary],
    outside_frames: &[CanvasFrameSummary],
    workspace_id: &str,
) {
    let has_app = in_view.iter().chain(outside_frames.iter()).any(|f| f.kind == DesignFrameKind::App);
    let has_component = in_view.iter().chain(outside_frames.iter()).any(|f| f.kind == DesignFrameKind::Component);
    if !ctx.apps_on || (!has_app && !has_component) {
        return;
    }

    let app_snapshot = if has_app {
        if let Some(ref apps) = ctx.deps.apps { Some(apps.snapshot(workspace_id).await) } else { None }
    } else {
        None
    };
    let board_snapshot = if has_component {
        if let Some(ref boards) = ctx.deps.boards { Some(boards.snapshot(workspace_id).await) } else { None }
    } else {
        None
    };

    let mut running_apps: HashSet<String> = HashSet::new();
    let mut crashed_apps: HashMap<String, (Option<i32>, Option<String>)> = HashMap::new();
    if let Some(ref snap) = app_snapshot {
        for app in &snap.apps {
            if app.phase == DesignAppPhase::Running {
                running_apps.insert(app.app_root.clone());
            } else if app.phase == DesignAppPhase::Crashed {
                crashed_apps.insert(app.app_root.clone(), (app.exit_code, app.signal.clone()));
            }
        }
    }

    let mut running_boards: HashSet<String> = HashSet::new();
    let mut crashed_boards: HashMap<String, Option<i32>> = HashMap::new();
    if let Some(ref snap) = board_snapshot {
        for b in &snap.boards {
            if b.phase == DesignAppPhase::Running {
                running_boards.insert(b.app_root.clone());
            } else if b.phase == DesignAppPhase::Crashed {
                crashed_boards.insert(b.app_root.clone(), b.exit_code);
            }
        }
    }

    let mut from_pages = false;
    let mark_list = |items: &[CanvasFrameSummary], from_pages_flag: &mut bool| -> Vec<Value> {
        items
            .iter()
            .map(|frame| {
                let mut val = serde_json::to_value(frame).unwrap_or(Value::Null);
                if frame.kind != DesignFrameKind::App && frame.kind != DesignFrameKind::Component {
                    return val;
                }
                let Some(obj) = val.as_object_mut() else {
                    return val;
                };
                let is_live = if frame.kind == DesignFrameKind::Component {
                    frame.app_root.as_deref().is_some_and(|r| running_boards.contains(r))
                } else {
                    frame.app_root.as_deref().is_some_and(|r| running_apps.contains(r))
                };
                obj.insert("live".to_owned(), Value::Bool(is_live));

                if let Some(ref blocked_fn) = ctx.deps.blocked_for {
                    let count = blocked_fn(&frame.id);
                    if count > 0 {
                        obj.insert("blocked".to_owned(), json!(count));
                    }
                }

                let error_val: Option<Value> = if frame.kind == DesignFrameKind::Component {
                    if let Some(code) = frame.app_root.as_deref().and_then(|r| crashed_boards.get(r)) {
                        let msg = match code {
                            Some(c) => format!("The component board server stopped (exit code {c})."),
                            None => "The component board server stopped.".to_owned(),
                        };
                        Some(json!({ "origin": "server", "message": msg }))
                    } else if let (Some(fe), Some(file), Some(exp)) =
                        (ctx.deps.frame_errors.as_ref(), frame.component_file.as_deref(), frame.export_name.as_deref())
                    {
                        let card_route = component_card_path(file, exp);
                        fe.error_for(workspace_id, &frame.id, Some(&card_route)).map(|stored| {
                            let mut err_obj = Map::new();
                            err_obj.insert("origin".to_owned(), Value::String(stored.origin));
                            err_obj.insert("message".to_owned(), Value::String(stored.message));
                            if let Some(src) = stored.source {
                                err_obj.insert("source".to_owned(), Value::String(src));
                            }
                            if let Some(more) = stored.more
                                && more > 0
                            {
                                err_obj.insert("more".to_owned(), json!(more));
                            }
                            Value::Object(err_obj)
                        })
                    } else {
                        None
                    }
                } else if let Some((code, sig)) = frame.app_root.as_deref().and_then(|r| crashed_apps.get(r)) {
                    let msg = server_stopped_sentence(code.map(i64::from), sig.as_deref());
                    Some(json!({ "origin": "server", "message": msg }))
                } else if let Some(ref fe) = ctx.deps.frame_errors {
                    fe.error_for(workspace_id, &frame.id, frame.route.as_deref()).map(|stored| {
                        let mut err_obj = Map::new();
                        err_obj.insert("origin".to_owned(), Value::String(stored.origin));
                        err_obj.insert("message".to_owned(), Value::String(stored.message));
                        if let Some(src) = stored.source {
                            err_obj.insert("source".to_owned(), Value::String(src));
                        }
                        if let Some(more) = stored.more
                            && more > 0
                        {
                            err_obj.insert("more".to_owned(), json!(more));
                        }
                        Value::Object(err_obj)
                    })
                } else {
                    None
                };

                if let Some(err) = error_val {
                    if err.get("origin").and_then(Value::as_str) != Some("server") {
                        *from_pages_flag = true;
                    }
                    obj.insert("error".to_owned(), err);
                }
                val
            })
            .collect()
    };

    let marked_in_view = mark_list(in_view, &mut from_pages);
    let marked_outside = mark_list(outside_frames, &mut from_pages);
    answer.insert("inView".to_owned(), Value::Array(marked_in_view));
    answer.insert("outsideFrames".to_owned(), Value::Array(marked_outside));
    if from_pages {
        answer.insert("aboutErrors".to_owned(), Value::String(DESIGN_APP_ERRORS_DATA_NOTE.to_owned()));
    }
}

/// `canvas_read` handler.
pub(crate) async fn exec_canvas_read(
    ctx: Arc<ToolContext>,
    raw: Value,
    signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    if p.contains_key("offset") {
        return Err(Ok(ToolErr::new(
            "canvas_read no longer takes offset. To read the frames after an answer, pass its nextCursor as cursor.",
        )));
    }
    let (shared, view, workspace_id) = ctx.read().await?;
    let doc = own_comments(&ctx.visible(&shared), &ctx.deps.chat_id);
    let cursor = match p.get("cursor") {
        None => None,
        Some(Value::String(s)) => match parse_canvas_read_cursor(s) {
            Some(c) => Some(c),
            None => {
                return Err(Ok(ToolErr::new(
                    "cursor must be the nextCursor an earlier canvas_read answer gave, copied as it is.",
                )));
            }
        },
        Some(_) => {
            return Err(Ok(ToolErr::new(
                "cursor must be the nextCursor an earlier canvas_read answer gave, copied as it is.",
            )));
        }
    };
    let named = match p.get("page") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(v) => Some(page_of(&doc, Some(v), &view.page_id).map_err(Ok)?),
    };
    let page_id = if let Some(ref c) = cursor {
        canvas_read_cursor_page(&doc, c, named.as_deref()).map_err(|e| Ok(ToolErr::new(e)))?
    } else {
        named.unwrap_or_else(|| view.page_id.clone())
    };

    if ctx.apps_on
        && let Some(ref fe) = ctx.deps.frame_errors
    {
        let app_ids: HashSet<String> =
            doc.frames.iter().filter(|f| f.kind == DesignFrameKind::App).map(|f| f.id.clone()).collect();
        fe.retain(&workspace_id, &app_ids);
    }

    let described = describe_canvas(
        &doc,
        DescribeCanvasOptions {
            page_id: Some(&page_id),
            view: None,
            chat_view: Some(&view),
            cursor: cursor.as_ref(),
            view_state: ctx.deps.view_state.as_ref(),
        },
    );
    let mut answer_map = serde_json::to_value(&described).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
    with_app_liveness(&ctx, &mut answer_map, &described.in_view, &described.outside_frames, &workspace_id).await;

    if let Some(ref dmd) = ctx.deps.design_md_line {
        let line = dmd(signal.clone()).await;
        if !line.is_empty() {
            answer_map.insert("designMd".to_owned(), Value::String(line));
        }
    }

    if ctx.deps.design_live {
        let measures = measures_on_page(&doc, &described.page.id);
        if !measures.is_empty() {
            answer_map
                .insert("measures".to_owned(), serde_json::to_value(&measures).unwrap_or(Value::Array(Vec::new())));
            answer_map.insert("aboutMeasures".to_owned(), Value::String(DESIGN_MEASURES_DATA_NOTE.to_owned()));
        }
    }

    let listed: HashSet<&str> =
        described.in_view.iter().chain(described.outside_frames.iter()).map(|f| f.id.as_str()).collect();
    let listed_refs: Vec<&DesignFrame> = doc.frames.iter().filter(|f| listed.contains(f.id.as_str())).collect();
    ctx.remember(&listed_refs);

    if p.get("snapshot").and_then(Value::as_bool) != Some(true) {
        return Ok(ToolValue::Json(Value::Object(answer_map)));
    }
    if !ctx.deps.sees_images {
        answer_map.insert("snapshot".to_owned(), Value::String("unavailable".to_owned()));
        answer_map.insert(
            "snapshotReason".to_owned(),
            Value::String(
                "This model can't see pictures, so no snapshot was taken. The frames listed here describe the page; canvas_inspect reports in words what a page frame draws."
                    .to_owned(),
            ),
        );
        return Ok(ToolValue::Json(Value::Object(answer_map)));
    }
    if described.page.id != view.page_id {
        let on_screen =
            doc.pages.iter().find(|e| e.id == view.page_id).map(|e| e.name.as_str()).unwrap_or("another page");
        answer_map.insert("snapshot".to_owned(), Value::String("unavailable".to_owned()));
        answer_map.insert(
            "snapshotReason".to_owned(),
            Value::String(format!(
                "A snapshot shows only the page on screen, which is \"{on_screen}\", not \"{}\". Call canvas_focus with page \"{}\" to bring it on screen first, or canvas_inspect for a picture of one of its page frames.",
                described.page.name, described.page.name
            )),
        );
        return Ok(ToolValue::Json(Value::Object(answer_map)));
    }
    let image = match ctx.deps.snapshot {
        Some(ref snap) => snap(signal).await,
        None => None,
    };
    match image {
        Some(img) => {
            answer_map.insert("snapshot".to_owned(), Value::String("attached".to_owned()));
            Ok(ToolValue::WithImage { value: Box::new(ToolValue::Json(Value::Object(answer_map))), image: img })
        }
        None => {
            answer_map.insert("snapshot".to_owned(), Value::String("unavailable".to_owned()));
            answer_map.insert(
                "snapshotReason".to_owned(),
                Value::String("The canvas is not on screen right now.".to_owned()),
            );
            Ok(ToolValue::Json(Value::Object(answer_map)))
        }
    }
}

/// `canvas_focus` handler.
pub(crate) async fn exec_canvas_focus(
    ctx: Arc<ToolContext>,
    raw: Value,
    _signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let raw_ids: Vec<Value> = match p.get("ids") {
        Some(Value::Array(arr)) => arr.clone(),
        _ => Vec::new(),
    };
    let (stored, view, workspace_id) = ctx.read().await?;
    let doc = ctx.visible(&stored);

    let mut shown: Vec<String> = Vec::new();
    let mut seen_shown: HashSet<String> = HashSet::new();
    for id_val in &raw_ids {
        let frame = ctx.frame_in(&doc, Some(id_val), &view.page_id).map_err(Ok)?;
        if seen_shown.insert(frame.id.clone()) {
            shown.push(frame.id);
        }
    }
    let mut frame_pages: HashSet<String> = HashSet::new();
    for id in &shown {
        if let Some(f) = doc.frames.iter().find(|e| e.id == *id) {
            frame_pages.insert(f.page_id.clone());
        }
    }
    if frame_pages.len() > 1 {
        return Err(Ok(ToolErr::new("Those frames are on different pages; show one page's frames at a time.")));
    }
    let named = match p.get("page") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(v) => Some(page_of(&doc, Some(v), &view.page_id).map_err(Ok)?),
    };
    if let Some(ref named_pid) = named
        && frame_pages.len() == 1
        && !frame_pages.contains(named_pid)
    {
        return Err(Ok(ToolErr::new(
            "Those frames are not on that page. Leave page out to show the page they are on.",
        )));
    }
    let page_id = frame_pages.into_iter().next().or_else(|| named.clone()).unwrap_or_else(|| view.page_id.clone());
    let on_page = frames_on_page(&doc, &page_id).len();
    if on_page == 0 && named.is_none() {
        return Err(Ok(ToolErr::new("This page of the canvas is empty.")));
    }
    let shown_len = shown.len();
    ctx.show_on_canvas(&workspace_id, &page_id, shown).await;
    if on_page == 0 {
        return Ok(ToolValue::Json(json!({ "status": "shown", "page": page_id, "frames": 0 })));
    }
    if ctx.deps.focus.is_none() {
        return Ok(ToolValue::Json(json!({
            "status": "unavailable",
            "reason": "No window is showing this canvas; it will open on this page.",
            "page": page_id,
        })));
    }
    let count = if shown_len > 0 { shown_len } else { on_page };
    Ok(ToolValue::Json(json!({ "status": "requested", "frames": count })))
}

/// `canvas_inspect` handler.
pub(crate) async fn exec_canvas_inspect(
    ctx: Arc<ToolContext>,
    raw: Value,
    signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let Some(ref inspect_fn) = ctx.deps.inspect else {
        return Err(Ok(ToolErr::new("Pages can't be inspected here.")));
    };
    let (doc, view, _) = ctx.read().await?;
    let frame = if let Some(fid) = p.get("frameId") {
        ctx.frame_in(&doc, Some(fid), &view.page_id).map_err(Ok)?
    } else if let Some(path_str) = p.get("path").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        let wanted = design_page_path(path_str);
        match frame_showing_design_page(&doc, &wanted, Some(&view.page_id)) {
            Some(f) => f.clone(),
            None => {
                return Err(Ok(ToolErr::new(format!(
                    "{wanted} is not on the canvas. Place it with canvas_place_frame first, or name a frameId."
                ))));
            }
        }
    } else {
        return Err(Ok(ToolErr::new("Name the page to inspect by frameId or path.")));
    };

    if frame.kind == DesignFrameKind::App {
        return Err(Ok(ToolErr::new(if ctx.deps.inspect_app.is_some() {
            "canvas_inspect draws design pages. For a live app frame, use design_inspect."
        } else {
            "canvas_inspect can't open live app frames yet."
        })));
    }
    if frame.kind != DesignFrameKind::File || frame.path.is_none() {
        return Err(Ok(ToolErr::new("Only a page (a file frame) can be inspected.")));
    }
    let top = optional_number(p.get("top"), "top").map_err(Ok)?.unwrap_or(0.0).max(0.0);
    let picture = optional_boolean(p.get("picture"), "picture").map_err(Ok)? != Some(false);
    let answer = match inspect_fn(frame.clone(), top, picture, signal.clone()).await {
        Ok(ans) => ans,
        Err(err) => {
            if signal.as_ref().is_some_and(|s| s.is_aborted()) {
                return Err(Err(err));
            }
            return Err(Ok(ToolErr::new(format!("The page could not be drawn: {err}"))));
        }
    };
    let text = format!("Frame {}. {}", frame.id, answer.text);
    match answer.image {
        Some(img) => Ok(ToolValue::WithImage { value: Box::new(ToolValue::Text(text)), image: img }),
        None => Ok(ToolValue::Text(text)),
    }
}

/// `design_inspect` handler.
pub(crate) async fn exec_design_inspect(
    ctx: Arc<ToolContext>,
    raw: Value,
    signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let Some(ref inspect_app) = ctx.deps.inspect_app else {
        return Err(Ok(ToolErr::new("design_inspect is not available here.")));
    };
    let p = obj_of(&raw);
    let (doc, view, _) = ctx.read().await?;
    let frame = ctx.frame_in(&doc, p.get("frameId"), &view.page_id).map_err(Ok)?;
    if frame.kind == DesignFrameKind::File {
        return Err(Ok(ToolErr::new("design_inspect reads live app frames. For a design page, use canvas_inspect.")));
    }
    if frame.kind != DesignFrameKind::App && frame.kind != DesignFrameKind::Component {
        return Err(Ok(ToolErr::new("design_inspect reads live app frames only.")));
    }
    let viewport = frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT);
    let args = read_app_inspect_args(&raw, viewport).map_err(|e| Ok(ToolErr::new(e)))?;
    if args.picture && args.target.is_none() && !ctx.deps.sees_images {
        return Err(Ok(ToolErr::new(
            "No picture: this model can't see images. Pass a selector or point to read computed values instead.",
        )));
    }
    let used = ctx.inspect_calls.fetch_add(1, Ordering::SeqCst) + 1;
    if used > APP_INSPECT_LIMITS.per_turn {
        return Err(Ok(ToolErr::new(format!(
            "This turn has used its {} design_inspect calls. Work from what you read, or ask the person to send another message.",
            APP_INSPECT_LIMITS.per_turn
        ))));
    }
    let Some(workspace_id) = ctx.deps.store.workspace_id_of(&ctx.deps.chat_id).await else {
        return Err(Ok(ToolErr::new("This chat has no workspace.")));
    };
    let want_picture = args.picture && ctx.deps.sees_images;
    let picture_note = if args.picture && !ctx.deps.sees_images {
        Some("No picture: this model can't see images, so this is the text report only.")
    } else {
        None
    };
    let result = inspect_app(InspectAppInput {
        workspace_id,
        frame: frame.clone(),
        target: args.target.clone(),
        limit: args.limit,
        picture: want_picture.then_some(true),
        signal,
    })
    .await
    .map_err(Err)?;

    let ok_res = match result {
        Ok(r) => r,
        Err(err_kind) => return Err(Ok(ToolErr::new(err_kind.message()))),
    };
    let text = format_design_inspect_answer(&frame, args.target.as_ref(), &ok_res, picture_note);
    if let Some(pic) = ok_res.picture {
        Ok(ToolValue::WithImage {
            value: Box::new(ToolValue::Text(text)),
            image: ToolImage { data: pic.data, mime_type: pic.mime_type },
        })
    } else {
        Ok(ToolValue::Text(text))
    }
}

/// `canvas_comment` handler.
pub(crate) async fn exec_canvas_comment(
    ctx: Arc<ToolContext>,
    raw: Value,
    _signal: Option<Arc<AbortToken>>,
) -> Result<ToolValue, Result<ToolErr, CanvasToolExecError>> {
    let p = obj_of(&raw);
    let reply = match p.get("reply") {
        None | Some(Value::Null) => None,
        Some(v) => Some(text_arg(Some(v), "reply", DesignCanvasLimits::REPLY_CHARS).map_err(Ok)?),
    };
    let resolve = optional_boolean(p.get("resolve"), "resolve").map_err(Ok)? == Some(true);
    if reply.is_none() && !resolve {
        return Err(Ok(ToolErr::new("Pass a reply, resolve: true, or both.")));
    }
    let at = ctx.now_iso();
    let comment_id = p.get("commentId").and_then(Value::as_str).map(str::to_owned);
    let chat_id = ctx.deps.chat_id.clone();

    let answer = ctx
        .edit(
            move |doc, _view| {
                let comment = comment_id
                    .as_deref()
                    .and_then(|cid| doc.comments.iter().find(|entry| entry.id == cid));
                let Some(comment) = comment else {
                    return Err(ToolErr::new(
                        "No comment on this canvas has that id. Call canvas_read for the page's open comments.",
                    ));
                };
                if comment.chat_id.as_deref() != Some(chat_id.as_str()) {
                    return Err(ToolErr::new("That comment belongs to another chat."));
                }
                if comment.state == DesignCommentState::Open {
                    return Err(ToolErr::new(if comment.reply.is_some() {
                        "The person reopened that comment after your reply, so it is their draft again until they send it. Leave it for them to send; your earlier reply stays on it."
                    } else {
                        "That comment is still the person's draft: they have not sent it to you. Reply on or resolve only comments sent with their message; leave an open one for them to send, or ask about it in your reply."
                    }));
                }
                let cid = comment.id.clone();
                let mut next = match reply.as_deref() {
                    Some(r) => reply_to_comment(doc, &cid, r, &at),
                    None => doc.clone(),
                };
                if resolve {
                    next = resolve_comment(&next, &cid, &at);
                }
                let state = next
                    .comments
                    .iter()
                    .find(|e| e.id == cid)
                    .map(|e| e.state)
                    .unwrap_or(DesignCommentState::Sent);
                let mut val = Map::new();
                val.insert("status".to_owned(), Value::String("ok".to_owned()));
                val.insert("commentId".to_owned(), Value::String(cid));
                val.insert("state".to_owned(), serde_json::to_value(state).unwrap_or(Value::String("sent".to_owned())));
                if reply.is_some() {
                    val.insert("replied".to_owned(), Value::Bool(true));
                }
                Ok(EditOutcome::simple(next, Value::Object(val)))
            },
            None,
        )
        .await?;
    Ok(ToolValue::Json(answer))
}
