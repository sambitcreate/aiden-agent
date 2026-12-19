//! Live app-frame, component-card, Styles, element-source, error, telemetry, and snapshot IPC handlers:
//! `appFrameMount`, `appRoutes`, `placeAppRoute`, `placeComponents`, `placeStyles`, `stylesWatch`,
//! `addAppView`, `elementSource`, `appFrameError`, `pointUsed`, `driftChecked`,
//! `captureComponentSnapshot`, `cancelComponentSnapshots`.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use aiden_analytics::sanitize::count_bucket;
use aiden_core::utf16_prefix;
use aiden_design_core::app_devices::AppDevice;
use aiden_design_core::app_frame::{
    APP_DEFAULT_SCALE, APP_DEFAULT_VIEWPORT, AppViewport, app_frame_box, app_frame_name, fit_app_scale, is_app_root,
    is_app_viewport_side,
};
use aiden_design_core::app_frame_errors::parse_app_frame_error_report;
use aiden_design_core::app_routes::is_concrete_route;
use aiden_design_core::app_variants::{
    AppVariantInput, AppVariantRefusal, AppVariantStyle, place_app_variant, variant_root_of,
};
use aiden_design_core::canvas_summary::{DesignViewState, canvas_view, parse_design_view_state};
use aiden_design_core::component_frame::{
    COMPONENT_DEFAULT_VIEWPORT, ComponentFrameLimits, component_card_key, component_card_path,
    is_component_canvas_file, is_component_export_name, is_component_viewport_height, is_component_viewport_width,
};
use aiden_design_core::connectors::DesignBox;
use aiden_design_core::inspect_values::DesignInspectSourceBase;
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame};
use aiden_design_core::schema::{DesignAuthor, DesignCanvasLimits, DesignFrame, DesignFrameKind};
use serde_json::{Map, Value, json};

use crate::canvas_tools::app_labels::{design_app_label, design_picker_apps};
use crate::canvas_tools::handlers::support::{
    BeforeRenderFn, ComponentGridCardSpec, ComponentSnapshotJobInput, ComponentSnapshotVerifyStatus,
    ElementSourceRequest, ExpectPlacementOutcome, FrameErrorReportInput, FrameErrorServerKind,
    PlaceComponentCardGridInput, PlaceComponentCardGridResult, StoredFrameError, VerifyRunningFn,
    place_component_card_grid, resolve_element_source, running_app_origin_from_snapshot,
    running_board_origin_from_snapshot,
};
use crate::canvas_tools::handlers::{
    DESIGN_APP_FRAME_MOUNT_CHANNEL, DESIGN_POINT_ACTIONS, DesignCanvasEvent, DesignCanvasIpcRegistry, FocusRequest,
    HandlerComponentDiscovery, HandlerRuntime, SnapshotSenderState, UNAVAILABLE_ERR, can_frame,
    design_canvas_workspace_of, to_core_apps_snapshot,
};
use crate::canvas_tools::runtime_support::{
    BeforeWriteHook, BoxFuture, ChatUpdateOptions, DesignCanvasStoreError, DesignCanvasUpdated, DesignTurnPagesOptions,
    design_turn_pages, is_unchanged_update_err, unchanged_update_err,
};
use crate::canvas_tools::styles_frames::{PlaceStylesInput, PlaceStylesResult, place_styles_frame};

const PLACE_COMPONENTS_MAX: usize = 24;
const STYLES_WATCH_MAX_LISTED: usize = 256;
const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

fn parse_pos_safe_int(v: Option<&Value>) -> Option<u64> {
    let val = v?;
    if let Some(u) = val.as_u64() {
        return (u > 0 && u <= MAX_SAFE_INT).then_some(u);
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f >= 1.0
        && f.fract() == 0.0
        && f <= MAX_SAFE_INT as f64
    {
        return Some(f as u64);
    }
    None
}

fn parse_styles_watch_request(request: Option<&Value>) -> Option<(u64, Vec<String>)> {
    let obj = request?.as_object()?;
    let seq = parse_pos_safe_int(obj.get("seq"))?;
    let arr = obj.get("appRoots")?.as_array()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in arr.iter().take(STYLES_WATCH_MAX_LISTED) {
        if let Some(s) = entry.as_str()
            && seen.insert(s.to_owned())
        {
            out.push(s.to_owned());
        }
    }
    Some((seq, out))
}

fn parse_view_size_request(request: Option<&Value>) -> Option<(String, AppViewport, String)> {
    let obj = request?.as_object()?;
    let frame_id = obj.get("frameId")?.as_str()?;
    if frame_id.is_empty() || frame_id.len() > 128 {
        return None;
    }
    if let Some(dev_val) = obj.get("device") {
        if obj.get("width").is_some() || obj.get("height").is_some() {
            return None;
        }
        let dev = AppDevice::parse(dev_val.as_str()?)?;
        let preset = dev.preset();
        return Some((
            frame_id.to_owned(),
            AppViewport { width: preset.width, height: preset.height },
            preset.label.to_owned(),
        ));
    }
    let w_val = obj.get("width").map(|v| aiden_json::Value::from(v.clone()));
    let h_val = obj.get("height").map(|v| aiden_json::Value::from(v.clone()));
    let width = is_app_viewport_side(w_val.as_ref())?;
    let height = is_app_viewport_side(h_val.as_ref())?;
    Some((frame_id.to_owned(), AppViewport { width, height }, format!("{width} px")))
}

fn frame_route_of(frame: &DesignFrame) -> Option<String> {
    let _app_root = frame.app_root.as_deref()?;
    match frame.kind {
        DesignFrameKind::App => Some(frame.route.clone().unwrap_or_else(|| "/".to_owned())),
        DesignFrameKind::Component => {
            let (Some(cf), Some(en)) = (frame.component_file.as_deref(), frame.export_name.as_deref()) else {
                return None;
            };
            Some(component_card_path(cf, en))
        }
        _ => None,
    }
}

fn register_snapshot_sender(
    rt: &Arc<HandlerRuntime>,
    event: &DesignCanvasEvent,
) -> (u64, Arc<dyn Fn() -> bool + Send + Sync>) {
    let Some(ref sender_key) = event.sender_id else {
        return (0, Arc::new(|| true));
    };
    let (sender_id, resets) = {
        let mut map = rt.snapshot_senders.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(sender_key.clone()).or_insert_with(|| SnapshotSenderState {
            id: rt.next_snapshot_sender_id.fetch_add(1, Ordering::SeqCst),
            resets: 0,
        });
        (entry.id, entry.resets)
    };
    if let Some(ref register_reset) = rt.deps.when_sender_resets {
        let rt_r = Arc::clone(rt);
        let key_r = sender_key.clone();
        register_reset(
            event,
            "componentSnapshots",
            Box::new(move || {
                let id_to_cancel = {
                    let mut map = rt_r.snapshot_senders.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = map.get_mut(&key_r) {
                        entry.resets += 1;
                        Some(entry.id)
                    } else {
                        None
                    }
                };
                if let (Some(id), Some(queue)) =
                    (id_to_cancel, rt_r.deps.app_frames.as_ref().and_then(|af| af.component_snapshots.as_ref()))
                {
                    queue.cancel_sender(id);
                }
            }),
        );
    }
    let rt_check = Arc::clone(rt);
    let key_check = sender_key.clone();
    let same_window = Arc::new(move || {
        rt_check
            .snapshot_senders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key_check)
            .is_some_and(|e| e.resets == resets)
    });
    (sender_id, same_window)
}

fn strip_canvas_ext(filename: &str) -> &str {
    for suffix in [".canvas.tsx", ".canvas.jsx", ".canvas.TSX", ".canvas.JSX"] {
        if let Some(s) = filename.strip_suffix(suffix) {
            return s;
        }
    }
    filename
}

fn make_still_framing_fence(
    rt: &Arc<HandlerRuntime>,
    chat_id: String,
    workspace_id: String,
    outcome: Arc<Mutex<Value>>,
) -> BeforeWriteHook<'static> {
    let rt = Arc::clone(rt);
    Box::new(move || {
        Box::pin(async move {
            if !rt.still_framing(&chat_id, &workspace_id).await {
                *outcome.lock().unwrap_or_else(|e| e.into_inner()) = json!({ "error": "unavailable" });
                return Err(unchanged_update_err());
            }
            Ok(())
        }) as BoxFuture<'static, Result<(), DesignCanvasStoreError>>
    })
}

pub(crate) fn register(ipc: &DesignCanvasIpcRegistry, rt: &Arc<HandlerRuntime>) {
    // designCanvas:appFrameMount
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            DESIGN_APP_FRAME_MOUNT_CHANNEL,
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let Some(ref live) = rt.deps.app_frames else {
                        return Ok(json!({ "error": "live-off" }));
                    };
                    if !(live.enabled)() {
                        return Ok(json!({ "error": "live-off" }));
                    }
                    let chat = rt.require_chat(args.first()).await?;
                    if !can_frame(Some(&chat)) {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some(req) = args.get(1).and_then(Value::as_object) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let (Some(frame_id), Some(mount_token)) =
                        (req.get("frameId").and_then(Value::as_str), req.get("mountToken").and_then(Value::as_str))
                    else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if app_frame_name(frame_id, mount_token).is_err() {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let workspace_id = design_canvas_workspace_of(&chat);
                    let doc = rt.deps.store.get(&chat.id, Some(&workspace_id)).await.map_err(|e| e.to_string())?.doc;
                    let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(app_root) = frame.app_root.as_deref() else {
                        return Ok(json!({ "error": "unavailable" }));
                    };

                    let (origin, card_path) = match frame.kind {
                        DesignFrameKind::App => {
                            let snap = (live.apps_snapshot)(workspace_id.clone()).await;
                            let orig =
                                running_app_origin_from_snapshot(&snap, &workspace_id, app_root, &live.app_for_origin)
                                    .await;
                            (orig, None)
                        }
                        DesignFrameKind::Component => {
                            let (Some(cf), Some(en)) = (frame.component_file.as_deref(), frame.export_name.as_deref())
                            else {
                                return Ok(json!({ "error": "unavailable" }));
                            };
                            let orig = match (&live.boards_snapshot, &live.board_for_origin) {
                                (Some(bs), Some(bfo)) => {
                                    let snap = bs(workspace_id.clone()).await;
                                    running_board_origin_from_snapshot(&snap, &workspace_id, app_root, bfo).await
                                }
                                _ => None,
                            };
                            let cp = orig.as_ref().map(|_| component_card_path(cf, en));
                            (orig, cp)
                        }
                        _ => return Ok(json!({ "error": "unavailable" })),
                    };

                    let Some(origin) = origin else {
                        return Ok(json!({ "error": "app-not-running" }));
                    };
                    if let Some(ref clear) = live.clear_settled {
                        clear(origin.clone()).await;
                    }
                    if !rt.still_framing(&chat.id, &workspace_id).await {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some(registry) = (live.registry)() else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if registry.expect_placement(frame_id, mount_token, &origin) != ExpectPlacementOutcome::Ok {
                        return Ok(json!({ "error": "too-many-frames" }));
                    }
                    match card_path {
                        Some(cp) => Ok(json!({ "origin": origin, "cardPath": cp })),
                        None => Ok(json!({ "origin": origin })),
                    }
                })
            }),
        );
    }

    // designCanvas:appRoutes
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:appRoutes",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    if rt.deps.app_frames.as_ref().and_then(|af| af.app_routes.as_ref()).is_none() {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some((chat, workspace_id)) = rt.live_chat(args.first()).await? else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let raw_root = args.get(1).and_then(Value::as_object).and_then(|o| o.get("appRoot"));
                    let requested_root = match raw_root {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) if is_app_root(s) => Some(s.clone()),
                        Some(_) => return Ok(json!({ "error": "no-app" })),
                    };
                    let Some(ref live) = rt.deps.app_frames else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let snap = (live.apps_snapshot)(workspace_id.clone()).await;
                    if snap.target == "unavailable" {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    if !rt.still_framing(&chat.id, &workspace_id).await {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let core_snap = to_core_apps_snapshot(&snap);
                    let apps = design_picker_apps(&core_snap);
                    let root = match requested_root {
                        Some(r) => r,
                        None => match apps.first() {
                            Some(first) => first.app_root.clone(),
                            None => return Ok(json!({ "error": "no-app" })),
                        },
                    };
                    if !apps.iter().any(|a| a.app_root == root) {
                        return Ok(json!({ "error": "no-app" }));
                    }
                    let Some(ref routes_fn) = live.app_routes else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let list = match routes_fn(workspace_id.clone(), root.clone()).await {
                        Ok(l) => l,
                        Err(code) => {
                            let err = if code == "unavailable" { "unavailable" } else { "no-app" };
                            return Ok(json!({ "error": err }));
                        }
                    };
                    if !rt.still_framing(&chat.id, &workspace_id).await {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let apps_json: Vec<Value> =
                        apps.into_iter().map(|a| json!({ "appRoot": a.app_root, "label": a.label })).collect();
                    Ok(json!({ "apps": apps_json, "appRoot": root, "list": list }))
                })
            }),
        );
    }

    // designCanvas:placeAppRoute
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:placeAppRoute",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    if rt.deps.app_frames.as_ref().and_then(|af| af.app_routes.as_ref()).is_none() {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some((chat, workspace_id)) = rt.live_chat(args.first()).await? else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(req) = args.get(1).and_then(Value::as_object) else {
                        return Ok(json!({ "error": "bad-route" }));
                    };
                    let Some(app_root) = req.get("appRoot").and_then(Value::as_str).filter(|s| is_app_root(s)) else {
                        return Ok(json!({ "error": "unknown-root" }));
                    };
                    let Some(route) = req.get("route").and_then(Value::as_str).filter(|s| is_concrete_route(s)) else {
                        return Ok(json!({ "error": "bad-route" }));
                    };
                    let Some(ref live) = rt.deps.app_frames else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let snap = (live.apps_snapshot)(workspace_id.clone()).await;
                    if snap.target == "unavailable" {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    if !rt.still_framing(&chat.id, &workspace_id).await {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let core_snap = to_core_apps_snapshot(&snap);
                    if !design_picker_apps(&core_snap).iter().any(|a| a.app_root == app_root) {
                        return Ok(json!({ "error": "unknown-root" }));
                    }
                    let req_page_id = req
                        .get("pageId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty() && s.len() <= 128)
                        .map(str::to_owned);
                    let view_size = req.get("viewSize").and_then(|vs| {
                        let wrapped = aiden_json::Value::from(json!({ "selection": [], "viewSize": vs }));
                        parse_design_view_state(Some(&wrapped)).and_then(|s| s.view_size)
                    });
                    let pages = design_turn_pages(DesignTurnPagesOptions {
                        views: Some(rt.deps.views.clone()),
                        chat_id: chat.id.clone(),
                        message: Some(DesignViewState { page_id: req_page_id, selection: Vec::new(), view_size }),
                        prefer_kept_view: false,
                    });
                    let view_of = pages.resolver(&workspace_id).await.map_err(|e| e.to_string())?;
                    let viewport = APP_DEFAULT_VIEWPORT;
                    let scale = fit_app_scale(viewport, 0.5, DesignCanvasLimits::MAX_SIZE as i64);
                    let outcome: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({ "error": "full" })));
                    let outcome_m = Arc::clone(&outcome);
                    let rt_id = Arc::clone(&rt);
                    let app_root_owned = app_root.to_owned();
                    let route_owned = route.to_owned();

                    let fence =
                        make_still_framing_fence(&rt, chat.id.clone(), workspace_id.clone(), Arc::clone(&outcome));

                    let res = rt
                        .deps
                        .store
                        .update_try(
                            &chat.id,
                            move |doc| {
                                let view = view_of.resolve(&doc);
                                if let Some(existing) = doc.frames.iter().find(|f| {
                                    f.kind == DesignFrameKind::App
                                        && f.page_id == view.page_id
                                        && f.app_root.as_deref().unwrap_or(".") == app_root_owned
                                        && f.route.as_deref().unwrap_or("/") == route_owned
                                }) {
                                    *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                        json!({ "already": existing.id, "pageId": view.page_id });
                                    return Err(unchanged_update_err());
                                }
                                let (bw, bh) = app_frame_box(viewport, scale);
                                let title = utf16_prefix(&route_owned, DesignCanvasLimits::TITLE_CHARS).to_owned();
                                let mut frame = DesignFrame::new("", DesignFrameKind::App, title, &view.page_id);
                                frame.app_root = Some(app_root_owned);
                                frame.route = Some(route_owned);
                                frame.viewport = Some(viewport);
                                frame.scale = Some(scale);
                                frame.w = bw as f64;
                                frame.h = bh as f64;
                                frame.created_by = DesignAuthor::Person;
                                let cv = canvas_view(&doc, Some(&view), None, None);
                                let view_box =
                                    DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                                let make_id = || rt_id.new_id();
                                match place_frame(&doc, PlaceFrameInput { frame, x: None, y: None }, view_box, &make_id)
                                {
                                    PlaceFrameResult::Placed { doc: next, id } => {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "placed": id, "pageId": view.page_id });
                                        Ok(next)
                                    }
                                    PlaceFrameResult::Limit => {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "error": "full" });
                                        Err(unchanged_update_err())
                                    }
                                }
                            },
                            ChatUpdateOptions {
                                workspace_id: Some(workspace_id.clone()),
                                before_write: Some(fence),
                                by_person: false,
                            },
                        )
                        .await;

                    match res {
                        Ok(read) => {
                            (rt.deps.broadcast)(DesignCanvasUpdated {
                                workspace_id: workspace_id.clone(),
                                chat_id: chat.id.clone(),
                                revision: read.doc.revision,
                                aiden_turn: None,
                                step: Some(format!("add-app-route:{}", read.doc.revision)),
                            });
                        }
                        Err(err) if is_unchanged_update_err(&err) => {}
                        Err(err) => return Err(err.to_string()),
                    }

                    let result = outcome.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let placed_id = result.get("placed").and_then(Value::as_str).map(str::to_owned);
                    let focus_frame_id =
                        placed_id.clone().or_else(|| result.get("already").and_then(Value::as_str).map(str::to_owned));
                    if let (Some(fid), Some(pid)) =
                        (focus_frame_id, result.get("pageId").and_then(Value::as_str).map(str::to_owned))
                        && rt.still_framing(&chat.id, &workspace_id).await
                    {
                        let rt_f = Arc::clone(&rt);
                        let cid_f = chat.id.clone();
                        let ws_f = workspace_id.clone();
                        if let Ok(Some(focus_id)) = pages
                            .show(
                                &workspace_id,
                                &pid,
                                Some(Box::new(move || {
                                    Box::pin(async move { rt_f.still_framing(&cid_f, &ws_f).await })
                                        as BoxFuture<'static, bool>
                                })),
                            )
                            .await
                            && rt.still_framing(&chat.id, &workspace_id).await
                            && let Some(ref send_focus) = rt.deps.send_focus
                        {
                            send_focus(
                                &event,
                                FocusRequest {
                                    chat_id: chat.id.clone(),
                                    page_id: pid,
                                    frame_ids: vec![fid],
                                    focus_id: Some(focus_id),
                                    own: Some(true),
                                },
                            );
                        }
                    }
                    if placed_id.is_some()
                        && let Some(ref cb) = live.on_app_frame_added
                    {
                        cb(viewport.width);
                    }
                    Ok(result)
                })
            }),
        );
    }

    // designCanvas:placeComponents
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:placeComponents",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let Some((chat, workspace_id)) = rt.live_chat(args.first()).await? else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(ref live) = rt.deps.app_frames else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(ref discover) = live.discover_components else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(req) = args.get(1).and_then(Value::as_object) else {
                        return Ok(json!({ "error": "bad-component" }));
                    };
                    let Some(app_root) = req.get("appRoot").and_then(Value::as_str).filter(|s| is_app_root(s)) else {
                        return Ok(json!({ "error": "no-app" }));
                    };
                    let Some(comp_file) =
                        req.get("componentFile").and_then(Value::as_str).filter(|s| is_component_canvas_file(s))
                    else {
                        return Ok(json!({ "error": "bad-component" }));
                    };
                    let export_name = match req.get("exportName") {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) if is_component_export_name(s) => Some(s.clone()),
                        Some(_) => return Ok(json!({ "error": "bad-component" })),
                    };
                    let even_if_removed = req.get("evenIfRemoved").and_then(Value::as_bool) == Some(true);
                    let Some(ws_root) = (rt.deps.workspace_root)(chat.clone()).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let discovered = discover(ws_root, app_root.to_owned()).await;
                    if !rt.still_framing(&chat.id, &workspace_id).await {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let files = match discovered {
                        HandlerComponentDiscovery::Ok { files } => files,
                        HandlerComponentDiscovery::Unavailable => return Ok(json!({ "error": "unavailable" })),
                        HandlerComponentDiscovery::NoApp => return Ok(json!({ "error": "no-app" })),
                    };
                    let Some(file_entry) = files.into_iter().find(|f| f.file == comp_file) else {
                        return Ok(json!({ "error": "not-found" }));
                    };
                    if file_entry.problem.is_some() {
                        return Ok(json!({ "error": "not-found" }));
                    }
                    let matching_cards: Vec<_> = match export_name {
                        Some(ref name) => file_entry.cards.into_iter().filter(|c| c.export_name == *name).collect(),
                        None => file_entry.cards,
                    };
                    if matching_cards.is_empty() {
                        return Ok(json!({ "error": "not-found" }));
                    }
                    let truncated_input = matching_cards.len() > PLACE_COMPONENTS_MAX;
                    let cards_to_place: Vec<_> = matching_cards.into_iter().take(PLACE_COMPONENTS_MAX).collect();

                    let req_page_id = req
                        .get("pageId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty() && s.len() <= 128)
                        .map(str::to_owned);
                    let view_size = req.get("viewSize").and_then(|vs| {
                        let wrapped = aiden_json::Value::from(json!({ "selection": [], "viewSize": vs }));
                        parse_design_view_state(Some(&wrapped)).and_then(|s| s.view_size)
                    });
                    let pages = design_turn_pages(DesignTurnPagesOptions {
                        views: Some(rt.deps.views.clone()),
                        chat_id: chat.id.clone(),
                        message: Some(DesignViewState { page_id: req_page_id, selection: Vec::new(), view_size }),
                        prefer_kept_view: false,
                    });
                    let view_of = pages.resolver(&workspace_id).await.map_err(|e| e.to_string())?;

                    let outcome: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({ "error": "full" })));
                    let outcome_m = Arc::clone(&outcome);
                    let rt_id = Arc::clone(&rt);
                    let app_root_owned = app_root.to_owned();
                    let comp_file_owned = comp_file.to_owned();
                    let file_title = file_entry.title.clone();

                    let fence =
                        make_still_framing_fence(&rt, chat.id.clone(), workspace_id.clone(), Arc::clone(&outcome));

                    let res = rt
                        .deps
                        .store
                        .update_try(
                            &chat.id,
                            move |doc| {
                                let view = view_of.resolve(&doc);
                                let mut next_doc = doc.clone();
                                let mut cleared_removed = false;
                                if even_if_removed && let Some(ref mut removed) = next_doc.removed_component_cards {
                                    let clearing: HashSet<String> = cards_to_place
                                        .iter()
                                        .map(|c| component_card_key(&app_root_owned, &comp_file_owned, &c.export_name))
                                        .collect();
                                    let before_len = removed.len();
                                    removed.retain(|k| !clearing.contains(k));
                                    if removed.len() != before_len {
                                        cleared_removed = true;
                                    }
                                    if removed.is_empty() {
                                        next_doc.removed_component_cards = None;
                                    }
                                }
                                let mut already = Vec::new();
                                let mut to_create = Vec::new();
                                for card in &cards_to_place {
                                    if let Some(existing) = next_doc.frames.iter().find(|f| {
                                        f.kind == DesignFrameKind::Component
                                            && f.page_id == view.page_id
                                            && f.app_root.as_deref().unwrap_or(".") == app_root_owned
                                            && f.component_file.as_deref() == Some(comp_file_owned.as_str())
                                            && f.export_name.as_deref() == Some(card.export_name.as_str())
                                    }) {
                                        already.push(existing.id.clone());
                                    } else {
                                        to_create.push(card.clone());
                                    }
                                }
                                if to_create.is_empty() {
                                    let mut obj = Map::new();
                                    obj.insert("placed".to_owned(), json!([]));
                                    obj.insert("already".to_owned(), json!(already));
                                    obj.insert("pageId".to_owned(), json!(view.page_id));
                                    if truncated_input {
                                        obj.insert("truncated".to_owned(), Value::Bool(true));
                                    }
                                    *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) = Value::Object(obj);
                                    if !cleared_removed {
                                        return Err(unchanged_update_err());
                                    }
                                    return Ok(next_doc);
                                }
                                let group_title = if to_create.len() > 1 {
                                    let fallback = comp_file_owned
                                        .rsplit('/')
                                        .next()
                                        .map(strip_canvas_ext)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or("Components");
                                    Some(file_title.as_deref().filter(|s| !s.is_empty()).unwrap_or(fallback).to_owned())
                                } else {
                                    None
                                };
                                let specs: Vec<ComponentGridCardSpec> = to_create
                                    .iter()
                                    .map(|card| {
                                        let viewport = AppViewport {
                                            width: card.width.unwrap_or(COMPONENT_DEFAULT_VIEWPORT.width),
                                            height: card.height.unwrap_or(COMPONENT_DEFAULT_VIEWPORT.height),
                                        };
                                        let scale = fit_app_scale(
                                            viewport,
                                            ComponentFrameLimits::DEFAULT_SCALE,
                                            DesignCanvasLimits::MAX_SIZE as i64,
                                        );
                                        ComponentGridCardSpec {
                                            app_root: app_root_owned.clone(),
                                            component_file: comp_file_owned.clone(),
                                            export_name: card.export_name.clone(),
                                            title: card.title.clone().unwrap_or_else(|| card.export_name.clone()),
                                            viewport,
                                            scale,
                                        }
                                    })
                                    .collect();
                                let cv = canvas_view(&next_doc, Some(&view), None, None);
                                let view_box =
                                    DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                                let make_id = || rt_id.new_id();
                                match place_component_card_grid(
                                    &next_doc,
                                    PlaceComponentCardGridInput {
                                        cards: &specs,
                                        page_id: &view.page_id,
                                        view: view_box,
                                        created_by: DesignAuthor::Person,
                                        group_title: group_title.as_deref(),
                                    },
                                    make_id,
                                ) {
                                    PlaceComponentCardGridResult::Placed {
                                        doc: updated,
                                        placed_ids,
                                        truncated: grid_trunc,
                                        ..
                                    } => {
                                        let mut obj = Map::new();
                                        obj.insert("placed".to_owned(), json!(placed_ids));
                                        obj.insert("already".to_owned(), json!(already));
                                        obj.insert("pageId".to_owned(), json!(view.page_id));
                                        if truncated_input || grid_trunc {
                                            obj.insert("truncated".to_owned(), Value::Bool(true));
                                        }
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) = Value::Object(obj);
                                        Ok(updated)
                                    }
                                    PlaceComponentCardGridResult::Full => {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "error": "full" });
                                        Err(unchanged_update_err())
                                    }
                                }
                            },
                            ChatUpdateOptions {
                                workspace_id: Some(workspace_id.clone()),
                                before_write: Some(fence),
                                by_person: false,
                            },
                        )
                        .await;

                    match res {
                        Ok(read) => {
                            (rt.deps.broadcast)(DesignCanvasUpdated {
                                workspace_id: workspace_id.clone(),
                                chat_id: chat.id.clone(),
                                revision: read.doc.revision,
                                aiden_turn: None,
                                step: Some(format!("add-components:{}", read.doc.revision)),
                            });
                        }
                        Err(err) if is_unchanged_update_err(&err) => {}
                        Err(err) => return Err(err.to_string()),
                    }

                    let result = outcome.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if let Some(placed_arr) = result.get("placed").and_then(Value::as_array)
                        && let Some(pid) = result.get("pageId").and_then(Value::as_str).map(str::to_owned)
                        && rt.still_framing(&chat.id, &workspace_id).await
                    {
                        let mut fids: Vec<String> =
                            placed_arr.iter().filter_map(Value::as_str).map(str::to_owned).collect();
                        if fids.is_empty()
                            && let Some(al) = result.get("already").and_then(Value::as_array)
                        {
                            fids = al.iter().filter_map(Value::as_str).map(str::to_owned).collect();
                        }
                        if !fids.is_empty() {
                            let rt_f = Arc::clone(&rt);
                            let cid_f = chat.id.clone();
                            let ws_f = workspace_id.clone();
                            if let Ok(Some(focus_id)) = pages
                                .show(
                                    &workspace_id,
                                    &pid,
                                    Some(Box::new(move || {
                                        Box::pin(async move { rt_f.still_framing(&cid_f, &ws_f).await })
                                            as BoxFuture<'static, bool>
                                    })),
                                )
                                .await
                                && rt.still_framing(&chat.id, &workspace_id).await
                                && let Some(ref send_focus) = rt.deps.send_focus
                            {
                                send_focus(
                                    &event,
                                    FocusRequest {
                                        chat_id: chat.id.clone(),
                                        page_id: pid,
                                        frame_ids: fids,
                                        focus_id: Some(focus_id),
                                        own: Some(true),
                                    },
                                );
                            }
                        }
                    }
                    // Deliberately emits ZERO on_app_frame_added analytics!
                    Ok(result)
                })
            }),
        );
    }

    // designCanvas:stylesWatch
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:stylesWatch",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let Some((seq, req_roots)) = parse_styles_watch_request(args.get(1)) else {
                        return Err("Invalid Styles watch list.".to_owned());
                    };
                    let Some(ref watch) = rt.deps.styles_watch else {
                        return Ok(json!({ "error": "unavailable" }));
                    };

                    let same_window: Arc<dyn Fn() -> bool + Send + Sync> = if let Some(ref sender_key) = event.sender_id
                    {
                        let resets = {
                            let mut map = rt.styles_senders.lock().unwrap_or_else(|e| e.into_inner());
                            let entry = map.entry(sender_key.clone()).or_default();
                            entry.chats.insert(chat_id.clone());
                            entry.resets
                        };
                        if let Some(ref register_reset) = rt.deps.when_sender_resets {
                            let rt_r = Arc::clone(&rt);
                            let key_r = sender_key.clone();
                            register_reset(
                                &event,
                                "stylesWatch",
                                Box::new(move || {
                                    let cleared: Vec<String> = {
                                        let mut map = rt_r.styles_senders.lock().unwrap_or_else(|e| e.into_inner());
                                        if let Some(entry) = map.get_mut(&key_r) {
                                            entry.resets += 1;
                                            entry.chats.drain().collect()
                                        } else {
                                            Vec::new()
                                        }
                                    };
                                    if let Some(ref w) = rt_r.deps.styles_watch {
                                        for cid in cleared {
                                            w.clear_chat(&cid);
                                        }
                                    }
                                }),
                            );
                        }
                        let rt_c = Arc::clone(&rt);
                        let key_c = sender_key.clone();
                        Arc::new(move || {
                            rt_c.styles_senders
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(&key_c)
                                .is_some_and(|e| e.resets == resets)
                        })
                    } else {
                        Arc::new(|| true)
                    };

                    let unavailable = |id: &str| {
                        if same_window() {
                            watch.clear_chat(id);
                        }
                        json!({ "error": "unavailable" })
                    };

                    let asked = match rt.live_chat(Some(&Value::String(chat_id.clone()))).await {
                        Ok(Some(v)) => v,
                        _ => return Ok(unavailable(&chat_id)),
                    };
                    let (chat, workspace_id) = asked;
                    let Some(ref live) = rt.deps.app_frames else {
                        return Ok(unavailable(&chat.id));
                    };

                    let mut roots = Vec::new();
                    if !req_roots.is_empty() {
                        let snap = (live.apps_snapshot)(workspace_id.clone()).await;
                        if snap.target == "unavailable" {
                            return Ok(unavailable(&chat.id));
                        }
                        let core_snap = to_core_apps_snapshot(&snap);
                        let known: HashSet<String> =
                            design_picker_apps(&core_snap).into_iter().map(|a| a.app_root).collect();
                        roots = req_roots.into_iter().filter(|r| is_app_root(r) && known.contains(r)).collect();
                    }
                    if !rt.still_framing(&chat.id, &workspace_id).await {
                        return Ok(unavailable(&chat.id));
                    }
                    if !same_window() {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let failed = watch.set(&chat.id, &workspace_id, seq, roots).await;
                    if !same_window() {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    if !rt.still_framing(&chat.id, &workspace_id).await {
                        return Ok(unavailable(&chat.id));
                    }
                    Ok(json!({ "failed": failed }))
                })
            }),
        );
    }

    // designCanvas:placeStyles
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:placeStyles",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let asked = match rt.live_chat(args.first()).await {
                        Ok(Some(v)) => v,
                        _ => return Ok(json!({ "error": "unavailable" })),
                    };
                    let (chat, workspace_id) = asked;
                    let Some(req) = args.get(1).and_then(Value::as_object) else {
                        return Ok(json!({ "error": "unknown-root" }));
                    };
                    let Some(app_root) = req.get("appRoot").and_then(Value::as_str).filter(|s| is_app_root(s)) else {
                        return Ok(json!({ "error": "unknown-root" }));
                    };
                    let Some(ref live) = rt.deps.app_frames else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let snap = (live.apps_snapshot)(workspace_id.clone()).await;
                    if snap.target == "unavailable" {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    if !rt.still_framing(&chat.id, &workspace_id).await {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let core_snap = to_core_apps_snapshot(&snap);
                    if !design_picker_apps(&core_snap).iter().any(|a| a.app_root == app_root) {
                        return Ok(json!({ "error": "unknown-root" }));
                    }
                    let label = design_app_label(&core_snap, app_root);
                    let title = utf16_prefix(&label, DesignCanvasLimits::TITLE_CHARS).to_owned();
                    let req_page_id = req
                        .get("pageId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty() && s.len() <= 128)
                        .map(str::to_owned);
                    let pages = design_turn_pages(DesignTurnPagesOptions {
                        views: Some(rt.deps.views.clone()),
                        chat_id: chat.id.clone(),
                        message: Some(DesignViewState { page_id: req_page_id, selection: Vec::new(), view_size: None }),
                        prefer_kept_view: false,
                    });
                    let view_of = pages.resolver(&workspace_id).await.map_err(|e| e.to_string())?;
                    let outcome: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({ "error": "full" })));
                    let outcome_m = Arc::clone(&outcome);
                    let rt_id = Arc::clone(&rt);
                    let app_root_owned = app_root.to_owned();

                    let fence =
                        make_still_framing_fence(&rt, chat.id.clone(), workspace_id.clone(), Arc::clone(&outcome));

                    let res = rt
                        .deps
                        .store
                        .update_try(
                            &chat.id,
                            move |doc| {
                                let view = view_of.resolve(&doc);
                                let cv = canvas_view(&doc, Some(&view), None, None);
                                let make_id = || rt_id.new_id();
                                let (next_doc, placed) = place_styles_frame(
                                    &doc,
                                    &PlaceStylesInput {
                                        app_root: &app_root_owned,
                                        title: &title,
                                        page_id: &view.page_id,
                                        created_by: DesignAuthor::Person,
                                        view: cv,
                                        box_override: None,
                                    },
                                    &make_id,
                                );
                                match placed {
                                    PlaceStylesResult::Placed { id, page_id } => {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "placed": id, "pageId": page_id });
                                        Ok(next_doc)
                                    }
                                    PlaceStylesResult::Already { id, page_id } => {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "already": id, "pageId": page_id });
                                        Err(unchanged_update_err())
                                    }
                                    PlaceStylesResult::Full => {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "error": "full" });
                                        Err(unchanged_update_err())
                                    }
                                    PlaceStylesResult::Unavailable => {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "error": "unavailable" });
                                        Err(unchanged_update_err())
                                    }
                                }
                            },
                            ChatUpdateOptions {
                                workspace_id: Some(workspace_id.clone()),
                                before_write: Some(fence),
                                by_person: false,
                            },
                        )
                        .await;

                    match res {
                        Ok(read) => {
                            (rt.deps.broadcast)(DesignCanvasUpdated {
                                workspace_id: workspace_id.clone(),
                                chat_id: chat.id.clone(),
                                revision: read.doc.revision,
                                aiden_turn: None,
                                step: Some(format!("add-styles:{}", read.doc.revision)),
                            });
                        }
                        Err(err) if is_unchanged_update_err(&err) => {}
                        Err(err) => return Err(err.to_string()),
                    }

                    let result = outcome.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let fid = result
                        .get("placed")
                        .or_else(|| result.get("already"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    if let (Some(fid), Some(pid)) =
                        (fid, result.get("pageId").and_then(Value::as_str).map(str::to_owned))
                        && rt.still_framing(&chat.id, &workspace_id).await
                    {
                        let rt_f = Arc::clone(&rt);
                        let cid_f = chat.id.clone();
                        let ws_f = workspace_id.clone();
                        if let Ok(Some(focus_id)) = pages
                            .show(
                                &workspace_id,
                                &pid,
                                Some(Box::new(move || {
                                    Box::pin(async move { rt_f.still_framing(&cid_f, &ws_f).await })
                                        as BoxFuture<'static, bool>
                                })),
                            )
                            .await
                            && rt.still_framing(&chat.id, &workspace_id).await
                            && let Some(ref send_focus) = rt.deps.send_focus
                        {
                            send_focus(
                                &event,
                                FocusRequest {
                                    chat_id: chat.id.clone(),
                                    page_id: pid,
                                    frame_ids: vec![fid],
                                    focus_id: Some(focus_id),
                                    own: Some(true),
                                },
                            );
                        }
                    }
                    Ok(result)
                })
            }),
        );
    }

    // designCanvas:addAppView
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:addAppView",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let Some((chat, workspace_id)) = rt.live_chat(args.first()).await? else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some((frame_id, viewport, label)) = parse_view_size_request(args.get(1)) else {
                        return Ok(json!({ "error": "bad-size" }));
                    };
                    let outcome: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({ "error": "not-found" })));
                    let outcome_m = Arc::clone(&outcome);
                    let rt_id = Arc::clone(&rt);

                    let fence =
                        make_still_framing_fence(&rt, chat.id.clone(), workspace_id.clone(), Arc::clone(&outcome));

                    let res = rt
                        .deps
                        .store
                        .update_try(
                            &chat.id,
                            move |doc| {
                                let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id) else {
                                    *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                        json!({ "error": "not-found" });
                                    return Err(unchanged_update_err());
                                };
                                if frame.kind != DesignFrameKind::App {
                                    *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                        json!({ "error": "not-found" });
                                    return Err(unchanged_update_err());
                                }
                                let original = variant_root_of(&doc, frame);
                                let base_scale = frame.scale.or(original.scale).unwrap_or(APP_DEFAULT_SCALE);
                                let scale = fit_app_scale(viewport, base_scale, DesignCanvasLimits::MAX_SIZE as i64);
                                let placed = place_app_variant(
                                    &doc,
                                    original,
                                    AppVariantInput {
                                        id: rt_id.new_id(),
                                        group_id: rt_id.new_id(),
                                        title: frame.title.clone(),
                                        route: frame.route.clone().unwrap_or_else(|| "/".to_owned()),
                                        viewport,
                                        scale,
                                        label: Some(label),
                                        created_by: DesignAuthor::Person,
                                        style: AppVariantStyle::default(),
                                    },
                                );
                                match placed {
                                    Ok(p) => {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "placed": p.frame_id, "pageId": original.page_id });
                                        Ok(p.doc)
                                    }
                                    Err(err) => {
                                        let code = match err {
                                            AppVariantRefusal::Locked | AppVariantRefusal::LockedGroup => "locked",
                                            AppVariantRefusal::PageFull | AppVariantRefusal::CanvasFull => "full",
                                        };
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) = json!({ "error": code });
                                        Err(unchanged_update_err())
                                    }
                                }
                            },
                            ChatUpdateOptions {
                                workspace_id: Some(workspace_id.clone()),
                                before_write: Some(fence),
                                by_person: false,
                            },
                        )
                        .await;

                    match res {
                        Ok(read) => {
                            (rt.deps.broadcast)(DesignCanvasUpdated {
                                workspace_id: workspace_id.clone(),
                                chat_id: chat.id.clone(),
                                revision: read.doc.revision,
                                aiden_turn: None,
                                step: Some(format!("add-app-view:{}", read.doc.revision)),
                            });
                        }
                        Err(err) if is_unchanged_update_err(&err) => {}
                        Err(err) => return Err(err.to_string()),
                    }

                    let result = outcome.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let Some(placed_id) = result.get("placed").and_then(Value::as_str).map(str::to_owned) else {
                        return Ok(result);
                    };
                    if let Some(pid) = result.get("pageId").and_then(Value::as_str).map(str::to_owned)
                        && rt.still_framing(&chat.id, &workspace_id).await
                    {
                        let pages = design_turn_pages(DesignTurnPagesOptions {
                            views: Some(rt.deps.views.clone()),
                            chat_id: chat.id.clone(),
                            message: Some(DesignViewState {
                                page_id: Some(pid.clone()),
                                selection: Vec::new(),
                                view_size: None,
                            }),
                            prefer_kept_view: false,
                        });
                        let rt_f = Arc::clone(&rt);
                        let cid_f = chat.id.clone();
                        let ws_f = workspace_id.clone();
                        if let Ok(Some(focus_id)) = pages
                            .show(
                                &workspace_id,
                                &pid,
                                Some(Box::new(move || {
                                    Box::pin(async move { rt_f.still_framing(&cid_f, &ws_f).await })
                                        as BoxFuture<'static, bool>
                                })),
                            )
                            .await
                            && rt.still_framing(&chat.id, &workspace_id).await
                            && let Some(ref send_focus) = rt.deps.send_focus
                        {
                            send_focus(
                                &event,
                                FocusRequest {
                                    chat_id: chat.id.clone(),
                                    page_id: pid,
                                    frame_ids: vec![placed_id],
                                    focus_id: Some(focus_id),
                                    own: Some(true),
                                },
                            );
                        }
                    }
                    if let Some(cb) = rt.deps.app_frames.as_ref().and_then(|af| af.on_app_frame_added.as_ref()) {
                        cb(viewport.width);
                    }
                    Ok(result)
                })
            }),
        );
    }

    // designCanvas:elementSource
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:elementSource",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let Some((chat, workspace_id)) = rt.live_chat(args.first()).await? else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(req) = args.get(1).and_then(Value::as_object) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(frame_id) =
                        req.get("frameId").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 128)
                    else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(rel_path) =
                        req.get("path").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 1024)
                    else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let line = match req.get("line") {
                        None | Some(Value::Null) => None,
                        Some(v) => {
                            let Some(f) = v.as_f64() else {
                                return Ok(json!({ "error": "unavailable" }));
                            };
                            if f.is_finite() && f >= 1.0 && f.fract() == 0.0 && f <= f64::from(u32::MAX) {
                                Some(f as i64)
                            } else {
                                None
                            }
                        }
                    };
                    let doc = rt.deps.store.get(&chat.id, Some(&workspace_id)).await.map_err(|e| e.to_string())?.doc;
                    let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if !matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component | DesignFrameKind::File)
                    {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let is_app_or_comp = matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component);
                    if is_app_or_comp && frame.app_root.is_none() {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some(root) = (rt.deps.workspace_root)(chat).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let app_root = if is_app_or_comp { frame.app_root.as_deref().unwrap_or(".") } else { "." };
                    let base = if is_app_or_comp && req.get("base").and_then(Value::as_str) == Some("workspace") {
                        Some(DesignInspectSourceBase::Workspace)
                    } else {
                        None
                    };
                    match resolve_element_source(
                        &root,
                        &ElementSourceRequest { app_root: app_root.to_owned(), path: rel_path.to_owned(), line, base },
                        None,
                    )
                    .await
                    {
                        Some(found) => {
                            let mut obj = Map::new();
                            obj.insert("path".to_owned(), Value::String(found.path));
                            if let Some(l) = found.line {
                                obj.insert("line".to_owned(), Value::from(l));
                            }
                            Ok(Value::Object(obj))
                        }
                        None => Ok(Value::Null),
                    }
                })
            }),
        );
    }

    // designCanvas:appFrameError
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:appFrameError",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let raw_req = args.get(1).map(|v| aiden_json::Value::from(v.clone()));
                    let Some(report) = parse_app_frame_error_report(raw_req.as_ref()) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let chat_key = args.first().and_then(Value::as_str).unwrap_or("");
                    let turn_key = format!("{chat_key}\0{}", report.frame_id);
                    let turn = rt.frame_error_seq.fetch_add(1, Ordering::SeqCst) + 1;
                    rt.frame_error_turns.lock().unwrap_or_else(|e| e.into_inner()).insert(turn_key.clone(), turn);

                    let latest = {
                        let rt_l = Arc::clone(&rt);
                        let tk = turn_key.clone();
                        move || {
                            rt_l.frame_error_turns.lock().unwrap_or_else(|e| e.into_inner()).get(&tk).copied()
                                == Some(turn)
                        }
                    };

                    let res: Result<Value, String> = async {
                        let Some((chat, workspace_id)) = rt.live_chat(args.first()).await? else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        let Some(errors) = rt.deps.app_frames.as_ref().and_then(|af| af.errors.as_ref()) else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        let doc =
                            rt.deps.store.get(&chat.id, Some(&workspace_id)).await.map_err(|e| e.to_string())?.doc;
                        let Some(frame) = doc.frames.iter().find(|f| f.id == report.frame_id) else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        let Some(expected_route) = frame_route_of(frame) else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        if expected_route != report.route {
                            return Ok(json!({ "error": "unavailable" }));
                        }
                        let is_board = frame.kind == DesignFrameKind::Component;
                        let server = if is_board { FrameErrorServerKind::Board } else { FrameErrorServerKind::App };
                        let app_root = frame.app_root.clone().unwrap_or_else(|| ".".to_owned());
                        if !latest() {
                            return Ok(Value::String("ok".to_owned()));
                        }
                        let Some(detail) = report.error else {
                            errors.lock().unwrap_or_else(|e| e.into_inner()).report(
                                &workspace_id,
                                &frame.id,
                                FrameErrorReportInput { route: report.route, server, error: None },
                            );
                            return Ok(Value::String("ok".to_owned()));
                        };
                        let read_run = || {
                            let guard = errors.lock().unwrap_or_else(|e| e.into_inner());
                            if is_board {
                                guard.board_run_of(&workspace_id, &app_root)
                            } else {
                                guard.run_of(&workspace_id, &app_root)
                            }
                        };
                        let run = read_run();
                        let mut source = None;
                        if let Some(at) = detail.at
                            && let Some(root) = (rt.deps.workspace_root)(chat.clone()).await
                            && let Some(found) = resolve_element_source(
                                &root,
                                &ElementSourceRequest {
                                    app_root: app_root.clone(),
                                    path: at.path,
                                    line: at.line,
                                    base: None,
                                },
                                None,
                            )
                            .await
                        {
                            source = Some(match found.line {
                                Some(l) => format!("{}:{l}", found.path),
                                None => found.path,
                            });
                        }
                        if run.is_none() {
                            return Ok(Value::String("ok".to_owned()));
                        }
                        let now_doc =
                            rt.deps.store.get(&chat.id, Some(&workspace_id)).await.map_err(|e| e.to_string())?.doc;
                        let now_frame = now_doc.frames.iter().find(|f| f.id == frame.id);
                        if !now_frame.is_some_and(|f| {
                            f.kind == frame.kind
                                && f.app_root.as_deref() == Some(app_root.as_str())
                                && frame_route_of(f).as_deref() == Some(report.route.as_str())
                        }) {
                            return Ok(Value::String("ok".to_owned()));
                        }
                        if read_run() != run || !latest() {
                            return Ok(Value::String("ok".to_owned()));
                        }
                        errors.lock().unwrap_or_else(|e| e.into_inner()).report(
                            &workspace_id,
                            &frame.id,
                            FrameErrorReportInput {
                                route: report.route,
                                server,
                                error: Some(StoredFrameError {
                                    origin: detail.origin,
                                    message: detail.message,
                                    source,
                                    more: detail.more.filter(|&m| m > 0),
                                    app_root,
                                }),
                            },
                        );
                        Ok(Value::String("ok".to_owned()))
                    }
                    .await;

                    {
                        let mut turns = rt.frame_error_turns.lock().unwrap_or_else(|e| e.into_inner());
                        if turns.get(&turn_key).copied() == Some(turn) {
                            turns.remove(&turn_key);
                        }
                    }
                    res
                })
            }),
        );
    }

    // designCanvas:pointUsed
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:pointUsed",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let Some(obj) = args.get(1).and_then(Value::as_object) else {
                        return Ok(Value::Null);
                    };
                    if obj.len() != 1 {
                        return Ok(Value::Null);
                    }
                    let Some(action) = obj.get("action").and_then(Value::as_str) else {
                        return Ok(Value::Null);
                    };
                    if !DESIGN_POINT_ACTIONS.contains(&action) {
                        return Ok(Value::Null);
                    }
                    if let Ok(Some(_)) = rt.live_chat(args.first()).await
                        && let Some(cb) = rt.deps.app_frames.as_ref().and_then(|af| af.on_point_used.as_ref())
                    {
                        cb(action);
                    }
                    Ok(Value::Null)
                })
            }),
        );
    }

    // designCanvas:driftChecked
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:driftChecked",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let Some(obj) = args.get(1).and_then(Value::as_object) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if obj.len() != 1 {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some(count_val) = obj.get("count") else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let count = match count_val.as_f64() {
                        Some(f) if f.is_finite() && (0.0..=10_000.0).contains(&f) && f.fract() == 0.0 => f,
                        _ => return Ok(json!({ "error": "unavailable" })),
                    };
                    let Ok(Some((chat, _))) = rt.live_chat(args.first()).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(cb) = rt.deps.app_frames.as_ref().and_then(|af| af.on_drift_checked.as_ref()) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if (rt.deps.workspace_root)(chat).await.is_none() {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    cb(count_bucket(count));
                    Ok(Value::Null)
                })
            }),
        );
    }

    // designCanvas:captureComponentSnapshot
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:captureComponentSnapshot",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let Some(frame_id) = args
                        .get(1)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty() && s.len() <= 128)
                        .map(str::to_owned)
                    else {
                        return Err("Invalid design frame.".to_owned());
                    };
                    let Some(ref live) = rt.deps.app_frames else {
                        return Ok(json!({ "error": "live-off" }));
                    };
                    if !(live.enabled)() {
                        return Ok(json!({ "error": "live-off" }));
                    }
                    let (sender_id, same_window) = register_snapshot_sender(&rt, &event);
                    let asked = rt.live_chat(args.first()).await?;
                    if !same_window() {
                        return Ok(json!({ "error": "canceled" }));
                    }
                    let Some((chat, workspace_id)) = asked else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let Some(ref queue) = live.component_snapshots else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let doc = rt.deps.store.get(&chat.id, Some(&workspace_id)).await.map_err(|e| e.to_string())?.doc;
                    if !same_window() {
                        return Ok(json!({ "error": "canceled" }));
                    }
                    let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let (Some(app_root), Some(comp_file), Some(export_name), Some(vp)) = (
                        frame.app_root.as_deref(),
                        frame.component_file.as_deref(),
                        frame.export_name.as_deref(),
                        frame.viewport,
                    ) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let w_val = aiden_json::Value::from(vp.width);
                    let h_val = aiden_json::Value::from(vp.height);
                    if frame.kind != DesignFrameKind::Component
                        || !is_app_root(app_root)
                        || !is_component_canvas_file(comp_file)
                        || !is_component_export_name(export_name)
                        || is_component_viewport_width(Some(&w_val)).is_none()
                        || is_component_viewport_height(Some(&h_val)).is_none()
                    {
                        return Ok(json!({ "error": "unavailable" }));
                    }

                    let origin = match (&live.boards_snapshot, &live.board_for_origin) {
                        (Some(bs), Some(bfo)) => {
                            let snap = bs(workspace_id.clone()).await;
                            running_board_origin_from_snapshot(&snap, &workspace_id, app_root, bfo).await
                        }
                        _ => None,
                    };
                    if !same_window() {
                        return Ok(json!({ "error": "canceled" }));
                    }
                    let Some(origin) = origin else {
                        return Ok(json!({ "error": "app-not-running" }));
                    };
                    let app_scheme = match live.effective_app_scheme {
                        Some(ref f) => f().await,
                        None => "light".to_owned(),
                    };
                    if !same_window() {
                        return Ok(json!({ "error": "canceled" }));
                    }
                    if !rt.still_framing(&chat.id, &workspace_id).await {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    if !same_window() {
                        return Ok(json!({ "error": "canceled" }));
                    }

                    let card_path = component_card_path(comp_file, export_name);
                    let color_scheme = frame.color_scheme.map(|s| match s {
                        aiden_design_core::schema::DesignColorScheme::Light => "light".to_owned(),
                        aiden_design_core::schema::DesignColorScheme::Dark => "dark".to_owned(),
                    });

                    let rt_v = Arc::clone(&rt);
                    let cid_v = chat.id.clone();
                    let ws_v = workspace_id.clone();
                    let app_root_v = app_root.to_owned();
                    let origin_v = origin.clone();
                    let verify: VerifyRunningFn = Arc::new(move || {
                        let rt_v = Arc::clone(&rt_v);
                        let cid_v = cid_v.clone();
                        let ws_v = ws_v.clone();
                        let app_root_v = app_root_v.clone();
                        let origin_v = origin_v.clone();
                        Box::pin(async move {
                            let Some(ref l) = rt_v.deps.app_frames else {
                                return ComponentSnapshotVerifyStatus::Unavailable;
                            };
                            if !(l.enabled)() {
                                return ComponentSnapshotVerifyStatus::Unavailable;
                            }
                            if !rt_v.still_framing(&cid_v, &ws_v).await {
                                return ComponentSnapshotVerifyStatus::Unavailable;
                            }
                            let cur_origin = match (&l.boards_snapshot, &l.board_for_origin) {
                                (Some(bs), Some(bfo)) => {
                                    let snap = bs(ws_v.clone()).await;
                                    running_board_origin_from_snapshot(&snap, &ws_v, &app_root_v, bfo).await
                                }
                                _ => None,
                            };
                            if cur_origin.as_deref() == Some(origin_v.as_str()) {
                                ComponentSnapshotVerifyStatus::Ok
                            } else {
                                ComponentSnapshotVerifyStatus::AppNotRunning
                            }
                        })
                    });

                    let before_render: Option<BeforeRenderFn> = live.clear_settled.as_ref().map(|clear| {
                        let clear = Arc::clone(clear);
                        let orig = origin.clone();
                        Arc::new(move || {
                            let clear = Arc::clone(&clear);
                            let orig = orig.clone();
                            Box::pin(async move {
                                clear(orig).await;
                            }) as crate::components::component_snapshot_queue::BoxFuture<()>
                        }) as BeforeRenderFn
                    });

                    let job_outcome = queue
                        .enqueue(ComponentSnapshotJobInput {
                            workspace_id,
                            app_root: app_root.to_owned(),
                            frame_id: frame.id.clone(),
                            sender_id,
                            origin: origin.clone(),
                            url: format!("{origin}{card_path}"),
                            width: vp.width,
                            height: vp.height,
                            app_scheme,
                            color_scheme,
                            verify_running: verify,
                            before_render,
                        })
                        .await;

                    serde_json::to_value(job_outcome).map_err(|e| e.to_string())
                })
            }),
        );
    }

    // designCanvas:cancelComponentSnapshots
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:cancelComponentSnapshots",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let ids: Option<HashSet<String>> = match args.get(1) {
                        None | Some(Value::Null) => None,
                        Some(Value::Array(arr)) => {
                            if arr.len() > 64 {
                                return Err("Invalid design frame.".to_owned());
                            }
                            let mut set = HashSet::with_capacity(arr.len());
                            for item in arr {
                                let Some(s) = item.as_str() else {
                                    return Err("Invalid design frame.".to_owned());
                                };
                                if s.is_empty() || s.len() > 128 {
                                    return Err("Invalid design frame.".to_owned());
                                }
                                set.insert(s.to_owned());
                            }
                            Some(set)
                        }
                        Some(_) => return Err("Invalid design frame.".to_owned()),
                    };
                    let Some(ref live) = rt.deps.app_frames else {
                        return Ok(Value::Bool(false));
                    };
                    if !(live.enabled)() || live.component_snapshots.is_none() {
                        return Ok(Value::Bool(false));
                    }
                    let (sender_id, same_window) = register_snapshot_sender(&rt, &event);
                    let asked = rt.live_chat(args.first()).await?;
                    let Some((_, workspace_id)) = asked else {
                        return Ok(Value::Bool(false));
                    };
                    if !same_window() {
                        return Ok(Value::Bool(false));
                    }
                    if let Some(ref queue) = live.component_snapshots {
                        queue.cancel_frames(&workspace_id, sender_id, ids.as_ref());
                        return Ok(Value::Bool(true));
                    }
                    Ok(Value::Bool(false))
                })
            }),
        );
    }
}
