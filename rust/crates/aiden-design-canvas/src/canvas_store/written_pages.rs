//! Written route files and component cards auto-placement on the design canvas
//! (`main/services/design-canvas/written-pages.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_core::{utf16_len, utf16_prefix};
use aiden_design_core::app_directions::{direction_path_of, is_original_path, page_path};
use aiden_design_core::app_frame::{APP_DEFAULT_VIEWPORT, AppViewport, app_frame_box, fit_app_scale};
use aiden_design_core::app_routes::{fill_route, is_concrete_route, is_route_pattern, pattern_params};
use aiden_design_core::app_variants::{AppVariantInput, AppVariantStyle, place_app_variant, variant_root_of};
use aiden_design_core::canvas_summary::canvas_view;
use aiden_design_core::chat_pages::{
    ChatPagesFullError, add_chat_page, chats_on_canvas, chats_on_page, claim_page, landed_page_id, with_lazy_claim,
    without_gone_claims,
};
use aiden_design_core::component_frame::{
    COMPONENT_DEFAULT_VIEWPORT, ComponentFrameLimits, component_card_key, component_frame_box, is_component_canvas_file,
};
use aiden_design_core::connectors::DesignBox;
use aiden_design_core::design_app::{DesignAppsSnapshot, FrameworkId};
use aiden_design_core::pages::delete_page;
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame, refit_groups};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, app_route_key, frames_on_page,
    is_design_relative_path,
};
use aiden_design_core::view::{DESIGN_FRESH_VIEWPORT, DesignChatView};
use aiden_json::Value;
use indexmap::IndexMap;
use tokio::sync::{Mutex as AsyncMutex, Notify};

use crate::canvas_store::canvas_config::CanvasConfig;
use crate::canvas_store::carry::{BroadcastCanvasUpdateFn, NewIdFn};
use crate::canvas_store::lazy_claim::{ClaimWithRoomInput, claim_with_room};
use crate::canvas_store::liveness::DesignLiveChats;
use crate::canvas_store::store::{
    BeforeWriteHook, BoxFuture, ChatUpdateOptions, DesignCanvasStoreError, DesignCanvasUpdated, DesignChatCanvases,
};
use crate::canvas_store::views::DesignTurnPages;

/// At most this many earlier routes are put on a canvas when design mode opens or per turn.
pub const EARLIER_PAGES_LIMIT: usize = 12;

/// Per-chat in-memory cap on recently written files.
pub const RECENT_WRITTEN_PAGES_LIMIT: usize = 50;

/// The workspace folder for static design HTML pages (manually placed `file` frames).
pub const DESIGN_PAGES_FOLDER: &str = "design";

/// Host-confirmed file mutation provenance (`renderer/shared/produced-file.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProducedFile {
    /// Workspace-relative POSIX path.
    pub relative_path: String,
    /// `"written"` or `"edited"`.
    pub operation: &'static str,
    /// Byte length written.
    pub bytes: u64,
}

/// Parses `producedFile` from a completed tool result (`parseProducedFile`).
pub fn parse_produced_file(value: Option<&Value>, tool_name: &str) -> Option<ProducedFile> {
    let obj = value?.as_object()?;
    let expected = match tool_name {
        "write_file" => "written",
        "edit_file" => "edited",
        _ => return None,
    };
    if obj.get("operation").and_then(Value::as_str) != Some(expected) {
        return None;
    }
    let rel = obj.get("relativePath").and_then(Value::as_str)?;
    if rel.is_empty() || utf16_len(rel) > 480 || rel.chars().count() > 240 {
        return None;
    }
    if rel.chars().any(|c| c == '\\' || (c as u32) < 32 || (c as u32) == 127) {
        return None;
    }
    if rel.starts_with('~') || rel.starts_with('/') {
        return None;
    }
    let bytes_slice = rel.as_bytes();
    if bytes_slice.len() >= 3
        && bytes_slice[0].is_ascii_alphabetic()
        && bytes_slice[1] == b':'
        && bytes_slice[2] == b'/'
    {
        return None;
    }
    if rel.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return None;
    }
    let bytes_num = obj.get("bytes").and_then(Value::as_f64)?;
    if !bytes_num.is_finite() || bytes_num.fract() != 0.0 || !(0.0..=1_000_000_000.0).contains(&bytes_num) {
        return None;
    }
    Some(ProducedFile { relative_path: rel.to_owned(), operation: expected, bytes: bytes_num as u64 })
}

/// True for a visible `design/**/*.html` or `.htm` path outside hidden folders and `node_modules`.
pub fn is_design_html_path(relative_path: &str) -> bool {
    let lower = relative_path.to_ascii_lowercase();
    if !(lower.ends_with(".html") || lower.ends_with(".htm")) || !is_design_relative_path(relative_path) {
        return false;
    }
    let segments: Vec<&str> = relative_path.split('/').collect();
    if segments.first().copied() != Some(DESIGN_PAGES_FOLDER) || segments.len() < 2 {
        return false;
    }
    !segments.iter().any(|s| s.starts_with('.') || *s == "node_modules")
}

/// Workspace-relative HTML page under `design/` written or edited by a first-party file tool.
pub fn written_page_path(tool_name: &str, details: Option<&Value>) -> Option<String> {
    let produced =
        parse_produced_file(details.and_then(Value::as_object).and_then(|o| o.get("producedFile")), tool_name)?;
    is_design_html_path(&produced.relative_path).then_some(produced.relative_path)
}

/// Any workspace-relative file written or edited by a first-party file tool.
pub fn written_file_path(tool_name: &str, details: Option<&Value>) -> Option<String> {
    parse_produced_file(details.and_then(Value::as_object).and_then(|o| o.get("producedFile")), tool_name)
        .map(|p| p.relative_path)
}

/// Sinks for [`route_written_file`].
#[derive(Default)]
pub struct RouteWrittenFileSinks<'a> {
    /// Called for `design/**/*.html` files (check report on manually placed file frames).
    pub inspect_page: Option<&'a mut dyn FnMut(String)>,
    /// Called for non-HTML, non-component files (route candidate).
    pub place_route: Option<&'a mut dyn FnMut(String)>,
    /// Called for `*.canvas.{tsx,jsx}` component files.
    pub place_component: Option<&'a mut dyn FnMut(String)>,
}

/// Routes a completed first-party write/edit to the appropriate sink.
pub fn route_written_file(tool_name: &str, details: Option<&Value>, sinks: RouteWrittenFileSinks<'_>) {
    if let Some(page) = written_page_path(tool_name, details) {
        if let Some(sink) = sinks.inspect_page {
            sink(page);
        }
        return;
    }
    let Some(file) = written_file_path(tool_name, details) else {
        return;
    };
    if let Some(sink) = sinks.place_component
        && is_component_canvas_file(&file)
    {
        sink(file);
        return;
    }
    if let Some(sink) = sinks.place_route {
        sink(file);
    }
}

// ── Route-from-written-file mapping (matches app-routes-core.ts & app-routes.ts) ──

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteConvention {
    NextApp,
    NextPages,
    Tanstack,
    ReactRouterFlat,
    Astro,
}

fn route_conventions_of(framework: Option<FrameworkId>, mock: bool) -> &'static [RouteConvention] {
    if mock {
        return &[RouteConvention::Tanstack];
    }
    match framework {
        Some(FrameworkId::Next) => &[RouteConvention::NextApp, RouteConvention::NextPages],
        Some(FrameworkId::TanstackStart | FrameworkId::TanstackRouter) => &[RouteConvention::Tanstack],
        Some(FrameworkId::ReactRouter | FrameworkId::Remix) => &[RouteConvention::ReactRouterFlat],
        Some(FrameworkId::Astro) => &[RouteConvention::Astro],
        _ => &[],
    }
}

fn split_extension<'a>(name: &'a str, allowed: &[&str]) -> Option<&'a str> {
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None;
    }
    let ext = &name[dot + 1..];
    allowed.contains(&ext).then_some(&name[..dot])
}

fn under<'a>(rel_path: &'a str, roots: &[&str]) -> Option<Vec<&'a str>> {
    if rel_path.contains('\\') {
        return None;
    }
    for root in roots {
        let prefix = format!("{root}/");
        if let Some(rest) = rel_path.strip_prefix(&prefix) {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.iter().all(|p| !p.is_empty()) {
                return Some(parts);
            }
            return None;
        }
    }
    None
}

fn to_pattern(segments: &[String]) -> Option<String> {
    let pattern = format!("/{}", segments.join("/"));
    is_route_pattern(&pattern).then_some(pattern)
}

fn next_app_route(rel_path: &str) -> Option<String> {
    let mut parts = under(rel_path, &["app", "src/app"])?;
    let file = parts.pop()?;
    if split_extension(file, &["tsx", "jsx", "ts", "js", "mdx"]) != Some("page") {
        return None;
    }
    let mut segments = Vec::new();
    for folder in parts {
        if folder.starts_with('_') || folder.starts_with('@') || folder.starts_with("(.") {
            return None;
        }
        if folder.starts_with('(') && folder.ends_with(')') {
            continue;
        }
        segments.push(folder.to_owned());
    }
    to_pattern(&segments)
}

fn next_pages_route(rel_path: &str) -> Option<String> {
    let mut parts = under(rel_path, &["pages", "src/pages"])?;
    if parts.first().copied() == Some("api") {
        return None;
    }
    let file = parts.pop()?;
    let base = split_extension(file, &["tsx", "jsx", "ts", "js", "mdx"])?;
    if parts.is_empty() && matches!(base, "_app" | "_document" | "_error" | "404" | "500") {
        return None;
    }
    let mut segments: Vec<String> = parts.into_iter().map(str::to_owned).collect();
    if base != "index" {
        segments.push(base.to_owned());
    }
    to_pattern(&segments)
}

fn astro_route(rel_path: &str) -> Option<String> {
    let mut parts = under(rel_path, &["src/pages"])?;
    if parts.iter().any(|p| p.starts_with('_')) {
        return None;
    }
    let file = parts.pop()?;
    let base = split_extension(file, &["astro", "md", "mdx", "html"])?;
    let mut segments: Vec<String> = parts.into_iter().map(str::to_owned).collect();
    if base != "index" {
        segments.push(base.to_owned());
    }
    to_pattern(&segments)
}

fn split_flat(name: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in name.chars() {
        if escaped {
            current.push(ch);
            if ch == ']' {
                escaped = false;
            }
        } else if ch == '[' {
            current.push(ch);
            escaped = true;
        } else if ch == '.' {
            tokens.push(current);
            current = String::new();
        } else {
            current.push(ch);
        }
    }
    if escaped {
        return None;
    }
    tokens.push(current);
    tokens.iter().all(|t| !t.is_empty()).then_some(tokens)
}

fn unescape_flat(token: &str) -> Option<String> {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '[' {
            let mut inner = String::new();
            let mut closed = false;
            for next in chars.by_ref() {
                if next == ']' {
                    closed = true;
                    break;
                }
                inner.push(next);
            }
            if !closed {
                out.push('[');
                out.push_str(&inner);
            } else {
                out.push_str(&inner);
            }
        } else {
            out.push(ch);
        }
    }
    if out.is_empty() || out.contains('[') || out.contains(']') || out == "." || out == ".." { None } else { Some(out) }
}

fn is_flat_param(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

enum FlatToken {
    Index,
    Drop,
    Pathless,
    Ignored,
    Segment(String),
}

fn flat_token(token: &str, tanstack: bool) -> Option<FlatToken> {
    if (!tanstack && token == "_index") || (tanstack && token == "index") {
        return Some(FlatToken::Index);
    }
    if tanstack && token.starts_with('-') {
        return Some(FlatToken::Ignored);
    }
    if token == "$" {
        return Some(FlatToken::Segment("[...splat]".to_owned()));
    }
    if let Some(rest) = token.strip_prefix('$') {
        return is_flat_param(rest).then(|| FlatToken::Segment(format!("[{rest}]")));
    }
    if tanstack && let Some(inner) = token.strip_prefix("{-$").and_then(|s| s.strip_suffix('}')) {
        return is_flat_param(inner).then(|| FlatToken::Segment(format!("[[...{inner}]]")));
    }
    if let Some(inner) = token.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        if !tanstack && let Some(param) = inner.strip_prefix('$') {
            return is_flat_param(param).then(|| FlatToken::Segment(format!("[[...{param}]]")));
        }
        return Some(FlatToken::Drop);
    }
    if token.starts_with('_') {
        return Some(FlatToken::Pathless);
    }
    let stripped = token.strip_suffix('_').unwrap_or(token);
    let literal = unescape_flat(stripped)?;
    Some(FlatToken::Segment(literal))
}

fn flat_file_route(convention: RouteConvention, rel_path: &str) -> Option<String> {
    let tanstack = convention == RouteConvention::Tanstack;
    let mut tokens = if !tanstack {
        let parts = under(rel_path, &["app/routes"])?;
        if parts.len() > 2 {
            return None;
        }
        let name = if parts.len() == 2 {
            if split_extension(parts[1], &["tsx", "jsx", "ts", "js", "mdx", "md"]) == Some("route") {
                parts[0]
            } else {
                return None;
            }
        } else {
            split_extension(parts[0], &["tsx", "jsx", "ts", "js", "mdx", "md"])?
        };
        split_flat(name)?
    } else {
        let mut parts = under(rel_path, &["src/routes"])?;
        let file = parts.pop()?;
        let base = split_extension(file, &["tsx", "jsx", "ts", "js"])?;
        if base == "__root" {
            return None;
        }
        let mut collected = Vec::new();
        for part in parts.into_iter().chain(std::iter::once(base)) {
            collected.extend(split_flat(part)?);
        }
        if collected.len() > 1 && collected.last().map(String::as_str) == Some("lazy") {
            collected.pop();
        }
        if collected.len() > 1 && collected.last().map(String::as_str) == Some("route") {
            collected.pop();
        }
        collected
    };

    let mut segments = Vec::new();
    let mut last_is_layout = false;
    let len = tokens.len();
    for (idx, token) in tokens.drain(..).enumerate() {
        let mapped = flat_token(&token, tanstack)?;
        match mapped {
            FlatToken::Ignored => return None,
            FlatToken::Index => {
                if idx != len - 1 {
                    return None;
                }
                last_is_layout = false;
            }
            FlatToken::Pathless | FlatToken::Drop => {
                last_is_layout = true;
            }
            FlatToken::Segment(val) => {
                last_is_layout = false;
                segments.push(val);
            }
        }
    }
    if last_is_layout {
        return None;
    }
    to_pattern(&segments)
}

fn route_from_file(convention: RouteConvention, rel_path: &str) -> Option<String> {
    match convention {
        RouteConvention::NextApp => next_app_route(rel_path),
        RouteConvention::NextPages => next_pages_route(rel_path),
        RouteConvention::Astro => astro_route(rel_path),
        RouteConvention::Tanstack | RouteConvention::ReactRouterFlat => flat_file_route(convention, rel_path),
    }
}

/// Maps one written workspace file under `app_root` to its route pattern by path alone.
pub fn route_for_written_file(
    app_root: &str,
    framework: Option<FrameworkId>,
    mock: bool,
    workspace_rel_path: &str,
) -> Option<String> {
    let relative =
        if app_root == "." { workspace_rel_path } else { workspace_rel_path.strip_prefix(&format!("{app_root}/"))? };
    for &convention in route_conventions_of(framework, mock) {
        if let Some(route) = route_from_file(convention, relative) {
            return Some(route);
        }
    }
    None
}

// ── Written route resolution ──

/// One app route to place on the canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenAppRoute {
    /// Workspace-relative app root (`"."` or `"apps/web"`).
    pub app_root: String,
    /// Concrete route path (e.g. `"/pricing"`).
    pub route: String,
    /// Places the route even if the person previously removed it from the canvas.
    pub even_if_removed: bool,
}

impl WrittenAppRoute {
    /// Convenience constructor with `even_if_removed: false`.
    pub fn new(app_root: impl Into<String>, route: impl Into<String>) -> Self {
        Self { app_root: app_root.into(), route: route.into(), even_if_removed: false }
    }
}

/// Known app root entry in [`WrittenRouteData`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenRouteOwner {
    /// Workspace-relative app root.
    pub app_root: String,
    /// Known framework id, if any.
    pub framework: Option<FrameworkId>,
    /// True for a scaffolded design app (`mock: true`).
    pub mock: bool,
}

/// Workspace route-resolution data read once per turn.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WrittenRouteData {
    /// Known app roots and frameworks.
    pub owners: Vec<WrittenRouteOwner>,
    /// `canvas.json` `params` map by app root.
    pub params: HashMap<String, IndexMap<String, Vec<String>>>,
}

/// Builds [`WrittenRouteData`] from an apps snapshot and `.aiden/canvas.json`.
pub fn written_route_data(snapshot: Option<&DesignAppsSnapshot>, config: Option<&CanvasConfig>) -> WrittenRouteData {
    let mut frameworks: IndexMap<String, Option<FrameworkId>> = IndexMap::new();
    let mut mocks: HashSet<String> = HashSet::new();
    let mut add = |app_root: &str, framework: Option<FrameworkId>, mock: bool| {
        match frameworks.get_mut(app_root) {
            None => {
                frameworks.insert(app_root.to_owned(), framework);
            }
            Some(existing) if existing.is_none() && framework.is_some() => {
                *existing = framework;
            }
            Some(_) => {}
        }
        if mock {
            mocks.insert(app_root.to_owned());
        }
    };
    if let Some(snap) = snapshot {
        for cand in &snap.candidates {
            add(&cand.app_root, cand.framework, cand.mock == Some(true));
        }
        for app in &snap.apps {
            add(&app.app_root, app.framework, app.mock == Some(true));
        }
    }
    let mut params = HashMap::new();
    if let Some(cfg) = config {
        for app in &cfg.apps {
            add(&app.root, None, false);
            if let Some(ref p) = app.params {
                params.insert(app.root.clone(), p.clone());
            }
        }
    }
    let owners = frameworks
        .into_iter()
        .map(|(app_root, framework)| {
            let mock = mocks.contains(&app_root);
            WrittenRouteOwner { app_root, framework, mock }
        })
        .collect();
    WrittenRouteData { owners, params }
}

fn route_owner<'a>(relative_path: &str, data: &'a WrittenRouteData) -> Option<&'a WrittenRouteOwner> {
    let mut best: Option<&WrittenRouteOwner> = None;
    let mut best_depth: isize = -1;
    for owner in &data.owners {
        let holds = owner.app_root == "." || relative_path.starts_with(&format!("{}/", owner.app_root));
        if !holds {
            continue;
        }
        let depth = if owner.app_root == "." { 0 } else { owner.app_root.split('/').count() as isize };
        if depth > best_depth {
            best_depth = depth;
            best = Some(owner);
        }
    }
    best
}

/// The route pattern declared by `relative_path` under its deepest owning root, or `None`.
pub fn written_route_pattern(relative_path: &str, data: &WrittenRouteData) -> Option<(String, String)> {
    let owner = route_owner(relative_path, data)?;
    let pattern = route_for_written_file(&owner.app_root, owner.framework, owner.mock, relative_path)?;
    Some((owner.app_root.clone(), pattern))
}

/// The concrete route a written file shows (filling single-param patterns with `canvas.json`'s first value).
pub fn written_app_route(relative_path: &str, data: &WrittenRouteData) -> Option<WrittenAppRoute> {
    let (app_root, pattern) = written_route_pattern(relative_path, data)?;
    if is_concrete_route(&pattern) {
        return Some(WrittenAppRoute::new(app_root, pattern));
    }
    let params = pattern_params(&pattern);
    if params.len() != 1 {
        return None;
    }
    let first = data.params.get(&app_root)?.get(&pattern)?.first()?;
    let mut map = HashMap::new();
    map.insert(params[0].name.clone(), first.clone());
    let filled = fill_route(&pattern, &map)?;
    Some(WrittenAppRoute::new(app_root, filled))
}

/// Loader callback for [`WrittenRouteTurn`].
pub type LoadWrittenRouteDataFn = Arc<dyn Fn() -> BoxFuture<'static, WrittenRouteData> + Send + Sync>;

/// Per-turn route resolver: loads [`WrittenRouteData`] once (sharing across concurrent writes),
/// enforces the per-turn placement cap, and supports [`Self::reset`] after an in-turn scaffold.
pub struct WrittenRouteTurn {
    load: LoadWrittenRouteDataFn,
    limit: usize,
    cached: AsyncMutex<Option<WrittenRouteData>>,
    placed: Mutex<usize>,
}

impl WrittenRouteTurn {
    /// Creates a new turn route tracker with optional cap (defaults to [`EARLIER_PAGES_LIMIT`]).
    pub fn new(load: LoadWrittenRouteDataFn, limit: Option<usize>) -> Self {
        Self { load, limit: limit.unwrap_or(EARLIER_PAGES_LIMIT), cached: AsyncMutex::new(None), placed: Mutex::new(0) }
    }

    /// Resolves `relative_path` to a concrete app route, caching the first data load across calls.
    pub async fn route_for(&self, relative_path: &str) -> Option<WrittenAppRoute> {
        if is_design_html_path(relative_path) || !is_design_relative_path(relative_path) {
            return None;
        }
        let mut guard = self.cached.lock().await;
        if guard.is_none() {
            let loaded = (self.load)().await;
            *guard = Some(loaded);
        }
        guard.as_ref().and_then(|data| written_app_route(relative_path, data))
    }

    /// Remaining route placements allowed this turn.
    pub fn room(&self) -> usize {
        let placed = *self.placed.lock().unwrap_or_else(|e| e.into_inner());
        self.limit.saturating_sub(placed)
    }

    /// Records `count` newly placed route frames.
    pub fn placed(&self, count: usize) {
        let mut guard = self.placed.lock().unwrap_or_else(|e| e.into_inner());
        *guard += count;
    }

    /// Forgets the cached data read so a scaffolded design app created mid-turn is discovered.
    pub async fn reset(&self) {
        let mut guard = self.cached.lock().await;
        *guard = None;
    }
}

/// Factory mirroring `createWrittenRouteTurn(deps)`.
pub fn create_written_route_turn(load: LoadWrittenRouteDataFn, limit: Option<usize>) -> WrittenRouteTurn {
    WrittenRouteTurn::new(load, limit)
}

// ── Pure placement of written routes ──

/// Output of [`place_written_app_routes`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceWrittenAppRoutesResult {
    /// Updated canvas document.
    pub doc: DesignCanvas,
    /// Newly placed app frame ids.
    pub placed_ids: Vec<String>,
    /// Viewport width of each newly placed app frame (for telemetry).
    pub added: Vec<i64>,
}

fn direction_set_of(doc: &DesignCanvas, app_root: &str, route: &str, page_id: &str) -> Option<(DesignFrame, u8)> {
    let page = page_path(route).0;
    let bytes = page.as_bytes();
    if bytes.len() < 3 || bytes[bytes.len() - 3] != b'-' || bytes[bytes.len() - 2] != b'v' {
        return None;
    }
    let digit = bytes[bytes.len() - 1];
    if !(b'2'..=b'9').contains(&digit) {
        return None;
    }
    let n = digit - b'0';
    for frame in &doc.frames {
        if frame.kind != DesignFrameKind::App
            || frame.page_id != page_id
            || frame.locked == Some(true)
            || frame.app_root.as_deref().unwrap_or(".") != app_root
        {
            continue;
        }
        let Some(ref frame_route) = frame.route else {
            continue;
        };
        let original = page_path(frame_route).0;
        if !is_original_path(&original) || direction_path_of(&original, n) != page {
            continue;
        }
        let root = variant_root_of(doc, frame);
        let Some(ref root_route) = root.route else {
            continue;
        };
        if root.locked == Some(true) || page_path(root_route).0 != original {
            continue;
        }
        return Some((root.clone(), n));
    }
    None
}

/// Places each written route not already shown on `view.page_id` (and not in `removedAppRoutes`
/// unless `even_if_removed`). Direction routes (`-v2`..`-v9`) join their original's variant set.
pub fn place_written_app_routes(
    doc: &DesignCanvas,
    routes: &[WrittenAppRoute],
    mut new_id: impl FnMut() -> String,
    view: &DesignChatView,
) -> PlaceWrittenAppRoutesResult {
    let mut next = doc.clone();
    let mut placed_ids = Vec::new();
    let mut added = Vec::new();
    let taken_off: HashSet<String> = doc.removed_app_routes.as_deref().unwrap_or(&[]).iter().cloned().collect();

    for entry in routes {
        let shown = next.frames.iter().any(|frame| {
            frame.kind == DesignFrameKind::App
                && frame.page_id == view.page_id
                && frame.app_root.as_deref().unwrap_or(".") == entry.app_root
                && frame.route.as_deref().unwrap_or("/") == entry.route
        });
        let key = app_route_key(&entry.app_root, &entry.route);
        if shown || (taken_off.contains(&key) && !entry.even_if_removed) {
            continue;
        }
        let viewport = APP_DEFAULT_VIEWPORT;
        let scale = fit_app_scale(viewport, 0.5, DesignCanvasLimits::MAX_SIZE as i64);
        let title = utf16_prefix(&entry.route, DesignCanvasLimits::TITLE_CHARS).to_owned();

        let set = direction_set_of(&next, &entry.app_root, &entry.route, &view.page_id);
        let pre_id = set.as_ref().map(|_| new_id());
        let variant_res = match (&set, &pre_id) {
            (Some((root, n)), Some(id)) => place_app_variant(
                &next,
                root,
                AppVariantInput {
                    id: id.clone(),
                    group_id: new_id(),
                    title: title.clone(),
                    route: entry.route.clone(),
                    viewport,
                    scale,
                    label: Some(format!("v{n}")),
                    created_by: DesignAuthor::Aiden,
                    style: AppVariantStyle::default(),
                },
            )
            .ok(),
            _ => None,
        };

        let (updated_doc, frame_id) = match variant_res {
            Some(placed) => (placed.doc, placed.frame_id),
            None => {
                let (w, h) = app_frame_box(viewport, scale);
                let mut frame = DesignFrame::new("", DesignFrameKind::App, &title, &view.page_id);
                frame.w = w as f64;
                frame.h = h as f64;
                frame.created_by = DesignAuthor::Aiden;
                frame.app_root = Some(entry.app_root.clone());
                frame.route = Some(entry.route.clone());
                frame.viewport = Some(viewport);
                frame.scale = Some(scale);
                let cv = canvas_view(&next, Some(view), None, None);
                let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };
                let mut pre = pre_id;
                match place_frame(&next, PlaceFrameInput { frame, x: None, y: None }, view_box, || {
                    pre.take().unwrap_or_else(&mut new_id)
                }) {
                    PlaceFrameResult::Placed { doc: d, id } => (d, id),
                    PlaceFrameResult::Limit => break,
                }
            }
        };

        next = updated_doc;
        if taken_off.contains(&key)
            && let Some(ref mut removed) = next.removed_app_routes
        {
            removed.retain(|item| item != &key);
            if removed.is_empty() {
                next.removed_app_routes = None;
            }
        }
        placed_ids.push(frame_id);
        added.push(viewport.width);
    }

    PlaceWrittenAppRoutesResult { doc: next, placed_ids, added }
}

// ── Saved chat timeline scanning & in-memory recent tracking ──

/// Scans saved chat message timelines for completed file-tool writes matching `is_route_file`,
/// excluding `design/*.html`, deduplicated with newest last.
pub fn pages_written_in_chat(messages: &[Value], is_route_file: impl Fn(&str) -> bool) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ordered: Vec<String> = Vec::new();
    for message in messages {
        let Some(steps) = message
            .as_object()
            .and_then(|o| o.get("timeline"))
            .and_then(Value::as_object)
            .and_then(|t| t.get("steps"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for step in steps {
            let Some(tool) = step.as_object() else {
                continue;
            };
            if tool.get("kind").and_then(Value::as_str) != Some("tool")
                || tool.get("status").and_then(Value::as_str) != Some("completed")
            {
                continue;
            }
            let Some(tool_name) = tool.get("toolName").and_then(Value::as_str) else {
                continue;
            };
            let Some(produced) = parse_produced_file(tool.get("producedFile"), tool_name) else {
                continue;
            };
            let rel = produced.relative_path;
            if is_design_html_path(&rel) || !is_route_file(&rel) {
                continue;
            }
            if seen.contains(&rel)
                && let Some(pos) = ordered.iter().position(|x| x == &rel)
            {
                ordered.remove(pos);
            }
            seen.insert(rel.clone());
            ordered.push(rel);
        }
    }
    ordered
}

/// Bounded in-memory list of recently written files per chat (for mid-turn design-mode entry).
#[derive(Clone, Default)]
pub struct RecentWrittenPages {
    by_chat: Arc<Mutex<HashMap<String, Vec<String>>>>,
}

impl RecentWrittenPages {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Notes a file written by `chat_id` in this run, moving it to the end and capping at 50.
    pub fn note(&self, chat_id: &str, relative_path: &str) {
        let mut map = self.by_chat.lock().unwrap_or_else(|e| e.into_inner());
        let list = map.entry(chat_id.to_owned()).or_default();
        list.retain(|entry| entry != relative_path);
        list.push(relative_path.to_owned());
        if list.len() > RECENT_WRITTEN_PAGES_LIMIT {
            let drop_count = list.len() - RECENT_WRITTEN_PAGES_LIMIT;
            list.drain(..drop_count);
        }
    }

    /// Merges saved history with in-run recent writes, deduplicated, newest last.
    pub fn merged(&self, chat_id: &str, saved: &[String]) -> Vec<String> {
        let recent = {
            let map = self.by_chat.lock().unwrap_or_else(|e| e.into_inner());
            map.get(chat_id).cloned()
        };
        let Some(recent) = recent else {
            return saved.to_vec();
        };
        if recent.is_empty() {
            return saved.to_vec();
        }
        let recent_set: HashSet<&str> = recent.iter().map(String::as_str).collect();
        let mut out: Vec<String> = saved.iter().filter(|e| !recent_set.contains(e.as_str())).cloned().collect();
        out.extend(recent);
        out
    }

    /// Drops all remembered writes for `chat_id`.
    pub fn forget(&self, chat_id: &str) {
        let mut map = self.by_chat.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(chat_id);
    }
}

/// Tracks active design-mode entries per chat so turn writes wait for entry's page claim.
#[derive(Clone, Default)]
pub struct PendingEntries {
    by_chat: Arc<Mutex<HashMap<String, Arc<EntryGate>>>>,
}

struct EntryGate {
    done: Mutex<bool>,
    notify: Notify,
}

impl EntryGate {
    fn new() -> Self {
        Self { done: Mutex::new(false), notify: Notify::new() }
    }

    fn finish(&self) {
        {
            let mut guard = self.done.lock().unwrap_or_else(|e| e.into_inner());
            *guard = true;
        }
        self.notify.notify_waiters();
    }

    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            if *self.done.lock().unwrap_or_else(|e| e.into_inner()) {
                return;
            }
            notified.await;
        }
    }
}

struct EntryTrackGuard {
    by_chat: Arc<Mutex<HashMap<String, Arc<EntryGate>>>>,
    chat_id: String,
    gate: Arc<EntryGate>,
}

impl Drop for EntryTrackGuard {
    fn drop(&mut self) {
        self.gate.finish();
        let mut map = self.by_chat.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&self.chat_id).is_some_and(|g| Arc::ptr_eq(g, &self.gate)) {
            map.remove(&self.chat_id);
        }
    }
}

impl PendingEntries {
    /// Creates an empty pending-entries registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs `entry` while recording it as active for `chat_id`, clearing once settled or dropped.
    pub async fn track<F, T>(&self, chat_id: &str, entry: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        let gate = Arc::new(EntryGate::new());
        {
            let mut map = self.by_chat.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(chat_id.to_owned(), Arc::clone(&gate));
        }
        let _guard = EntryTrackGuard { by_chat: Arc::clone(&self.by_chat), chat_id: chat_id.to_owned(), gate };
        entry.await
    }

    /// Waits for `chat_id`'s currently tracked entry to finish, if any.
    pub async fn wait(&self, chat_id: &str) {
        let gate = {
            let map = self.by_chat.lock().unwrap_or_else(|e| e.into_inner());
            map.get(chat_id).cloned()
        };
        if let Some(g) = gate {
            g.wait().await;
        }
    }
}

// ── Entry placement rules ──

struct EntryRules<'a> {
    chat_id: &'a str,
    page_name: &'a str,
    other_views: &'a HashSet<String>,
    is_live: &'a dyn Fn(&str) -> bool,
}

fn claimed_by_other(doc: &DesignCanvas, page_id: &str, rules: &EntryRules<'_>) -> bool {
    chats_on_page(doc, page_id, Some(rules.is_live)).iter().any(|cid| cid != rules.chat_id)
}

fn take_as_it_is(doc: &DesignCanvas, page_id: &str, rules: &EntryRules<'_>) -> bool {
    let Some(page) = doc.pages.iter().find(|p| p.id == page_id) else {
        return false;
    };
    if page.named_for.as_deref().is_some_and(|nf| nf != rules.chat_id) {
        return false;
    }
    if claimed_by_other(doc, page_id, rules) {
        return false;
    }
    frames_on_page(doc, page_id).is_empty() || !rules.other_views.contains(page_id)
}

fn entry_placement(
    doc: &DesignCanvas,
    view: &DesignChatView,
    rules: &EntryRules<'_>,
    mut new_id: impl FnMut() -> String,
) -> (DesignCanvas, DesignChatView, Option<String>) {
    let base = without_gone_claims(doc, rules.is_live);
    let look_at = |page_id: &str| DesignChatView {
        page_id: page_id.to_owned(),
        viewport: if page_id == view.page_id { view.viewport } else { DESIGN_FRESH_VIEWPORT },
        size: view.size,
    };

    let own = base.chat_pages.get(rules.chat_id).cloned();
    let page_id = if let Some(own_id) = own
        && base.pages.iter().any(|p| p.id == own_id)
    {
        own_id
    } else if take_as_it_is(&base, &view.page_id, rules) {
        view.page_id.clone()
    } else {
        let id = new_id();
        if let Ok(added) =
            add_chat_page(&base, rules.chat_id, rules.page_name, &id, Some(&view.page_id), Some(rules.is_live))
            && added != base
        {
            return (added, look_at(&id), Some(id));
        }
        view.page_id.clone()
    };

    let claimed = match claim_page(&base, rules.chat_id, &page_id, Some(rules.is_live)) {
        Ok(c) => c,
        Err(ChatPagesFullError) => base,
    };
    (claimed, look_at(&page_id), None)
}

// ── Async placement on canvas ──

/// Lists pages other chats' kept views are currently on.
pub type OtherViewsFn =
    Arc<dyn Fn(String) -> BoxFuture<'static, Result<HashSet<String>, DesignCanvasStoreError>> + Send + Sync>;

/// Entry options passed to [`place_written_pages_on_canvas`] when design mode turns on.
pub struct PlaceWrittenEntryOptions {
    /// Chat title used to name a newly created page.
    pub page_name: String,
    /// Lists pages other chats' kept views are on.
    pub other_views: OtherViewsFn,
    /// Checks which claimed chats are live in the workspace.
    pub is_live: DesignLiveChats,
}

/// Input for [`place_written_pages_on_canvas`].
pub struct PlaceWrittenPagesInput {
    /// Chat performing the placement.
    pub chat_id: String,
    /// Chat-scoped canvas store.
    pub store: Arc<DesignChatCanvases>,
    /// Turn page resolver (`design_turn_pages`).
    pub pages: DesignTurnPages,
    /// Broadcast callback.
    pub broadcast: BroadcastCanvasUpdateFn,
    /// ID generator.
    pub new_id: NewIdFn,
    /// Present during design-mode entry.
    pub entry: Option<PlaceWrittenEntryOptions>,
    /// Pre-write / post-write fence (e.g. design mode still on).
    pub should_save: Option<Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>>,
    /// Waits for any in-flight entry for this chat (not used when `entry.is_some()`).
    pub pending_entry: Option<Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>>,
    /// Liveness check for lazy-claim when `chatPages` is full.
    pub is_live: Option<DesignLiveChats>,
    /// App routes to place.
    pub routes: Vec<WrittenAppRoute>,
    /// Entry fallback route (placed only if the target page is still empty after `routes`).
    pub fallback_route: Option<WrittenAppRoute>,
    /// Workspace the routes were read from (aborts if chat moved away).
    pub workspace_id: Option<String>,
}

/// Output of [`place_written_pages_on_canvas`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlaceWrittenPagesOutcome {
    /// Newly placed frame ids.
    pub frame_ids: Vec<String>,
    /// Target page id.
    pub page_id: Option<String>,
    /// New focus id when entry showed the page.
    pub focus_id: Option<u64>,
    /// Viewport widths of newly placed app frames.
    pub added: Vec<i64>,
}

const UNCHANGED_MARKER: &str = "__aiden_written_pages_unchanged__";

struct EntrySnapshot {
    page_name: String,
    other_views: HashSet<String>,
    checked: HashSet<String>,
    live: HashSet<String>,
}

/// Places written app routes (and/or runs design-mode entry page claiming) on the chat's workspace canvas.
pub async fn place_written_pages_on_canvas(
    input: PlaceWrittenPagesInput,
) -> Result<PlaceWrittenPagesOutcome, DesignCanvasStoreError> {
    let Some(workspace_id) = input.store.workspace_id_of(&input.chat_id).await? else {
        return Ok(PlaceWrittenPagesOutcome::default());
    };
    if let Some(ref expected) = input.workspace_id
        && expected != &workspace_id
    {
        return Ok(PlaceWrittenPagesOutcome::default());
    }

    let entry_snapshot: Option<EntrySnapshot> = if let Some(ref entry_opts) = input.entry {
        let other_views = (entry_opts.other_views)(workspace_id.clone()).await?;
        let current = input.store.get(&input.chat_id, Some(&workspace_id)).await?.doc;
        let checked: HashSet<String> =
            chats_on_canvas(&current).into_iter().filter(|cid| cid != &input.chat_id).collect();
        let checked_vec: Vec<String> = checked.iter().cloned().collect();
        let live = (entry_opts.is_live)(checked_vec, workspace_id.clone()).await.map_err(DesignCanvasStoreError::Io)?;
        Some(EntrySnapshot { page_name: entry_opts.page_name.clone(), other_views, checked, live })
    } else {
        None
    };

    if entry_snapshot.is_none() && input.routes.is_empty() {
        return Ok(PlaceWrittenPagesOutcome::default());
    }
    if entry_snapshot.is_none()
        && let Some(ref wait_entry) = input.pending_entry
    {
        wait_entry().await;
    }

    let view_of = input.pages.resolver(&workspace_id).await?;
    let store_for_save = Arc::clone(&input.store);
    let chat_for_save = input.chat_id.clone();
    let ws_for_save = workspace_id.clone();
    let caller_allows = input.should_save.clone();
    let should_save: Arc<dyn Fn() -> BoxFuture<'static, Result<bool, DesignCanvasStoreError>> + Send + Sync> =
        Arc::new(move || {
            let store = Arc::clone(&store_for_save);
            let chat_id = chat_for_save.clone();
            let expected_ws = ws_for_save.clone();
            let caller = caller_allows.clone();
            Box::pin(async move {
                let same_ws = store.workspace_id_of(&chat_id).await?.as_deref() == Some(expected_ws.as_str());
                if !same_ws {
                    return Ok(false);
                }
                Ok(match caller {
                    Some(check) => check().await,
                    None => true,
                })
            })
        });

    let placed_ids_cell: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let route_widths_cell: Arc<Mutex<Vec<i64>>> = Arc::new(Mutex::new(Vec::new()));
    let page_id_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let added_page_id_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let refused_cell: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
    let landed_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let has_entry = entry_snapshot.is_some();
    let chat_id_mut = input.chat_id.clone();
    let routes = input.routes;
    let fallback_route = input.fallback_route;
    let new_id = Arc::clone(&input.new_id);
    let p_ids_c = Arc::clone(&placed_ids_cell);
    let r_widths_c = Arc::clone(&route_widths_cell);
    let page_id_c = Arc::clone(&page_id_cell);
    let added_page_c = Arc::clone(&added_page_id_cell);
    let landed_c = Arc::clone(&landed_cell);

    let ss_before = Arc::clone(&should_save);
    let refused_c = Arc::clone(&refused_cell);
    let before_write: BeforeWriteHook<'_> = Box::new(move || {
        Box::pin(async move {
            if !ss_before().await? {
                *refused_c.lock().unwrap_or_else(|e| e.into_inner()) = true;
                return Err(DesignCanvasStoreError::BeforeWrite(UNCHANGED_MARKER.to_owned()));
            }
            Ok(())
        })
    });

    let update_res = input
        .store
        .update_try(
            &input.chat_id,
            move |doc| {
                let mut view = view_of.resolve(&doc);
                let mut base = doc.clone();
                *added_page_c.lock().unwrap_or_else(|e| e.into_inner()) = None;
                if let Some(ref snap) = entry_snapshot {
                    let is_live = |cid: &str| !snap.checked.contains(cid) || snap.live.contains(cid);
                    let rules = EntryRules {
                        chat_id: &chat_id_mut,
                        page_name: &snap.page_name,
                        other_views: &snap.other_views,
                        is_live: &is_live,
                    };
                    let (next_base, next_view, added_page) = entry_placement(&doc, &view, &rules, || new_id());
                    base = next_base;
                    view = next_view;
                    *added_page_c.lock().unwrap_or_else(|e| e.into_inner()) = added_page;
                }
                *page_id_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(view.page_id.clone());
                let mut routes_placed = place_written_app_routes(&base, &routes, || new_id(), &view);
                if let Some(ref fallback) = fallback_route
                    && frames_on_page(&routes_placed.doc, &view.page_id).is_empty()
                {
                    routes_placed = place_written_app_routes(
                        &routes_placed.doc,
                        std::slice::from_ref(fallback),
                        || new_id(),
                        &view,
                    );
                }
                if routes_placed.doc == doc {
                    return Err(DesignCanvasStoreError::BeforeWrite(UNCHANGED_MARKER.to_owned()));
                }
                *p_ids_c.lock().unwrap_or_else(|e| e.into_inner()) = routes_placed.placed_ids;
                *r_widths_c.lock().unwrap_or_else(|e| e.into_inner()) = routes_placed.added;
                if has_entry {
                    return Ok(routes_placed.doc);
                }
                let landed = landed_page_id(&doc, &routes_placed.doc, &view.page_id);
                *landed_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(landed.clone());
                Ok(with_lazy_claim(&routes_placed.doc, &chat_id_mut, &landed, None))
            },
            ChatUpdateOptions {
                workspace_id: Some(workspace_id.clone()),
                before_write: Some(before_write),
                by_person: false,
            },
        )
        .await;

    let page_id = page_id_cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let placed_ids = placed_ids_cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let route_widths = route_widths_cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let added_page_id = added_page_id_cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let refused = *refused_cell.lock().unwrap_or_else(|e| e.into_inner());
    let landed = landed_cell.lock().unwrap_or_else(|e| e.into_inner()).clone();

    match update_res {
        Ok(read) => {
            let saved = read.doc;
            if !should_save().await? {
                if !placed_ids.is_empty() || added_page_id.is_some() {
                    retract_placed_frames(
                        &input.chat_id,
                        &input.store,
                        &input.broadcast,
                        &workspace_id,
                        saved.revision,
                        &placed_ids,
                        &should_save,
                        added_page_id.as_deref(),
                    )
                    .await?;
                }
                return Ok(PlaceWrittenPagesOutcome::default());
            }
            (input.broadcast)(DesignCanvasUpdated {
                workspace_id: workspace_id.clone(),
                chat_id: input.chat_id.clone(),
                revision: saved.revision,
                aiden_turn: None,
                step: None,
            });
            let ss_claim = Arc::clone(&should_save);
            claim_with_room(ClaimWithRoomInput {
                chat_id: &input.chat_id,
                workspace_id: &workspace_id,
                page_id: landed.as_deref(),
                saved: &saved,
                store: &input.store,
                is_live: input.is_live,
                broadcast: Arc::clone(&input.broadcast),
                still_owned: Some(Arc::new(move || {
                    let ss = Arc::clone(&ss_claim);
                    Box::pin(async move { ss().await.unwrap_or(false) })
                })),
            })
            .await;
            if !should_save().await? {
                return Ok(PlaceWrittenPagesOutcome {
                    frame_ids: Vec::new(),
                    page_id: None,
                    focus_id: None,
                    added: route_widths,
                });
            }
            let focus_id = if has_entry && let Some(ref pid) = page_id {
                let ss = Arc::clone(&should_save);
                let show_err: Arc<Mutex<Option<DesignCanvasStoreError>>> = Arc::new(Mutex::new(None));
                let show_err_c = Arc::clone(&show_err);
                let res = input
                    .pages
                    .show(
                        &workspace_id,
                        pid,
                        Some(Box::new(move || {
                            Box::pin(async move {
                                match ss().await {
                                    Ok(v) => v,
                                    Err(err) => {
                                        *show_err_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(err);
                                        false
                                    }
                                }
                            })
                        })),
                    )
                    .await?;
                if let Some(err) = show_err.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    return Err(err);
                }
                res
            } else {
                None
            };
            if !should_save().await? {
                return Ok(PlaceWrittenPagesOutcome {
                    frame_ids: Vec::new(),
                    page_id: None,
                    focus_id: None,
                    added: route_widths,
                });
            }
            Ok(PlaceWrittenPagesOutcome { frame_ids: placed_ids, page_id, focus_id, added: route_widths })
        }
        Err(DesignCanvasStoreError::BeforeWrite(ref msg)) if msg == UNCHANGED_MARKER => {
            if !has_entry || refused || !should_save().await? {
                return Ok(PlaceWrittenPagesOutcome::default());
            }
            let focus_id = if let Some(ref pid) = page_id {
                let ss = Arc::clone(&should_save);
                let show_err: Arc<Mutex<Option<DesignCanvasStoreError>>> = Arc::new(Mutex::new(None));
                let show_err_c = Arc::clone(&show_err);
                let res = input
                    .pages
                    .show(
                        &workspace_id,
                        pid,
                        Some(Box::new(move || {
                            Box::pin(async move {
                                match ss().await {
                                    Ok(v) => v,
                                    Err(err) => {
                                        *show_err_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(err);
                                        false
                                    }
                                }
                            })
                        })),
                    )
                    .await?;
                if let Some(err) = show_err.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    return Err(err);
                }
                res
            } else {
                None
            };
            if !should_save().await? {
                return Ok(PlaceWrittenPagesOutcome::default());
            }
            Ok(PlaceWrittenPagesOutcome { frame_ids: Vec::new(), page_id, focus_id, added: Vec::new() })
        }
        Err(err) => Err(err),
    }
}

#[allow(clippy::too_many_arguments)]
async fn retract_placed_frames(
    chat_id: &str,
    store: &Arc<DesignChatCanvases>,
    broadcast: &BroadcastCanvasUpdateFn,
    workspace_id: &str,
    saved_revision: u64,
    placed_ids: &[String],
    should_save: &Arc<dyn Fn() -> BoxFuture<'static, Result<bool, DesignCanvasStoreError>> + Send + Sync>,
    added_page_id: Option<&str>,
) -> Result<(), DesignCanvasStoreError> {
    let placed: HashSet<String> = placed_ids.iter().cloned().collect();
    let added = added_page_id.map(str::to_owned);
    let cid = chat_id.to_owned();
    let ss = Arc::clone(should_save);
    let before_write: BeforeWriteHook<'_> = Box::new(move || {
        Box::pin(async move {
            if ss().await? {
                return Err(DesignCanvasStoreError::BeforeWrite(UNCHANGED_MARKER.to_owned()));
            }
            Ok(())
        })
    });

    let res = store
        .update_try(
            chat_id,
            move |doc| {
                if doc.revision != saved_revision {
                    return Err(DesignCanvasStoreError::BeforeWrite(UNCHANGED_MARKER.to_owned()));
                }
                let mut next = doc.clone();
                next.frames.retain(|f| !placed.contains(&f.id));
                if let Some(ref added_pid) = added
                    && next.pages.len() > 1
                    && !next.frames.iter().any(|f| f.page_id == *added_pid)
                {
                    if next.chat_pages.get(&cid).map(String::as_str) == Some(added_pid.as_str()) {
                        next.chat_pages.shift_remove(&cid);
                    }
                    return Ok(delete_page(&next, added_pid));
                }
                Ok(next)
            },
            ChatUpdateOptions {
                workspace_id: Some(workspace_id.to_owned()),
                before_write: Some(before_write),
                by_person: false,
            },
        )
        .await;

    match res {
        Ok(retracted) => {
            broadcast(DesignCanvasUpdated {
                workspace_id: workspace_id.to_owned(),
                chat_id: chat_id.to_owned(),
                revision: retracted.doc.revision,
                aiden_turn: None,
                step: None,
            });
            Ok(())
        }
        Err(DesignCanvasStoreError::BeforeWrite(ref msg)) if msg == UNCHANGED_MARKER => Ok(()),
        Err(err) => Err(err),
    }
}

// ── 6a: Component card grid auto-placement ──

/// Specification of one written component card (`WrittenComponentCard`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenComponentCard {
    /// Workspace-relative app root.
    pub app_root: String,
    /// Relative path to `*.canvas.{tsx,jsx}`.
    pub component_file: String,
    /// Exported component symbol name.
    pub export_name: String,
    /// Optional card title (defaults to `export_name`).
    pub title: Option<String>,
    /// Optional group title when placing multiple exports from one file.
    pub group_title: Option<String>,
    /// Optional viewport width in CSS px.
    pub width: Option<i64>,
    /// Optional viewport height in CSS px.
    pub height: Option<i64>,
    /// Places the card even if the person previously removed it.
    pub even_if_removed: bool,
}

/// Output of [`place_written_component_cards`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceWrittenComponentCardsResult {
    /// Updated canvas document.
    pub doc: DesignCanvas,
    /// Newly placed component card ids.
    pub placed_ids: Vec<String>,
    /// True when frame or per-page limits stopped placement early.
    pub truncated: bool,
}

const COMPONENT_GRID_GAP: f64 = 32.0;
const COMPONENT_GRID_MAX_COLS: usize = 4;

fn strip_canvas_extension(file_name: &str) -> &str {
    for suffix in [".canvas.tsx", ".canvas.jsx", ".canvas.TSX", ".canvas.JSX"] {
        if file_name.len() >= suffix.len() {
            let split = file_name.len() - suffix.len();
            if file_name.is_char_boundary(split) && file_name[split..].eq_ignore_ascii_case(suffix) {
                return &file_name[..split];
            }
        }
    }
    file_name
}

/// Pure placement of newly written component cards onto `doc` (6a, S399, S410, M7).
pub fn place_written_component_cards(
    doc: &DesignCanvas,
    cards: &[WrittenComponentCard],
    mut new_id: impl FnMut() -> String,
    view: Option<&DesignChatView>,
) -> PlaceWrittenComponentCardsResult {
    let page_id = match view {
        Some(v) if doc.pages.iter().any(|p| p.id == v.page_id) => v.page_id.clone(),
        _ => doc.pages.first().map(|p| p.id.clone()).unwrap_or_default(),
    };
    let mut shown = HashSet::new();
    for frame in &doc.frames {
        if frame.kind == DesignFrameKind::Component
            && let (Some(app_root), Some(comp_file), Some(export_name)) =
                (&frame.app_root, &frame.component_file, &frame.export_name)
        {
            shown.insert(component_card_key(app_root, comp_file, export_name));
        }
    }
    let removed: HashSet<&str> =
        doc.removed_component_cards.as_deref().unwrap_or(&[]).iter().map(String::as_str).collect();
    let mut pending = Vec::new();
    for card in cards {
        let key = component_card_key(&card.app_root, &card.component_file, &card.export_name);
        if shown.contains(&key) {
            continue;
        }
        if !card.even_if_removed && removed.contains(key.as_str()) {
            continue;
        }
        shown.insert(key);
        pending.push(card);
    }
    if pending.is_empty() {
        return PlaceWrittenComponentCardsResult { doc: doc.clone(), placed_ids: Vec::new(), truncated: false };
    }

    let same_file = pending.len() > 1
        && pending.iter().all(|c| c.component_file == pending[0].component_file && c.app_root == pending[0].app_root);
    let group_title: Option<String> = if same_file {
        Some(pending[0].group_title.clone().unwrap_or_else(|| {
            let base = pending[0].component_file.rsplit('/').next().unwrap_or("Components");
            let stripped = strip_canvas_extension(base);
            if stripped.is_empty() { "Components".to_owned() } else { stripped.to_owned() }
        }))
    } else {
        None
    };

    let total_room = DesignCanvasLimits::FRAMES.saturating_sub(doc.frames.len());
    let on_page_count = doc.frames.iter().filter(|f| f.page_id == page_id).count();
    let page_room = DesignCanvasLimits::FRAMES_PER_PAGE.saturating_sub(on_page_count);
    let room = total_room.min(page_room);
    if room == 0 {
        return PlaceWrittenComponentCardsResult { doc: doc.clone(), placed_ids: Vec::new(), truncated: true };
    }

    let wants_group = group_title.is_some() && pending.len() > 1 && room >= 3;
    let card_budget = if wants_group { room - 1 } else { room };
    let cards_to_place = &pending[..pending.len().min(card_budget)];
    let mut truncated = cards_to_place.len() < pending.len();

    let mut max_w = 0.0_f64;
    let mut max_h = 0.0_f64;
    let specs: Vec<(&WrittenComponentCard, AppViewport, f64, (f64, f64))> = cards_to_place
        .iter()
        .map(|&card| {
            let vp = AppViewport {
                width: card.width.unwrap_or(COMPONENT_DEFAULT_VIEWPORT.width),
                height: card.height.unwrap_or(COMPONENT_DEFAULT_VIEWPORT.height),
            };
            let scale = fit_app_scale(vp, ComponentFrameLimits::DEFAULT_SCALE, DesignCanvasLimits::MAX_SIZE as i64);
            let (bw, bh) = component_frame_box(vp, scale);
            let bx = (bw as f64, bh as f64);
            if bx.0 > max_w {
                max_w = bx.0;
            }
            if bx.1 > max_h {
                max_h = bx.1;
            }
            (card, vp, scale, bx)
        })
        .collect();

    let cols = if specs.len() > COMPONENT_GRID_MAX_COLS { COMPONENT_GRID_MAX_COLS } else { specs.len().max(1) };
    let default_view = DesignChatView { page_id: page_id.clone(), viewport: DESIGN_FRESH_VIEWPORT, size: None };
    let effective_view = view.unwrap_or(&default_view);
    let cv = canvas_view(doc, Some(effective_view), None, None);
    let view_box = DesignBox { x: cv.x as f64, y: cv.y as f64, w: cv.w as f64, h: cv.h as f64 };

    let mut next_doc = doc.clone();
    let mut group_id: Option<String> = None;
    let mut anchor_x = 0.0_f64;
    let mut anchor_y = 0.0_f64;

    if wants_group && let Some(ref gtitle) = group_title {
        let rows = specs.len().div_ceil(cols);
        let group_w = (cols as f64) * max_w + ((cols.saturating_sub(1)) as f64) * COMPONENT_GRID_GAP + 64.0;
        let group_h = (rows as f64) * max_h + ((rows.saturating_sub(1)) as f64) * COMPONENT_GRID_GAP + 80.0;
        let mut gframe = DesignFrame::new(
            "",
            DesignFrameKind::Group,
            utf16_prefix(gtitle, DesignCanvasLimits::TITLE_CHARS),
            &page_id,
        );
        gframe.w = group_w;
        gframe.h = group_h;
        gframe.created_by = DesignAuthor::Aiden;
        match place_frame(&next_doc, PlaceFrameInput { frame: gframe, x: None, y: None }, view_box, &mut new_id) {
            PlaceFrameResult::Placed { doc: d, id } => {
                if let Some(gf) = d.frames.iter().find(|f| f.id == id) {
                    anchor_x = gf.x + 32.0;
                    anchor_y = gf.y + 48.0;
                }
                next_doc = d;
                group_id = Some(id);
            }
            PlaceFrameResult::Limit => {
                return PlaceWrittenComponentCardsResult { doc: doc.clone(), placed_ids: Vec::new(), truncated: true };
            }
        }
    }

    let mut placed_ids = Vec::new();
    for (idx, &(card, vp, scale, (bw, bh))) in specs.iter().enumerate() {
        let title_src = card.title.as_deref().unwrap_or(&card.export_name);
        let title = utf16_prefix(title_src, DesignCanvasLimits::TITLE_CHARS);
        if idx == 0 && group_id.is_none() {
            let mut frame = DesignFrame::new("", DesignFrameKind::Component, title, &page_id);
            frame.w = bw;
            frame.h = bh;
            frame.created_by = DesignAuthor::Aiden;
            frame.app_root = Some(card.app_root.clone());
            frame.component_file = Some(card.component_file.clone());
            frame.export_name = Some(card.export_name.clone());
            frame.viewport = Some(vp);
            frame.scale = Some(scale);
            match place_frame(&next_doc, PlaceFrameInput { frame, x: None, y: None }, view_box, &mut new_id) {
                PlaceFrameResult::Placed { doc: d, id } => {
                    if let Some(first) = d.frames.iter().find(|f| f.id == id) {
                        anchor_x = first.x;
                        anchor_y = first.y;
                    }
                    next_doc = d;
                    placed_ids.push(id);
                }
                PlaceFrameResult::Limit => {
                    if placed_ids.is_empty() {
                        return PlaceWrittenComponentCardsResult {
                            doc: doc.clone(),
                            placed_ids: Vec::new(),
                            truncated: true,
                        };
                    }
                    truncated = true;
                    break;
                }
            }
            continue;
        }
        let cur_on_page = next_doc.frames.iter().filter(|f| f.page_id == page_id).count();
        if next_doc.frames.len() >= DesignCanvasLimits::FRAMES || cur_on_page >= DesignCanvasLimits::FRAMES_PER_PAGE {
            truncated = true;
            break;
        }
        let col = idx % cols;
        let row = idx / cols;
        let id = new_id();
        let x = anchor_x + (col as f64) * (max_w + COMPONENT_GRID_GAP);
        let y = anchor_y + (row as f64) * (max_h + COMPONENT_GRID_GAP);
        let mut frame = DesignFrame::new(&id, DesignFrameKind::Component, title, &page_id);
        frame.x = x;
        frame.y = y;
        frame.w = bw;
        frame.h = bh;
        frame.created_by = DesignAuthor::Aiden;
        frame.app_root = Some(card.app_root.clone());
        frame.component_file = Some(card.component_file.clone());
        frame.export_name = Some(card.export_name.clone());
        frame.viewport = Some(vp);
        frame.scale = Some(scale);
        frame.group_id = group_id.clone();
        next_doc.frames.push(frame);
        placed_ids.push(id);
    }

    if placed_ids.is_empty() {
        return PlaceWrittenComponentCardsResult { doc: doc.clone(), placed_ids: Vec::new(), truncated: true };
    }
    if let Some(ref gid) = group_id {
        next_doc = refit_groups(&next_doc, std::iter::once(Some(gid.as_str())));
    }
    PlaceWrittenComponentCardsResult { doc: next_doc, placed_ids, truncated }
}

/// Input for [`place_written_components_on_canvas`].
pub struct PlaceWrittenComponentsInput {
    /// Chat placing the cards.
    pub chat_id: String,
    /// Component cards to place.
    pub cards: Vec<WrittenComponentCard>,
    /// Optional pre-resolved workspace id.
    pub workspace_id: Option<String>,
    /// Optional pre-write / post-write fence.
    pub should_save: Option<Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>>,
    /// Chat-scoped canvas store.
    pub store: Arc<DesignChatCanvases>,
    /// Turn page resolver.
    pub pages: DesignTurnPages,
    /// Broadcast callback.
    pub broadcast: BroadcastCanvasUpdateFn,
    /// ID generator.
    pub new_id: NewIdFn,
    /// Optional wait for in-flight entry.
    pub pending_entry: Option<Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>>,
    /// Optional liveness check for full `chatPages`.
    pub is_live: Option<DesignLiveChats>,
}

/// Outcome of [`place_written_components_on_canvas`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlaceWrittenComponentsOutcome {
    /// Placed component card ids.
    pub frame_ids: Vec<String>,
    /// Page id where cards landed.
    pub page_id: Option<String>,
    /// Focus id if shown.
    pub focus_id: Option<u64>,
    /// True if truncated by canvas limits.
    pub truncated: bool,
}

/// Places written component cards on the chat's canvas page, honoring `removedComponentCards`.
pub async fn place_written_components_on_canvas(
    input: PlaceWrittenComponentsInput,
) -> Result<PlaceWrittenComponentsOutcome, DesignCanvasStoreError> {
    if let Some(ref wait_entry) = input.pending_entry {
        wait_entry().await;
    }
    if input.cards.is_empty() {
        return Ok(PlaceWrittenComponentsOutcome::default());
    }
    let should_save: Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync> =
        input.should_save.unwrap_or_else(|| Arc::new(|| Box::pin(async { true })));
    if !should_save().await {
        return Ok(PlaceWrittenComponentsOutcome::default());
    }
    let workspace_id = match input.workspace_id {
        Some(ws) => ws,
        None => match input.store.workspace_id_of(&input.chat_id).await? {
            Some(ws) => ws,
            None => return Ok(PlaceWrittenComponentsOutcome::default()),
        },
    };
    let view_of = input.pages.resolver(&workspace_id).await?;

    let placed_ids_cell: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let truncated_cell: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
    let page_id_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let landed_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let p_ids_c = Arc::clone(&placed_ids_cell);
    let trunc_c = Arc::clone(&truncated_cell);
    let pid_c = Arc::clone(&page_id_cell);
    let landed_c = Arc::clone(&landed_cell);
    let cards = input.cards;
    let new_id = Arc::clone(&input.new_id);
    let cid = input.chat_id.clone();

    let ss_before = Arc::clone(&should_save);
    let before_write: BeforeWriteHook<'_> = Box::new(move || {
        Box::pin(async move {
            if !ss_before().await {
                return Err(DesignCanvasStoreError::BeforeWrite(UNCHANGED_MARKER.to_owned()));
            }
            Ok(())
        })
    });

    let res = input
        .store
        .update_try(
            &input.chat_id,
            move |doc| {
                let view = view_of.resolve(&doc);
                *pid_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(view.page_id.clone());
                let placed = place_written_component_cards(&doc, &cards, || new_id(), Some(&view));
                if placed.doc == doc {
                    return Err(DesignCanvasStoreError::BeforeWrite(UNCHANGED_MARKER.to_owned()));
                }
                *p_ids_c.lock().unwrap_or_else(|e| e.into_inner()) = placed.placed_ids;
                *trunc_c.lock().unwrap_or_else(|e| e.into_inner()) = placed.truncated;
                let landed = landed_page_id(&doc, &placed.doc, &view.page_id);
                *landed_c.lock().unwrap_or_else(|e| e.into_inner()) = Some(landed.clone());
                Ok(with_lazy_claim(&placed.doc, &cid, &landed, None))
            },
            ChatUpdateOptions {
                workspace_id: Some(workspace_id.clone()),
                before_write: Some(before_write),
                by_person: false,
            },
        )
        .await;

    let placed_ids = placed_ids_cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let truncated = *truncated_cell.lock().unwrap_or_else(|e| e.into_inner());
    let page_id = page_id_cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let landed = landed_cell.lock().unwrap_or_else(|e| e.into_inner()).clone();

    match res {
        Ok(read) => {
            let saved = read.doc;
            if !should_save().await {
                if !placed_ids.is_empty() {
                    let ss_for_retract = Arc::clone(&should_save);
                    let retract_check: Arc<
                        dyn Fn() -> BoxFuture<'static, Result<bool, DesignCanvasStoreError>> + Send + Sync,
                    > = Arc::new(move || {
                        let ss = Arc::clone(&ss_for_retract);
                        Box::pin(async move { Ok(ss().await) })
                    });
                    retract_placed_frames(
                        &input.chat_id,
                        &input.store,
                        &input.broadcast,
                        &workspace_id,
                        saved.revision,
                        &placed_ids,
                        &retract_check,
                        None,
                    )
                    .await?;
                }
                return Ok(PlaceWrittenComponentsOutcome::default());
            }
            (input.broadcast)(DesignCanvasUpdated {
                workspace_id: workspace_id.clone(),
                chat_id: input.chat_id.clone(),
                revision: saved.revision,
                aiden_turn: None,
                step: None,
            });
            claim_with_room(ClaimWithRoomInput {
                chat_id: &input.chat_id,
                workspace_id: &workspace_id,
                page_id: landed.as_deref(),
                saved: &saved,
                store: &input.store,
                is_live: input.is_live,
                broadcast: Arc::clone(&input.broadcast),
                still_owned: Some(Arc::clone(&should_save)),
            })
            .await;
            if !should_save().await {
                return Ok(PlaceWrittenComponentsOutcome { frame_ids: placed_ids, page_id, focus_id: None, truncated });
            }
            let focus_id = if let Some(ref pid) = page_id {
                let ss = Arc::clone(&should_save);
                input.pages.show(&workspace_id, pid, Some(Box::new(move || ss()))).await?
            } else {
                None
            };
            if !should_save().await {
                return Ok(PlaceWrittenComponentsOutcome { frame_ids: placed_ids, page_id, focus_id: None, truncated });
            }
            Ok(PlaceWrittenComponentsOutcome { frame_ids: placed_ids, page_id, focus_id, truncated })
        }
        Err(DesignCanvasStoreError::BeforeWrite(ref msg)) if msg == UNCHANGED_MARKER => {
            Ok(PlaceWrittenComponentsOutcome::default())
        }
        Err(err) => Err(err),
    }
}
