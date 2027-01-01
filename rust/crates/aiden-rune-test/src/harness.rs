//! The headless `Runtime` wrapper.

use std::path::{Path, PathBuf};

use rune::runtime::ElementInfo;
use rune::{Cx, El, Env, Runtime};

use crate::keys::parse_chord;

/// The golden render contract's device scale factor (master plan 5.4).
pub const RENDER_SCALE: f32 = 2.0;

/// One frame at 60 Hz, in seconds.
const FRAME: f64 = 1.0 / 60.0;

/// A queried element: its info plus the key to act on.
#[derive(Clone, Debug)]
pub struct Node {
    pub info: ElementInfo,
}

/// Whether an element's accessible name reads as `name`. Rune shapes a run that must keep its own
/// order (a hyphenated word, a path, inline code) between U+2066..U+2069 directional isolates and
/// leaves those marks in a markdown link's name (rune-kit builds `Link::new` without a label, and
/// `source_slice` keeps the marks). They are invisible formatting characters that assistive
/// technology does not read, and the DOM React renders has none, so an exact name match ignores
/// them, as Playwright's `getByRole(name)` sees "Ask-flow fixture link".
fn spoken_is(shown: Option<&str>, name: &str) -> bool {
    let Some(shown) = shown else { return false };
    if shown == name {
        return true;
    }
    let isolate = |c: char| ('\u{2066}'..='\u{2069}').contains(&c);
    shown.contains(isolate) && !name.contains(isolate) && shown.chars().filter(|c| !isolate(*c)).eq(name.chars())
}

impl Node {
    /// The element's key path (scoped key when keyed, tree path otherwise).
    pub fn key(&self) -> &str {
        self.info.key.as_deref().unwrap_or(&self.info.path)
    }

    /// Centre in window points. Of a text entry it is the centre of what shows: a tall one scrolls in
    /// its own box, where Electron's `<textarea>` is that box.
    pub fn center(&self) -> (f32, f32) {
        let [x, y, w, h] = if self.info.role == "textbox" { self.info.visible } else { self.info.rect };
        (x + w / 2.0, y + h / 2.0)
    }

    /// Accessible name (label, else text).
    pub fn name(&self) -> Option<&str> {
        self.info.label.as_deref().or(self.info.text.as_deref())
    }
}

/// A file dialog the app asked the host to show, recorded instead of opening a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDialogCall {
    pub request: String,
}

/// An offscreen render.
#[derive(Clone, Debug)]
pub struct Snap {
    pub width: u32,
    pub height: u32,
    /// sRGB RGBA8.
    pub rgba: Vec<u8>,
}

impl Snap {
    /// Writes a PNG.
    pub fn write_png(&self, path: &Path) -> std::io::Result<()> {
        rune::render::write_png(path, self.width, self.height, &self.rgba)
    }
}

/// A mounted view.
pub struct Harness<S: 'static> {
    /// Boxed: an unoptimised build gives every move of a value its own stack slot, and a test
    /// moves its harness through several frames. By value, the desktop app's runtime needed over
    /// 8 MiB of stack in a test that launches it twice.
    pub rt: Box<Runtime<S>>,
    now_ms: f64,
    viewport: (f32, f32),
    scale: f32,
    /// The GPU and renderer every [`Harness::snap`] draws with. Rune uploads only the glyph
    /// atlas and image regions that changed since the last upload, so a second renderer would
    /// draw every glyph and icon the first one received as empty: one renderer per harness.
    gpu: Option<Box<(rune::render::Gpu, rune::render::Renderer)>>,
}

impl<S: 'static> Harness<S> {
    /// Mounts `view` over `state` at `viewport` points, scale 1, and lays out the first frame.
    pub fn mount(state: S, view: fn(&S, &mut Cx<S>) -> El, viewport: (f32, f32), dark: bool) -> Self {
        Self::mount_scaled(state, view, viewport, dark, 1.0)
    }

    /// Mounts at an explicit scale (2.0 for goldens).
    pub fn mount_scaled(
        state: S,
        view: fn(&S, &mut Cx<S>) -> El,
        viewport: (f32, f32),
        dark: bool,
        scale: f32,
    ) -> Self {
        let mut rt = Box::new(Runtime::new(state, view, viewport, Env::new(dark, scale)));
        rt.set_system_reduced_motion(false);
        rt.frame(0.0);
        Self { rt, now_ms: 0.0, viewport, scale, gpu: None }
    }

    /// Mounts under the golden render contract (master plan 5.4): the contract's device scale
    /// ([`RENDER_SCALE`]), the contract's reduced motion, and the scheme's opaque base (`#f6f7f9`
    /// light, `#181b21` dark) as the offscreen clear colour.
    ///
    /// Rune has no clear-colour setter of its own: [`Runtime::clear_color`] is the fill of the
    /// view's root element, so `view` must fill its root with [`crate::golden::base`] (the value
    /// `Pal::window_base` holds). This checks that it did, so a golden story never renders over
    /// Rune's black default; a view that doesn't fill its root fails here with the expected
    /// colour instead of comparing the wrong backdrop.
    ///
    /// ```
    /// use aiden_rune_test::{Harness, golden};
    ///
    /// fn view(_: &(), _: &mut rune::Cx<()>) -> rune::El {
    ///     rune::el().fill(golden::base(false)).w_full().h_full()
    /// }
    ///
    /// let _harness = Harness::mount_golden((), view, (1280.0, 800.0), false);
    /// ```
    pub fn mount_golden(state: S, view: fn(&S, &mut Cx<S>) -> El, viewport: (f32, f32), dark: bool) -> Self {
        let contract = crate::golden::contract::contract();
        let scale = contract.device_scale_factor;
        assert_eq!(scale, RENDER_SCALE, "the render contract's deviceScaleFactor is the harness scale");
        let mut harness = Self::mount_scaled(state, view, viewport, dark, scale);
        harness.install_pinned_golden_fonts();
        if cfg!(target_os = "macos") {
            // `-webkit-font-smoothing: antialiased`, as every window of the app launches
            // (`aiden_ui::platform::launch_font_smoothing`); Rune's own default is heavier.
            harness.rt.set_font_smoothing(rune::text::FontSmoothing::Off);
            // The app's mono slot (`aiden_ui::typo::FONT_SLOTS`), the face the references show.
            harness.rt.set_font_families("Inter", "Menlo, Monaco, Consolas");
            harness.rt.frame(0.0);
        }
        if contract.reduced_motion {
            harness.rt.set_system_reduced_motion(true);
            harness.rt.frame(0.0);
        }
        if let Err(got) = harness.clear_is(crate::golden::base(dark)) {
            panic!(
                "a golden renders over the contract base: fill the view root with \
                 `aiden_rune_test::golden::base({dark})` (clear colour {got:?})"
            );
        }
        harness
    }

    /// Registers the pinned test font (`AIDEN_GOLDEN_FONT`, `AIDEN_GOLDEN_FONT_MONO`, every face in
    /// `AIDEN_GOLDEN_FONT_FACES`; see [`crate::golden::platform::pinned_fonts`]), puts it behind the
    /// sans and mono families and pins the sans face's metrics for the views
    /// ([`aiden_theme::font_metrics`]), so a Linux golden lays out and renders text with the same
    /// face the Linux Chromium reference was captured with. Without the variables the host's
    /// system fonts stay in place (macOS references).
    pub fn install_pinned_golden_fonts(&mut self) {
        let fonts = crate::golden::platform::pinned_fonts(&aiden_core::EnvSnapshot::capture([
            "AIDEN_GOLDEN_FONT",
            "AIDEN_GOLDEN_FONT_MONO",
            "AIDEN_GOLDEN_FONT_FACES",
        ]));
        let Some(sans_path) = fonts.sans.clone() else {
            aiden_theme::font_metrics::pin_ui_font(None);
            return;
        };
        let read = |name: &str, path: &std::path::Path| {
            std::fs::read(path).unwrap_or_else(|error| panic!("{name} {}: {error}", path.display()))
        };
        let sans_bytes = read("AIDEN_GOLDEN_FONT", &sans_path);
        let metrics = aiden_theme::font_metrics::FontMetrics::from_font_bytes(&sans_bytes)
            .unwrap_or_else(|| panic!("AIDEN_GOLDEN_FONT {} has no sfnt metrics", sans_path.display()));
        let sans = self.rt.add_font(sans_bytes).into_iter().next().unwrap_or_else(|| {
            panic!("AIDEN_GOLDEN_FONT {} holds no font face", sans_path.display());
        });
        let mono = match &fonts.mono {
            Some(path) if Some(path) != fonts.sans.as_ref() => {
                self.rt.add_font(read("AIDEN_GOLDEN_FONT_MONO", path)).into_iter().next().unwrap_or_else(|| {
                    panic!("AIDEN_GOLDEN_FONT_MONO {} holds no font face", path.display());
                })
            }
            _ => sans.clone(),
        };
        for face in &fonts.faces {
            if self.rt.add_font(read("AIDEN_GOLDEN_FONT_FACES", face)).is_empty() {
                panic!("AIDEN_GOLDEN_FONT_FACES {} holds no font face", face.display());
            }
        }
        aiden_theme::font_metrics::pin_ui_font(Some(metrics));
        self.rt.set_font_families(&sans, &mono);
        self.rt.frame(0.0);
    }

    /// The mounted viewport, in points.
    pub fn viewport(&self) -> (f32, f32) {
        self.viewport
    }

    /// Resizes the mounted viewport and updates the Rune runtime so [`Self::hittable`] and layout
    /// stay in sync.
    pub fn set_viewport(&mut self, viewport: (f32, f32), scale: f32) {
        self.viewport = viewport;
        self.scale = scale;
        self.rt.set_viewport(viewport, scale);
    }

    /// `Ok` when the offscreen clear colour (the app root's fill, sRGB-encoded as
    /// [`Runtime::clear_color`] reports it) is the opaque `base` within half a code value;
    /// otherwise the clear colour.
    pub(crate) fn clear_is(&self, base: rune::Color) -> Result<(), [f32; 4]> {
        let got = self.rt.clear_color();
        let encode = |c: f32| if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        let want = [encode(base.r), encode(base.g), encode(base.b), 1.0];
        if got.iter().zip(want.iter()).all(|(got, want)| (got - want).abs() <= 0.5 / 255.0) { Ok(()) } else { Err(got) }
    }

    /// The state.
    pub fn state(&self) -> &S {
        &self.rt.state
    }

    /// Changes state the way a handler would, then commits a frame.
    pub fn update(&mut self, f: impl FnOnce(&mut S, &mut rune::Tx)) {
        self.rt.update(f);
        self.rt.frame(0.0);
    }

    /// The fake clock, in ms since mount.
    pub fn now_ms(&self) -> f64 {
        self.now_ms
    }

    /// Advances the fake clock by `ms` in 60 Hz frames.
    pub fn advance(&mut self, ms: f64) {
        let mut left = ms / 1000.0;
        while left > 1e-9 {
            let dt = left.min(FRAME);
            self.rt.frame(dt);
            left -= dt;
        }
        self.now_ms += ms;
    }

    /// Advances the fake clock by `ms` in frames of at most `step_ms` (a fast-forward). Rune's
    /// headless frame still stops at every `poll` timer that comes due inside a step, as an idle
    /// window wakes for them, so timers fire on time; only the frames in between, which an idle
    /// window would not draw, are skipped. Animations running through it jump with the steps.
    pub fn advance_in_steps(&mut self, ms: f64, step_ms: f64) {
        let step = (step_ms / 1000.0).max(FRAME);
        let mut left = ms / 1000.0;
        while left > 1e-9 {
            let dt = left.min(step);
            self.rt.frame(dt);
            left -= dt;
        }
        self.now_ms += ms;
    }

    /// Settles every animation and commits.
    pub fn settle(&mut self) {
        self.rt.settle_all();
        self.rt.frame(0.0);
    }

    /// Every laid-out element. Rune leaves a secure field's name out of its element list (and out
    /// of [`Self::a11y`]), so it is read back here from the tree a screen reader gets. What the
    /// field holds stays hidden.
    pub fn elements(&self) -> Vec<ElementInfo> {
        let hidden = |e: &ElementInfo| e.role == "textbox" && e.key.is_some() && e.label.is_none() && e.text.is_none();
        let mut elements = self.rt.elements();
        if elements.iter().any(hidden) {
            let spoken = self.rt.accessibility_tree();
            for e in elements.iter_mut().filter(|e| hidden(e)) {
                let node = spoken.nodes.iter().find(|(_, node)| node.author_id() == e.key.as_deref());
                e.label = node.and_then(|(_, node)| node.label()).map(str::to_owned);
            }
        }
        elements
    }

    fn first(&self, pred: impl Fn(&ElementInfo) -> bool) -> Option<Node> {
        self.elements().into_iter().find(|e| !e.inert && pred(e)).map(|info| Node { info })
    }

    /// The element with key `key` (last segment or full path).
    pub fn by_key(&self, key: &str) -> Option<Node> {
        self.first(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
    }

    /// The first element with `role` whose accessible name is `name`.
    pub fn by_role(&self, role: &str, name: &str) -> Option<Node> {
        self.first(|e| e.role == role && (spoken_is(e.label.as_deref(), name) || spoken_is(e.text.as_deref(), name)))
    }

    /// Every element with `role`.
    pub fn all_by_role(&self, role: &str) -> Vec<Node> {
        self.elements().into_iter().filter(|e| e.role == role && !e.inert).map(|info| Node { info }).collect()
    }

    /// The first element whose accessible name is `name`.
    pub fn by_name(&self, name: &str) -> Option<Node> {
        self.first(|e| spoken_is(e.label.as_deref(), name))
    }

    /// The first element whose label or text is `text`.
    pub fn by_label(&self, text: &str) -> Option<Node> {
        self.first(|e| spoken_is(e.label.as_deref(), text) || spoken_is(e.text.as_deref(), text))
    }

    /// Whether a primary click at `node`'s centre lands on it (or one of its descendants) rather
    /// than a covering overlay, modal, or different interactive target. Uses
    /// `Pick::new().interactive(true)` so passive layers and hover-revealed
    /// `group_opacity(0.0, 1.0)` controls (which Rune already registers as interactive hit targets
    /// clipped to their `hover_group`) are tested the same way `pointer_down` routes clicks.
    pub fn hittable(&self, node: &Node) -> bool {
        let (x, y) = node.center();
        let (w, h) = self.viewport;
        if x < 0.0 || y < 0.0 || x > w || y > h {
            return false;
        }
        self.rt
            .element_at_with(x, y, rune::Pick::new().interactive(true))
            .is_some_and(|hit| hit.path() == node.info.path || hit.path().starts_with(&format!("{}/", node.info.path)))
    }

    /// Clicks the element with key `key` at its centre.
    pub fn click(&mut self, key: &str) -> bool {
        let node = self.by_key(key);
        let entry = node.as_ref().filter(|n| n.info.role == "textbox").map(Node::center);
        let Some((x, y)) = entry.or_else(|| self.rt.find(key)).or_else(|| node.map(|n| n.center())) else {
            return false;
        };
        self.click_at(x, y);
        true
    }

    /// Clicks a queried node, re-checking its key-resolved centre if `pointer_move` + `frame(0.0)`
    /// shifts layout (for example when an async tick resizes a sibling frame mid-click).
    pub fn click_node(&mut self, node: &Node) {
        let (mut x, mut y) = node.center();
        self.hover_at(x, y);
        if let Some(key) = node.info.key.as_deref() {
            for _ in 0..4 {
                let Some(fresh) = self.by_key(key) else { break };
                let (nx, ny) = fresh.center();
                if (nx - x).abs() <= 0.5 && (ny - y).abs() <= 0.5 {
                    break;
                }
                x = nx;
                y = ny;
                self.hover_at(x, y);
            }
        }
        self.press_at(x, y);
    }

    /// Moves the pointer to `(x, y)` and runs one layout/hover frame without clicking.
    pub fn hover_at(&mut self, x: f32, y: f32) {
        self.rt.pointer_move(x, y);
        self.rt.frame(0.0);
    }

    /// Dispatches a primary mouse down + up at `(x, y)` on the current laid-out frame without
    /// running an intervening `frame(0.0)` before `pointer_down`.
    pub fn press_at(&mut self, x: f32, y: f32) {
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.rt.frame(0.0);
    }

    /// A primary click at a point.
    pub fn click_at(&mut self, x: f32, y: f32) {
        self.hover_at(x, y);
        self.press_at(x, y);
    }

    /// A secondary (context) click on `key`.
    pub fn context_click(&mut self, key: &str) -> bool {
        let Some((x, y)) = self.rt.find(key).or_else(|| self.by_key(key).map(|n| n.center())) else {
            return false;
        };
        self.rt.secondary_down(x, y);
        self.rt.secondary_up(x, y);
        self.rt.frame(0.0);
        true
    }

    /// Moves the pointer onto `key`.
    pub fn hover(&mut self, key: &str) -> bool {
        let Some((x, y)) = self.rt.find(key).or_else(|| self.by_key(key).map(|n| n.center())) else {
            return false;
        };
        self.rt.pointer_move(x, y);
        self.rt.frame(0.0);
        true
    }

    /// Presses a chord (`"mod+shift+k"`, `"Escape"`).
    pub fn press(&mut self, chord: &str) {
        self.rt.key(parse_chord(chord));
        self.rt.frame(0.0);
    }

    /// Types text into the focused field.
    pub fn type_text(&mut self, text: &str) {
        self.rt.key(rune::KeyEvent { key: rune::Key::Text(text.to_owned()), mods: rune::Mods::default() });
        self.rt.frame(0.0);
    }

    /// Pastes text.
    pub fn paste(&mut self, text: &str) {
        self.rt.paste(text);
        self.rt.frame(0.0);
    }

    /// Scrolls the wheel at `key` by `dy` points.
    pub fn wheel(&mut self, key: &str, dy: f32) -> bool {
        let Some((x, y)) = self.rt.find(key) else { return false };
        self.rt.wheel(x, y, dy);
        self.rt.frame(0.0);
        true
    }

    /// Moves keyboard focus to `key` the way `element.focus()` does.
    pub fn focus(&mut self, key: &str) {
        let key = key.to_owned();
        self.rt.update(move |_, tx| tx.focus(key, true));
        self.rt.frame(0.0);
    }

    /// The focused element's key.
    pub fn focused(&self) -> Option<String> {
        self.rt.presented_focus_key().map(str::to_owned)
    }

    /// The focused element.
    pub fn focused_node(&self) -> Option<Node> {
        self.first(|e| e.focused)
    }

    /// A plain tree for snapshots: role, name and the compared accessibility states
    /// ([`crate::golden::aria_map::COMPARED_RUNE_STATES`]: checked, selected, expanded,
    /// disabled) of every element with a role, in order (unnamed layout groups skipped). States
    /// come from the AccessKit tree by element key, so an unkeyed element reports none.
    ///
    /// Two things read here as in the AccessKit tree, where the element list differs: a table cell
    /// is named by the words in it, and a link inside a text comes with that text (the element
    /// list ends with the links).
    pub fn tree(&self) -> serde_json::Value {
        let states = keyed_states(&self.a11y());
        let nodes: Vec<serde_json::Value> = links_in_place(self.elements())
            .into_iter()
            .filter(|e| {
                let unnamed = e.label.is_none() && e.text.is_none();
                !e.inert && !matches!(e.role, "" | "generic" | "none") && !(e.role == "group" && unnamed)
            })
            .map(|e| {
                let mut o = serde_json::Map::new();
                o.insert("role".into(), e.role.into());
                if let Some(name) = e.label.clone().or(e.text.clone()) {
                    o.insert("name".into(), name.into());
                }
                if let Some(s) = e.key.as_ref().and_then(|k| states.get(k)).filter(|s| !s.is_empty()) {
                    o.insert("states".into(), s.clone().into());
                }
                if e.focused {
                    o.insert("focused".into(), true.into());
                }
                serde_json::Value::Object(o)
            })
            .collect();
        serde_json::Value::Array(nodes)
    }

    /// The AccessKit tree as JSON.
    pub fn a11y(&self) -> serde_json::Value {
        // Rune writes its own JSON type; the goldens and tests read `serde_json`.
        let tree = self.rt.accessibility_json().to_string();
        serde_json::from_str(&tree).unwrap_or_else(|error| panic!("Rune's accessibility tree is not JSON: {error}"))
    }

    /// Renders the current frame offscreen. The clear colour is the root's fill, so golden views
    /// fill their root with the opaque window base (`Pal::window_base`). `None` when no GPU is available under
    /// `RUNE_ALLOW_NO_GPU=1` (one line is printed).
    pub fn snap(&mut self) -> Option<Snap> {
        if self.gpu.is_none() {
            let gpu = rune::render::Gpu::test_headless()?;
            let renderer = rune::render::Renderer::new(&gpu.device, rune::render::OFFSCREEN_FORMAT);
            self.gpu = Some(Box::new((gpu, renderer)));
        }
        let (gpu, renderer) = self.gpu.as_deref_mut()?;
        let (w, h) = self.viewport;
        let (pw, ph) = ((w * self.scale).round() as u32, (h * self.scale).round() as u32);
        let target = rune::render::Offscreen::new(&gpu.device, pw, ph);
        renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut self.rt);
        Some(Snap { width: pw, height: ph, rgba: target.read(&gpu.device) })
    }

    /// Whether the area `[x, y, w, h]` (points) shows one colour only, so nothing is drawn on it. Also true
    /// when no GPU is available.
    pub fn is_blank(&mut self, [x, y, w, h]: [f32; 4]) -> bool {
        let scale = self.scale;
        let Some(snap) = self.snap() else { return true };
        let px = |points: f32, most: u32| ((points * scale).round().max(0.0) as u32).min(most);
        let (left, right) = (px(x, snap.width), px(x + w, snap.width));
        let (top, bottom) = (px(y, snap.height), px(y + h, snap.height));
        assert!(left < right && top < bottom, "an area inside the window");
        let at = |x: u32, y: u32| {
            let start = ((y * snap.width + x) * 4) as usize;
            &snap.rgba[start..start + 4]
        };
        (top..bottom).all(|y| (left..right).all(|x| at(x, y) == at(left, top)))
    }

    /// Renders and writes a PNG; returns the path when written.
    pub fn snap_to(&mut self, path: impl Into<PathBuf>) -> Option<PathBuf> {
        let path = path.into();
        let snap = self.snap()?;
        snap.write_png(&path).ok()?;
        Some(path)
    }
}

/// `elements` with each link of a text (`<text path>#link-<n>`) right after that text's element, and
/// each unlabelled table cell named by the text in it.
fn links_in_place(elements: Vec<ElementInfo>) -> Vec<ElementInfo> {
    let of_text = |e: &ElementInfo| e.path.rsplit_once("#link-").map(|(text, _)| text.to_owned());
    let (links, mut out): (Vec<_>, Vec<_>) =
        elements.into_iter().partition(|e| e.role == "link" && of_text(e).is_some());
    let words: Vec<(String, String)> =
        out.iter().filter_map(|e| Some((e.path.clone(), e.text.as_ref()?.to_string()))).collect();
    for cell in out.iter_mut().filter(|e| matches!(e.role, "cell" | "columnheader") && e.label.is_none()) {
        let inside = format!("{}/", cell.path);
        let name: Vec<&str> =
            words.iter().filter(|(path, _)| path.starts_with(&inside)).map(|(_, text)| text.as_str()).collect();
        if !name.is_empty() {
            cell.label = Some(name.join(" "));
        }
    }
    for link in links.into_iter().rev() {
        let at = of_text(&link).and_then(|text| out.iter().position(|e| e.path == text));
        out.insert(at.map_or(out.len(), |i| i + 1), link);
    }
    out
}

/// Every keyed AccessKit node's compared states, sorted; the first node wins a repeated key.
fn keyed_states(a11y: &serde_json::Value) -> std::collections::HashMap<String, Vec<String>> {
    fn walk(v: &serde_json::Value, out: &mut std::collections::HashMap<String, Vec<String>>) {
        if let Some(key) = v.get("key").and_then(serde_json::Value::as_str) {
            let mut states: Vec<String> = v
                .get("states")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .filter(|s| crate::golden::aria_map::COMPARED_RUNE_STATES.contains(s))
                .map(str::to_owned)
                .collect();
            states.sort();
            out.entry(key.to_owned()).or_insert(states);
        }
        for c in v.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
            walk(c, out);
        }
    }
    let mut out = std::collections::HashMap::new();
    walk(a11y, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_view(_: &(), _: &mut Cx<()>) -> El {
        rune::el().fill(crate::golden::base(false)).w_full().h_full()
    }

    fn dark_view(_: &(), _: &mut Cx<()>) -> El {
        rune::el().fill(crate::golden::base(true)).w_full().h_full()
    }

    fn unfilled_view(_: &(), _: &mut Cx<()>) -> El {
        rune::el().w_full().h_full()
    }

    /// The encoded contract base, as `Runtime::clear_color` reports it.
    fn encoded(dark: bool) -> [f32; 4] {
        let base = crate::golden::base(dark);
        let encode = |c: f32| if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        [encode(base.r), encode(base.g), encode(base.b), 1.0]
    }

    fn assert_base(harness: &Harness<()>, dark: bool) {
        let got = harness.rt.clear_color();
        for (got, want) in got.iter().zip(encoded(dark)) {
            assert!((got - want).abs() <= 0.5 / 255.0, "{got} vs {want}: {got:?}");
        }
    }

    /// A text entry taller than the box it scrolls in is pressed on the part that shows; one that is
    /// scrolled away, or under something else, takes no press.
    #[test]
    fn a_tall_text_entry_takes_a_press_on_the_part_that_shows() {
        fn view(covered: &bool, _: &mut Cx<bool>) -> El {
            let entry = rune::el().key("entry").role("textbox").w(200.0).h(2000.0).focusable(true);
            let area = rune::col().key("box").w(200.0).h(100.0).scroll(rune::ScrollSpec::default()).child(entry);
            let cover = covered.then(|| rune::el().key("cover").absolute(0.0, 0.0).size(200.0, 100.0).raise());
            rune::el()
                .w_full()
                .h_full()
                .child(area)
                .children(cover.map(|c| c.on_press(|_: &mut bool, _: &mut rune::Tx| {})))
        }
        let mut h = Harness::mount(false, view, (400.0, 300.0), false);
        let entry = h.by_key("entry").expect("the entry");
        assert_eq!((entry.info.rect[3], entry.center()), (2000.0, (100.0, 50.0)));
        assert!(h.hittable(&entry) && h.click("entry"));
        assert_eq!(h.focused().as_deref(), Some("entry"));
        h.update(|covered, _| *covered = true);
        assert!(!h.hittable(&h.by_key("entry").expect("the entry")), "it is covered");
    }

    #[test]
    fn mount_golden_renders_over_the_contract_base_at_the_contract_scale() {
        let light = Harness::mount_golden((), base_view, (1280.0, 800.0), false);
        assert_eq!(light.rt.env.scale, RENDER_SCALE);
        assert_base(&light, false);
        #[cfg(target_os = "macos")]
        assert_eq!(light.rt.font_smoothing(), rune::text::FontSmoothing::Off, "the weight the app's windows draw with");
        let dark = Harness::mount_golden((), dark_view, (1280.0, 800.0), true);
        assert_eq!(dark.rt.env.scale, RENDER_SCALE);
        assert_base(&dark, true);
    }

    fn text_view(_: &(), _: &mut Cx<()>) -> El {
        rune::el().fill(crate::golden::base(false)).w_full().h_full().child(rune::text("Balanced"))
    }

    /// A golden check renders after the test's own debugging snap: the second render must still
    /// carry every glyph (a fresh renderer gets only the atlas regions changed since the first).
    #[test]
    fn a_second_snap_draws_the_same_text_as_the_first() {
        let mut h = Harness::mount_golden((), text_view, (120.0, 40.0), false);
        let Some(first) = h.snap() else { return };
        let background = first.rgba[..4].to_vec();
        assert!(first.rgba.chunks(4).any(|px| px != background.as_slice()), "the first snap draws the text");
        let second = h.snap().unwrap();
        assert!(second.rgba == first.rgba, "the second snap draws what the first drew");
    }

    #[test]
    #[should_panic(expected = "fill the view root")]
    fn mount_golden_rejects_a_view_that_does_not_fill_its_root() {
        let _ = Harness::mount_golden((), unfilled_view, (200.0, 100.0), false);
    }

    #[test]
    fn hittable_and_click_reach_hover_revealed_code_block_buttons_and_respect_modals() {
        #[derive(Default)]
        struct S {
            preview_clicks: u32,
            copy_clicks: u32,
            modal_open: bool,
        }
        fn view(s: &S, _: &mut Cx<S>) -> El {
            let mut root = rune::col().w_full().h_full().child(
                rune::col().key("transcript-stack").w_full().hover_group().child(
                    rune::col().key("code-block").role("group").hover_group().w_full().fill(rune::Color::WHITE).child(
                        rune::row()
                            .key("code-header")
                            .w_full()
                            .padding(8.0)
                            .gap(4.0)
                            .child(
                                rune::el()
                                    .key("code-preview")
                                    .role("button")
                                    .label("Preview")
                                    .size(26.0, 22.0)
                                    .group_opacity(0.0, 1.0)
                                    .on_press(|s: &mut S| s.preview_clicks += 1),
                            )
                            .child(
                                rune::el()
                                    .key("code-copy")
                                    .role("button")
                                    .label("Copy code")
                                    .size(26.0, 22.0)
                                    .group_opacity(0.0, 1.0)
                                    .on_press(|s: &mut S| s.copy_clicks += 1),
                            ),
                    ),
                ),
            );
            if s.modal_open {
                root = root.child(
                    rune::el()
                        .key("scrim")
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .fill(rune::Color::BLACK)
                        .on_press(|_: &mut S| {}),
                );
            }
            root
        }

        let mut h = Harness::mount(S::default(), view, (400.0, 200.0), false);
        let preview = h.by_role("button", "Preview").expect("Preview button");
        let copy = h.by_role("button", "Copy code").expect("Copy code button");
        assert!(h.hittable(&preview), "hover-revealed Preview button is hittable");
        assert!(h.hittable(&copy), "hover-revealed Copy code button is hittable");

        h.click_node(&preview);
        h.click_node(&copy);
        assert_eq!(h.state().preview_clicks, 1);
        assert_eq!(h.state().copy_clicks, 1);

        h.update(|s, _| s.modal_open = true);
        let preview = h.by_role("button", "Preview").expect("Preview button");
        assert!(!h.hittable(&preview), "covering interactive overlay blocks hittable");
    }

    #[test]
    fn set_viewport_moves_the_hittable_bounds_with_the_window() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            rune::col()
                .w_full()
                .child(rune::el().size(100.0, 150.0))
                .child(rune::el().key("low").role("button").label("Low").size(100.0, 20.0).on_press(|_: &mut ()| {}))
        }
        let mut h = Harness::mount((), view, (100.0, 100.0), false);
        let low = h.by_role("button", "Low").expect("Low button");
        assert!(!h.hittable(&low), "a node below the mounted viewport misses");

        h.set_viewport((100.0, 200.0), 1.0);
        h.settle();
        let low = h.by_role("button", "Low").expect("Low button");
        assert_eq!(h.viewport(), (100.0, 200.0));
        assert!(h.hittable(&low), "the taller window brings the node into reach");

        h.set_viewport((100.0, 100.0), 1.0);
        h.settle();
        let low = h.by_role("button", "Low").expect("Low button");
        assert!(!h.hittable(&low), "shrinking the window puts the node out of reach again");
    }

    #[test]
    fn click_node_tracks_target_that_shifts_during_hover_frame() {
        use std::cell::Cell;

        #[derive(Default)]
        struct S {
            frames: Cell<u32>,
            clicks: u32,
        }
        fn view(s: &S, _: &mut Cx<S>) -> El {
            let f = s.frames.get();
            s.frames.set(f + 1);
            // Simulate an async sibling frame resizing during the `frame(0.0)` inside `hover_at`
            // (e.g. an inline HTML visual reporting its height right before `pointer_down`).
            let spacer_h = if f >= 1 { 120.0 } else { 10.0 };
            rune::col().w_full().h_full().child(rune::el().size(200.0, spacer_h)).child(
                rune::el()
                    .key("moving-btn")
                    .role("button")
                    .label("Choose plan")
                    .size(120.0, 32.0)
                    .on_press(|s: &mut S| s.clicks += 1),
            )
        }

        let mut h = Harness::mount(S::default(), view, (400.0, 300.0), false);
        let btn = h.by_role("button", "Choose plan").expect("button before shift");
        assert!(btn.info.rect[1] < 20.0, "starts near the top before the hover frame shifts it");
        h.click_node(&btn);
        assert_eq!(h.state().clicks, 1, "click_node must re-acquire shifted coordinates instead of missing");
    }
}
