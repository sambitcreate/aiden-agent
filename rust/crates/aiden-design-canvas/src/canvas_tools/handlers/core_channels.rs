//! Core `designCanvas:*` IPC handlers:
//! `get`, `save`, `clearRefused`, `view`, `view:get`, `grant`, `watch`, `pickFile`, `capture`, `copyImage`.

use std::fs;
use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_design_core::component_frame::is_component_card_key;
use aiden_design_core::schema::{
    DesignCanvasLimits, DesignCanvasParseResult, is_app_route_key, is_design_relative_path, parse_design_canvas,
};
use aiden_design_core::view::{DesignChatView, parse_design_chat_view};
use serde_json::{Map, Value, json};

use crate::canvas_tools::handlers::{
    CaptureImage, CaptureRect, CaptureWindow, DESIGN_CAPTURE_MAX_SIDE, DESIGN_COPY_IMAGE_MAX_SIDE, DesignCanvasEvent,
    DesignCanvasIpcRegistry, HandlerRuntime, PickFileOptions, UNAVAILABLE_ERR, can_frame, design_canvas_workspace_of,
};
use crate::canvas_tools::page_files::{
    DesignResolveResult, encode_design_url_path, is_path_inside, resolve_design_file,
};
use crate::canvas_tools::runtime_support::{
    BoxFuture, ChatSaveOptions, DesignCanvasSaveResult, DesignCanvasUpdated, is_workspace_artifact_workspace_id,
};

const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

const PICK_FILE_EXTS: &[&str] = &["html", "htm"];
const PICK_IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg"];

fn is_non_neg_safe_int(v: &Value) -> Option<u64> {
    if let Some(u) = v.as_u64() {
        return (u <= MAX_SAFE_INT).then_some(u);
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= MAX_SAFE_INT as f64
    {
        return Some(f as u64);
    }
    None
}

fn parse_key_list(value: Option<&Value>, pred: fn(&str) -> bool) -> Result<Vec<String>, String> {
    let Some(v) = value else {
        return Ok(Vec::new());
    };
    if v.is_null() {
        return Err("Invalid canvas save options.".to_owned());
    }
    let Some(arr) = v.as_array() else {
        return Err("Invalid canvas save options.".to_owned());
    };
    if arr.len() > DesignCanvasLimits::FRAMES {
        return Err("Invalid canvas save options.".to_owned());
    }
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(s) = entry.as_str() else {
            return Err("Invalid canvas save options.".to_owned());
        };
        if !pred(s) {
            return Err("Invalid canvas save options.".to_owned());
        }
        out.push(s.to_owned());
    }
    Ok(out)
}

struct ParsedSaveOptions {
    undone_routes: Vec<String>,
    redone_routes: Vec<String>,
    undone_cards: Vec<String>,
    workspace_id: String,
}

fn parse_save_options(options: Option<&Value>) -> Result<ParsedSaveOptions, String> {
    let Some(obj) = options.and_then(Value::as_object) else {
        return Err("Invalid canvas save options.".to_owned());
    };
    let undone_routes = parse_key_list(obj.get("undoneRoutes"), is_app_route_key)?;
    let redone_routes = parse_key_list(obj.get("redoneRoutes"), is_app_route_key)?;
    let undone_cards = parse_key_list(obj.get("undoneCards"), is_component_card_key)?;
    let Some(ws) = obj.get("workspaceId").and_then(Value::as_str) else {
        return Err("Invalid canvas save options.".to_owned());
    };
    if !is_workspace_artifact_workspace_id(ws) {
        return Err("Invalid canvas save options.".to_owned());
    }
    Ok(ParsedSaveOptions { undone_routes, redone_routes, undone_cards, workspace_id: ws.to_owned() })
}

enum ParsedViewReport {
    Unmounted,
    Report { workspace_id: String, view: DesignChatView, focus_id: u64, visible: bool },
}

fn parse_view_report(value: Option<&Value>) -> Result<ParsedViewReport, String> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return Err("Invalid canvas view.".to_owned());
    };
    if obj.len() == 1 && obj.get("mounted").and_then(Value::as_bool) == Some(false) {
        return Ok(ParsedViewReport::Unmounted);
    }
    let Some(ws) = obj.get("workspaceId").and_then(Value::as_str) else {
        return Err("Invalid canvas view.".to_owned());
    };
    if !is_workspace_artifact_workspace_id(ws) {
        return Err("Invalid canvas view.".to_owned());
    }
    let Some(focus_id) = obj.get("focusId").and_then(is_non_neg_safe_int) else {
        return Err("Invalid canvas view.".to_owned());
    };
    let Some(raw_view) = obj.get("view") else {
        return Err("Invalid canvas view.".to_owned());
    };
    let aiden_view = aiden_json::Value::from(raw_view.clone());
    let Some(view) = parse_design_chat_view(Some(&aiden_view)) else {
        return Err("Invalid canvas view.".to_owned());
    };
    let visible = match obj.get("visible") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("Invalid canvas view.".to_owned()),
    };
    Ok(ParsedViewReport::Report { workspace_id: ws.to_owned(), view, focus_id, visible })
}

fn refusal_sender_id(event: &DesignCanvasEvent) -> String {
    event.sender_id.clone().unwrap_or_else(|| "__default__".to_owned())
}

fn track_refusal_sender(
    rt: &Arc<HandlerRuntime>,
    event: &DesignCanvasEvent,
    sender: &str,
) -> Arc<dyn Fn() -> bool + Send + Sync> {
    if event.is_destroyed() {
        return Arc::new(|| false);
    }
    let epoch = {
        let guard = rt.refusal_epochs.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(sender).copied().unwrap_or(0)
    };
    if let Some(ref register_reset) = rt.deps.when_sender_resets {
        let rt_clone = Arc::clone(rt);
        let sender_owned = sender.to_owned();
        register_reset(
            event,
            "refused-workspaces",
            Box::new(move || {
                {
                    let mut guard = rt_clone.refusal_epochs.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = guard.entry(sender_owned.clone()).or_insert(0);
                    *entry += 1;
                }
                if let Some(ref refused) = rt_clone.deps.refused_workspaces {
                    refused.clear_sender(&sender_owned);
                }
            }),
        );
    }
    let rt_check = Arc::clone(rt);
    let sender_check = sender.to_owned();
    let destroyed = Arc::clone(&event.destroyed);
    Arc::new(move || {
        if destroyed.load(Ordering::SeqCst) {
            return false;
        }
        let cur =
            rt_check.refusal_epochs.lock().unwrap_or_else(|e| e.into_inner()).get(&sender_check).copied().unwrap_or(0);
        cur == epoch
    })
}

fn shrink_to(window: &dyn CaptureWindow, image: CaptureImage, max_side: u32) -> CaptureImage {
    let longest = image.width.max(image.height);
    if longest <= max_side {
        return image;
    }
    let ratio = f64::from(max_side) / f64::from(longest);
    let w = (f64::from(image.width) * ratio).round().max(1.0) as u32;
    let h = (f64::from(image.height) * ratio).round().max(1.0) as u32;
    window.resize(&image, w, h)
}

fn clamp_capture_rect(
    rect: Option<&Value>,
    window: Option<Arc<dyn CaptureWindow>>,
) -> Option<(Arc<dyn CaptureWindow>, CaptureRect)> {
    let win = window?;
    let obj = rect?.as_object()?;
    let x = obj.get("x").and_then(Value::as_f64)?;
    let y = obj.get("y").and_then(Value::as_f64)?;
    let w = obj.get("width").and_then(Value::as_f64)?;
    let h = obj.get("height").and_then(Value::as_f64)?;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
        return None;
    }
    let zoom = win.zoom_factor();
    let scale = if zoom.is_finite() && zoom > 0.0 { zoom } else { 1.0 };
    let left = x * scale;
    let top = y * scale;
    let sw = w * scale;
    let sh = h * scale;
    if sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    let (cw, ch) = win.content_size();
    let x0 = (left.floor() as i64).max(0);
    let y0 = (top.floor() as i64).max(0);
    let x1 = ((left + sw).ceil() as i64).min(i64::from(cw));
    let y1 = ((top + sh).ceil() as i64).min(i64::from(ch));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((win, CaptureRect { x: x0 as i32, y: y0 as i32, width: (x1 - x0) as i32, height: (y1 - y0) as i32 }))
}

fn pick_exts_for(kind: &str) -> &'static [&'static str] {
    if kind == "file" { PICK_FILE_EXTS } else { PICK_IMAGE_EXTS }
}

fn validate_picked_file(root: &Path, chosen: &Path, kind: &str) -> Value {
    let allowed = pick_exts_for(kind);
    let ext = chosen.extension().and_then(|s| s.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    if !allowed.contains(&ext.as_str()) {
        return json!({ "error": "unsupported" });
    }
    let (Ok(real_root), Ok(real_chosen)) = (fs::canonicalize(root), fs::canonicalize(chosen)) else {
        return json!({ "error": "outside-workspace" });
    };
    if !is_path_inside(&real_root, &real_chosen, false) {
        return json!({ "error": "outside-workspace" });
    }
    let real_ext = real_chosen.extension().and_then(|s| s.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    if !allowed.contains(&real_ext.as_str()) {
        return json!({ "error": "unsupported" });
    }
    let Ok(rel) = real_chosen.strip_prefix(&real_root) else {
        return json!({ "error": "outside-workspace" });
    };
    let relative = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if !is_design_relative_path(&relative) {
        return json!({ "error": "outside-workspace" });
    }
    match resolve_design_file(&real_root, &encode_design_url_path(&relative)) {
        DesignResolveResult::Ok { .. } => json!({ "path": relative }),
        DesignResolveResult::Err { status: 413 } => json!({ "error": "unsupported" }),
        DesignResolveResult::Err { .. } => json!({ "error": "outside-workspace" }),
    }
}

pub(crate) fn register(ipc: &DesignCanvasIpcRegistry, rt: &Arc<HandlerRuntime>) {
    // designCanvas:get
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:get",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let chat = rt.require_chat(args.first()).await?;
                    let ws = design_canvas_workspace_of(&chat);
                    let read = rt.deps.store.get(&chat.id, Some(&ws)).await.map_err(|e| e.to_string())?;
                    serde_json::to_value(read.doc).map_err(|e| e.to_string())
                })
            }),
        );
    }

    // designCanvas:view
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:view",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let parsed = parse_view_report(args.get(1))?;
                    let rt_inner = Arc::clone(&rt);
                    let cid = chat_id.clone();
                    rt.view_queues
                        .with_lock(&chat_id, move || async move {
                            match parsed {
                                ParsedViewReport::Unmounted => {
                                    rt_inner.deps.views.unmount(&cid);
                                    Ok(Value::Null)
                                }
                                ParsedViewReport::Report { workspace_id, view, focus_id, visible } => {
                                    let chat = rt_inner.require_chat(Some(&Value::String(cid))).await?;
                                    if let Some(ref register_reset) = rt_inner.deps.when_sender_resets {
                                        let views = rt_inner.deps.views.clone();
                                        register_reset(&event, "views", Box::new(move || views.unmount_all()));
                                    }
                                    if workspace_id != design_canvas_workspace_of(&chat) {
                                        return Ok(Value::Null);
                                    }
                                    let window_shown = rt_inner.deps.sender_window_shown.as_ref().map(|probe| {
                                        let views = rt_inner.deps.views.clone();
                                        probe(&event, Arc::new(move || views.window_changed()))
                                    });
                                    rt_inner
                                        .deps
                                        .views
                                        .report(&chat.id, &workspace_id, view, focus_id, visible, window_shown)
                                        .await
                                        .map_err(|e| e.to_string())?;
                                    Ok(Value::Null)
                                }
                            }
                        })
                        .await
                })
            }),
        );
    }

    // designCanvas:view:get
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:view:get",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let chat = rt.require_chat(args.first()).await?;
                    let ws = design_canvas_workspace_of(&chat);
                    let Some(kept) = rt.deps.views.kept(&chat.id, &ws).await.map_err(|e| e.to_string())? else {
                        return Ok(Value::Null);
                    };
                    let mut vps = Map::new();
                    for (k, v) in kept.viewports {
                        vps.insert(k, json!({ "x": v.x, "y": v.y, "zoom": v.zoom }));
                    }
                    Ok(json!({
                        "pageId": kept.page_id,
                        "viewport": { "x": kept.viewport.x, "y": kept.viewport.y, "zoom": kept.viewport.zoom },
                        "focusId": kept.focus_id,
                        "viewports": vps,
                    }))
                })
            }),
        );
    }

    // designCanvas:save
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:save",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let Some(base_rev) = args.get(2).and_then(is_non_neg_safe_int) else {
                        return Err("Invalid canvas revision.".to_owned());
                    };
                    let sender = refusal_sender_id(&event);
                    let sender_still_current = track_refusal_sender(&rt, &event, &sender);
                    let opts = parse_save_options(args.get(3))?;
                    let chat = rt.require_chat(args.first()).await?;
                    let workspace_id = design_canvas_workspace_of(&chat);
                    if opts.workspace_id != workspace_id {
                        if let Some(ref refused) = rt.deps.refused_workspaces {
                            refused.clear(&sender, &opts.workspace_id);
                        }
                        return Ok(json!({ "ok": false, "reason": "moved", "workspaceId": workspace_id }));
                    }
                    let raw_doc = args.get(1).cloned().unwrap_or(Value::Null);
                    let mut aiden_doc = aiden_json::Value::from(raw_doc);
                    if let Some(obj) = aiden_doc.as_object_mut() {
                        obj.insert("revision", aiden_json::Value::Number(base_rev as f64));
                    }

                    let save_res = match parse_design_canvas(&aiden_doc) {
                        DesignCanvasParseResult::Err { issues } => DesignCanvasSaveResult::Invalid { issues },
                        DesignCanvasParseResult::Ok { doc: parsed_doc, .. } => {
                            let on_committed = rt.page_ledger.as_ref().map(|ledger| {
                                let ledger = Arc::clone(ledger);
                                let ws_owned = workspace_id.clone();
                                let chat_owned = chat.id.clone();
                                let undone = opts.undone_routes.clone();
                                let redone = opts.redone_routes.clone();
                                let tracker = rt.deps.track_background_work.clone();
                                Box::new(move |committed: aiden_design_core::schema::DesignCanvas| {
                                    ledger.begin_background_reconcile();
                                    let ledger_end = Arc::clone(&ledger);
                                    let fut = Box::pin(async move {
                                        ledger_end
                                            .reconcile(&ws_owned, &chat_owned, &committed, &undone, &redone)
                                            .await;
                                        ledger_end.end_background_reconcile();
                                    });
                                    if let Some(track) = tracker {
                                        let tracked = track(fut);
                                        tokio::spawn(tracked);
                                    } else {
                                        tokio::spawn(fut);
                                    }
                                })
                                    as crate::canvas_tools::runtime_support::OnCommittedHook<'static>
                            });
                            rt.deps
                                .store
                                .save(
                                    &chat.id,
                                    &parsed_doc,
                                    base_rev,
                                    ChatSaveOptions {
                                        undone_routes: opts.undone_routes.into_iter().collect(),
                                        undone_cards: opts.undone_cards.into_iter().collect(),
                                        workspace_id: Some(workspace_id.clone()),
                                        on_committed,
                                    },
                                )
                                .await
                                .map_err(|e| e.to_string())?
                                .result
                        }
                    };

                    match save_res {
                        DesignCanvasSaveResult::Ok { revision, chat_pages, named_for } => {
                            if let Some(ref refused) = rt.deps.refused_workspaces {
                                refused.clear(&sender, &workspace_id);
                            }
                            (rt.deps.broadcast)(DesignCanvasUpdated {
                                workspace_id,
                                chat_id: chat.id,
                                revision,
                                aiden_turn: None,
                                step: None,
                            });
                            let mut obj = Map::new();
                            obj.insert("ok".to_owned(), Value::Bool(true));
                            obj.insert("revision".to_owned(), Value::from(revision));
                            if let Some(cp) = chat_pages {
                                obj.insert("chatPages".to_owned(), json!(cp));
                            }
                            if let Some(nf) = named_for {
                                obj.insert("namedFor".to_owned(), json!(nf));
                            }
                            Ok(Value::Object(obj))
                        }
                        DesignCanvasSaveResult::Conflict { doc } => {
                            let doc_val = serde_json::to_value(doc).map_err(|e| e.to_string())?;
                            Ok(json!({ "ok": false, "reason": "conflict", "doc": doc_val }))
                        }
                        DesignCanvasSaveResult::Moved { workspace_id: moved_ws } => {
                            Ok(json!({ "ok": false, "reason": "moved", "workspaceId": moved_ws }))
                        }
                        DesignCanvasSaveResult::Invalid { issues } => {
                            if let Some(ref refused) = rt.deps.refused_workspaces {
                                loop {
                                    if refused.is_move_committing(&workspace_id) {
                                        let refused_wait = refused.clone();
                                        let ws_wait = workspace_id.clone();
                                        drop(
                                            tokio::task::spawn_blocking(move || {
                                                refused_wait.wait_for_move_commit(&ws_wait);
                                            })
                                            .await,
                                        );
                                    }
                                    let Some(live_chat) = (rt.deps.get_chat)(chat.id.clone()).await else {
                                        return Ok(json!({ "ok": false, "reason": "invalid", "issues": issues }));
                                    };
                                    let live_ws = design_canvas_workspace_of(&live_chat);
                                    if live_ws != workspace_id {
                                        refused.clear(&sender, &workspace_id);
                                        return Ok(json!({ "ok": false, "reason": "moved", "workspaceId": live_ws }));
                                    }
                                    if refused.is_move_committing(&workspace_id) {
                                        continue;
                                    }
                                    if sender_still_current() {
                                        refused.mark(&sender, &workspace_id);
                                    }
                                    break;
                                }
                            }
                            Ok(json!({ "ok": false, "reason": "invalid", "issues": issues }))
                        }
                    }
                })
            }),
        );
    }

    // designCanvas:clearRefused
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:clearRefused",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let Some(ws) = args.first().and_then(Value::as_str) else {
                        return Err("Invalid workspace.".to_owned());
                    };
                    if ws.is_empty() || ws.len() > 200 {
                        return Err("Invalid workspace.".to_owned());
                    }
                    if let Some(ref refused) = rt.deps.refused_workspaces {
                        refused.clear(&refusal_sender_id(&event), ws);
                    }
                    Ok(Value::Null)
                })
            }),
        );
    }

    // designCanvas:grant
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:grant",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let chat = (rt.deps.get_chat)(chat_id).await;
                    let Some(chat) = chat.filter(|c| can_frame(Some(c))) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(root) = (rt.deps.workspace_root)(chat.clone()).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let root_str = root.to_string_lossy().into_owned();
                    let grant = rt.deps.grants.issue(&chat.id, &root_str);

                    let check_valid = {
                        let rt = Arc::clone(&rt);
                        let chat_id = chat.id.clone();
                        let ws = chat.workspace_id.clone();
                        let expected_root = root.clone();
                        move || {
                            let rt = Arc::clone(&rt);
                            let chat_id = chat_id.clone();
                            let ws = ws.clone();
                            let expected_root = expected_root.clone();
                            async move {
                                if !(rt.deps.enabled)() {
                                    return false;
                                }
                                let latest = (rt.deps.get_chat)(chat_id).await;
                                let Some(latest) = latest.filter(|c| can_frame(Some(c))) else {
                                    return false;
                                };
                                if latest.workspace_id != ws {
                                    return false;
                                }
                                (rt.deps.workspace_root)(latest).await.as_ref() == Some(&expected_root)
                            }
                        }
                    };

                    if !check_valid().await {
                        rt.deps.grants.revoke_chat(&chat.id);
                        return Ok(json!({ "error": "unavailable" }));
                    }

                    let delivered = Arc::new(AtomicBool::new(true));
                    let delivered_check = Arc::clone(&delivered);
                    let cv = check_valid.clone();
                    let v2_backup = rt
                        .deps
                        .store
                        .consume_v2_backup_notice(Some(Box::new(move || {
                            let d = Arc::clone(&delivered_check);
                            let cv = cv.clone();
                            Box::pin(async move {
                                let ok = cv().await;
                                d.store(ok, Ordering::SeqCst);
                                ok
                            }) as BoxFuture<'static, bool>
                        })))
                        .await
                        .map_err(|e| e.to_string())?;

                    if !delivered.load(Ordering::SeqCst) || (v2_backup.is_none() && !check_valid().await) {
                        rt.deps.grants.revoke_chat(&chat.id);
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    match v2_backup {
                        Some(dir) => Ok(json!({ "grant": grant, "v2BackupDir": dir })),
                        None => Ok(json!({ "grant": grant })),
                    }
                })
            }),
        );
    }

    // designCanvas:watch
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:watch",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let Some(arr) = args.get(1).and_then(Value::as_array) else {
                        return Err("Invalid design file list.".to_owned());
                    };
                    let mut paths = Vec::with_capacity(arr.len());
                    for entry in arr {
                        let Some(s) = entry.as_str() else {
                            return Err("Invalid design file list.".to_owned());
                        };
                        paths.push(s.to_owned());
                    }
                    let chat = (rt.deps.get_chat)(chat_id.clone()).await;
                    let root = if let Some(ref c) = chat
                        && can_frame(Some(c))
                    {
                        (rt.deps.workspace_root)(c.clone()).await
                    } else {
                        None
                    };
                    let Some(root) = root else {
                        rt.deps.watcher.clear(&chat_id);
                        return Ok(Value::Null);
                    };
                    rt.deps.watcher.set(&chat_id, &root, paths).await;
                    Ok(Value::Null)
                })
            }),
        );
    }

    // designCanvas:pickFile
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:pickFile",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let kind = match args.get(1).and_then(Value::as_str) {
                        Some("file") => "file",
                        Some("image") => "image",
                        _ => return Err("Invalid design file kind.".to_owned()),
                    };
                    let chat = (rt.deps.get_chat)(chat_id).await;
                    let root = if let Some(ref c) = chat
                        && can_frame(Some(c))
                    {
                        (rt.deps.workspace_root)(c.clone()).await
                    } else {
                        None
                    };
                    let Some(root) = root else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let filter_name = if kind == "file" { "Web pages" } else { "Images" };
                    let exts: Vec<String> = pick_exts_for(kind).iter().map(|s| (*s).to_owned()).collect();
                    let chosen = (rt.deps.pick_file)(
                        event,
                        PickFileOptions {
                            default_path: root.clone(),
                            kind: kind.to_owned(),
                            filters: vec![(filter_name.to_owned(), exts)],
                        },
                    )
                    .await;
                    let Some(chosen) = chosen else {
                        return Ok(json!({ "cancelled": true }));
                    };
                    let kind_owned = kind.to_owned();
                    let validated =
                        tokio::task::spawn_blocking(move || validate_picked_file(&root, &chosen, &kind_owned))
                            .await
                            .unwrap_or_else(|_| json!({ "error": "outside-workspace" }));
                    Ok(validated)
                })
            }),
        );
    }

    // designCanvas:capture
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:capture",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let Some((win, rect)) = clamp_capture_rect(args.first(), (rt.deps.window_for)(&event)) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Ok(image) = win.capture_page(rect).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if image.empty {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let image = shrink_to(win.as_ref(), image, DESIGN_CAPTURE_MAX_SIDE);
                    if image.empty {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    Ok(json!({ "dataUrl": image.data_url }))
                })
            }),
        );
    }

    // designCanvas:copyImage
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:copyImage",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let Some(ref write_clip) = rt.deps.write_clipboard_image else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if !rt.deps.app_frames.as_ref().is_some_and(|af| (af.enabled)()) {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some((win, rect)) = clamp_capture_rect(args.first(), (rt.deps.window_for)(&event)) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Ok(captured) = win.capture_page(rect).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if captured.empty {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let image = shrink_to(win.as_ref(), captured, DESIGN_COPY_IMAGE_MAX_SIDE);
                    if image.empty {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let width = image.width;
                    let height = image.height;
                    write_clip(image);
                    Ok(json!({ "ok": true, "width": width, "height": height }))
                })
            }),
        );
    }
}
