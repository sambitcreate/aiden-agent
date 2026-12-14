//! port-of: main/services/browser/grab-thumbnail.test.ts

use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_browser::core_helpers::{browser_capture_css_viewport, browser_page_capture_bounds};
use aiden_browser::credential_boundary::RawBitmap;
use aiden_browser::credential_fields::{SensitiveFieldBox, SensitiveFieldBoxes};
use aiden_browser::grab_thumbnail::{
    GRAB_THUMBNAIL_MAX_EDGE_PX, GRAB_THUMBNAIL_PADDING_CSS, GrabCaptureRect, GrabCropPlan, GrabThumbnailCaptureSources,
    NativeImageLike, capture_masked_grab_thumbnail, compute_grab_crop_plan, compute_thumbnail_resize_target,
    finalize_grab_thumbnail, mask_sensitive_fields_in_cropped_bitmap,
};
use aiden_browser::policies::{CREDENTIAL_MASK_GRAY, CssRect};
use aiden_browser::types::{BrowserBounds, BrowserViewport, BrowserViewportMode};
use aiden_shared::browser_element_grab::{GrabbedElementBoundingBox, MAX_GRABBED_ELEMENT_THUMBNAIL_BYTES};
use serde_json::{Value, json};

fn bbox(x: f64, y: f64, width: f64, height: f64) -> GrabbedElementBoundingBox {
    GrabbedElementBoundingBox { x, y, width, height }
}

fn css(x: f64, y: f64, width: f64, height: f64) -> CssRect {
    CssRect { x, y, width, height }
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> GrabCaptureRect {
    GrabCaptureRect { x, y, width, height }
}

fn page_rect(bounds: BrowserBounds) -> GrabCaptureRect {
    rect(bounds.x as u32, bounds.y as u32, bounds.width as u32, bounds.height as u32)
}

/// `computeGrabCropPlan(element, viewport, pageBounds)`.
fn plan(element: GrabbedElementBoundingBox, viewport: (f64, f64), page: GrabCaptureRect) -> Option<GrabCropPlan> {
    compute_grab_crop_plan(&element, viewport.0, viewport.1, page, GRAB_THUMBNAIL_PADDING_CSS)
}

fn viewport(mode: BrowserViewportMode, width: u32, height: u32) -> BrowserViewport {
    BrowserViewport { mode, width, height, ..BrowserViewport::default() }
}

/// ts: computeGrabCropPlan pads by 8px CSS, clamps to viewport, scales for responsive letterbox/zoom, and omits off-screen elements
#[test]
fn compute_grab_crop_plan_pads_by_8px_css_clamps_to_viewport_scales_for_responsive_letterbox_zoom_and_omits_off_screen_elements()
 {
    // Element near top-left edge under 0.5x responsive scaling (pageBounds 640x360 for 1280x720 viewport).
    let p = plan(bbox(2.0, 4.0, 100.0, 50.0), (1280.0, 720.0), rect(0, 0, 640, 360));
    let p = p.expect("plan");
    assert_eq!(p.css_crop, css(0.0, 0.0, 110.0, 62.0));
    assert_eq!(p.capture_rect, rect(0, 0, 55, 31));

    // Off-screen element returns null cleanly rather than throwing.
    let off_screen = plan(bbox(2000.0, 2000.0, 100.0, 40.0), (1280.0, 720.0), rect(0, 0, 1280, 720));
    assert_eq!(off_screen, None);

    // Collapsed 0x0 element near edge still respects 8px padding if visible; far negative returns null.
    let far_negative = plan(bbox(-500.0, -500.0, 10.0, 10.0), (1280.0, 720.0), rect(0, 0, 1280, 720));
    assert_eq!(far_negative, None);
}

/// ts: fill-mode Grab crops cover the element when the page has not laid out a native resize yet
#[test]
fn fill_mode_grab_crops_cover_the_element_when_the_page_has_not_laid_out_a_native_resize_yet() {
    // The native slot has grown to 912x520 while the page still reports its earlier 400x400 layout.
    let page = browser_page_capture_bounds(912.0, 520.0, &viewport(BrowserViewportMode::Fill, 400, 400));
    let element = bbox(300.0, 100.0, 200.0, 80.0);
    let css_viewport = browser_capture_css_viewport(
        page.width,
        page.height,
        BrowserViewportMode::Fill,
        1.0,
        &json!({ "width": 400, "height": 400 }),
    )
    .expect("viewport");
    let p = plan(element, css_viewport, page_rect(page)).expect("plan");
    // At zoom 1 the element's CSS box, padded by 8px, is its native box, and the 400px stale width does not cut it.
    assert_eq!(p.css_crop, css(292.0, 92.0, 216.0, 96.0));
    assert_eq!(p.capture_rect, rect(292, 92, 216, 96));

    // Guest zoom maps CSS to native pixels; the edge clamps to the slot, not the reading.
    let zoomed = plan(
        bbox(3900.0, 100.0, 200.0, 80.0),
        browser_capture_css_viewport(
            1000.0,
            700.0,
            BrowserViewportMode::Fill,
            0.25,
            &json!({ "width": 3000, "height": 2000 }),
        )
        .expect("viewport"),
        rect(0, 0, 1000, 700),
    )
    .expect("zoomed plan");
    assert_eq!(zoomed.css_crop, css(3892.0, 92.0, 108.0, 96.0));
    assert_eq!(zoomed.capture_rect, rect(973, 23, 27, 24));
}

/// ts: Grab crops follow the emulated layout in responsive mode and need a trusted reading
#[test]
fn grab_crops_follow_the_emulated_layout_in_responsive_mode_and_need_a_trusted_reading() {
    let page = browser_page_capture_bounds(400.0, 500.0, &viewport(BrowserViewportMode::Responsive, 1280, 720));
    let css_viewport = browser_capture_css_viewport(
        page.width,
        page.height,
        BrowserViewportMode::Responsive,
        1.0,
        &json!({ "width": 1280, "height": 720 }),
    );
    assert_eq!(css_viewport, Some((1280.0, 720.0)));
    assert_eq!(
        plan(bbox(640.0, 360.0, 320.0, 160.0), css_viewport.expect("viewport"), page_rect(page))
            .map(|p| p.capture_rect),
        Some(rect(197, 110, 106, 55))
    );
    // `Infinity` has no JSON form: it reaches the reading as a non-number, as `JSON.parse` would give it.
    for measured in
        [Value::Null, json!({ "width": 0, "height": 720 }), json!({ "width": 1280, "height": f64::INFINITY })]
    {
        assert_eq!(
            browser_capture_css_viewport(page.width, page.height, BrowserViewportMode::Fill, 1.0, &measured),
            None
        );
    }
    for zoom in [0.0, f64::NAN, -1.0] {
        assert_eq!(
            browser_capture_css_viewport(
                page.width,
                page.height,
                BrowserViewportMode::Fill,
                zoom,
                &json!({ "width": 1280, "height": 720 })
            ),
            None
        );
    }
}

/// ts: maskSensitiveFieldsInCroppedBitmap paints neutral gray over password fields inside Retina crops
#[test]
fn mask_sensitive_fields_in_cropped_bitmap_paints_neutral_gray_over_password_fields_inside_retina_crops() {
    // Crop covers CSS (100, 100, 100, 100) rendered at 2x Retina (200x200 bitmap).
    let width = 200usize;
    let height = 200usize;
    let mut bitmap = RawBitmap { width: width as u32, height: height as u32, data: vec![0x11; width * height * 4] };
    let masked = mask_sensitive_fields_in_cropped_bitmap(
        &mut bitmap,
        &[
            // Inside crop at local CSS (20..60, 30..50) -> Retina pixels (40..120, 60..100) +/- 4px CSS padding.
            css(120.0, 130.0, 40.0, 20.0),
            // Completely outside crop: ignored.
            css(500.0, 500.0, 80.0, 20.0),
        ],
        css(100.0, 100.0, 100.0, 100.0),
    );
    assert_eq!(masked, 1);

    // Pixel at center of password field (x=80, y=80) is masked to CREDENTIAL_MASK_GRAY.
    let masked_at = (80 * width + 80) * 4;
    assert_eq!(bitmap.data[masked_at], CREDENTIAL_MASK_GRAY);
    assert_eq!(bitmap.data[masked_at + 1], CREDENTIAL_MASK_GRAY);
    assert_eq!(bitmap.data[masked_at + 2], CREDENTIAL_MASK_GRAY);
    assert_eq!(bitmap.data[masked_at + 3], 0xff);

    // Pixel outside password field (x=4, y=4) stays untouched.
    let clear_at = (4 * width + 4) * 4;
    assert_eq!(bitmap.data[clear_at], 0x11);
}

thread_local! {
    /// `resizeCalledWith`.
    static RESIZE_CALLED_WITH: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
    /// `bitmapRecreated`.
    static BITMAP_RECREATED: Cell<bool> = const { Cell::new(false) };
    /// What `factory.createFromBitmap` encodes to: a PNG over the cap and a small JPEG.
    static FACTORY_BYTES: RefCell<(Vec<u8>, Vec<u8>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

/// `makeMockImage(w, h, pngBytes, jpegBytes)`.
#[derive(Clone)]
struct MockImage {
    width: u32,
    height: u32,
    png: Vec<u8>,
    jpeg: Vec<u8>,
}

impl NativeImageLike for MockImage {
    fn is_empty(&self) -> bool {
        false
    }
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    fn to_bitmap(&self) -> Vec<u8> {
        vec![0x22; (self.width * self.height * 4) as usize]
    }
    /// `factory.createFromBitmap`.
    fn from_bitmap(_data: Vec<u8>, width: u32, height: u32) -> Self {
        BITMAP_RECREATED.with(|c| c.set(true));
        let (png, jpeg) = FACTORY_BYTES.with(|b| b.borrow().clone());
        Self { width, height, png, jpeg }
    }
    fn resize(&self, width: u32, height: u32) -> Self {
        RESIZE_CALLED_WITH.with(|c| c.set(Some((width, height))));
        Self { width, height, png: self.png.clone(), jpeg: self.jpeg.clone() }
    }
    fn to_png(&self) -> Vec<u8> {
        self.png.clone()
    }
    fn to_jpeg(&self, _quality: u8) -> Vec<u8> {
        self.jpeg.clone()
    }
}

/// ts: computeThumbnailResizeTarget and finalizeGrabThumbnail cap longest edge at 640px and fall back to JPEG when PNG exceeds 512 KiB
#[test]
fn compute_thumbnail_resize_target_and_finalize_grab_thumbnail_cap_longest_edge_at_640px_and_fall_back_to_jpeg_when_png_exceeds_512_kib()
 {
    assert_eq!(compute_thumbnail_resize_target(1280, 640, GRAB_THUMBNAIL_MAX_EDGE_PX), Some((640, 320)));
    assert_eq!(compute_thumbnail_resize_target(320, 1280, GRAB_THUMBNAIL_MAX_EDGE_PX), Some((160, 640)));
    assert_eq!(compute_thumbnail_resize_target(400, 300, GRAB_THUMBNAIL_MAX_EDGE_PX), None);

    RESIZE_CALLED_WITH.with(|c| c.set(None));
    BITMAP_RECREATED.with(|c| c.set(false));
    let huge_png = vec![0u8; MAX_GRABBED_ELEMENT_THUMBNAIL_BYTES as usize + 100];
    FACTORY_BYTES.with(|b| *b.borrow_mut() = (huge_png.clone(), b"/9j/small".to_vec()));

    let small_jpeg = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10];
    let initial = MockImage { width: 1280, height: 800, png: huge_png, jpeg: small_jpeg };

    let result = finalize_grab_thumbnail(initial, &[css(10.0, 10.0, 50.0, 20.0)], css(0.0, 0.0, 640.0, 400.0));

    assert!(BITMAP_RECREATED.with(Cell::get));
    assert_eq!(RESIZE_CALLED_WITH.with(Cell::get), Some((640, 400)));
    let result = result.expect("thumbnail");
    assert_eq!(result.mime_type, "image/jpeg");
    assert_eq!(result.width, 640);
    assert_eq!(result.height, 400);
}

type ScanFn = Box<dyn Fn() -> Result<SensitiveFieldBoxes, String> + Send + Sync>;
type FenceFn = Box<dyn Fn() -> Result<String, String> + Send + Sync>;

/// The TS `{ pageRects, devToolsOpen, fence, scan, capture }` sources object.
struct Sources<'a> {
    page_rects: Vec<CssRect>,
    dev_tools_open: bool,
    fence: FenceFn,
    scan: ScanFn,
    captures: &'a AtomicUsize,
    on_capture: Box<dyn Fn() + Send + Sync>,
}

#[async_trait::async_trait]
impl GrabThumbnailCaptureSources<&'static str> for Sources<'_> {
    fn page_rects(&self) -> &[CssRect] {
        &self.page_rects
    }
    fn dev_tools_open(&self) -> bool {
        self.dev_tools_open
    }
    async fn scan(&self) -> Result<SensitiveFieldBoxes, String> {
        (self.scan)()
    }
    async fn fence(&self) -> Result<String, String> {
        (self.fence)()
    }
    async fn capture(&self) -> Result<&'static str, String> {
        self.captures.fetch_add(1, Ordering::SeqCst);
        (self.on_capture)();
        Ok("image")
    }
}

fn boxes(fields: Vec<(i64, CssRect)>, sensitive: Vec<i64>, opaque_frames: usize) -> SensitiveFieldBoxes {
    SensitiveFieldBoxes {
        fields: fields
            .into_iter()
            .map(|(backend_node_id, box_rect)| SensitiveFieldBox { backend_node_id, box_rect })
            .collect(),
        sensitive: sensitive.into_iter().collect(),
        opaque_frames,
    }
}

/// ts: a grab thumbnail masks the page's and the protocol's credential fields from both scans, and is left out whenever the protocol can't vouch for the capture
#[tokio::test]
async fn a_grab_thumbnail_masks_the_pages_and_the_protocols_credential_fields_from_both_scans_and_is_left_out_whenever_the_protocol_cant_vouch_for_the_capture()
 {
    let page_rects = vec![css(1.0, 2.0, 30.0, 10.0)];
    let field = css(40.0, 50.0, 120.0, 24.0);
    let scans = std::sync::Arc::new(AtomicUsize::new(0));
    let captures = AtomicUsize::new(0);
    let scanned = |opaque_frames: usize| -> ScanFn {
        let scans = std::sync::Arc::clone(&scans);
        Box::new(move || {
            scans.fetch_add(1, Ordering::SeqCst);
            Ok(boxes(vec![(7, field)], vec![7], opaque_frames))
        })
    };
    let base = |scan: ScanFn| Sources {
        page_rects: page_rects.clone(),
        dev_tools_open: false,
        fence: Box::new(|| Ok("doc:1".to_owned())),
        scan,
        captures: &captures,
        on_capture: Box::new(|| {}),
    };

    let mut expected = page_rects.clone();
    expected.push(field);
    assert_eq!(capture_masked_grab_thumbnail(&base(scanned(0))).await, Some(("image", expected)));
    // A frame whose fields can't be placed would otherwise be captured unmasked.
    assert_eq!(capture_masked_grab_thumbnail(&base(scanned(1))).await, None);
    // A scan that fails leaves only the page's own report.
    assert_eq!(capture_masked_grab_thumbnail(&base(Box::new(|| Err("detached".to_owned())))).await, None);
    // DevTools owns the debugger: no scan is attempted and no thumbnail is taken.
    let before = scans.load(Ordering::SeqCst);
    assert_eq!(capture_masked_grab_thumbnail(&Sources { dev_tools_open: true, ..base(scanned(0)) }).await, None);
    assert_eq!(scans.load(Ordering::SeqCst), before);
    // The page navigates or scrolls between the scans and the capture: the boxes may be stale.
    let fences = Mutex::new(0usize);
    let fences = std::sync::Arc::new(fences);
    let counted = std::sync::Arc::clone(&fences);
    assert_eq!(
        capture_masked_grab_thumbnail(&Sources {
            fence: Box::new(move || {
                let mut n = counted.lock().expect("fences");
                *n += 1;
                Ok(format!("doc:{n}"))
            }),
            ..base(scanned(0))
        })
        .await,
        None
    );
    assert!(captures.load(Ordering::SeqCst) > 0);
    // The page was resized after the grab measured it: the crop would be mapped through a stale viewport.
    let captures_before = captures.load(Ordering::SeqCst);
    assert_eq!(
        capture_masked_grab_thumbnail(&Sources {
            fence: Box::new(|| Err("viewport changed".to_owned())),
            ..base(scanned(0))
        })
        .await,
        None
    );
    assert_eq!(captures.load(Ordering::SeqCst), captures_before, "nothing is captured once the first fence fails");
}

/// ts: a credential field the page hides during the first scan and shows for the capture is still painted over
#[tokio::test]
async fn a_credential_field_the_page_hides_during_the_first_scan_and_shows_for_the_capture_is_still_painted_over() {
    let password = css(10.0, 20.0, 200.0, 30.0);
    let visible = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let captures = AtomicUsize::new(0);
    let seen = std::sync::Arc::clone(&visible);
    let reveal = std::sync::Arc::clone(&visible);
    let result = capture_masked_grab_thumbnail(&Sources {
        page_rects: vec![],
        dev_tools_open: false,
        fence: Box::new(|| Ok("doc:1".to_owned())),
        scan: Box::new(move || {
            let fields = if seen.load(Ordering::SeqCst) { vec![(9, password)] } else { vec![] };
            Ok(boxes(fields, vec![9], 0))
        }),
        captures: &captures,
        // The page reveals the field right as the capture is taken.
        on_capture: Box::new(move || reveal.store(true, Ordering::SeqCst)),
    })
    .await;
    assert_eq!(result, Some(("image", vec![password])));
}
