//! Helpers for the design canvas tests that draw pages with the real browser engine (macOS only).

use super::*;

/// A real browser page, as `page_` writes it.
pub(super) fn styled_page(title: &str, headline: &str, accent: &str) -> String {
    const PAGE: &str = r##"<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <title>@title@</title>
    <style>
      body { margin: 0; font: 16px/1.5 system-ui, sans-serif; color: #1d1d1f; background: #fbfaf7; }
      header { display: flex; justify-content: space-between; padding: 20px 48px; }
      main { padding: 72px 48px; }
      h1 { margin: 0 0 16px; font-size: 56px; line-height: 1.05; letter-spacing: -0.02em; }
      p { max-width: 520px; color: #55555a; }
      a.cta { display: inline-block; margin-top: 24px; padding: 12px 22px; border-radius: 12px; background: @accent@; color: white; text-decoration: none; }
    </style>
  </head>
  <body>
    <header><strong>Northwind</strong><span>Pricing · Docs · Sign in</span></header>
    <main>
      <h1>@headline@</h1>
      <p>Plan, build and ship with one calm workspace for the whole team.</p>
      <a class="cta" href="#">Get started</a>
    </main>
  </body>
</html>
"##;
    PAGE.replace("@title@", title).replace("@headline@", headline).replace("@accent@", accent)
}

/// `tweakablePage`.
pub(super) fn tweakable_page(headline: &str) -> String {
    const PAGE: &str = r##"<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <title>Tweaks</title>
    <script type="application/aiden-tweaks">
    { "controls": [
      { "id": "accent", "label": "Accent", "type": "color", "default": "#3b6cf6", "var": "--accent" },
      { "id": "density", "label": "Density", "type": "choice", "options": ["compact", "cozy"], "default": "cozy", "attr": "data-density" },
      { "id": "promo", "label": "Promo banner", "type": "switch", "default": true, "attr": "data-promo" },
      { "id": "radius", "label": "Corners", "type": "number", "min": 0, "max": 24, "step": 2, "unit": "px", "default": 8, "var": "--radius" }
    ] }
    </script>
    <style>
      :root { --bg: #fbfaf7; --ink: #1d1d1f; --accent: #3b6cf6; --radius: 8px; }
      :root[data-theme="dark"] { --bg: #16171a; --ink: #f2f2f4; }
      body { margin: 0; font: 16px/1.5 system-ui, sans-serif; color: var(--ink); background: var(--bg); }
      .promo { padding: 10px 48px; background: color-mix(in srgb, var(--accent) 18%, transparent); }
      :root[data-promo="false"] .promo { display: none; }
      main { padding: 72px 48px; }
      :root[data-density="compact"] main { padding: 24px 48px; }
      h1 { margin: 0 0 16px; font-size: 56px; line-height: 1.05; }
      a.cta { display: inline-block; margin-top: 24px; padding: 12px 22px; border-radius: var(--radius); background: var(--accent); color: white; text-decoration: none; }
    </style>
  </head>
  <body>
    <div class="promo">Spring launch: 20% off this week</div>
    <main>
      <h1>@headline@</h1>
      <p>Plan, build and ship with one calm workspace for the whole team.</p>
      <a class="cta" href="#">Get started</a>
    </main>
  </body>
</html>
"##;
    PAGE.replace("@headline@", headline)
}

/// `tunablePage`.
pub(super) const TUNABLE_PAGE: &str = r##"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <title>Picker</title>
    <script type="application/aiden-tweaks">
    { "controls": [
      { "id": "accent", "label": "Accent", "type": "color", "default": "#3b6cf6", "var": "--accent", "group": "Colour" },
      { "id": "radius", "label": "Corners", "type": "number", "min": 0, "max": 24, "step": 2, "unit": "px", "default": 8, "var": "--radius", "group": "Shape" },
      { "id": "shadow", "label": "Shadow", "type": "pad", "group": "Shape",
        "x": { "label": "Distance", "var": "--shadow-y", "min": 0, "max": 32, "step": 1, "unit": "px", "default": 8 },
        "y": { "label": "Blur", "var": "--shadow-blur", "min": 0, "max": 64, "step": 2, "unit": "px", "default": 24 } },
      { "id": "headline", "label": "Headline", "type": "text", "default": "Pick a time", "attr": "data-headline", "group": "Content" },
      { "id": "replay", "label": "Replay animation", "type": "action" }
    ] }
    </script>
    <style>
      :root { --bg: #fbfaf7; --ink: #1d1d1f; --accent: #3b6cf6; --radius: 8px; --shadow-y: 8px; --shadow-blur: 24px; }
      :root[data-theme="dark"] { --bg: #16171a; --ink: #f2f2f4; }
      body { margin: 0; font: 16px/1.5 system-ui, sans-serif; color: var(--ink); background: var(--bg); }
      main { padding: 64px 48px; }
      .card { padding: 32px; border-radius: var(--radius); background: color-mix(in srgb, var(--accent) 12%, var(--bg));
        box-shadow: 0 var(--shadow-y) var(--shadow-blur) rgb(0 0 0 / 0.18); }
      h1 { margin: 0 0 12px; font-size: 40px; }
      .time { display: inline-block; padding: 10px 18px; border-radius: var(--radius); background: var(--accent); color: white; }
    </style>
  </head>
  <body>
    <main>
      <div class="card">
        <h1 data-aiden-text="headline">Pick a time</h1>
        <span class="time">9:41</span>
      </div>
    </main>
    <script>
      let replays = 0;
      window.addEventListener("aiden-tweak-action", (event) => {
        if (event.detail.id === "replay") document.body.dataset.replays = String(++replays);
      });
    </script>
  </body>
</html>
"##;

/// `gradientPng`: a soft two-colour 320 × 240 RGB PNG, its pixels stored uncompressed.
pub(super) fn gradient_png() -> Vec<u8> {
    const WIDTH: usize = 320;
    const HEIGHT: usize = 240;
    let crc = |bytes: &[u8]| {
        !bytes.iter().fold(u32::MAX, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |c, _| if c & 1 == 1 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 })
        })
    };
    let chunk = |kind: &[u8], data: &[u8]| {
        let body = [kind, data].concat();
        [&(data.len() as u32).to_be_bytes()[..], &body, &crc(&body).to_be_bytes()].concat()
    };
    let mut rows = Vec::with_capacity((WIDTH * 3 + 1) * HEIGHT);
    for y in 0..HEIGHT {
        rows.push(0); // No filter.
        for x in 0..WIDTH {
            let t = (x as f32 / WIDTH as f32 + y as f32 / HEIGHT as f32) / 2.0;
            rows.extend([(120.0 + 110.0 * t) as u8, (180.0 + 40.0 * t) as u8, (240.0 - 80.0 * t) as u8]);
        }
    }
    let mut packed = vec![0x78, 0x01];
    let blocks = rows.chunks(usize::from(u16::MAX));
    let last = blocks.len() - 1;
    for (at, block) in blocks.enumerate() {
        let len = block.len() as u16;
        packed.push(u8::from(at == last));
        packed.extend(len.to_le_bytes());
        packed.extend((!len).to_le_bytes());
        packed.extend(block);
    }
    let (a, b) = rows.iter().fold((1_u32, 0_u32), |(a, b), byte| {
        let a = (a + u32::from(*byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    packed.extend(((b << 16) | a).to_be_bytes());
    let mut header = [(WIDTH as u32).to_be_bytes(), (HEIGHT as u32).to_be_bytes()].concat();
    header.extend([8, 2, 0, 0, 0]); // Eight bits, truecolour.
    [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &header), &chunk(b"IDAT", &packed), &chunk(b"IEND", &[])].concat()
}

/// `openDesignChat` with pages drawn by the real engine, and the workspace's `design` folder.
pub(super) fn open_live_design() -> (AppHarness, std::path::PathBuf) {
    let mut app = open_design_chat();
    use_real_engine(&mut app);
    let folder = app.workspace_dir().join("design");
    std::fs::create_dir_all(&folder).expect("design folder");
    (app, folder)
}

/// The saved id of the frame titled `title`.
#[track_caller]
pub(super) fn frame_id(app: &mut AppHarness, title: &str) -> String {
    let find = |a: &AppHarness| {
        let frames = saved_frames(a);
        frames.iter().find(|f| field(f, "title") == Some(title)).and_then(|f| field(f, "id")).map(str::to_owned)
    };
    app.wait_until(&format!("the saved {title}"), |a| find(a).is_some());
    find(app).expect("the frame's id")
}

/// Adds a page and waits for the words in its heading.
#[track_caller]
pub(super) fn add_live_page(app: &mut AppHarness, file: &std::path::Path, heading: &str) -> String {
    add_file(app, file);
    let id = frame_id(app, file.file_name().and_then(|n| n.to_str()).expect("a file name"));
    wait_page_text(app, &id, "h1", heading, 30);
    id
}

#[track_caller]
pub(super) fn click_zoom(app: &mut AppHarness, name: &str) {
    click_in_bar(app, "Zoom", name);
}

/// `zoomPercent`.
#[track_caller]
pub(super) fn zoom_percent(app: &AppHarness) -> u32 {
    let reset = app
        .all("button")
        .into_iter()
        .find_map(|node| node.name()?.strip_prefix("Zoom ")?.strip_suffix("%, reset to 100%")?.parse().ok());
    reset.expect("the zoom")
}

/// `zoomToFrame`.
#[track_caller]
pub(super) fn zoom_to_frame(app: &mut AppHarness, title: &str) {
    click_zoom(app, "Fit to screen");
    click_title(app, title);
    app.press("Shift+2");
    app.wait_until("the page up close", |a| zoom_percent(a) >= 25);
}

/// Clicks a frame on its title, clear of its page.
#[track_caller]
pub(super) fn click_title(app: &mut AppHarness, title: &str) {
    let id = frame_id(app, title);
    app.click_key(&format!("frame-title-{id}"));
}

/// Where the frame's page is drawn (`iframe.boundingBox()`).
pub(super) fn page_box(app: &AppHarness, id: &str) -> Option<[f32; 4]> {
    app.h.by_key(&format!("file-frame-{id}-iframe-wrapper")).map(|node| node.info.rect)
}

/// The page's own answer, as a string.
pub(super) fn page_says(app: &AppHarness, id: &str, expression: &str) -> Option<String> {
    page_eval(app, id, expression)?.as_str().map(str::to_owned)
}

#[track_caller]
pub(super) fn wait_page_says(app: &mut AppHarness, id: &str, expression: &str, want: &str) {
    poll_until(app, 15, &format!("{expression} to be {want}"), |a| {
        page_says(a, id, expression).as_deref() == Some(want)
    });
}

pub(super) fn style_of(selector: &str, property: &str) -> String {
    format!("getComputedStyle(document.querySelector({selector:?})).getPropertyValue({property:?}).trim()")
}

/// An attribute of the page's root, empty when it has none.
pub(super) fn root_attribute(name: &str) -> String {
    format!("document.documentElement.getAttribute({name:?}) ?? ''")
}

/// Whether the entered page takes the keyboard (`tabindex`).
pub(super) fn takes_keys(app: &AppHarness, id: &str) -> bool {
    app.state().design_pane.shell.file_nodes.get(id).and_then(|n| n.iframe()).is_some_and(|f| f.tab_index == 0)
}

/// Double-clicks the lower part of the page, as a person enters it, clear of the title that renames.
#[track_caller]
pub(super) fn enter_page(app: &mut AppHarness, id: &str) {
    let [x, y, w, h] = page_box(app, id).expect("the page");
    app.h.click_at(x + w / 2.0, y + h * 0.8);
    app.h.click_at(x + w / 2.0, y + h * 0.8);
    app.wait_until("the page to take the keyboard", |a| takes_keys(a, id));
}

/// `dblclickInPage`: the middle of `selector`'s element, where the page is drawn.
#[track_caller]
pub(super) fn double_click_in_page(app: &mut AppHarness, id: &str, selector: &str) {
    let at = |expression: &str| {
        let rect = format!(
            "(() => {{ const r = document.querySelector({selector:?}).getBoundingClientRect(); return {expression}; }})()"
        );
        page_eval(app, id, &rect).and_then(|v| v.as_f64()).expect("a place in the page") as f32
    };
    let (cx, cy, width) = (at("r.left + r.width / 2"), at("r.top + r.height / 2"), at("innerWidth"));
    let [x, y, w, _] = page_box(app, id).expect("the page");
    let scale = w / width;
    app.h.click_at(x + cx * scale, y + cy * scale);
    app.h.click_at(x + cx * scale, y + cy * scale);
    app.pump();
}

/// `savedComments`.
pub(super) fn saved_comments(app: &AppHarness) -> Vec<Value> {
    canvas_doc(app).and_then(|doc| doc.get("comments").and_then(Value::as_array).cloned()).unwrap_or_default()
}

/// Whether the node or anything in it shows `words`.
pub(super) fn says(app: &AppHarness, outer: &Node, words: &str) -> bool {
    app.h.elements().iter().any(|e| {
        e.path.starts_with(&outer.info.path)
            && [&e.text, &e.label].into_iter().flatten().any(|text| text.contains(words))
    })
}

/// Clicks `role` `name` in the dialog or region found by `outer`.
#[track_caller]
pub(super) fn click_inside(app: &mut AppHarness, outer: (&str, &str), role: &str, name: &str) {
    let find = |a: &AppHarness| {
        let outer = a.role(outer.0, outer.1)?;
        a.within(&outer.info.path, role).into_iter().find(|n| n.name().is_some_and(|n| n.starts_with(name)))
    };
    app.wait_until(name, |a| find(a).is_some_and(|node| a.hittable(&node)));
    let node = find(app).expect("the control");
    app.h.click_node(&node);
    app.pump();
}

/// Opens the side panel on its Tweaks tab, with the frame titled `title` selected.
#[track_caller]
pub(super) fn open_tweaks(app: &mut AppHarness, title: &str) {
    click_title(app, title);
    app.h.focus(aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY);
    app.press("i");
    click_in_panel(app, "radio", "Tweaks");
}

#[track_caller]
pub(super) fn focus_in_panel(app: &mut AppHarness, role: &str, name: &str) {
    app.wait_until(name, |a| side_panel(a).and_then(|p| inside(a, &p, role, name)).is_some());
    let outer = side_panel(app).expect("the side panel");
    let key = inside(app, &outer, role, name).expect("the control").key().to_owned();
    app.h.focus(&key);
}

/// The saved tweaks of the first frame, sorted by name.
pub(super) fn saved_tweaks(app: &AppHarness) -> Option<Vec<(String, String)>> {
    let frames = saved_frames(app);
    let tweaks = frames.first()?.get("tweaks")?.as_object()?;
    let mut all: Vec<_> =
        tweaks.iter().map(|(k, v)| (k.to_string(), v.as_str().unwrap_or_default().to_owned())).collect();
    all.sort();
    Some(all)
}

pub(super) fn pairs(of: &[(&str, &str)]) -> Option<Vec<(String, String)>> {
    Some(of.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
}

/// Every frame's place on the canvas, by title (`framePositions`).
pub(super) fn frame_positions(app: &AppHarness) -> std::collections::BTreeMap<String, (i64, i64)> {
    let shell = &app.state().design_pane.shell;
    let (vx, vy, zoom) = (shell.viewport.x, shell.viewport.y, shell.viewport.zoom);
    let [left, top, ..] = pane(app);
    let drawn = saved_frames(app).into_iter().filter_map(|saved| {
        let node = app.h.by_key(&format!("frame-node-{}", field(&saved, "id")?))?;
        let (x, y) = (f64::from(node.info.rect[0] - left) - vx, f64::from(node.info.rect[1] - top) - vy);
        Some((field(&saved, "title")?.to_owned(), ((x / zoom).round() as i64, (y / zoom).round() as i64)))
    });
    drawn.collect()
}
