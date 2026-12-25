//! port-of: main/services/preview-visual-tool.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_agent_core::{AgentTool, CancelSignal, ToolUpdates};
use aiden_extensions::preview_visual::{
    DrawnVisual, DrawnVisualLayout, DrawnVisuals, MAX_FAILED_PREVIEWS_PER_VERSION, PreviewCaptureFn,
    PreviewVisualToolOptions, create_preview_visual_tool,
};
use aiden_genui_core::snapshot_core::{CapturedPreviewImage, VisualPreviewOutcome};
use aiden_json::json;
use aiden_pi_ai::Content;

fn png_image(height: Option<u32>, errors: Vec<String>) -> CapturedPreviewImage {
    CapturedPreviewImage { bytes: vec![0x89, 0x50, 0x4E, 0x47], mime_type: "image/png", height, errors }
}

fn text_of(content: &[Content]) -> String {
    content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn run_preview(tool: &dyn AgentTool, title: &str) -> Result<(String, usize), String> {
    let args = json!({ "title": title }).as_object().unwrap().clone();
    let res = tool.execute("call-1", args, CancelSignal::new(), ToolUpdates::new()).await.map_err(|e| e.0)?;
    let images = res.content.iter().filter(|c| matches!(c, Content::Image(_))).count();
    Ok((text_of(&res.content), images))
}

/// ts: returns the captured picture, measured height and page errors once per version, then allows a redraw
#[tokio::test]
async fn preview_visual_returns_picture_height_and_errors_once_per_version_and_allows_redraw() {
    let drawn = DrawnVisuals::new();
    drawn.record(DrawnVisual::Html {
        title: "Quarterly".to_owned(),
        visual_id: "media-1".to_owned(),
        layout: DrawnVisualLayout::Wide,
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let capture: PreviewCaptureFn = Arc::new(move |_visual, _cancel| {
        calls_c.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            VisualPreviewOutcome::Captured {
                image: png_image(Some(1600), vec!["ReferenceError: Chart is not defined".to_owned()]),
            }
        })
    });
    let tool = create_preview_visual_tool(PreviewVisualToolOptions {
        drawn: drawn.clone(),
        capture: Some(capture),
        supports_images: true,
    });

    let (first, imgs) = run_preview(tool.as_ref(), "Quarterly").await.unwrap();
    assert_eq!(imgs, 1);
    assert!(first.contains("1024px wide"), "{first}");
    assert!(first.contains("1600px tall"), "{first}");
    assert!(first.contains("1600px limit"), "{first}");
    assert!(first.contains("ReferenceError: Chart is not defined"), "{first}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Second call on the same version refuses without capturing again.
    let (repeat, repeat_imgs) = run_preview(tool.as_ref(), "Quarterly").await.unwrap();
    assert_eq!(repeat_imgs, 0);
    assert!(repeat.contains("already previewed this version"), "{repeat}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Redraw under the same title bumps the version and permits one new preview.
    drawn.record(DrawnVisual::Html {
        title: "Quarterly".to_owned(),
        visual_id: "media-1".to_owned(),
        layout: DrawnVisualLayout::Column,
    });
    let (redrawn, redrawn_imgs) = run_preview(tool.as_ref(), "Quarterly").await.unwrap();
    assert_eq!(redrawn_imgs, 1);
    assert!(redrawn.contains("720px wide"), "{redrawn}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// ts: a text-only model gets measurements and errors without an image block
#[tokio::test]
async fn preview_visual_omits_image_for_text_only_model() {
    let drawn = DrawnVisuals::new();
    drawn.record(DrawnVisual::Html {
        title: "Tiny".to_owned(),
        visual_id: "media-2".to_owned(),
        layout: DrawnVisualLayout::Column,
    });
    let capture: PreviewCaptureFn =
        Arc::new(|_, _| Box::pin(async { VisualPreviewOutcome::Captured { image: png_image(Some(64), vec![]) } }));
    let tool = create_preview_visual_tool(PreviewVisualToolOptions {
        drawn,
        capture: Some(capture),
        supports_images: false,
    });

    let (text, imgs) = run_preview(tool.as_ref(), "Tiny").await.unwrap();
    assert_eq!(imgs, 0);
    assert!(text.contains("only 64px tall"), "{text}");
    assert!(text.contains("logged no errors"), "{text}");
    assert!(text.contains("cannot view images"), "{text}");
}

/// ts: failed previews stop after MAX_FAILED_PREVIEWS_PER_VERSION attempts
#[tokio::test]
async fn preview_visual_caps_failed_attempts_per_version() {
    let drawn = DrawnVisuals::new();
    drawn.record(DrawnVisual::Html {
        title: "Slow".to_owned(),
        visual_id: "media-3".to_owned(),
        layout: DrawnVisualLayout::Column,
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let capture: PreviewCaptureFn = Arc::new(move |_, _| {
        calls_c.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { VisualPreviewOutcome::Timeout { timeout_ms: 8000, queued: false } })
    });
    let tool = create_preview_visual_tool(PreviewVisualToolOptions {
        drawn,
        capture: Some(capture),
        supports_images: true,
    });

    for _ in 0..MAX_FAILED_PREVIEWS_PER_VERSION {
        let (msg, imgs) = run_preview(tool.as_ref(), "Slow").await.unwrap();
        assert_eq!(imgs, 0);
        assert!(msg.contains("within 8 s"), "{msg}");
    }
    let (capped, _) = run_preview(tool.as_ref(), "Slow").await.unwrap();
    assert!(capped.contains("already tried to preview this version"), "{capped}");
    assert_eq!(calls.load(Ordering::SeqCst), MAX_FAILED_PREVIEWS_PER_VERSION);
}

/// ts: unknown titles name the visuals drawn so far; missing capture explains unavailability
#[tokio::test]
async fn preview_visual_reports_unknown_titles_and_unavailable_capture() {
    let drawn = DrawnVisuals::new();
    let tool = create_preview_visual_tool(PreviewVisualToolOptions {
        drawn: drawn.clone(),
        capture: None,
        supports_images: true,
    });
    let err = run_preview(tool.as_ref(), "Missing").await.unwrap_err();
    assert!(err.contains("None has been drawn yet."), "{err}");

    drawn.record(DrawnVisual::Html {
        title: "Sales".to_owned(),
        visual_id: "media-4".to_owned(),
        layout: DrawnVisualLayout::Column,
    });
    let err2 = run_preview(tool.as_ref(), "Other").await.unwrap_err();
    assert!(err2.contains(r#"Drawn so far: "Sales"."#), "{err2}");

    let (unavail, imgs) = run_preview(tool.as_ref(), "Sales").await.unwrap();
    assert_eq!(imgs, 0);
    assert!(unavail.contains("cannot draw previews in this session"), "{unavail}");
}
