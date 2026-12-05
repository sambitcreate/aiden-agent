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

impl Node {
    /// The element's key path (scoped key when keyed, tree path otherwise).
    pub fn key(&self) -> &str {
        self.info.key.as_deref().unwrap_or(&self.info.path)
    }

    /// Centre in window points.
    pub fn center(&self) -> (f32, f32) {
        let [x, y, w, h] = self.info.rect;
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
    pub rt: Runtime<S>,
    now_ms: f64,
    viewport: (f32, f32),
    scale: f32,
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
        let mut rt = Runtime::new(state, view, viewport, Env::new(dark, scale));
        rt.set_system_reduced_motion(false);
        rt.frame(0.0);
        Self { rt, now_ms: 0.0, viewport, scale }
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

    /// Settles every animation and commits.
    pub fn settle(&mut self) {
        self.rt.settle_all();
        self.rt.frame(0.0);
    }

    /// Every laid-out element.
    pub fn elements(&self) -> Vec<ElementInfo> {
        self.rt.elements()
    }

    fn first(&self, pred: impl Fn(&ElementInfo) -> bool) -> Option<Node> {
        self.rt.elements().into_iter().find(|e| !e.inert && pred(e)).map(|info| Node { info })
    }

    /// The element with key `key` (last segment or full path).
    pub fn by_key(&self, key: &str) -> Option<Node> {
        self.first(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
    }

    /// The first element with `role` whose accessible name is `name`.
    pub fn by_role(&self, role: &str, name: &str) -> Option<Node> {
        self.first(|e| e.role == role && (e.label.as_deref() == Some(name) || e.text.as_deref() == Some(name)))
    }

    /// Every element with `role`.
    pub fn all_by_role(&self, role: &str) -> Vec<Node> {
        self.rt.elements().into_iter().filter(|e| e.role == role && !e.inert).map(|info| Node { info }).collect()
    }

    /// The first element whose accessible name is `name`.
    pub fn by_name(&self, name: &str) -> Option<Node> {
        self.first(|e| e.label.as_deref() == Some(name))
    }

    /// The first element whose label or text is `text`.
    pub fn by_label(&self, text: &str) -> Option<Node> {
        self.first(|e| e.label.as_deref() == Some(text) || e.text.as_deref() == Some(text))
    }

    /// Clicks the element with key `key` at its centre.
    pub fn click(&mut self, key: &str) -> bool {
        let Some((x, y)) = self.rt.find(key).or_else(|| self.by_key(key).map(|n| n.center())) else {
            return false;
        };
        self.click_at(x, y);
        true
    }

    /// Clicks a queried node.
    pub fn click_node(&mut self, node: &Node) {
        let (x, y) = node.center();
        self.click_at(x, y);
    }

    /// A primary click at a point.
    pub fn click_at(&mut self, x: f32, y: f32) {
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.rt.frame(0.0);
    }

    /// A secondary (context) click on `key`.
    pub fn context_click(&mut self, key: &str) -> bool {
        let Some((x, y)) = self.rt.find(key) else { return false };
        self.rt.secondary_down(x, y);
        self.rt.secondary_up(x, y);
        self.rt.frame(0.0);
        true
    }

    /// Moves the pointer onto `key`.
    pub fn hover(&mut self, key: &str) -> bool {
        let Some((x, y)) = self.rt.find(key) else { return false };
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
    pub fn tree(&self) -> serde_json::Value {
        let states = keyed_states(&self.rt.accessibility_json());
        let nodes: Vec<serde_json::Value> = self
            .rt
            .elements()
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
        self.rt.accessibility_json()
    }

    /// Renders the current frame offscreen. The clear colour is the root's fill, so golden views
    /// fill their root with the opaque window base (`Pal::window_base`). `None` when no GPU is available under
    /// `RUNE_ALLOW_NO_GPU=1` (one line is printed).
    pub fn snap(&mut self) -> Option<Snap> {
        let gpu = rune::render::Gpu::test_headless()?;
        let (w, h) = self.viewport;
        let (pw, ph) = ((w * self.scale).round() as u32, (h * self.scale).round() as u32);
        let mut renderer = rune::render::Renderer::new(&gpu.device, rune::render::OFFSCREEN_FORMAT);
        let target = rune::render::Offscreen::new(&gpu.device, pw, ph);
        renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut self.rt);
        Some(Snap { width: pw, height: ph, rgba: target.read(&gpu.device) })
    }

    /// Renders and writes a PNG; returns the path when written.
    pub fn snap_to(&mut self, path: impl Into<PathBuf>) -> Option<PathBuf> {
        let path = path.into();
        let snap = self.snap()?;
        snap.write_png(&path).ok()?;
        Some(path)
    }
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
