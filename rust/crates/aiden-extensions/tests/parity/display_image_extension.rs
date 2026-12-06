//! port-of: main/services/display-image-extension.test.ts

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{CancelSignal, ToolUpdates};
use aiden_chats::chat_artifacts::{
    ChatImageArtifact, MAX_DISPLAY_IMAGE_BYTES_PER_CHAT, MAX_DISPLAY_IMAGE_DIMENSION, MAX_DISPLAY_IMAGE_PIXELS,
    MAX_DISPLAY_IMAGE_PIXELS_PER_RESPONSE, MAX_DISPLAY_IMAGES_PER_CHAT,
};
use aiden_extensions::display_image::{
    DISPLAY_IMAGE_EXTENSION_ID, DISPLAY_IMAGE_TOOL_NAME, DisplayImageExtensionOptions, DisplayImageExtensionScope,
    GeneratedImageInput, ImageArtifactSource, ModelOperationsChatPlan, ModelOperationsStaging,
    create_display_image_extension, create_display_image_extension_runtime, displayed_assistant_image_usage,
    generation_has_visible_output, has_canonical_base64_padding, plan_model_operations_for_chat,
    should_enable_display_image_extension, should_enable_image_generation,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::Content;
use aiden_tools::seam::ReplayPolicy;
use base64::Engine;

const ONE_PIXEL_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn one_pixel_png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_PNG_B64).unwrap()
}

fn png_with_dimensions(width: u32, height: u32) -> Vec<u8> {
    let mut png = one_pixel_png();
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png[20..24].copy_from_slice(&height.to_be_bytes());
    png
}

fn png_with_animation_control() -> Vec<u8> {
    let png = one_pixel_png();
    let iend = png.windows(4).position(|w| w == b"IEND").unwrap();
    let chunk_start = iend - 4;
    let mut actl = vec![0u8; 20];
    actl[0..4].copy_from_slice(&8u32.to_be_bytes());
    actl[4..8].copy_from_slice(b"acTL");
    actl[8..12].copy_from_slice(&1u32.to_be_bytes());
    let mut out = Vec::new();
    out.extend_from_slice(&png[..chunk_start]);
    out.extend_from_slice(&actl);
    out.extend_from_slice(&png[chunk_start..]);
    out
}

fn gif_with_out_of_bounds_frame() -> Vec<u8> {
    let mut out = b"GIF89a".to_vec();
    out.extend_from_slice(&[1, 0, 1, 0, 0, 0, 0, 0x2c, 0, 0, 0, 0, 2, 0, 1, 0, 0, 2, 1, 0, 0, 0x3b]);
    out
}

fn webp_with_mismatched_embedded_frame() -> Vec<u8> {
    let mut extended = vec![0u8; 18];
    extended[0..4].copy_from_slice(b"VP8X");
    extended[4..8].copy_from_slice(&10u32.to_le_bytes());
    let mut lossless = vec![0u8; 14];
    lossless[0..4].copy_from_slice(b"VP8L");
    lossless[4..8].copy_from_slice(&5u32.to_le_bytes());
    lossless[8] = 0x2f;
    lossless[9..13].copy_from_slice(&1u32.to_le_bytes());
    let mut body = Vec::new();
    body.extend_from_slice(&extended);
    body.extend_from_slice(&lossless);
    let mut webp = vec![0u8; 12 + body.len()];
    webp[0..4].copy_from_slice(b"RIFF");
    let riff_size = (webp.len() - 8) as u32;
    webp[4..8].copy_from_slice(&riff_size.to_le_bytes());
    webp[8..12].copy_from_slice(b"WEBP");
    webp[12..].copy_from_slice(&body);
    webp
}

fn obj(v: Value) -> Object {
    match v {
        Value::Object(o) => o,
        _ => panic!("expected object"),
    }
}

fn noop_artifact() -> aiden_extensions::display_image::OnImageArtifactFn {
    Arc::new(|_, _, _| Box::pin(async { Ok(true) }))
}

fn opts(root: Option<std::path::PathBuf>) -> DisplayImageExtensionOptions {
    DisplayImageExtensionOptions {
        workspace_root: root,
        artifact_namespace: None,
        existing_chat_image_bytes: 0,
        existing_chat_image_count: 0,
        existing_chat_image_pixels: 0,
        on_artifact: noop_artifact(),
        before_artifact: None,
    }
}

/// ts: an artifact-only assistant reply is visible terminal output
#[test]
fn an_artifact_only_assistant_reply_is_visible_terminal_output() {
    assert!(generation_has_visible_output("", 1));
    assert!(!generation_has_visible_output("", 0));
    assert!(generation_has_visible_output("Done", 0));
}

/// ts: the first-party Pi extension emits a bounded structured image artifact
#[tokio::test]
async fn the_first_party_pi_extension_emits_a_bounded_structured_image_artifact() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("previews")).unwrap();
    std::fs::write(dir.path().join("previews/page.png"), one_pixel_png()).unwrap();
    let artifacts: Arc<Mutex<Vec<ChatImageArtifact>>> = Arc::default();
    let sources: Arc<Mutex<Vec<ImageArtifactSource>>> = Arc::default();
    let a_cb = artifacts.clone();
    let s_cb = sources.clone();
    let ext = create_display_image_extension(DisplayImageExtensionOptions {
        on_artifact: Arc::new(move |artifact, _dims, source| {
            let a_cb = a_cb.clone();
            let s_cb = s_cb.clone();
            Box::pin(async move {
                a_cb.lock().unwrap().push(artifact);
                s_cb.lock().unwrap().push(source);
                Ok(true)
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    let tool = ext.tools().into_iter().next().unwrap();
    assert_eq!(ext.id(), DISPLAY_IMAGE_EXTENSION_ID);
    assert!(ext.system_prompt().unwrap_or_default().contains("display_image"));
    assert_eq!(tool.name(), DISPLAY_IMAGE_TOOL_NAME);
    assert_eq!(tool.replay(), Some(ReplayPolicy::Never));

    let res = tool
        .execute("call-1", obj(json!({ "path": "previews/page.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    let text = match res.content.first() {
        Some(Content::Text(t)) => t.text.as_str(),
        _ => "",
    };
    assert!(text.contains("1×1"), "{text}");
    assert_eq!(
        *sources.lock().unwrap(),
        vec![ImageArtifactSource { tool: "display_image", tool_call_id: "call-1".to_owned() }]
    );
    let arts = artifacts.lock().unwrap();
    assert_eq!(arts.len(), 1);
    assert_eq!(arts[0].attachment.name, "page.png");
    assert_eq!(arts[0].attachment.mime_type, "image/png");
    assert_eq!(arts[0].attachment.size, one_pixel_png().len() as u64);
    assert_eq!(arts[0].attachment.data, ONE_PIXEL_PNG_B64);
}

/// ts: display_image rejects absolute paths and workspace escapes
#[tokio::test]
async fn display_image_rejects_absolute_paths_and_workspace_escapes() {
    let dir = tempfile::tempdir().unwrap();
    let ext = create_display_image_extension(opts(Some(dir.path().to_path_buf()))).unwrap();
    let tool = ext.tools().into_iter().next().unwrap();
    let err1 = tool
        .execute("absolute", obj(json!({ "path": "/tmp/outside.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap_err();
    assert!(err1.0.to_ascii_lowercase().contains("relative"), "{}", err1.0);
    let err2 = tool
        .execute("escape", obj(json!({ "path": "../outside.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap_err();
    assert!(err2.0.to_ascii_lowercase().contains("outside"), "{}", err2.0);
}

/// ts: display_image reads an authorized workspace opened through a symlink
#[tokio::test]
async fn display_image_reads_an_authorized_workspace_opened_through_a_symlink() {
    let root = tempfile::tempdir().unwrap();
    let link_parent = tempfile::tempdir().unwrap();
    let linked_root = link_parent.path().join("linked-workspace");
    std::fs::write(root.path().join("page.png"), one_pixel_png()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path(), &linked_root).unwrap();
    let emitted = Arc::new(AtomicBool::new(false));
    let e_cb = emitted.clone();
    let ext = create_display_image_extension(DisplayImageExtensionOptions {
        on_artifact: Arc::new(move |_, _, _| {
            let e_cb = e_cb.clone();
            Box::pin(async move {
                e_cb.store(true, Ordering::SeqCst);
                Ok(true)
            })
        }),
        ..opts(Some(linked_root))
    })
    .unwrap();
    let tool = ext.tools().into_iter().next().unwrap();
    tool.execute("linked-root", obj(json!({ "path": "page.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert!(emitted.load(Ordering::SeqCst));
}

/// ts: display_image rejects dangerous decoded dimensions before emitting
#[tokio::test]
async fn display_image_rejects_dangerous_decoded_dimensions_before_emitting() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("oversized.png"), png_with_dimensions((MAX_DISPLAY_IMAGE_DIMENSION + 1) as u32, 1))
        .unwrap();
    let emitted = Arc::new(AtomicBool::new(false));
    let e_cb = emitted.clone();
    let ext = create_display_image_extension(DisplayImageExtensionOptions {
        on_artifact: Arc::new(move |_, _, _| {
            let e_cb = e_cb.clone();
            Box::pin(async move {
                e_cb.store(true, Ordering::SeqCst);
                Ok(true)
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    let tool = ext.tools().into_iter().next().unwrap();
    let err = tool
        .execute("large", obj(json!({ "path": "oversized.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap_err();
    assert!(err.0.to_ascii_lowercase().contains("decode safely"), "{}", err.0);
    assert!(!emitted.load(Ordering::SeqCst));
}

/// ts: display_image rejects truncated raster bodies before claiming display
#[tokio::test]
async fn display_image_rejects_truncated_raster_bodies_before_claiming_display() {
    let dir = tempfile::tempdir().unwrap();
    let mut truncated = vec![0u8; 24];
    truncated[0..8].copy_from_slice(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    truncated[16..20].copy_from_slice(&1u32.to_be_bytes());
    truncated[20..24].copy_from_slice(&1u32.to_be_bytes());
    std::fs::write(dir.path().join("truncated.png"), truncated).unwrap();
    let emitted = Arc::new(AtomicBool::new(false));
    let e_cb = emitted.clone();
    let ext = create_display_image_extension(DisplayImageExtensionOptions {
        on_artifact: Arc::new(move |_, _, _| {
            let e_cb = e_cb.clone();
            Box::pin(async move {
                e_cb.store(true, Ordering::SeqCst);
                Ok(true)
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    let tool = ext.tools().into_iter().next().unwrap();
    let err = tool
        .execute("truncated", obj(json!({ "path": "truncated.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap_err();
    assert!(err.0.to_ascii_lowercase().contains("malformed"), "{}", err.0);
    assert!(!emitted.load(Ordering::SeqCst));
}

/// ts: display_image rejects animated and oversized embedded raster frames
#[tokio::test]
async fn display_image_rejects_animated_and_oversized_embedded_raster_frames() {
    let dir = tempfile::tempdir().unwrap();
    let ext = create_display_image_extension(opts(Some(dir.path().to_path_buf()))).unwrap();
    let tool = ext.tools().into_iter().next().unwrap();
    for (name, bytes) in [
        ("animated.png", png_with_animation_control()),
        ("frame.gif", gif_with_out_of_bounds_frame()),
        ("frame.webp", webp_with_mismatched_embedded_frame()),
    ] {
        std::fs::write(dir.path().join(name), bytes).unwrap();
        let err = tool
            .execute(name, obj(json!({ "path": name })), CancelSignal::new(), ToolUpdates::new())
            .await
            .unwrap_err();
        assert!(err.0.to_ascii_lowercase().contains("malformed"), "{name}: {}", err.0);
    }
}

/// ts: display_image enforces an aggregate decoded-pixel budget per response
#[tokio::test]
async fn display_image_enforces_an_aggregate_decoded_pixel_budget_per_response() {
    let dir = tempfile::tempdir().unwrap();
    let width = 5_000u32;
    let height = (MAX_DISPLAY_IMAGE_PIXELS / width as u64) as u32;
    assert_eq!(width as u64 * height as u64 * 2, MAX_DISPLAY_IMAGE_PIXELS_PER_RESPONSE);
    for name in ["first.png", "second.png", "third.png"] {
        std::fs::write(dir.path().join(name), png_with_dimensions(width, height)).unwrap();
    }
    let ext = create_display_image_extension(opts(Some(dir.path().to_path_buf()))).unwrap();
    let tool = ext.tools().into_iter().next().unwrap();
    tool.execute("first", obj(json!({ "path": "first.png" })), CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    tool.execute("second", obj(json!({ "path": "second.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    let err = tool
        .execute("third", obj(json!({ "path": "third.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap_err();
    assert!(err.0.to_ascii_lowercase().contains("decoded-pixel"), "{}", err.0);
}

/// ts: cancellation immediately before presentation emits no artifact
#[tokio::test]
async fn cancellation_immediately_before_presentation_emits_no_artifact() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("page.png"), one_pixel_png()).unwrap();
    let signal = CancelSignal::new();
    let sig_cb = signal.clone();
    let emitted = Arc::new(AtomicBool::new(false));
    let e_cb = emitted.clone();
    let ext = create_display_image_extension(DisplayImageExtensionOptions {
        before_artifact: Some(Arc::new(move || {
            let sig_cb = sig_cb.clone();
            Box::pin(async move {
                sig_cb.cancel();
                Ok(())
            })
        })),
        on_artifact: Arc::new(move |_, _, _| {
            let e_cb = e_cb.clone();
            Box::pin(async move {
                e_cb.store(true, Ordering::SeqCst);
                Ok(true)
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    let tool = ext.tools().into_iter().next().unwrap();
    let err =
        tool.execute("cancelled", obj(json!({ "path": "page.png" })), signal, ToolUpdates::new()).await.unwrap_err();
    assert!(err.0.to_ascii_lowercase().contains("cancelled"), "{}", err.0);
    assert!(!emitted.load(Ordering::SeqCst));
}

/// ts: scope and cumulative quotas keep the extension bounded to foreground workspace chat
#[tokio::test]
async fn scope_and_cumulative_quotas_keep_the_extension_bounded_to_foreground_workspace_chat() {
    let base = DisplayImageExtensionScope {
        usage_source: Some("chat".to_owned()),
        interaction_surface: None,
        assistant_mode: false,
        workspace_root: Some("/workspace".to_owned()),
        permission: "ask".to_owned(),
        excluded: false,
    };
    assert!(should_enable_display_image_extension(&base));
    assert!(!should_enable_display_image_extension(&DisplayImageExtensionScope {
        usage_source: Some("scheduled".to_owned()),
        ..base.clone()
    }));
    assert!(!should_enable_display_image_extension(&DisplayImageExtensionScope {
        interaction_surface: Some("telegram".to_owned()),
        ..base.clone()
    }));
    assert!(!should_enable_display_image_extension(&DisplayImageExtensionScope {
        assistant_mode: true,
        ..base.clone()
    }));
    assert!(!should_enable_display_image_extension(&DisplayImageExtensionScope {
        workspace_root: None,
        ..base.clone()
    }));
    assert!(!should_enable_display_image_extension(&DisplayImageExtensionScope {
        permission: "none".to_owned(),
        ..base.clone()
    }));
    assert!(!should_enable_display_image_extension(&DisplayImageExtensionScope { excluded: true, ..base }));

    let usage = displayed_assistant_image_usage(&[
        json!({ "role": "user", "attachments": [{ "kind": "image", "size": 50 }] }),
        json!({ "role": "assistant", "attachments": [{ "kind": "image", "size": one_pixel_png().len(), "mimeType": "image/png", "data": ONE_PIXEL_PNG_B64 }] }),
        json!({ "role": "assistant", "attachments": [{ "kind": "text", "size": 100 }] }),
    ]);
    assert_eq!(usage, (one_pixel_png().len() as u64, 1, 1));

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("page.png"), one_pixel_png()).unwrap();
    for o in [
        DisplayImageExtensionOptions {
            existing_chat_image_bytes: MAX_DISPLAY_IMAGE_BYTES_PER_CHAT,
            ..opts(Some(dir.path().to_path_buf()))
        },
        DisplayImageExtensionOptions {
            existing_chat_image_count: MAX_DISPLAY_IMAGES_PER_CHAT,
            ..opts(Some(dir.path().to_path_buf()))
        },
    ] {
        let ext = create_display_image_extension(o).unwrap();
        let tool = ext.tools().into_iter().next().unwrap();
        let err = tool
            .execute("quota", obj(json!({ "path": "page.png" })), CancelSignal::new(), ToolUpdates::new())
            .await
            .unwrap_err();
        assert!(err.0.to_ascii_lowercase().contains("limit"), "{}", err.0);
    }
}

/// ts: image generation runs in folderless chats while workspace chats still need a file permission
#[test]
fn image_generation_runs_in_folderless_chats_while_workspace_chats_still_need_a_file_permission() {
    let base = DisplayImageExtensionScope {
        usage_source: Some("chat".to_owned()),
        interaction_surface: None,
        assistant_mode: false,
        workspace_root: Some("/workspace".to_owned()),
        permission: "ask".to_owned(),
        excluded: false,
    };
    let cases = [
        (base.clone(), true, true),
        (DisplayImageExtensionScope { workspace_root: None, ..base.clone() }, true, false),
        (DisplayImageExtensionScope { permission: "none".to_owned(), ..base.clone() }, false, false),
        (
            DisplayImageExtensionScope { workspace_root: None, permission: "none".to_owned(), ..base.clone() },
            true,
            false,
        ),
        (DisplayImageExtensionScope { usage_source: Some("scheduled".to_owned()), ..base.clone() }, false, false),
        (DisplayImageExtensionScope { interaction_surface: Some("telegram".to_owned()), ..base.clone() }, false, false),
        (DisplayImageExtensionScope { assistant_mode: true, ..base.clone() }, false, false),
        (DisplayImageExtensionScope { workspace_root: None, excluded: true, ..base }, false, false),
    ];
    for (scope, generation, disp) in cases {
        assert_eq!(should_enable_image_generation(&scope), generation);
        assert_eq!(should_enable_display_image_extension(&scope), disp);
    }
}

/// ts: a chat turn's model-operations plan keeps folderless chats image-only and resilient
#[test]
fn a_chat_turns_model_operations_plan_keeps_folderless_chats_image_only_and_resilient() {
    let ws = DisplayImageExtensionScope {
        usage_source: Some("chat".to_owned()),
        interaction_surface: None,
        assistant_mode: false,
        workspace_root: Some("/workspace".to_owned()),
        permission: "ask".to_owned(),
        excluded: false,
    };
    let folderless = DisplayImageExtensionScope { workspace_root: None, ..ws.clone() };
    let off = ModelOperationsChatPlan {
        image_tools: false,
        classify: false,
        display_image: false,
        setup_hint: false,
        staging: ModelOperationsStaging::Ok,
    };
    assert_eq!(
        plan_model_operations_for_chat(&folderless, true, true),
        ModelOperationsChatPlan { image_tools: true, ..off }
    );
    assert_eq!(
        plan_model_operations_for_chat(&folderless, false, true),
        ModelOperationsChatPlan { setup_hint: true, ..off }
    );
    assert_eq!(
        plan_model_operations_for_chat(&folderless, true, false),
        ModelOperationsChatPlan { staging: ModelOperationsStaging::Skip, ..off }
    );
    assert_eq!(
        plan_model_operations_for_chat(
            &DisplayImageExtensionScope { permission: "none".to_owned(), ..ws.clone() },
            true,
            true
        ),
        off
    );
    assert_eq!(
        plan_model_operations_for_chat(&ws, false, true),
        ModelOperationsChatPlan { image_tools: true, classify: true, display_image: true, ..off }
    );
    assert_eq!(
        plan_model_operations_for_chat(&ws, true, false),
        ModelOperationsChatPlan { staging: ModelOperationsStaging::Fail, ..off }
    );
    assert_eq!(
        plan_model_operations_for_chat(
            &DisplayImageExtensionScope { usage_source: Some("scheduled".to_owned()), ..folderless },
            true,
            true
        ),
        off
    );
}

/// ts: a runtime without a workspace presents generated images but offers no display_image tool
#[tokio::test]
async fn a_runtime_without_a_workspace_presents_generated_images_but_offers_no_display_image_tool() {
    let artifacts: Arc<Mutex<Vec<ChatImageArtifact>>> = Arc::default();
    let sources: Arc<Mutex<Vec<ImageArtifactSource>>> = Arc::default();
    let a_cb = artifacts.clone();
    let s_cb = sources.clone();
    let runtime = create_display_image_extension_runtime(DisplayImageExtensionOptions {
        artifact_namespace: Some("folderless".to_owned()),
        existing_chat_image_count: MAX_DISPLAY_IMAGES_PER_CHAT - 1,
        on_artifact: Arc::new(move |artifact, _, source| {
            let a_cb = a_cb.clone();
            let s_cb = s_cb.clone();
            Box::pin(async move {
                a_cb.lock().unwrap().push(artifact);
                s_cb.lock().unwrap().push(source);
                Ok(true)
            })
        }),
        ..opts(None)
    })
    .unwrap();
    assert!(runtime.extension.is_none());
    let img = GeneratedImageInput { mime_type: "image/png".to_owned(), data: ONE_PIXEL_PNG_B64.to_owned() };
    runtime.present_generated_image("generated", &img, None).await.unwrap();
    assert_eq!(artifacts.lock().unwrap().len(), 1);
    assert_eq!(
        *sources.lock().unwrap(),
        vec![ImageArtifactSource { tool: "generate_image", tool_call_id: "generated".to_owned() }]
    );
    assert_eq!(artifacts.lock().unwrap()[0].attachment.name, "Generated image.png");
    assert_eq!(artifacts.lock().unwrap()[0].attachment.data, ONE_PIXEL_PNG_B64);

    let err = runtime.present_generated_image("over", &img, None).await.unwrap_err();
    assert!(err.contains("image-count limit"), "{err}");
    assert!(
        runtime
            .present_generated_image(
                "bad",
                &GeneratedImageInput { mime_type: "image/png".to_owned(), data: "!!!!".to_owned() },
                None
            )
            .await
            .is_err()
    );
}

/// ts: provider retries retain already-presented artifacts and their response budget
#[tokio::test]
async fn provider_retries_retain_already_presented_artifacts_and_their_response_budget() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("page.png"), one_pixel_png()).unwrap();
    let emitted = Arc::new(AtomicUsize::new(0));
    let e_cb = emitted.clone();
    let runtime = create_display_image_extension_runtime(DisplayImageExtensionOptions {
        on_artifact: Arc::new(move |_, _, _| {
            let e_cb = e_cb.clone();
            Box::pin(async move {
                e_cb.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    let tool = runtime.extension.as_ref().unwrap().tools().into_iter().next().unwrap();
    for i in 0..20 {
        tool.execute(
            &format!("before-retry-{i}"),
            obj(json!({ "path": "page.png" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    }
    let err = tool
        .execute("after-retry", obj(json!({ "path": "page.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap_err();
    assert!(err.0.to_ascii_lowercase().contains("up to 20 images"), "{}", err.0);
    assert_eq!(emitted.load(Ordering::SeqCst), 20);
}

/// ts: duplicate tool delivery does not consume presentation quota twice
#[tokio::test]
async fn duplicate_tool_delivery_does_not_consume_presentation_quota_twice() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("page.png"), one_pixel_png()).unwrap();
    let presented: Arc<Mutex<BTreeSet<String>>> = Arc::default();
    let emitted = Arc::new(AtomicUsize::new(0));
    let p_cb = presented.clone();
    let e_cb = emitted.clone();
    let runtime = create_display_image_extension_runtime(DisplayImageExtensionOptions {
        on_artifact: Arc::new(move |artifact, _, _| {
            let p_cb = p_cb.clone();
            let e_cb = e_cb.clone();
            Box::pin(async move {
                if !p_cb.lock().unwrap().insert(artifact.attachment.id) {
                    return Ok(false);
                }
                e_cb.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    let tool = runtime.extension.as_ref().unwrap().tools().into_iter().next().unwrap();
    tool.execute("duplicate", obj(json!({ "path": "page.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    tool.execute("duplicate", obj(json!({ "path": "page.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    for i in 0..19 {
        tool.execute(
            &format!("unique-{i}"),
            obj(json!({ "path": "page.png" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    }
    assert_eq!(emitted.load(Ordering::SeqCst), 20);
    let err = tool
        .execute("over-limit", obj(json!({ "path": "page.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap_err();
    assert!(err.0.to_ascii_lowercase().contains("up to 20 images"), "{}", err.0);
}

/// ts: generated and workspace images share serialized count and pixel budgets
#[tokio::test]
async fn generated_and_workspace_images_share_serialized_count_and_pixel_budgets() {
    let dir = tempfile::tempdir().unwrap();
    let large = png_with_dimensions(4000, 5000);
    std::fs::write(dir.path().join("large.png"), &large).unwrap();
    let artifacts: Arc<Mutex<Vec<ChatImageArtifact>>> = Arc::default();
    let a_cb = artifacts.clone();
    let runtime = create_display_image_extension_runtime(DisplayImageExtensionOptions {
        on_artifact: Arc::new(move |artifact, _, _| {
            let a_cb = a_cb.clone();
            Box::pin(async move {
                a_cb.lock().unwrap().push(artifact);
                Ok(true)
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    runtime
        .present_generated_image(
            "generated",
            &GeneratedImageInput {
                mime_type: "image/png".to_owned(),
                data: base64::engine::general_purpose::STANDARD.encode(&large),
            },
            None,
        )
        .await
        .unwrap();
    runtime.extension.as_ref().unwrap().tools()[0]
        .execute("workspace", obj(json!({ "path": "large.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    let err = runtime
        .present_generated_image(
            "overflow",
            &GeneratedImageInput { mime_type: "image/png".to_owned(), data: ONE_PIXEL_PNG_B64.to_owned() },
            None,
        )
        .await
        .unwrap_err();
    assert!(err.contains("pixel limit"), "{err}");
    assert_eq!(artifacts.lock().unwrap().len(), 2);
    assert_eq!(artifacts.lock().unwrap()[0].attachment.name, "Generated image.png");

    let limited = create_display_image_extension_runtime(DisplayImageExtensionOptions {
        existing_chat_image_count: MAX_DISPLAY_IMAGES_PER_CHAT - 1,
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    limited
        .present_generated_image(
            "last",
            &GeneratedImageInput { mime_type: "image/png".to_owned(), data: ONE_PIXEL_PNG_B64.to_owned() },
            None,
        )
        .await
        .unwrap();
    let err = limited.extension.as_ref().unwrap().tools()[0]
        .execute("over", obj(json!({ "path": "large.png" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap_err();
    assert!(err.0.contains("limit"), "{}", err.0);
}

/// ts: generated images retain dedup identity and do not consume budget on declined presentation
#[tokio::test]
async fn generated_images_retain_dedup_identity_and_do_not_consume_budget_on_declined_presentation() {
    let dir = tempfile::tempdir().unwrap();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let accept = Arc::new(AtomicBool::new(false));
    let s_cb = seen.clone();
    let a_cb = accept.clone();
    let runtime = create_display_image_extension_runtime(DisplayImageExtensionOptions {
        artifact_namespace: Some("generation".to_owned()),
        existing_chat_image_count: MAX_DISPLAY_IMAGES_PER_CHAT - 1,
        on_artifact: Arc::new(move |artifact, _, _| {
            let s_cb = s_cb.clone();
            let a_cb = a_cb.clone();
            Box::pin(async move {
                s_cb.lock().unwrap().push(artifact.attachment.id);
                Ok(a_cb.load(Ordering::SeqCst))
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    let img = GeneratedImageInput { mime_type: "image/png".to_owned(), data: ONE_PIXEL_PNG_B64.to_owned() };
    runtime.present_generated_image("call", &img, None).await.unwrap();
    accept.store(true, Ordering::SeqCst);
    runtime.present_generated_image("call", &img, None).await.unwrap();
    {
        let s = seen.lock().unwrap();
        assert_eq!(s[0], s[1]);
    }
    let err = runtime.present_generated_image("another", &img, None).await.unwrap_err();
    assert!(err.contains("image-count limit"), "{err}");
    assert_eq!(seen.lock().unwrap().len(), 2);
}

/// ts: generated images share existing chat byte budgets and cancellation before staging
#[tokio::test]
async fn generated_images_share_existing_chat_byte_budgets_and_cancellation_before_staging() {
    let dir = tempfile::tempdir().unwrap();
    let img = GeneratedImageInput { mime_type: "image/png".to_owned(), data: ONE_PIXEL_PNG_B64.to_owned() };
    let staged = Arc::new(AtomicUsize::new(0));
    let s_cb = staged.clone();
    let runtime = create_display_image_extension_runtime(DisplayImageExtensionOptions {
        existing_chat_image_bytes: MAX_DISPLAY_IMAGE_BYTES_PER_CHAT - one_pixel_png().len() as u64 + 1,
        on_artifact: Arc::new(move |_, _, _| {
            let s_cb = s_cb.clone();
            Box::pin(async move {
                s_cb.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    let err = runtime.present_generated_image("bytes", &img, None).await.unwrap_err();
    assert!(err.contains("storage limit"), "{err}");

    let signal = CancelSignal::new();
    let sig_cb = signal.clone();
    let s_cb2 = staged.clone();
    let cancelled = create_display_image_extension_runtime(DisplayImageExtensionOptions {
        before_artifact: Some(Arc::new(move || {
            let sig_cb = sig_cb.clone();
            Box::pin(async move {
                sig_cb.cancel();
                Ok(())
            })
        })),
        on_artifact: Arc::new(move |_, _, _| {
            let s_cb2 = s_cb2.clone();
            Box::pin(async move {
                s_cb2.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })
        }),
        ..opts(Some(dir.path().to_path_buf()))
    })
    .unwrap();
    let err = cancelled.present_generated_image("cancel", &img, Some(&signal)).await.unwrap_err();
    assert!(err.to_ascii_lowercase().contains("abort"), "{err}");
    assert_eq!(staged.load(Ordering::SeqCst), 0);
}

/// ts: canonical base64 padding agrees with a decode and re-encode round trip
#[test]
fn canonical_base64_padding_agrees_with_a_decode_and_re_encode_round_trip() {
    let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for ch in alphabet.chars() {
        for data in [format!("AA{ch}="), format!("A{ch}=="), format!("AAA{ch}")] {
            let round_trips = base64::engine::general_purpose::STANDARD
                .decode(&data)
                .ok()
                .is_some_and(|b| base64::engine::general_purpose::STANDARD.encode(b) == data);
            assert_eq!(has_canonical_base64_padding(&data), round_trips, "{data}");
        }
    }
}
