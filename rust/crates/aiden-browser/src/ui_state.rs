//! Pure browser UI/layout/preview helpers:
//! - `renderer/lib/browser-ui-state.ts`
//! - `renderer/lib/browser-floating-layout.ts`
//! - `main/services/visual-viewer-document.ts`

use std::collections::BTreeMap;

use aiden_genui_core::html::{inline_generative_ui_host_libraries, wrap_generative_ui_html};
use base64::Engine as _;
use sha2::{Digest, Sha256};

use crate::types::{
    BrowserAnnotation, BrowserBounds, BrowserCommandResult, BrowserElement, BrowserSnapshot, BrowserState,
    BrowserViewport, BrowserViewportMode,
};

// ---------------------------------------------------------------------------
// browser-ui-state.ts
// ---------------------------------------------------------------------------

/// `acceptBrowserState`: ignores snapshots for another workspace or with an older revision.
pub fn accept_browser_state(
    current: Option<&BrowserState>,
    next: BrowserState,
    workspace_id: &str,
) -> Option<BrowserState> {
    if next.workspace_id != workspace_id {
        return current.cloned();
    }
    if let Some(cur) = current
        && cur.workspace_id == workspace_id
        && cur.revision > next.revision
    {
        return Some(cur.clone());
    }
    Some(next)
}

/// `validBrowserViewport`.
pub fn valid_browser_viewport(width: u32, height: u32) -> bool {
    (240..=3840).contains(&width)
        && (240..=3840).contains(&height)
        && u64::from(width) * u64::from(height) <= 3840 * 2160
}

/// Leading dimension for [`resize_browser_viewport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewportResizeDimension {
    /// Adjust height from width when ratio-locked.
    Width,
    /// Adjust width from height when ratio-locked.
    Height,
}

/// `resizeBrowserViewport`.
pub fn resize_browser_viewport(
    viewport: &BrowserViewport,
    width: f64,
    height: f64,
    dimension: ViewportResizeDimension,
) -> Option<BrowserViewport> {
    let mut next_w = width.round();
    let mut next_h = height.round();
    if viewport.ratio_locked == Some(true) && viewport.height > 0 {
        let ratio = f64::from(viewport.width) / f64::from(viewport.height);
        match dimension {
            ViewportResizeDimension::Width => next_h = (next_w / ratio).round(),
            ViewportResizeDimension::Height => next_w = (next_h * ratio).round(),
        }
    }
    if !next_w.is_finite() || !next_h.is_finite() || next_w < 0.0 || next_h < 0.0 {
        return None;
    }
    let (w, h) = (next_w as u32, next_h as u32);
    valid_browser_viewport(w, h).then_some(BrowserViewport {
        mode: BrowserViewportMode::Responsive,
        width: w,
        height: h,
        device_name: None,
        ratio_locked: viewport.ratio_locked,
    })
}

/// `browserAnnotationRegion`.
pub fn browser_annotation_region(start: (f64, f64), end: (f64, f64)) -> BrowserBounds {
    BrowserBounds {
        x: start.0.min(end.0),
        y: start.1.min(end.1),
        width: (end.0 - start.0).abs(),
        height: (end.1 - start.1).abs(),
    }
}

/// `browserElementAtPoint`: smallest-area element containing `point`.
pub fn browser_element_at_point(elements: &[BrowserElement], x: f64, y: f64) -> Option<&BrowserElement> {
    elements
        .iter()
        .filter(|e| {
            let b = e.bounds;
            b.width > 0.0 && b.height > 0.0 && x >= b.x && y >= b.y && x <= b.x + b.width && y <= b.y + b.height
        })
        .min_by(|a, b| {
            let area_a = a.bounds.width * a.bounds.height;
            let area_b = b.bounds.width * b.bounds.height;
            area_a.partial_cmp(&area_b).unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// `browserBoundsFromRect`.
pub fn browser_bounds_from_rect(rect: BrowserBounds) -> Option<BrowserBounds> {
    if !(rect.x.is_finite()
        && rect.y.is_finite()
        && rect.width.is_finite()
        && rect.height.is_finite()
        && rect.width > 0.0
        && rect.height > 0.0)
    {
        return None;
    }
    Some(BrowserBounds {
        x: rect.x.round(),
        y: rect.y.round(),
        width: rect.width.round().max(1.0),
        height: rect.height.round().max(1.0),
    })
}

/// `browserNativeViewObstructed`.
pub fn browser_native_view_obstructed(host: BrowserBounds, overlays: &[BrowserBounds]) -> bool {
    let Some(page) = browser_bounds_from_rect(host) else {
        return false;
    };
    overlays.iter().any(|&overlay| {
        let Some(cover) = browser_bounds_from_rect(overlay) else {
            return false;
        };
        page.x < cover.x + cover.width
            && page.x + page.width > cover.x
            && page.y < cover.y + cover.height
            && page.y + page.height > cover.y
    })
}

/// `savedBrowserScreenshotPath`.
pub fn saved_browser_screenshot_path(result: Option<&BrowserCommandResult>) -> Option<String> {
    let path = result?.value.as_ref()?.as_object()?.get("path")?.as_str()?;
    (!path.trim().is_empty()).then(|| path.to_owned())
}

/// Floating chrome that can sit above the native browser surface (`BROWSER_NATIVE_OCCLUDER_SELECTOR`).
pub const BROWSER_NATIVE_OCCLUDER_SELECTOR: &str = concat!(
    "[role=\"dialog\"], ",
    "[role=\"alertdialog\"], ",
    "[role=\"menu\"], ",
    "[role=\"listbox\"], ",
    "[data-slot=\"popover-content\"], ",
    "[data-slot=\"dialog-overlay\"], ",
    "[data-slot=\"dialog-content\"], ",
    "[data-browser-occluder], ",
    "[popover]",
);

/// Element node for headless native-view occlusion evaluation (`visibleBrowserNativeOccluders`,
/// `browserOcclusionMutated`, `browserOcclusionScrolled`).
#[derive(Debug, Clone)]
pub struct OcclusionElement {
    /// Unique node id within the tree.
    pub id: usize,
    /// Parent node id, if any.
    pub parent: Option<usize>,
    /// Element attributes (`role`, `data-slot`, `data-state`, `aria-hidden`, `data-aria-hidden`, `inert`, `popover`, `data-browser-occluder`).
    pub attrs: BTreeMap<String, String>,
    /// Whether `:popover-open` matches.
    pub popover_open: bool,
    /// Bounding client rect.
    pub rect: BrowserBounds,
    /// Child node ids.
    pub children: Vec<usize>,
}

/// Arena of [`OcclusionElement`] nodes.
#[derive(Debug, Default, Clone)]
pub struct OcclusionTree {
    /// Stored elements indexed by `id`.
    pub nodes: Vec<OcclusionElement>,
}

impl OcclusionTree {
    /// Creates an empty tree.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a node and attaches it to `parent` if provided.
    pub fn add(&mut self, parent: Option<usize>, attrs: &[(&str, &str)], rect: BrowserBounds) -> usize {
        let id = self.nodes.len();
        let mut map = BTreeMap::new();
        for (k, v) in attrs {
            map.insert((*k).to_owned(), (*v).to_owned());
        }
        self.nodes.push(OcclusionElement { id, parent, attrs: map, popover_open: false, rect, children: Vec::new() });
        if let Some(p) = parent {
            self.nodes[p].children.push(id);
        }
        id
    }

    /// Returns whether `ancestor` contains `descendant` (including equality).
    pub fn contains(&self, ancestor: usize, descendant: usize) -> bool {
        let mut cur = Some(descendant);
        while let Some(id) = cur {
            if id == ancestor {
                return true;
            }
            cur = self.nodes.get(id).and_then(|n| n.parent);
        }
        false
    }

    /// Returns whether `node` matches `BROWSER_NATIVE_OCCLUDER_SELECTOR`.
    pub fn matches_occluder(&self, node: usize) -> bool {
        let Some(el) = self.nodes.get(node) else {
            return false;
        };
        matches!(el.attrs.get("role").map(String::as_str), Some("dialog" | "alertdialog" | "menu" | "listbox"))
            || matches!(
                el.attrs.get("data-slot").map(String::as_str),
                Some("popover-content" | "dialog-overlay" | "dialog-content")
            )
            || el.attrs.contains_key("data-browser-occluder")
            || el.attrs.contains_key("popover")
    }

    /// Returns whether `node` or any ancestor matches `BROWSER_NATIVE_OCCLUDER_SELECTOR`.
    pub fn closest_occluder(&self, node: usize) -> Option<usize> {
        let mut cur = Some(node);
        while let Some(id) = cur {
            if self.matches_occluder(id) {
                return Some(id);
            }
            cur = self.nodes.get(id).and_then(|n| n.parent);
        }
        None
    }

    fn is_hidden_by_ancestor(&self, node: usize) -> bool {
        let mut cur = Some(node);
        while let Some(id) = cur {
            let Some(el) = self.nodes.get(id) else {
                break;
            };
            if el.attrs.get("data-state").map(String::as_str) == Some("closed") {
                return true;
            }
            if el.attrs.get("aria-hidden").map(String::as_str) == Some("true")
                && el.attrs.get("data-aria-hidden").map(String::as_str) != Some("true")
            {
                return true;
            }
            if el.attrs.contains_key("inert") {
                return true;
            }
            cur = el.parent;
        }
        false
    }

    fn subtree_has_occluder(&self, node: usize, occluders: &[usize]) -> bool {
        if self.matches_occluder(node) || occluders.iter().any(|&o| self.contains(node, o)) {
            return true;
        }
        if let Some(el) = self.nodes.get(node) {
            for &child in &el.children {
                if self.subtree_has_occluder(child, occluders) {
                    return true;
                }
            }
        }
        false
    }

    /// `visibleBrowserNativeOccluders`: returns visible occluding node ids under `root`.
    pub fn visible_browser_native_occluders(&self, root: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(el) = self.nodes.get(id) else {
                continue;
            };
            if id != root && self.matches_occluder(id) {
                let popover_blocked = el.attrs.contains_key("popover") && !el.popover_open;
                if !self.is_hidden_by_ancestor(id) && !popover_blocked && el.rect.width > 0.0 && el.rect.height > 0.0 {
                    out.push(id);
                }
            }
            for &child in el.children.iter().rev() {
                stack.push(child);
            }
        }
        out
    }
}

/// Mutation record for [`browser_occlusion_mutated`].
#[derive(Debug, Clone)]
pub enum OcclusionMutation {
    /// Attribute change on `target`.
    Attributes {
        /// Mutated element id.
        target: usize,
    },
    /// Child-list mutation on `target`.
    ChildList {
        /// Parent element id.
        target: usize,
        /// Newly added element ids.
        added: Vec<usize>,
        /// Removed element ids.
        removed: Vec<usize>,
    },
}

/// `browserOcclusionMutated`.
pub fn browser_occlusion_mutated(
    tree: &OcclusionTree,
    records: &[OcclusionMutation],
    host: usize,
    occluders: &[usize],
) -> bool {
    records.iter().any(|record| match record {
        OcclusionMutation::Attributes { target } => {
            if tree.contains(*target, host) || tree.closest_occluder(*target).is_some() {
                return true;
            }
            let parent_contains_host =
                tree.nodes.get(*target).and_then(|n| n.parent).is_some_and(|p| tree.contains(p, host));
            parent_contains_host || tree.subtree_has_occluder(*target, occluders)
        }
        OcclusionMutation::ChildList { target, added, removed } => {
            if tree.contains(*target, host) || tree.closest_occluder(*target).is_some() {
                return true;
            }
            added.iter().chain(removed.iter()).any(|&n| tree.subtree_has_occluder(n, occluders))
        }
    })
}

/// `browserOcclusionScrolled` (`None` represents scrolling `document` / non-element target).
pub fn browser_occlusion_scrolled(
    tree: &OcclusionTree,
    target: Option<usize>,
    host: usize,
    occluders: &[usize],
) -> bool {
    let Some(el) = target else {
        return true;
    };
    tree.contains(el, host) || occluders.iter().any(|&o| tree.contains(el, o))
}

/// `browserAnnotationCropBounds` (`renderer/lib/browser-annotation-capture.ts`).
pub fn browser_annotation_crop_bounds(
    annotation: &BrowserAnnotation,
    snapshot: &BrowserSnapshot,
) -> Option<BrowserBounds> {
    let image = annotation.image.as_ref()?;
    let scale_x = f64::from(image.width) / f64::from(snapshot.tab.viewport.width);
    let scale_y = f64::from(image.height) / f64::from(snapshot.tab.viewport.height);
    let mut bounds: Vec<BrowserBounds> = annotation
        .elements
        .iter()
        .map(|el| BrowserBounds {
            x: el.bounds.x * scale_x,
            y: el.bounds.y * scale_y,
            width: el.bounds.width * scale_x,
            height: el.bounds.height * scale_y,
        })
        .collect();
    bounds.extend_from_slice(&annotation.regions);
    for stroke in &annotation.strokes {
        if stroke.is_empty() {
            continue;
        }
        let min_x = stroke.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let max_x = stroke.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
        let min_y = stroke.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let max_y = stroke.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
        bounds.push(BrowserBounds { x: min_x, y: min_y, width: max_x - min_x, height: max_y - min_y });
    }
    let finite: Vec<BrowserBounds> = bounds
        .into_iter()
        .filter(|b| b.x.is_finite() && b.y.is_finite() && b.width.is_finite() && b.height.is_finite())
        .collect();
    if finite.is_empty() {
        return None;
    }
    let min_x = finite.iter().map(|b| b.x).fold(f64::INFINITY, f64::min);
    let min_y = finite.iter().map(|b| b.y).fold(f64::INFINITY, f64::min);
    let max_right = finite.iter().map(|b| b.x + b.width).fold(f64::NEG_INFINITY, f64::max);
    let max_bottom = finite.iter().map(|b| b.y + b.height).fold(f64::NEG_INFINITY, f64::max);
    let x = 0.0_f64.max((min_x - 8.0).floor());
    let y = 0.0_f64.max((min_y - 8.0).floor());
    let right = f64::from(image.width).min((max_right + 8.0).ceil());
    let bottom = f64::from(image.height).min((max_bottom + 8.0).ceil());
    (right > x && bottom > y).then_some(BrowserBounds { x, y, width: right - x, height: bottom - y })
}

/// Serial presentation queue (`enqueueBrowserPresentation`): ensures an old view's delayed hide
/// cannot overtake its replacement's show, and a failed operation never poisons subsequent ones.
#[derive(Debug, Default)]
pub struct BrowserPresentationQueue {
    tail: tokio::sync::Mutex<()>,
}

impl BrowserPresentationQueue {
    /// Creates a new presentation queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs `operation` strictly after all previously enqueued operations settle.
    pub async fn enqueue<F, Fut, T, E>(&self, operation: F) -> Result<T, E>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, E>>,
    {
        let _guard = self.tail.lock().await;
        operation().await
    }
}

// ---------------------------------------------------------------------------
// browser-floating-layout.ts
// ---------------------------------------------------------------------------

/// `BROWSER_FLOATING_GAP`.
pub const BROWSER_FLOATING_GAP: f64 = 12.0;

/// `BrowserFloatingSize`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrowserFloatingSize {
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// `BrowserFloatingFrame`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrowserFloatingFrame {
    /// X offset.
    pub x: f64,
    /// Y offset.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// `BrowserFloatingEdge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserFloatingEdge {
    /// Top edge.
    North,
    /// Bottom edge.
    South,
    /// Right edge.
    East,
    /// Left edge.
    West,
    /// Top-left corner.
    Northwest,
    /// Top-right corner.
    Northeast,
    /// Bottom-left corner.
    Southwest,
    /// Bottom-right corner.
    Southeast,
}

/// `browserFloatingContentBounds`.
pub fn browser_floating_content_bounds(
    viewport: BrowserFloatingFrame,
    toolbar: Option<BrowserFloatingFrame>,
    composer: Option<BrowserFloatingFrame>,
    side_surfaces: &[BrowserFloatingFrame],
) -> BrowserFloatingFrame {
    let x = viewport.x;
    let y = match toolbar {
        Some(t) if t.width > 0.0 => viewport.y.max(t.y + t.height),
        _ => viewport.y,
    };
    let bottom = match composer {
        Some(c) if c.width > 0.0 => (viewport.y + viewport.height).min(c.y),
        _ => viewport.y + viewport.height,
    };
    let mut right = viewport.x + viewport.width;
    for s in side_surfaces {
        if s.width > 0.0 && s.height > 0.0 && s.x < right && s.x + s.width > x && s.y < bottom && s.y + s.height > y {
            right = right.min(s.x);
        }
    }
    BrowserFloatingFrame { x, y, width: (right - x).max(0.0), height: (bottom - y).max(0.0) }
}

/// `browserFloatingFrame`.
pub fn browser_floating_frame(
    source: BrowserFloatingSize,
    container: BrowserFloatingSize,
    chrome_height: f64,
    requested_width: Option<f64>,
    position: Option<(f64, f64)>,
) -> BrowserFloatingFrame {
    let available_w = (container.width - BROWSER_FLOATING_GAP * 2.0).max(1.0);
    let available_h = (container.height - BROWSER_FLOATING_GAP * 2.0).max(1.0);
    let ratio = source.width.max(1.0) / source.height.max(1.0);
    let default_w = 320.0_f64.min(320.0 * ratio);
    let min_w = requested_width.unwrap_or(default_w).max(240.0).max(150.0 * ratio);
    let max_w = source.width.min(available_w).min((available_h - chrome_height).max(1.0) * ratio);
    let width = min_w.min(max_w).round().max(1.0);
    let height = available_h.min((width / ratio).round() + chrome_height);
    let max_x = BROWSER_FLOATING_GAP.max(container.width - width - BROWSER_FLOATING_GAP);
    let max_y = BROWSER_FLOATING_GAP.max(container.height - height - BROWSER_FLOATING_GAP);
    let raw_x = position.map(|p| p.0).unwrap_or(container.width - width - BROWSER_FLOATING_GAP);
    let raw_y = position.map(|p| p.1).unwrap_or(BROWSER_FLOATING_GAP);
    BrowserFloatingFrame {
        x: raw_x.clamp(BROWSER_FLOATING_GAP, max_x),
        y: raw_y.clamp(BROWSER_FLOATING_GAP, max_y),
        width,
        height,
    }
}

/// `resizeBrowserFloatingFrame`.
pub fn resize_browser_floating_frame(
    start: BrowserFloatingFrame,
    edge: BrowserFloatingEdge,
    delta: (f64, f64),
    source: BrowserFloatingSize,
    container: BrowserFloatingSize,
    chrome_height: f64,
) -> BrowserFloatingFrame {
    use BrowserFloatingEdge as E;
    let west = matches!(edge, E::West | E::Northwest | E::Southwest);
    let east = matches!(edge, E::East | E::Northeast | E::Southeast);
    let north = matches!(edge, E::North | E::Northwest | E::Northeast);
    let south = matches!(edge, E::South | E::Southwest | E::Southeast);
    let right = start.x + start.width;
    let bottom = start.y + start.height;
    let ratio = source.width / source.height;
    let horizontal = east || west;
    let vertical = north || south;
    let desired_w = start.width
        + if west {
            -delta.0
        } else if east {
            delta.0
        } else {
            0.0
        };
    let desired_h = start.height
        + if north {
            -delta.1
        } else if south {
            delta.1
        } else {
            0.0
        };
    let width_leads = horizontal
        && (!vertical
            || (desired_w - start.width).abs() / start.width
                >= (desired_h - start.height).abs() / (start.height - chrome_height).max(1.0));
    let limit_w = if west {
        right - BROWSER_FLOATING_GAP
    } else if east {
        container.width - start.x - BROWSER_FLOATING_GAP
    } else {
        container.width - BROWSER_FLOATING_GAP * 2.0
    };
    let limit_h = if north {
        bottom - BROWSER_FLOATING_GAP
    } else if south {
        container.height - start.y - BROWSER_FLOATING_GAP
    } else {
        container.height - BROWSER_FLOATING_GAP * 2.0
    };
    let requested_w = (if width_leads { desired_w } else { (desired_h - chrome_height) * ratio })
        .min(limit_w)
        .min((limit_h - chrome_height).max(1.0) * ratio);
    let sized = browser_floating_frame(
        source,
        BrowserFloatingSize {
            width: limit_w + BROWSER_FLOATING_GAP * 2.0,
            height: limit_h + BROWSER_FLOATING_GAP * 2.0,
        },
        chrome_height,
        Some(requested_w),
        None,
    );
    browser_floating_frame(
        source,
        container,
        chrome_height,
        Some(sized.width),
        Some((if west { right - sized.width } else { start.x }, if north { bottom - sized.height } else { start.y })),
    )
}

// ---------------------------------------------------------------------------
// visual-viewer-document.ts
// ---------------------------------------------------------------------------

/// `VISUAL_VIEWER_PAYLOAD_ELEMENT_ID`.
pub const VISUAL_VIEWER_PAYLOAD_ELEMENT_ID: &str = "aiden-visual-payload";
/// `VISUAL_VIEWER_CSP`.
pub const VISUAL_VIEWER_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src about:srcdoc; child-src about:srcdoc; object-src 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; media-src data:";
/// `MAX_VISUAL_VIEWER_DOCUMENT_BYTES`.
pub const MAX_VISUAL_VIEWER_DOCUMENT_BYTES: usize = 12 * 1024 * 1024;

const KNOWN_THEME_PRESETS: [&str; 10] =
    ["aiden", "slate", "berry", "moss", "paper", "calm", "graphite", "dusk", "midnight", "monochrome"];

/// `VisualViewerAppearance`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualViewerAppearance {
    /// `light` or `dark`.
    pub scheme: String,
    /// Theme preset id.
    pub preset: String,
}

/// `VisualViewerBundle`.
#[derive(Debug, Clone)]
pub struct VisualViewerBundle<'a> {
    /// Inlined viewer JS bundle.
    pub script: &'a str,
    /// Inlined viewer CSS bundle.
    pub style: &'a str,
}

/// `VisualViewerSource`.
#[derive(Debug, Clone)]
pub enum VisualViewerSource<'a> {
    /// HTML visual.
    Html {
        /// Title.
        title: &'a str,
        /// Guest HTML source.
        html: &'a str,
        /// Optional `"wide"` layout.
        layout: Option<&'a str>,
    },
    /// Native `render_ui` visual.
    Ui {
        /// Title.
        title: &'a str,
        /// Serialized `ChatUiVisualV1`.
        visual: serde_json::Value,
        /// Base64 image attachments referenced by the visual.
        attachments: Vec<serde_json::Value>,
        /// Optional `"wide"` layout.
        layout: Option<&'a str>,
    },
}

/// `parseVisualViewerQuery`.
pub fn parse_visual_viewer_query(params: &[(String, String)]) -> Result<VisualViewerAppearance, String> {
    let mut scheme: Option<String> = None;
    let mut theme: Option<String> = None;
    for (k, v) in params {
        match k.as_str() {
            "scheme" => {
                if scheme.is_some() {
                    return Err("Visual document parameters may appear once.".to_owned());
                }
                scheme = Some(v.clone());
            }
            "theme" => {
                if theme.is_some() {
                    return Err("Visual document parameters may appear once.".to_owned());
                }
                theme = Some(v.clone());
            }
            other => return Err(format!("Unknown visual document parameter {other}.")),
        }
    }
    let scheme = scheme.unwrap_or_else(|| "light".to_owned());
    if scheme != "light" && scheme != "dark" {
        return Err("Visual document scheme must be light or dark.".to_owned());
    }
    let raw_theme = theme.unwrap_or_else(|| "aiden".to_owned());
    let valid_theme = !raw_theme.is_empty()
        && raw_theme.len() <= 32
        && raw_theme.as_bytes()[0].is_ascii_lowercase()
        && raw_theme.as_bytes()[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !valid_theme {
        return Err("Visual document theme is invalid.".to_owned());
    }
    let preset = if KNOWN_THEME_PRESETS.contains(&raw_theme.as_str()) { raw_theme } else { "aiden".to_owned() };
    Ok(VisualViewerAppearance { scheme, preset })
}

fn uses_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let w = word.as_bytes();
    let mut pos = 0;
    while let Some(idx) = haystack[pos..].find(word) {
        let start = pos + idx;
        let end = start + w.len();
        let before_ok = start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let after_ok = end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if before_ok && after_ok {
            return true;
        }
        pos = start + 1;
    }
    false
}

/// `referencedLibrary(html)`.
pub fn referenced_library(html: &str, lib_name: &str) -> bool {
    match lib_name {
        "chart.js" => uses_word(html, "Chart"),
        "plotly.js" => uses_word(html, "Plotly"),
        "katex.js" | "katex.css" => html.to_ascii_lowercase().contains("katex"),
        "aiden-ui.css" => true,
        _ => false,
    }
}

fn script_safe_json(value: &serde_json::Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_default()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn escape_html_text(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `buildVisualViewerDocument`.
pub fn build_visual_viewer_document(
    source: &VisualViewerSource<'_>,
    appearance: &VisualViewerAppearance,
    bundle: &VisualViewerBundle<'_>,
    libraries: &BTreeMap<String, String>,
) -> Result<String, String> {
    let lower_script = bundle.script.to_ascii_lowercase();
    let lower_style = bundle.style.to_ascii_lowercase();
    if lower_script.contains("</script") || lower_style.contains("</style") {
        return Err("The visual viewer bundle cannot be inlined.".to_owned());
    }
    let (title, payload) = match source {
        VisualViewerSource::Ui { title, visual, attachments, layout } => {
            let safe_attachments: Vec<serde_json::Value> = attachments
                .iter()
                .filter_map(|a| {
                    let obj = a.as_object()?;
                    Some(serde_json::json!({
                        "id": obj.get("id")?.as_str()?,
                        "mimeType": obj.get("mimeType")?.as_str()?,
                        "data": obj.get("data")?.as_str()?,
                    }))
                })
                .collect();
            let mut obj = serde_json::json!({
                "version": 1,
                "title": title,
                "scheme": appearance.scheme,
                "preset": appearance.preset,
                "kind": "ui",
                "visual": visual,
                "attachments": safe_attachments,
            });
            if let Some("wide") = *layout {
                obj["layout"] = serde_json::json!("wide");
            }
            (*title, obj)
        }
        VisualViewerSource::Html { title, html, layout } => {
            let wrap_opts = aiden_genui_core::html::GenerativeUiWrapOptions {
                inline: true,
                bridge_nonce: None,
                still_image: false,
            };
            let wrapped = wrap_generative_ui_html(html, title, None, &wrap_opts)?;
            let lib_map: indexmap::IndexMap<String, String> =
                libraries.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            let guest = inline_generative_ui_host_libraries(&wrapped, &lib_map, |lib| referenced_library(html, lib))?;
            let mut obj = serde_json::json!({
                "version": 1,
                "title": title,
                "scheme": appearance.scheme,
                "preset": appearance.preset,
                "kind": "html",
                "guest": guest,
            });
            if let Some("wide") = *layout {
                obj["layout"] = serde_json::json!("wide");
            }
            (*title, obj)
        }
    };
    let document = format!(
        "<!DOCTYPE html>\n<html lang=\"en\" data-color-scheme=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"{VISUAL_VIEWER_CSP}\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\">\n<meta name=\"color-scheme\" content=\"{}\">\n<title>{}</title>\n<style>\n{}\n</style>\n</head>\n<body>\n<div id=\"root\"></div>\n<script type=\"application/json\" id=\"{VISUAL_VIEWER_PAYLOAD_ELEMENT_ID}\">{}</script>\n<script>\n{}\n</script>\n</body>\n</html>\n",
        appearance.scheme,
        appearance.scheme,
        escape_html_text(title),
        bundle.style,
        script_safe_json(&payload),
        bundle.script,
    );
    if document.len() > MAX_VISUAL_VIEWER_DOCUMENT_BYTES {
        return Err("This visual is too large to open on a phone.".to_owned());
    }
    Ok(document)
}

/// The phone visual viewer's built page (`build/renderer/visual-viewer/viewer.{js,css}`), owned.
/// `loadVisualViewerBundle` (`main/services/visual-viewer-main.ts`) reads it once per app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedVisualViewerBundle {
    /// `viewer.js`.
    pub script: String,
    /// `viewer.css`.
    pub style: String,
}

impl LoadedVisualViewerBundle {
    /// Borrowed view for [`build_visual_viewer_document`].
    pub fn as_bundle(&self) -> VisualViewerBundle<'_> {
        VisualViewerBundle { script: &self.script, style: &self.style }
    }
}

const VISUAL_VIEWER_SCRIPT: &str = "viewer.js";
const VISUAL_VIEWER_STYLE: &str = "viewer.css";

/// Directory holding the built viewer (`getRendererBuildPath("visual-viewer")`): in a packaged
/// app's resources (`Contents/Resources` on macOS, `resources` beside the program on Linux), otherwise the repository's `build/renderer/visual-viewer`
/// (`npm run build:visual-viewer`), as the Electron development build reads it.
pub fn visual_viewer_bundle_directory() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|exe| packaged_visual_viewer(exe.parent()?)).unwrap_or_else(|| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../build/renderer/visual-viewer")
    })
}

fn packaged_visual_viewer(program_folder: &std::path::Path) -> Option<std::path::PathBuf> {
    ["../Resources/visual-viewer", "resources/visual-viewer"]
        .into_iter()
        .map(|place| program_folder.join(place))
        .find(|dir| dir.join(VISUAL_VIEWER_SCRIPT).is_file())
}

/// `visualViewerInstalled()` for a directory: true when this build ships the viewer.
pub fn visual_viewer_installed_in(directory: &std::path::Path) -> bool {
    directory.join(VISUAL_VIEWER_SCRIPT).is_file() && directory.join(VISUAL_VIEWER_STYLE).is_file()
}

/// `loadVisualViewerBundle()` for a directory.
pub fn load_visual_viewer_bundle_in(directory: &std::path::Path) -> std::io::Result<LoadedVisualViewerBundle> {
    Ok(LoadedVisualViewerBundle {
        script: std::fs::read_to_string(directory.join(VISUAL_VIEWER_SCRIPT))?,
        style: std::fs::read_to_string(directory.join(VISUAL_VIEWER_STYLE))?,
    })
}

/// `loadVisualViewerLibraries()`: the vendored host libraries an HTML guest may inline
/// (`loadGenerativeUiHostLibraries`).
pub fn load_visual_viewer_libraries() -> Result<BTreeMap<String, String>, String> {
    let libraries = aiden_genui_core::host_libraries::load_generative_ui_host_libraries_in(
        &aiden_genui_core::host_libraries::generative_ui_library_directory(),
    )?;
    Ok(libraries.into_iter().collect())
}

/// `visualViewerDocumentEtag`.
pub fn visual_viewer_document_etag(document: &str) -> String {
    let digest = Sha256::digest(document.as_bytes());
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    format!("\"{encoded}\"")
}

#[cfg(test)]
mod theme_preset_tests {
    use super::{packaged_visual_viewer, parse_visual_viewer_query};

    /// Where `xtask package` puts the viewer: phones see no visuals from an app that misses it.
    #[test]
    fn a_packaged_app_finds_its_viewer_on_macos_and_linux() {
        let dir = tempfile::tempdir().unwrap();
        for (program, resources) in
            [("Aiden.app/Contents/MacOS", "Aiden.app/Contents/Resources"), ("opt", "opt/resources")]
        {
            let (program, viewer) = (dir.path().join(program), dir.path().join(resources).join("visual-viewer"));
            std::fs::create_dir_all(&program).unwrap();
            assert_eq!(packaged_visual_viewer(&program), None);
            std::fs::create_dir_all(&viewer).unwrap();
            std::fs::write(viewer.join("viewer.js"), "").unwrap();
            let found = packaged_visual_viewer(&program).unwrap();
            assert_eq!(found.canonicalize().unwrap(), viewer.canonicalize().unwrap());
        }
    }

    #[test]
    fn visual_viewer_appearance_accepts_real_presets_and_falls_back_for_unknown() {
        for preset in ["aiden", "slate", "berry", "moss", "paper", "calm", "graphite", "dusk", "midnight", "monochrome"]
        {
            let parsed =
                parse_visual_viewer_query(&[("scheme".into(), "dark".into()), ("theme".into(), preset.into())])
                    .unwrap();
            assert_eq!(parsed.preset, preset);
        }
        let fallback =
            parse_visual_viewer_query(&[("scheme".into(), "dark".into()), ("theme".into(), "ocean".into())]).unwrap();
        assert_eq!(fallback.preset, "aiden");
    }
}
