//! port-of: tests/e2e/design-live-board-tools.spec.ts

use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_e2e::{AppHarness, Node, Stopwatch, pause};
use serde_json::{Value, json};

use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use aiden_feature_design_mode::inspect::{KEPT_MEASURE_POPOVER_KEY, KEPT_MEASURE_REMOVE_KEY};
use aiden_feature_design_mode::panels::find::{FIND_DIALOG_KEY, FIND_INPUT_KEY};

use crate::design_live_styles::helpers::{
    audit_names, canvas, chat_id, invoke, on_big_stack, open_live_chat, options, page_eval, place_apps, poll_until,
    saved_canvas, seed_fixture, texts_in, turn, use_real_engine, wait_page_text,
};

/// Changes the saved canvas through the canvas's own save, once its own saves are done.
fn edit_canvas(app: &mut AppHarness, edit: impl Fn(&mut Value)) {
    canvas_saved(app);
    let folder = app.paths().user_data.join("design-canvases");
    let workspace = std::fs::read_dir(folder)
        .expect("canvas folder")
        .filter_map(Result::ok)
        .find_map(|e| e.file_name().to_string_lossy().strip_suffix(".json").map(str::to_owned))
        .expect("workspace id");
    let chat = chat_id(app);
    let mut doc = invoke(app, "designCanvas:get", vec![json!(chat)]);
    let revision = doc["revision"].as_u64().expect("revision");
    edit(&mut doc);
    let result =
        invoke(app, "designCanvas:save", vec![json!(chat), doc, json!(revision), json!({ "workspaceId": workspace })]);
    assert_eq!(result["ok"], json!(true), "{result}");
    poll_until(app, 15, "the saved edit", |a| saved_canvas(a).is_some_and(|d| d["revision"].as_u64() > Some(revision)));
    // The open canvas has reloaded it.
    poll_until(app, 15, "the reloaded canvas", |a| a.state().design_pane.shell.toolbar.doc.revision > revision);
}

fn canvas_saved(app: &mut AppHarness) {
    poll_until(app, 15, "the canvas's own saves", |a| {
        let sync = &a.state().design_pane.shell.sync;
        !sync.design_dirty() && !sync.design_saving()
    });
}

/// The saved canvas once nothing is left to save and the revision has held still for a second.
fn settled_canvas(app: &mut AppHarness) -> Value {
    loop {
        canvas_saved(app);
        let before = saved_canvas(app).expect("canvas");
        let watch = Stopwatch::start();
        while !watch.passed(Duration::from_secs(1)) {
            app.pump();
            pause(Duration::from_millis(20));
        }
        let after = saved_canvas(app).expect("canvas");
        if after["revision"] == before["revision"] {
            return after;
        }
    }
}

fn frame_mut<'a>(doc: &'a mut Value, id: &str) -> &'a mut Value {
    doc["frames"].as_array_mut().expect("frames").iter_mut().find(|f| f["id"] == id).expect("frame")
}

fn boxes(app: &AppHarness, ids: &[&str]) -> Vec<(f64, f64)> {
    let doc = saved_canvas(app).expect("canvas");
    let frames = doc["frames"].as_array().expect("frames");
    ids.iter()
        .map(|id| {
            let f = frames.iter().find(|f| f["id"] == *id).expect("frame");
            (f["x"].as_f64().expect("x"), f["y"].as_f64().expect("y"))
        })
        .collect()
}

fn png_files(roots: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else { continue };
            if entry.file_name() == "node_modules" || kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                if depth < 6 {
                    walk(&path, depth + 1, found);
                }
            } else if path.extension().is_some_and(|e| e == "png") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    for root in roots {
        walk(root, 0, &mut found);
    }
    found.sort();
    found
}

/// Where the canvas draws the frame's page. Outside the entered frame the page is inert, so the
/// harness's own lookups pass over it.
fn page_box(app: &AppHarness, frame: &str) -> [f32; 4] {
    let key = format!("app-frame-iframe-{frame}");
    let page = app
        .h
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))));
    page.expect("the page").rect
}

/// `.react-flow__node`'s box: the saved frame at the canvas's pan and zoom.
fn node_box(app: &AppHarness, frame: &str) -> [f32; 4] {
    let mut doc = saved_canvas(app).expect("canvas");
    let frame = frame_mut(&mut doc, frame).clone();
    let at = |key: &str| frame[key].as_f64().expect("a number");
    let view = app.state().design_pane.shell.viewport;
    let region = app.h.by_key(CANVAS_REGION_KEY).expect("the canvas").info.rect;
    [
        region[0] + (at("x") * view.zoom + view.x) as f32,
        region[1] + (at("y") * view.zoom + view.y) as f32,
        (at("w") * view.zoom) as f32,
        (at("h") * view.zoom) as f32,
    ]
}

fn announced(app: &AppHarness, text: &str) -> bool {
    app.all("status")
        .iter()
        .any(|s| s.name().is_some_and(|n| n.contains(text)) || texts_in(app, s).iter().any(|t| t.contains(text)))
}

/// ts: Find a frame, Tidy up and Copy as image work from the keyboard and Properties
#[test]
fn find_a_frame_tidy_up_and_copy_as_image_work_from_the_keyboard_and_properties() {
    on_big_stack(find_tidy_and_copy);
}

fn find_tidy_and_copy() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    seed_fixture(&workspace, ".");
    open_live_chat(&mut app, "Board tools");
    place_apps(
        &mut app,
        &[("Home", "/"), ("Pricing", "/pricing"), ("Login", "/login")],
        "Board tools: put three routes on the canvas.",
    );
    app.wait_for_toasts_to_clear();
    let doc = saved_canvas(&app).expect("canvas");
    let id = |title: &str| {
        let frame = doc["frames"].as_array().unwrap().iter().find(|f| f["title"] == title).expect("placed frame");
        frame["id"].as_str().unwrap().to_owned()
    };
    let (home, pricing, login) = (id("Home"), id("Pricing"), id("Login"));
    wait_page_text(&mut app, &pricing, "#pricing-title", "Pricing", 30);

    // B. Tidy up: three scattered frames go into one row from the set's top-left, 64 apart.
    edit_canvas(&mut app, |doc| {
        for (id, x, y) in [(&home, 0, 0), (&pricing, 700, 420), (&login, 1500, 60)] {
            let frame = frame_mut(doc, id);
            frame["x"] = json!(x);
            frame["y"] = json!(y);
        }
    });
    app.click_button("Fit to screen");
    let before = boxes(&app, &[&home, &pricing, &login]);
    assert_eq!(before, [(0.0, 0.0), (700.0, 420.0), (1500.0, 60.0)]);
    app.h.focus(CANVAS_REGION_KEY);
    app.press("shift+t");
    // Reading order: Home and Login share the first band, Pricing is the next.
    poll_until(&mut app, 15, "one row", |a| boxes(a, &[&home, &login, &pricing]).iter().all(|b| b.1 == 0.0));
    let width = frame_mut(&mut saved_canvas(&app).unwrap(), &home)["w"].as_f64().expect("w");
    assert_eq!(boxes(&app, &[&home, &login, &pricing]), [(0.0, 0.0), (width + 64.0, 0.0), (2.0 * (width + 64.0), 0.0)]);
    assert!(announced(&app, "Tidied up 2 frames"));
    app.click_button("Fit to screen");
    app.press("mod+z");
    poll_until(&mut app, 15, "the undo", |a| boxes(a, &[&home, &pricing, &login]) == before);

    // C. A locked frame stays, and the announcement says so.
    edit_canvas(&mut app, |doc| frame_mut(doc, &login)["locked"] = json!(true));
    app.h.focus(CANVAS_REGION_KEY);
    app.press("shift+t");
    app.wait_until("the locked announcement", |a| announced(a, "Tidied up 1 frame · 1 locked stayed"));
    canvas_saved(&mut app);
    assert_eq!(boxes(&app, &[&login]), [(1500.0, 60.0)]);

    // A. Find a frame: Pricing moves to a second page; Find shows that page, selects it and saves nothing.
    edit_canvas(&mut app, |doc| {
        doc["pages"].as_array_mut().unwrap().push(json!({ "id": "checkout", "name": "Checkout" }));
        let frame = frame_mut(doc, &pricing);
        frame["pageId"] = json!("checkout");
        frame["x"] = json!(0);
        frame["y"] = json!(0);
    });
    let before_find = settled_canvas(&mut app);
    app.h.focus(CANVAS_REGION_KEY);
    app.press("mod+f");
    app.wait_until("Find a frame", |a| a.role("dialog", "Find a frame").is_some());
    app.wait_until("the focused field", |a| a.h.focused().as_deref() == Some(FIND_INPUT_KEY));
    app.type_text("pric");
    app.wait_until("one match", |a| a.all("option").len() == 1);
    let option = app.all("option").remove(0);
    assert!(
        option.name().is_some_and(|n| n.contains("Checkout"))
            || texts_in(&app, &option).iter().any(|t| t.contains("Checkout"))
    );
    assert_eq!(audit_names(&app, FIND_DIALOG_KEY), Vec::<String>::new());
    app.press("Enter");
    app.wait_until("Find to close", |a| a.role("dialog", "Find a frame").is_none());
    app.wait_until("Pricing on screen", |a| a.role("group", "Pricing").is_some());
    let selection = &app.state().design_pane.shell.selection;
    assert!(selection.len() == 1 && selection.contains(&pricing), "{selection:?}");
    assert_eq!(app.h.focused().as_deref(), Some(CANVAS_REGION_KEY));
    let after_find = settled_canvas(&mut app);
    for part in ["pages", "frames", "revision"] {
        assert_eq!(after_find[part], before_find[part], "Find saves nothing: {part}");
    }
    // ⌘F in the composer is Find in chat.
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("mod+f");
    assert!(app.role("dialog", "Find a frame").is_none());
    app.press("Escape");

    // D. Copy as image: the selected frame, at the screen's scale, and no file is written.
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    let roots = [workspace, app.paths().user_data.clone()];
    let pngs_before = png_files(&roots);
    let node = app.h.by_key(&format!("frame-node-{pricing}")).expect("the Pricing frame");
    app.h.click_node(&node);
    app.pump();
    // Pricing was off the shown page until now, so its document loads again.
    wait_page_text(&mut app, &pricing, "#pricing-title", "Pricing", 30);
    app.h.focus(CANVAS_REGION_KEY);
    app.press("mod+shift+c");
    app.wait_until("the copy toast", |a| a.has_text("Copied as an image."));
    app.wait_until("the copied image", |_| clipboard.content().is_some_and(|c| c.image().is_some()));
    let size = clipboard.content().and_then(|c| c.image().map(rune::ClipboardImage::size)).expect("an image");
    let shown = node_box(&app, &pricing);
    // The box rounds outward to whole window points; the headless window's scale is 1.
    let expected = ((shown[0] + shown[2]).ceil() - shown[0].floor(), (shown[1] + shown[3]).ceil() - shown[1].floor());
    assert!(
        (size.0 as f32 - expected.0).abs() <= 1.0 && (size.1 as f32 - expected.1).abs() <= 1.0,
        "{size:?} vs {expected:?}"
    );
    // A picture of the page, not a blank card: the page's own part of it has the text's shades too.
    let content = clipboard.content().expect("the clipboard");
    let picture = image::load_from_memory(content.image().expect("an image").png()).expect("a PNG").to_rgba8();
    assert_eq!(picture.dimensions(), size);
    let page = page_box(&app, &pricing);
    let (left, top) = ((page[0] - shown[0]).max(0.0) as u32, (page[1] - shown[1]).max(0.0) as u32);
    let colours: std::collections::BTreeSet<[u8; 4]> =
        picture.enumerate_pixels().filter(|(x, y, _)| *x >= left && *y >= top).map(|(_, _, p)| p.0).collect();
    assert!(colours.len() > 8, "a blank picture: {colours:?}");
    assert_eq!(png_files(&roots), pngs_before);
    // ⌥ too, for a desktop that keeps Ctrl+Shift+C.
    let again = rune::clipboard::memory();
    app.h.rt.use_clipboard(&again);
    app.press("mod+alt+shift+c");
    app.wait_until("the second copy", |_| again.content().is_some_and(|c| c.image().is_some()));

    // Properties' Arrange section.
    app.press("i");
    app.wait_until("Arrange", |a| {
        a.button("Tidy up").is_some() && a.starting_with("button", "Copy as image").is_some()
    });
    let panel = app.role("complementary", "Side panel").expect("the side panel");
    let names = texts_in(&app, &panel);
    assert!(names.iter().any(|n| n == "Tidy up") && names.iter().any(|n| n.starts_with("Copy as image")));
}

/// `over(page, "Pricing", ".price-card", { nth })`: the window point over the middle of a card in
/// the frame's own page, from the page's layout and where the canvas draws the page.
fn over_card(app: &AppHarness, frame: &str, nth: usize) -> (f32, f32) {
    let middle = page_eval(
        app,
        frame,
        &format!(
            "(() => {{ const r = document.querySelectorAll('.price-card')[{nth}].getBoundingClientRect(); \
             return [r.x + r.width / 2, r.y + r.height / 2, innerWidth]; }})()"
        ),
    )
    .expect("the card in the page");
    let at = |i: usize| middle[i].as_f64().expect("a number") as f32;
    let page = page_box(app, frame);
    let scale = page[2] / at(2);
    (page[0] + at(0) * scale, page[1] + at(1) * scale)
}

fn click_at(app: &mut AppHarness, (x, y): (f32, f32)) {
    app.h.rt.pointer_move(x, y);
    app.pump();
    app.h.rt.pointer_down(x, y);
    app.h.rt.pointer_up(x, y);
    app.pump();
}

/// Holds or lets go of ⌥ alone: the window reports its modifiers to `main`'s `on_modifiers`.
fn alt_key(app: &mut AppHarness, alt: bool) {
    let mods = rune::Mods { alt, ..rune::Mods::default() };
    app.h.rt.physical_input(rune::PhysicalInput::Modifiers(mods));
    app.h.update(|s, tx| aiden_desktop::on_modifiers(s, mods, tx));
    app.pump();
}

fn measures(app: &AppHarness, frame: &str) -> Value {
    saved_canvas(app).map_or(Value::Null, |mut doc| frame_mut(&mut doc, frame)["measures"].take())
}

fn inspector(app: &AppHarness) -> Option<Node> {
    app.starting_with("dialog", "Inspector, ")
}

/// The kept measurement's label button, by the start of its name.
fn kept_label(app: &AppHarness) -> Option<Node> {
    app.starting_with("button", "Measurement: 24 px apart vertically, from section \"Starter")
}

fn found(app: &AppHarness) -> bool {
    kept_label(app).is_some_and(|l| !l.name().is_some_and(|n| n.ends_with(", not found")))
}

fn inspecting(app: &AppHarness) -> bool {
    app.state().design_pane.shell.is_inspect_active()
}

/// Selects the first card with Inspect on, until its inspector opens.
fn inspect_first_card(app: &mut AppHarness, frame: &str) {
    app.click_button("Inspect");
    app.wait_until("Inspect", inspecting);
    let first = over_card(app, frame, 0);
    click_at(app, first);
    poll_until(app, 10, "the inspector", |a| inspector(a).is_some());
}

/// Esc closes the inspector and gives the canvas focus; the second one leaves Inspect.
fn leave_inspect(app: &mut AppHarness) {
    app.press("Escape");
    app.wait_until("the inspector to close", |a| inspector(a).is_none());
    app.wait_until("the canvas's focus", |a| a.h.focused().as_deref() == Some(CANVAS_REGION_KEY));
    app.press("Escape");
    app.wait_until("Inspect off", |a| !inspecting(a));
}

/// ts: kept measurements are drawn, listed by canvas_read, go stale after an edit and come back; the label removes one and ⌘Z brings it back
#[test]
fn kept_measurements_are_drawn_listed_go_stale_and_come_back() {
    on_big_stack(kept_measurements);
}

/// The page's bridge names an element by the shortest path from the nearest unique id.
const CARDS: &str = r##"(() => {
  const selectorOf = (element) => {
    const parts = [];
    let node = element;
    while (node && node.tagName.toLowerCase() !== "html") {
      const tag = node.tagName.toLowerCase();
      const id = node.getAttribute("id");
      if (id && /^[A-Za-z][\w-]*$/u.test(id) && document.querySelectorAll(`#${id}`).length === 1) {
        parts.unshift(`#${id}`);
        return parts.join(" > ");
      }
      if (tag === "body") { parts.unshift("body"); break; }
      const parent = node.parentElement;
      const same = parent ? [...parent.children].filter((child) => child.tagName.toLowerCase() === tag) : [];
      parts.unshift(same.length > 1 ? `${tag}:nth-of-type(${same.indexOf(node) + 1})` : tag);
      node = parent;
    }
    return parts.join(" > ");
  };
  return [...document.querySelectorAll("main section")].slice(0, 2).map((card) => {
    const r = card.getBoundingClientRect();
    return { selector: selectorOf(card), top: r.y + scrollY, bottom: r.y + scrollY + r.height };
  });
})()"##;

fn kept_measurements() {
    let mut app = AppHarness::launch(options());
    use_real_engine(&mut app);
    let workspace = app.workspace_dir().to_path_buf();
    seed_fixture(&workspace, ".");
    open_live_chat(&mut app, "Design the pricing app");
    place_apps(&mut app, &[("Pricing", "/pricing")], "Board tools: put the pricing route on the canvas.");
    let doc = saved_canvas(&app).expect("canvas");
    let frame = doc["frames"].as_array().unwrap().iter().find(|f| f["title"] == "Pricing").expect("placed frame");
    let frame = frame["id"].as_str().unwrap().to_owned();
    wait_page_text(&mut app, &frame, "#pricing-title", "Pricing", 30);
    app.wait_for_toasts_to_clear();

    // The two cards, as the page's bridge names them.
    let ends = page_eval(&app, &frame, CARDS).expect("the cards");
    assert_eq!(ends[1]["top"].as_f64().unwrap() - ends[0]["bottom"].as_f64().unwrap(), 24.0, "{ends}");

    // E. ⌥S keeps it: Inspect the first card, hold ⌥ over the second, press S.
    inspect_first_card(&mut app, &frame);
    let second = over_card(&app, &frame, 1);
    app.h.rt.pointer_move(second.0, second.1);
    app.pump();
    alt_key(&mut app, true);
    app.h.rt.pointer_move(second.0 + 1.0, second.1);
    poll_until(&mut app, 10, "the measurement", |a| {
        a.state().design_pane.shell.inspect.measure.is_some() && a.has_text("24")
    });
    // On a Mac ⌥S types "ß", so the physical key is what counts.
    let mods = rune::Mods { alt: true, ..rune::Mods::default() };
    let key = rune::PhysicalInput::Key {
        key: rune::PhysicalKeyCode::KeyS,
        mods,
        pressed: true,
        repeat: false,
        text: Some("ß".to_owned()),
        consumed_mods: rune::Mods::default(),
    };
    app.h.rt.physical_key_input(key, rune::KeyEvent { key: rune::Key::Text("ß".to_owned()), mods }, Some('s'));
    app.pump();
    app.wait_until("Kept the measurement", |a| announced(a, "Kept the measurement"));
    alt_key(&mut app, false);
    poll_until(&mut app, 15, "the saved measurement", |a| measures(a, &frame).as_array().is_some_and(|m| m.len() == 1));
    let kept = measures(&app, &frame).get_mut(0).expect("one").take();
    assert_eq!(
        (&kept["relation"], &kept["state"], &kept["gaps"]["vertical"]),
        (&json!("apart"), &json!("ok"), &json!(24))
    );
    for (side, end) in [("from", &ends[0]), ("to", &ends[1])] {
        assert_eq!((&kept[side]["selector"], &kept[side]["tag"]), (&end["selector"], &json!("section")), "{kept}");
    }
    leave_inspect(&mut app);
    app.wait_until("the label", |a| kept_label(a).is_some());
    let label = kept_label(&app).expect("the label");
    assert_eq!(texts_in(&app, &label), ["24 px"]);
    // It reads in the canvas's mini monospace type, not the button default.
    let ty = aiden_desktop::hosts::kit(app.state()).1;
    let prefix = format!("{}/", label.info.path);
    let shown =
        app.h.elements().into_iter().find(|e| e.path.starts_with(&prefix) && e.text.as_deref() == Some("24 px"));
    let shown = shown.and_then(|e| e.text_style).expect("the label's type");
    assert_eq!(shown.size, ty.mini.size);
    let label_family = shown.family.expect("the label's family");
    // It's drawn between the two cards, not at the pane's corner.
    let (first, second) = (over_card(&app, &frame, 0), over_card(&app, &frame, 1));
    let rect = label.info.rect;
    let middle = rect[1] + rect[3] / 2.0;
    assert!(first.1 < middle && middle < second.1, "{rect:?} between {first:?} and {second:?}");

    // canvas_read lists it, with both selectors and the note.
    let read = turn(&mut app, "Board tools: read the canvas.", &[("canvas_read", json!({}))]);
    let answer = aiden_json::to_string(&read.results[0].1).replace('\\', "");
    assert!(answer.contains(ends[0]["selector"].as_str().unwrap()), "{answer}");
    assert!(answer.replace(' ', "").contains("\"vertical\":24"), "{answer}");
    assert!(answer.contains("Measurements the person kept on their app and design pages"), "{answer}");

    // F. A tag change makes both ends stale; the numbers stay. Undoing it finds them; a class change keeps them.
    let file = workspace.join("src/Pricing.tsx");
    let original = std::fs::read_to_string(&file).expect("Pricing.tsx");
    let retagged = original
        .replacen("<section className=\"price-card\">", "<article className=\"price-card\">", 1)
        .replacen("</section>", "</article>", 1);
    assert_ne!(retagged, original);
    std::fs::write(&file, retagged).expect("the edit");
    poll_until(&mut app, 20, "a stale label", |a| kept_label(a).is_some() && !found(a));
    // A stale label sits on an opaque surface, whatever the page under it shows.
    assert!(kept_label(&app).expect("the label").info.fill.a >= 1.0);
    poll_until(&mut app, 15, "the saved stale state", |a| {
        let kept = measures(a, &frame);
        kept[0]["state"] == "stale" && kept[0]["gaps"]["vertical"] == 24
    });
    app.click_button("Fit to screen");
    std::fs::write(&file, &original).expect("the undo");
    poll_until(&mut app, 20, "the measurement found again", found);
    let wide = original.replace("className=\"price-card\"", "className=\"price-card price-card-wide\"");
    assert_ne!(wide, original);
    std::fs::write(&file, wide).expect("the class change");
    poll_until(&mut app, 20, "the class in the page", |a| {
        page_eval(a, &frame, "document.querySelectorAll('.price-card-wide').length").is_some_and(|n| n == 2)
    });
    let watch = Stopwatch::start();
    while !watch.passed(Duration::from_secs(2)) {
        app.pump();
        assert!(found(&app), "a class change keeps it");
        pause(Duration::from_millis(20));
    }

    // G. From the keyboard: the label, Enter, Remove; ⌘Z brings it back.
    let key = kept_label(&app).expect("the label").key().to_owned();
    app.h.focus(&key);
    app.press("Enter");
    app.wait_until("the popover", |a| a.role("dialog", "Kept measurement").is_some());
    let popover = app.role("dialog", "Kept measurement").expect("the popover");
    assert!(texts_in(&app, &popover).iter().any(|t| t.contains("24 px apart vertically")));
    // The popover sets its values in the code face; the label on the canvas uses the same one.
    let within = format!("{}/", popover.info.path);
    let value = app.h.elements().into_iter().find(|e| {
        e.path.starts_with(&within) && e.text.as_deref().is_some_and(|t| t.contains("24 px apart vertically"))
    });
    assert_eq!(value.and_then(|e| e.text_style).and_then(|t| t.family), Some(label_family));
    assert_eq!(audit_names(&app, KEPT_MEASURE_POPOVER_KEY), Vec::<String>::new());
    app.h.focus(KEPT_MEASURE_REMOVE_KEY);
    app.press("Enter");
    app.wait_until("the label to go", |a| kept_label(a).is_none());
    assert_eq!(app.h.focused().as_deref(), Some(CANVAS_REGION_KEY));
    poll_until(&mut app, 15, "the saved removal", |a| measures(a, &frame).is_null());
    app.press("mod+z");
    app.wait_until("the label again", |a| kept_label(a).is_some());

    // Keep on the inspector's To parent row keeps the card inside its parent, main.
    inspect_first_card(&mut app, &frame);
    app.wait_until("Keep", |a| a.button("Keep this measurement").is_some());
    let keep = app.button("Keep this measurement").expect("Keep").key().to_owned();
    app.h.focus(&keep);
    app.press("Enter");
    app.wait_until("Kept the measurement", |a| announced(a, "Kept the measurement"));
    poll_until(&mut app, 15, "the second measurement", |a| {
        measures(a, &frame).as_array().and_then(|m| m.last().cloned()).is_some_and(|last| {
            last["relation"] == "inside"
                && last["from"]["selector"] == ends[0]["selector"]
                && last["to"]["tag"] == "main"
                && last["gaps"]["kind"] == "inside"
        })
    });
    leave_inspect(&mut app);

    // Two notes far apart, so Tidy up would have something to do if it ran with the flag off.
    edit_canvas(&mut app, |doc| {
        let page = doc["frames"][0]["pageId"].clone();
        for (id, title, x, y) in [("note-a", "Note A", 2000, 900), ("note-b", "Note B", 2600, 1500)] {
            doc["frames"].as_array_mut().unwrap().push(json!({
                "id": id, "kind": "note", "title": title, "text": title, "x": x, "y": y, "w": 200, "h": 120,
                "pageId": page, "createdBy": "person",
            }));
        }
    });
    live_apps_off(app);
}

/// H. With live apps off: ⌘F is Find in chat, ⇧T and the copy keys do nothing, the measurement isn't
/// drawn, and Settings → Keyboard shortcuts has no Find a frame.
fn live_apps_off(app: AppHarness) {
    let mut env = app.options().env_vars.clone();
    env.push(("AIDEN_DESIGN_LIVE".to_owned(), "0".to_owned()));
    let mut app = app.relaunch_with_env(env);
    app.resize((1440.0, 900.0));
    poll_until(&mut app, 20, "the design canvas", |a| canvas(a).is_some());
    poll_until(&mut app, 20, "its document", |a| !a.state().design_pane.shell.toolbar.doc.frames.is_empty());
    assert!(app.button("Find a frame").is_none());
    assert!(app.starting_with("button", "Measurement:").is_none());
    let before = settled_canvas(&mut app);
    app.h.focus(CANVAS_REGION_KEY);
    app.press("mod+f");
    app.wait_until("Find in chat", |a| a.role("searchbox", "Find in chat").is_some());
    assert!(app.role("dialog", "Find a frame").is_none());
    app.press("Escape");
    app.h.focus(CANVAS_REGION_KEY);
    app.press("shift+t");
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    app.press("mod+shift+c");
    let after = settled_canvas(&mut app);
    for part in ["pages", "frames", "comments", "revision"] {
        assert_eq!(after[part], before[part], "{part}");
    }
    assert!(clipboard.content().is_none_or(|c| c.image().is_none()));
    assert!(!app.has_text("Copied as an image."));
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Keyboard shortcuts");
    app.wait_until("the shortcuts", |a| a.role("heading", "Keyboard shortcuts").is_some());
    assert!(!app.has_text("Find a frame"));
}

/// ts: Settings → Keyboard shortcuts lists Find a frame and the canvas keys with live apps on
#[test]
fn settings_keyboard_shortcuts_lists_find_a_frame_and_the_canvas_keys_with_live_apps_on() {
    let mut app = AppHarness::launch(options());
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    app.resize((1440.0, 900.0));
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Keyboard shortcuts");
    app.fill(aiden_feature_settings::shortcuts::SEARCH_KEY, "frame");
    app.wait_until("Find a frame", |a| a.button("Change shortcut for Find a frame").is_some());
    app.fill(aiden_feature_settings::shortcuts::SEARCH_KEY, "image");
    app.wait_until("Copy as image", |a| a.has_text("Copy as image"));
}
