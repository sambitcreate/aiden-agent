//! File, artifact, export, source, text-edit, tweaks, and DESIGN.md IPC handlers:
//! `placeArtifact`, `export`, `source`, `editText`, `bakeTweaks`, `undoBakeTweaks`, `designSystem`.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_core::utf16_prefix;
use aiden_design_core::app_frame::is_app_root;
use aiden_design_core::canvas_summary::{DesignViewState, canvas_view, parse_design_view_state};
use aiden_design_core::component_frame::{component_card_path, is_component_canvas_file};
use aiden_design_core::connectors::DesignBox;
use aiden_design_core::frame_export::{
    DesignExportFormat, design_export_file_name, design_export_formats, design_export_width,
};
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignPaper, DesignPrintMode,
};
use aiden_design_core::text_edit::{
    DesignTextChange, DesignTextEditFailure, DesignTextEditLimits, DesignTextEditPlan, DesignTextStamp,
    plan_design_text_edit,
};
use aiden_design_core::tweaks::{
    DesignTweakBake, DesignTweakBakeFailure, bake_design_tweak_defaults, design_tweak_state, parse_design_tweak_values,
    with_design_tweak_query,
};
use aiden_design_core::url::design_url;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::canvas_tools::artifact_frames::{ARTIFACT_FRAME_HEIGHT, ARTIFACT_FRAME_WIDTH};
use crate::canvas_tools::handlers::support::{
    checked_app_root, is_html_artifact_media_id, read_design_system_json, running_app_origin_from_snapshot,
    running_board_origin_from_snapshot, validate_generative_ui_html,
};
use crate::canvas_tools::handlers::{
    AppRenderRequest, DESIGN_SOURCE_MAX_BYTES, DesignCanvasIpcRegistry, ExportRenderRequest, FocusRequest,
    HandlerRuntime, SaveFileOptions, TweakUndoEntry, UNAVAILABLE_ERR, attended, can_frame, design_canvas_workspace_of,
};
use crate::canvas_tools::page_files::{
    DesignResolveResult, encode_design_url_path, is_path_inside, resolve_design_file,
};
use crate::canvas_tools::runtime_support::{
    ChatUpdateOptions, DesignCanvasUpdated, DesignTurnPagesOptions, design_turn_pages, is_unchanged_update_err,
    unchanged_update_err,
};
use crate::canvas_tools::text_write::{ReplaceTextOutcome, replace_workspace_text};

const TWEAK_UNDO_LIMIT: usize = 16;

fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        if write!(&mut out, "{b:02x}").is_err() {
            break;
        }
    }
    out
}

fn parse_export_format(val: Option<&Value>) -> Option<DesignExportFormat> {
    match val.and_then(Value::as_str)? {
        "png" => Some(DesignExportFormat::Png),
        "pdf" => Some(DesignExportFormat::Pdf),
        "source" => Some(DesignExportFormat::Source),
        _ => None,
    }
}

fn export_format_str(fmt: DesignExportFormat) -> &'static str {
    match fmt {
        DesignExportFormat::Png => "png",
        DesignExportFormat::Pdf => "pdf",
        DesignExportFormat::Source => "source",
    }
}

fn export_filter(fmt: DesignExportFormat, name: &str) -> (String, Vec<String>) {
    match fmt {
        DesignExportFormat::Png => ("PNG image".to_owned(), vec!["png".to_owned()]),
        DesignExportFormat::Pdf => ("PDF".to_owned(), vec!["pdf".to_owned()]),
        DesignExportFormat::Source => {
            let ext = Path::new(name)
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .filter(|s| !s.is_empty());
            ("Original file".to_owned(), ext.into_iter().collect())
        }
    }
}

fn paper_str(paper: DesignPaper) -> &'static str {
    match paper {
        DesignPaper::Letter => "letter",
        DesignPaper::A4 => "a4",
    }
}

fn print_mode_str(mode: DesignPrintMode) -> &'static str {
    match mode {
        DesignPrintMode::Flow => "flow",
        DesignPrintMode::Fixed => "fixed",
    }
}

fn truncate_utf8_bytes(bytes: &[u8], max_bytes: usize) -> (String, bool) {
    if bytes.len() <= max_bytes {
        return (String::from_utf8_lossy(bytes).into_owned(), false);
    }
    let mut end = max_bytes;
    // Walk back to a valid UTF-8 character boundary if needed, matching Node Buffer slice decoding safely.
    while end > 0 && (bytes[end] & 0b1100_0000) == 0b1000_0000 {
        end -= 1;
    }
    (String::from_utf8_lossy(&bytes[..end]).into_owned(), true)
}

fn parse_frame_id(val: Option<&Value>) -> Result<String, String> {
    let Some(id) = val.and_then(Value::as_str) else {
        return Err("Invalid design frame.".to_owned());
    };
    if id.is_empty() || id.len() > 128 {
        return Err("Invalid design frame.".to_owned());
    }
    Ok(id.to_owned())
}

fn parse_text_changes(val: Option<&Value>) -> Option<Vec<DesignTextChange>> {
    let arr = val?.as_array()?;
    if arr.is_empty() || arr.len() > DesignTextEditLimits::CHANGES {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let obj = entry.as_object()?;
        let before = obj.get("before")?.as_str()?;
        let after = obj.get("after")?.as_str()?;
        if before.encode_utf16().count() > DesignTextEditLimits::CHARS
            || after.encode_utf16().count() > DesignTextEditLimits::CHARS
        {
            return None;
        }
        out.push(DesignTextChange { before: before.to_owned(), after: after.to_owned() });
    }
    Some(out)
}

fn text_edit_failure_str(r: DesignTextEditFailure) -> &'static str {
    match r {
        DesignTextEditFailure::NotFound => "not-found",
        DesignTextEditFailure::Ambiguous => "ambiguous",
        DesignTextEditFailure::Unchanged => "unchanged",
        DesignTextEditFailure::TooLong => "too-long",
    }
}

fn tweak_bake_failure_str(r: DesignTweakBakeFailure) -> &'static str {
    match r {
        DesignTweakBakeFailure::NotFound => "not-found",
        DesignTweakBakeFailure::Unchanged => "unchanged",
        DesignTweakBakeFailure::Words => "words",
    }
}

enum RewriteOutcome<T> {
    Ok(T),
    Err(&'static str),
}

async fn rewrite_frame_file<T, F>(rt: &Arc<HandlerRuntime>, chat_id: &str, frame_id: &str, plan: F) -> RewriteOutcome<T>
where
    F: FnOnce(&str, &str) -> Result<(String, T), &'static str>,
{
    let Some(chat) = (rt.deps.get_chat)(chat_id.to_owned()).await else {
        return RewriteOutcome::Err("unavailable");
    };
    if !attended(&chat) {
        return RewriteOutcome::Err("unavailable");
    }
    let ws = design_canvas_workspace_of(&chat);
    let Ok(read) = rt.deps.store.get(&chat.id, Some(&ws)).await else {
        return RewriteOutcome::Err("unavailable");
    };
    let doc = read.doc;
    let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id) else {
        return RewriteOutcome::Err("unavailable");
    };
    if frame.kind != DesignFrameKind::File {
        return RewriteOutcome::Err("unavailable");
    }
    let Some(frame_path) = frame.path.as_deref() else {
        return RewriteOutcome::Err("unavailable");
    };
    let root = if can_frame(Some(&chat)) { (rt.deps.workspace_root)(chat.clone()).await } else { None };
    let Some(root) = root else {
        return RewriteOutcome::Err("unavailable");
    };
    let encoded_path = encode_design_url_path(frame_path);
    let resolved = tokio::task::spawn_blocking(move || resolve_design_file(&root, &encoded_path))
        .await
        .unwrap_or(DesignResolveResult::Err { status: 404 });
    let DesignResolveResult::Ok { absolute, mime_type, .. } = resolved else {
        return RewriteOutcome::Err("missing");
    };
    if !mime_type.starts_with("text/html") {
        return RewriteOutcome::Err("unavailable");
    }
    let lock_key = absolute.to_string_lossy().into_owned();
    let rt_inner = Arc::clone(rt);
    let chat_id_owned = chat.id.clone();
    let frame_id_owned = frame_id.to_owned();
    let frame_path_owned = frame_path.to_owned();
    rt.file_locks
        .with_lock(&lock_key, move || async move {
            let Ok(source) = tokio::fs::read_to_string(&absolute).await else {
                return RewriteOutcome::Err("missing");
            };
            let (next, payload) = match plan(&source, &frame_path_owned) {
                Ok(v) => v,
                Err(reason) => return RewriteOutcome::Err(reason),
            };
            let Ok(current) = tokio::fs::read_to_string(&absolute).await else {
                return RewriteOutcome::Err("missing");
            };
            if current != source {
                return RewriteOutcome::Err("changed");
            }
            let settle = rt_inner.deps.watcher.own_write(&chat_id_owned, &frame_path_owned, &next);
            let abs_for_write = absolute.clone();
            let next_for_write = next.clone();
            let source_for_write = source.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                replace_workspace_text(&abs_for_write, &next_for_write, &source_for_write, None)
            })
            .await
            .unwrap_or(ReplaceTextOutcome::Failed);
            settle(outcome == ReplaceTextOutcome::Written);
            match outcome {
                ReplaceTextOutcome::Written => {
                    let undo_key = format!("{chat_id_owned}\n{frame_id_owned}");
                    rt_inner.tweak_undo.lock().unwrap_or_else(|e| e.into_inner()).shift_remove(&undo_key);
                    RewriteOutcome::Ok(payload)
                }
                ReplaceTextOutcome::Changed => RewriteOutcome::Err("changed"),
                ReplaceTextOutcome::Failed => RewriteOutcome::Err("missing"),
            }
        })
        .await
}

pub(crate) fn register(ipc: &DesignCanvasIpcRegistry, rt: &Arc<HandlerRuntime>) {
    // designCanvas:placeArtifact
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:placeArtifact",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    let chat = rt.require_chat(args.first()).await?;
                    let Some(media_id) = args.get(1).and_then(Value::as_str) else {
                        return Err("Invalid visual.".to_owned());
                    };
                    if !is_html_artifact_media_id(media_id) {
                        return Err("Invalid visual.".to_owned());
                    }
                    let view_size =
                        args.get(2).and_then(Value::as_object).and_then(|o| o.get("viewSize")).and_then(|vs| {
                            let wrapped = aiden_json::Value::from(json!({ "selection": [], "viewSize": vs }));
                            parse_design_view_state(Some(&wrapped)).and_then(|s| s.view_size)
                        });
                    let (title, html) = tokio::join!(
                        (rt.deps.artifact_title)(chat.id.clone(), media_id.to_owned()),
                        (rt.deps.artifact_html)(chat.id.clone(), media_id.to_owned()),
                    );
                    let (Some(title), Some(html)) = (title, html) else {
                        return Ok(json!({ "error": "missing" }));
                    };
                    if validate_generative_ui_html(&html).is_err() {
                        return Ok(json!({ "error": "unsafe" }));
                    }
                    let trimmed = title.trim();
                    let frame_title = if trimmed.is_empty() {
                        "Visual".to_owned()
                    } else {
                        utf16_prefix(trimmed, DesignCanvasLimits::TITLE_CHARS).to_owned()
                    };
                    let workspace_id = design_canvas_workspace_of(&chat);
                    let message_view = view_size.map(|vs| DesignViewState {
                        page_id: None,
                        selection: Vec::new(),
                        view_size: Some(vs),
                    });
                    let pages = design_turn_pages(DesignTurnPagesOptions {
                        views: Some(rt.deps.views.clone()),
                        chat_id: chat.id.clone(),
                        message: message_view,
                        prefer_kept_view: false,
                    });
                    let view_of = pages.resolver(&workspace_id).await.map_err(|e| e.to_string())?;

                    let outcome: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({ "error": "full" })));
                    let elsewhere: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
                    let outcome_m = Arc::clone(&outcome);
                    let elsewhere_m = Arc::clone(&elsewhere);
                    let rt_id = Arc::clone(&rt);
                    let chat_id_m = chat.id.clone();
                    let media_owned = media_id.to_owned();

                    let res = rt
                        .deps
                        .store
                        .update_try(
                            &chat.id,
                            move |doc| {
                                let view = view_of.resolve(&doc);
                                if let Some(existing) = doc.frames.iter().find(|f| {
                                    f.kind == DesignFrameKind::Artifact
                                        && f.media_id.as_deref() == Some(media_owned.as_str())
                                        && f.chat_id.as_deref().unwrap_or(&chat_id_m) == chat_id_m
                                }) {
                                    let other_page = if existing.page_id == view.page_id {
                                        None
                                    } else {
                                        doc.pages.iter().find(|p| p.id == existing.page_id).map(|p| p.name.clone())
                                    };
                                    if let Some(page_name) = other_page {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) = json!({
                                            "status": "already",
                                            "frameId": existing.id,
                                            "page": page_name,
                                        });
                                        *elsewhere_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some((existing.page_id.clone(), existing.id.clone()));
                                    } else {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) = json!({
                                            "status": "already",
                                            "frameId": existing.id,
                                        });
                                    }
                                    return Err(unchanged_update_err());
                                }
                                let mut frame =
                                    DesignFrame::new("", DesignFrameKind::Artifact, frame_title, &view.page_id);
                                frame.media_id = Some(media_owned);
                                frame.chat_id = Some(chat_id_m);
                                frame.created_by = DesignAuthor::Person;
                                frame.w = ARTIFACT_FRAME_WIDTH;
                                frame.h = ARTIFACT_FRAME_HEIGHT;
                                let cv = canvas_view(&doc, Some(&view), None, None);
                                let view_box =
                                    DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                                let make_id = || rt_id.new_id();
                                match place_frame(&doc, PlaceFrameInput { frame, x: None, y: None }, view_box, &make_id)
                                {
                                    PlaceFrameResult::Placed { doc: next, id } => {
                                        *outcome_m.lock().unwrap_or_else(|e| e.into_inner()) =
                                            json!({ "status": "placed", "frameId": id });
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
                                before_write: None,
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
                                step: Some(format!("send-to-canvas:{}", read.doc.revision)),
                            });
                        }
                        Err(err) if is_unchanged_update_err(&err) => {}
                        Err(err) => return Err(err.to_string()),
                    }

                    let elsewhere_target = elsewhere.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if let Some((page_id, frame_id)) = elsewhere_target
                        && let Ok(Some(focus_id)) = pages.show(&workspace_id, &page_id, None).await
                        && let Some(ref send_focus) = rt.deps.send_focus
                    {
                        send_focus(
                            &event,
                            FocusRequest {
                                chat_id: chat.id.clone(),
                                page_id,
                                frame_ids: vec![frame_id],
                                focus_id: Some(focus_id),
                                own: None,
                            },
                        );
                    }
                    let result = outcome.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    Ok(result)
                })
            }),
        );
    }

    // designCanvas:export
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:export",
            Arc::new(move |event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let frame_id = parse_frame_id(args.get(1))?;
                    let Some(kind) = parse_export_format(args.get(2)) else {
                        return Err("Invalid export format.".to_owned());
                    };
                    let theme = args.get(3).cloned();
                    let Some(chat) = (rt.deps.get_chat)(chat_id).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if !attended(&chat) {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let ws = design_canvas_workspace_of(&chat);
                    let doc = rt.deps.store.get(&chat.id, Some(&ws)).await.map_err(|e| e.to_string())?.doc;
                    let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if !design_export_formats(frame.kind).contains(&kind) {
                        return Ok(json!({ "error": "unavailable" }));
                    }

                    // Live app or component card frame export
                    if matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component) {
                        let Some(ref live) = rt.deps.app_frames else {
                            return Ok(json!({ "error": "live-off" }));
                        };
                        if !(live.enabled)() {
                            return Ok(json!({ "error": "live-off" }));
                        }
                        let Some(ref render_app) = live.render_app else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        if !matches!(kind, DesignExportFormat::Png | DesignExportFormat::Pdf) {
                            return Ok(json!({ "error": "unavailable" }));
                        }
                        let (Some(app_root), Some(vp)) = (frame.app_root.as_deref(), frame.viewport) else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        let frame_path = if frame.kind == DesignFrameKind::Component {
                            let (Some(cf), Some(en)) = (frame.component_file.as_deref(), frame.export_name.as_deref())
                            else {
                                return Ok(json!({ "error": "unavailable" }));
                            };
                            component_card_path(cf, en)
                        } else {
                            frame.route.clone().unwrap_or_else(|| "/".to_owned())
                        };

                        let resolve_origin = |ws_id: &str| {
                            let ws_owned = ws_id.to_owned();
                            let root_owned = app_root.to_owned();
                            let is_comp = frame.kind == DesignFrameKind::Component;
                            let rt_o = Arc::clone(&rt);
                            async move {
                                let l = rt_o.deps.app_frames.as_ref()?;
                                if is_comp {
                                    let (Some(bs), Some(bfo)) = (&l.boards_snapshot, &l.board_for_origin) else {
                                        return None;
                                    };
                                    let snap = bs(ws_owned.clone()).await;
                                    running_board_origin_from_snapshot(&snap, &ws_owned, &root_owned, bfo).await
                                } else {
                                    let snap = (l.apps_snapshot)(ws_owned.clone()).await;
                                    running_app_origin_from_snapshot(&snap, &ws_owned, &root_owned, &l.app_for_origin)
                                        .await
                                }
                            }
                        };

                        let Some(origin) = resolve_origin(&ws).await else {
                            return Ok(json!({ "error": "app-not-running" }));
                        };
                        let default_name = design_export_file_name(&frame.title, frame.path.as_deref(), kind);
                        let destination = (rt.deps.save_file)(
                            event,
                            SaveFileOptions {
                                default_path: default_name.clone(),
                                filters: vec![export_filter(kind, &default_name)],
                            },
                        )
                        .await;
                        let Some(destination) = destination else {
                            return Ok(json!({ "canceled": true }));
                        };
                        let current = (rt.deps.get_chat)(chat.id.clone()).await;
                        let Some(current) = current.filter(attended) else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        if !(live.enabled)() {
                            return Ok(json!({ "error": "unavailable" }));
                        }
                        let cur_ws = design_canvas_workspace_of(&current);
                        if resolve_origin(&cur_ws).await.as_deref() != Some(origin.as_str()) {
                            return Ok(json!({ "error": "app-not-running" }));
                        }
                        let color_scheme = frame.color_scheme.map(|s| match s {
                            aiden_design_core::schema::DesignColorScheme::Light => "light".to_owned(),
                            aiden_design_core::schema::DesignColorScheme::Dark => "dark".to_owned(),
                        });
                        let req = AppRenderRequest {
                            url: format!("{origin}{frame_path}"),
                            origin,
                            width: vp.width,
                            height: vp.height,
                            format: export_format_str(kind).to_owned(),
                            color_scheme,
                        };
                        return match render_app(req).await {
                            Ok(bytes) if tokio::fs::write(&destination, &bytes).await.is_ok() => {
                                Ok(json!({ "saved": true }))
                            }
                            _ => Ok(json!({ "error": "failed" })),
                        };
                    }

                    let (url, source_file) = if frame.kind == DesignFrameKind::Artifact {
                        let Some(media_id) = frame.media_id.as_deref() else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        let Some(owner) = rt.artifact_owner(&chat, frame).await else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        if kind == DesignExportFormat::Source {
                            return match (rt.deps.export_artifact_source)(event, owner, media_id.to_owned()).await {
                                Ok(true) => Ok(json!({ "saved": true })),
                                Ok(false) => Ok(json!({ "canceled": true })),
                                Err(_) => Ok(json!({ "error": "failed" })),
                            };
                        }
                        let passed_theme = if frame.dark == Some(true) { theme } else { None };
                        let Some(src) = (rt.deps.artifact_preview)(owner, media_id.to_owned(), passed_theme).await
                        else {
                            return Ok(json!({ "error": "missing" }));
                        };
                        (src, None)
                    } else {
                        let root =
                            if can_frame(Some(&chat)) { (rt.deps.workspace_root)(chat.clone()).await } else { None };
                        let (Some(root), Some(frame_path)) = (root, frame.path.as_deref()) else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        let encoded_path = encode_design_url_path(frame_path);
                        let root_for_resolve = root.clone();
                        let resolved =
                            tokio::task::spawn_blocking(move || resolve_design_file(&root_for_resolve, &encoded_path))
                                .await
                                .unwrap_or(DesignResolveResult::Err { status: 404 });
                        let DesignResolveResult::Ok { absolute, .. } = resolved else {
                            return Ok(json!({ "error": "missing" }));
                        };
                        let grant = rt.deps.grants.issue(&chat.id, &root.to_string_lossy());
                        let base_url = design_url(&grant, frame_path);
                        let state = design_tweak_state(frame.dark == Some(true), frame.tweaks.as_ref());
                        (with_design_tweak_query(&base_url, &state), Some(absolute))
                    };

                    let name = design_export_file_name(&frame.title, frame.path.as_deref(), kind);
                    let destination = (rt.deps.save_file)(
                        event,
                        SaveFileOptions { default_path: name.clone(), filters: vec![export_filter(kind, &name)] },
                    )
                    .await;
                    let Some(destination) = destination else {
                        return Ok(json!({ "canceled": true }));
                    };
                    if kind == DesignExportFormat::Source {
                        let Some(src_path) = source_file else {
                            return Ok(json!({ "error": "failed" }));
                        };
                        return match tokio::fs::copy(&src_path, &destination).await {
                            Ok(_) => Ok(json!({ "saved": true })),
                            Err(_) => Ok(json!({ "error": "failed" })),
                        };
                    }
                    let req = ExportRenderRequest {
                        url,
                        width: design_export_width(frame),
                        format: export_format_str(kind).to_owned(),
                        paper: frame.paper.map(|p| paper_str(p).to_owned()),
                        print_mode: frame.print_mode.map(|m| print_mode_str(m).to_owned()),
                    };
                    match (rt.deps.render_frame)(req).await {
                        Ok(bytes) if tokio::fs::write(&destination, &bytes).await.is_ok() => {
                            Ok(json!({ "saved": true }))
                        }
                        _ => Ok(json!({ "error": "failed" })),
                    }
                })
            }),
        );
    }

    // designCanvas:source
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:source",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let frame_id = parse_frame_id(args.get(1))?;
                    let Some(chat) = (rt.deps.get_chat)(chat_id).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if !attended(&chat) {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let ws = design_canvas_workspace_of(&chat);
                    let doc = rt.deps.store.get(&chat.id, Some(&ws)).await.map_err(|e| e.to_string())?.doc;
                    let Some(frame) = doc.frames.iter().find(|f| f.id == frame_id) else {
                        return Ok(json!({ "error": "unavailable" }));
                    };

                    if frame.kind == DesignFrameKind::Artifact
                        && let Some(media_id) = frame.media_id.as_deref()
                    {
                        let Some(owner) = rt.artifact_owner(&chat, frame).await else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        let Some(html) = (rt.deps.artifact_html)(owner, media_id.to_owned()).await else {
                            return Ok(json!({ "error": "missing" }));
                        };
                        let (text, truncated) = truncate_utf8_bytes(html.as_bytes(), DESIGN_SOURCE_MAX_BYTES);
                        return Ok(json!({ "text": text, "truncated": truncated }));
                    }

                    if frame.kind == DesignFrameKind::Component
                        && let (Some(app_root), Some(comp_file)) =
                            (frame.app_root.as_deref(), frame.component_file.as_deref())
                    {
                        if !is_app_root(app_root) || !is_component_canvas_file(comp_file) {
                            return Ok(json!({ "error": "unavailable" }));
                        }
                        let root =
                            if can_frame(Some(&chat)) { (rt.deps.workspace_root)(chat.clone()).await } else { None };
                        let Some(root) = root else {
                            return Ok(json!({ "error": "unavailable" }));
                        };
                        let app_root_owned = app_root.to_owned();
                        let comp_file_owned = comp_file.to_owned();
                        let read_res = tokio::task::spawn_blocking(move || -> Option<(String, bool)> {
                            let ws_real = fs::canonicalize(&root).ok()?;
                            let mut segs: Vec<&str> = Vec::new();
                            if app_root_owned != "." {
                                segs.extend(app_root_owned.split('/'));
                            }
                            segs.extend(comp_file_owned.split('/'));
                            let mut cursor = ws_real.clone();
                            for seg in &segs {
                                cursor.push(seg);
                                let st = fs::symlink_metadata(&cursor).ok()?;
                                if st.file_type().is_symlink() {
                                    return None;
                                }
                            }
                            let file_real = fs::canonicalize(&cursor).ok()?;
                            if !is_path_inside(&ws_real, &file_real, false) {
                                return None;
                            }
                            let mut opened = aiden_fs::read::open_no_follow(&file_real).ok()?;
                            let meta = opened.metadata().ok()?;
                            if !meta.is_file() {
                                return None;
                            }
                            let mut buf = Vec::new();
                            let limit = (DESIGN_SOURCE_MAX_BYTES as u64) + 1;
                            Read::by_ref(&mut opened).take(limit).read_to_end(&mut buf).ok()?;
                            Some(truncate_utf8_bytes(&buf, DESIGN_SOURCE_MAX_BYTES))
                        })
                        .await
                        .ok()
                        .flatten();
                        return match read_res {
                            Some((text, truncated)) => Ok(json!({ "text": text, "truncated": truncated })),
                            None => Ok(json!({ "error": "missing" })),
                        };
                    }

                    if frame.kind != DesignFrameKind::File {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some(frame_path) = frame.path.as_deref() else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let root = if can_frame(Some(&chat)) { (rt.deps.workspace_root)(chat.clone()).await } else { None };
                    let Some(root) = root else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let encoded_path = encode_design_url_path(frame_path);
                    let read_res = tokio::task::spawn_blocking(move || -> Option<(String, bool)> {
                        let DesignResolveResult::Ok { absolute, .. } = resolve_design_file(&root, &encoded_path) else {
                            return None;
                        };
                        let mut opened = fs::File::open(&absolute).ok()?;
                        let mut buf = Vec::new();
                        let limit = (DESIGN_SOURCE_MAX_BYTES as u64) + 1;
                        Read::by_ref(&mut opened).take(limit).read_to_end(&mut buf).ok()?;
                        Some(truncate_utf8_bytes(&buf, DESIGN_SOURCE_MAX_BYTES))
                    })
                    .await
                    .ok()
                    .flatten();
                    match read_res {
                        Some((text, truncated)) => Ok(json!({ "text": text, "truncated": truncated })),
                        None => Ok(json!({ "error": "missing" })),
                    }
                })
            }),
        );
    }

    // designCanvas:editText
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:editText",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let frame_id = parse_frame_id(args.get(1))?;
                    let Some(changes) = parse_text_changes(args.get(2)) else {
                        return Err("Invalid text change.".to_owned());
                    };
                    let stamp = match args.get(3) {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) if s.len() <= 1024 => Some(s.clone()),
                        Some(_) => return Err("Invalid stamp.".to_owned()),
                    };
                    let res = rewrite_frame_file(&rt, &chat_id, &frame_id, move |source, frame_path| {
                        let stamp_ctx = DesignTextStamp { stamp: stamp.as_deref(), path: frame_path };
                        match plan_design_text_edit(source, &changes, Some(stamp_ctx)) {
                            DesignTextEditPlan::Ok { source: next } => Ok((next, ())),
                            DesignTextEditPlan::Err { reason } => Err(text_edit_failure_str(reason)),
                        }
                    })
                    .await;
                    match res {
                        RewriteOutcome::Ok(()) => Ok(json!({ "ok": true })),
                        RewriteOutcome::Err(reason) => Ok(json!({ "ok": false, "reason": reason })),
                    }
                })
            }),
        );
    }

    // designCanvas:bakeTweaks
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:bakeTweaks",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let frame_id = parse_frame_id(args.get(1))?;
                    let raw_vals = args.get(2);
                    let parsed_tweaks = match raw_vals {
                        None | Some(Value::Null) => None,
                        Some(v) => {
                            let av = aiden_json::Value::from(v.clone());
                            match parse_design_tweak_values(Some(&av)) {
                                Some(t) => Some(t),
                                None => return Err("Invalid tweak values.".to_owned()),
                            }
                        }
                    };
                    let res =
                        rewrite_frame_file(
                            &rt,
                            &chat_id,
                            &frame_id,
                            move |source, _| match bake_design_tweak_defaults(source, parsed_tweaks.as_ref()) {
                                DesignTweakBake::Ok { source: next, written, previous, kept } => {
                                    let after_digest = sha256_hex(&next);
                                    Ok((next, (source.to_owned(), after_digest, written, previous, kept)))
                                }
                                DesignTweakBake::Err { reason } => Err(tweak_bake_failure_str(reason)),
                            },
                        )
                        .await;
                    match res {
                        RewriteOutcome::Ok((before, after_digest, written, previous, kept)) => {
                            let undo_id = Uuid::new_v4().to_string();
                            let key = format!("{chat_id}\n{frame_id}");
                            {
                                let mut map = rt.tweak_undo.lock().unwrap_or_else(|e| e.into_inner());
                                map.shift_remove(&key);
                                map.insert(key, TweakUndoEntry { id: undo_id.clone(), before, after_digest });
                                while map.len() > TWEAK_UNDO_LIMIT {
                                    map.shift_remove_index(0);
                                }
                            }
                            Ok(json!({
                                "ok": true,
                                "written": written,
                                "previous": previous,
                                "kept": kept,
                                "undoId": undo_id,
                            }))
                        }
                        RewriteOutcome::Err(reason) => Ok(json!({ "ok": false, "reason": reason })),
                    }
                })
            }),
        );
    }

    // designCanvas:undoBakeTweaks
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:undoBakeTweaks",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let chat_id = HandlerRuntime::assert_chat_id(args.first())?;
                    let frame_id = parse_frame_id(args.get(1))?;
                    let Some(undo_id) = args.get(2).and_then(Value::as_str) else {
                        return Err("Invalid undo.".to_owned());
                    };
                    if undo_id.is_empty() || undo_id.len() > 64 {
                        return Err("Invalid undo.".to_owned());
                    }
                    let key = format!("{chat_id}\n{frame_id}");
                    let saved = {
                        let map = rt.tweak_undo.lock().unwrap_or_else(|e| e.into_inner());
                        map.get(&key).map(|e| (e.id.clone(), e.before.clone(), e.after_digest.clone()))
                    };
                    let Some((saved_id, before, after_digest)) = saved else {
                        return Ok(json!({ "ok": false, "reason": "unchanged" }));
                    };
                    if saved_id != undo_id {
                        return Ok(json!({ "ok": false, "reason": "changed" }));
                    }
                    let res = rewrite_frame_file(&rt, &chat_id, &frame_id, move |source, _| {
                        if sha256_hex(source) == after_digest { Ok((before, ())) } else { Err("changed") }
                    })
                    .await;
                    match res {
                        RewriteOutcome::Ok(()) => Ok(json!({ "ok": true })),
                        RewriteOutcome::Err(reason) => Ok(json!({ "ok": false, "reason": reason })),
                    }
                })
            }),
        );
    }

    // designCanvas:designSystem
    {
        let rt = Arc::clone(rt);
        ipc.handle(
            "designCanvas:designSystem",
            Arc::new(move |_event, args| {
                let rt = Arc::clone(&rt);
                Box::pin(async move {
                    if !(rt.deps.enabled)() {
                        return Err(UNAVAILABLE_ERR.to_owned());
                    }
                    let Some(req) = args.first().and_then(Value::as_object) else {
                        return Err("Invalid design system request.".to_owned());
                    };
                    let chat_id = HandlerRuntime::assert_chat_id(req.get("chatId"))?;
                    let Some(ref dmd) = rt.deps.design_md else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if !(dmd.enabled)() {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some(chat) = (rt.deps.get_chat)(chat_id).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if !attended(&chat) {
                        return Ok(json!({ "error": "unavailable" }));
                    }
                    let Some(root) = (rt.deps.workspace_root)(chat).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    let raw_app_root = match req.get("appRoot") {
                        None | Some(Value::Null) => {
                            let default_root = if let Some(ref roots_fn) = dmd.app_roots {
                                roots_fn(&root).await.into_iter().next().unwrap_or_else(|| ".".to_owned())
                            } else {
                                ".".to_owned()
                            };
                            Value::String(default_root)
                        }
                        Some(v) => v.clone(),
                    };
                    let Some(app) = checked_app_root(root.clone(), Some(raw_app_root)).await else {
                        return Ok(json!({ "error": "unavailable" }));
                    };
                    if let Some(ref custom_reader) = dmd.reader {
                        return Ok(custom_reader(&root, &app).await);
                    }
                    Ok(read_design_system_json(&rt.default_design_md_reader, &root, &app).await)
                })
            }),
        );
    }
}
