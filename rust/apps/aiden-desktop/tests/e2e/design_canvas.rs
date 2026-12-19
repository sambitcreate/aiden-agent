//! port-of: tests/e2e/design-canvas.spec.ts
//!
//! Drives the real desktop app (`AppHarness`): the canvas tools run through the real runtime and
//! the saved canvas is read back from `design-canvases/`.

use aiden_e2e::AppHarness;
use aiden_json::Value;
use aiden_rune_test::Node;

use crate::design_live_styles::helpers::{
    on_big_stack, page_eval, page_text, poll_until, use_real_engine, wait_page_text,
};
use crate::design_mode::{
    WORKSPACE_NAME, args, choose_workspace, design_canvas, frame, launched, results_text, scripted, send_first_message,
    type_slash_command,
};

/// `openDesignChat`: a workspace chat with an empty design canvas open beside it.
fn open_design_chat() -> AppHarness {
    let mut app = launched();
    app.resize((1440.0, 900.0));
    choose_workspace(&mut app, WORKSPACE_NAME);
    send_first_message(&mut app, "Design the Northwind landing page");
    type_slash_command(&mut app, "/design");
    app.wait_until("the empty canvas", |a| {
        design_canvas(a).is_some() && a.has_text("Ask Aiden to design something, or add a note.")
    });
    app
}

/// The workspace's saved canvas (`savedCanvases(userDataDir)[0]`).
fn canvas_doc(app: &AppHarness) -> Option<Value> {
    let dir = std::fs::read_dir(app.paths().user_data.join("design-canvases")).ok()?;
    let file = dir.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "json"))?;
    aiden_e2e::read_optional_json(&file)
}

/// `doc.chatPages` as (chat id, page id) pairs.
fn chat_pages(doc: &Value) -> Vec<(String, String)> {
    doc.get("chatPages")
        .and_then(Value::as_object)
        .map(|map| map.iter().map(|(k, v)| (k.to_string(), v.as_str().unwrap_or_default().to_owned())).collect())
        .unwrap_or_default()
}

fn pages(doc: &Value) -> Vec<Value> {
    doc.get("pages").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn page(doc: &Value, id: &str) -> Option<Value> {
    pages(doc).into_iter().find(|p| field(p, "id") == Some(id))
}

/// The page a saved frame titled `title` stands on.
fn frame_page(doc: &Value, title: &str) -> Option<String> {
    let frames = doc.get("frames").and_then(Value::as_array)?;
    frames.iter().find(|f| field(f, "title") == Some(title)).and_then(|f| field(f, "pageId")).map(str::to_owned)
}

/// The page picker's name, such as `Page: Page 1`.
fn picker_name(app: &AppHarness) -> Option<String> {
    let canvas = design_canvas(app)?;
    let named: Vec<String> = app
        .within(&canvas.info.path, "button")
        .iter()
        .filter_map(|n| n.name())
        .filter(|n| n.starts_with("Page: "))
        .map(str::to_owned)
        .collect();
    assert!(named.len() <= 1, "one page picker, as a strict locator needs: {named:?}");
    named.into_iter().next()
}

#[track_caller]
fn wait_for_picker(app: &mut AppHarness, name: &str) {
    let want = format!("Page: {name}");
    app.wait_until(&want, |a| picker_name(a).as_deref() == Some(want.as_str()));
}

/// The sidebar row of a chat.
fn sidebar_chat(app: &AppHarness, title: &str) -> Option<Node> {
    let sidebar = app.h.by_key(aiden_shell::sidebar::SIDEBAR_KEY)?;
    app.within(&sidebar.info.path, "button").into_iter().find(|n| n.name().is_some_and(|n| n.starts_with(title)))
}

#[track_caller]
fn open_sidebar_chat(app: &mut AppHarness, title: &str) {
    app.wait_until("the sidebar row", |a| sidebar_chat(a, title).is_some());
    let row = sidebar_chat(app, title).expect("sidebar row");
    app.h.click_node(&row);
    app.pump();
}

/// `openChatRowMenu`: right-clicks the row and waits for its menu.
#[track_caller]
fn open_chat_row_menu(app: &mut AppHarness, title: &str) {
    let key = sidebar_chat(app, title).expect("sidebar row").key().to_owned();
    assert!(app.h.context_click(&key), "{key} takes a right click");
    app.wait_until("the row menu", |a| a.role("menuitem", "Rename").is_some());
}

/// ts: two chats on one workspace each get their own page, keep it across switches, and a page another chat uses is not deleted without force
#[test]
fn two_chats_on_one_workspace_each_get_their_own_page_and_keep_it_across_switches() {
    const A_TITLE: &str = "Design the Northwind landing page";
    const B_TITLE: &str = "Sketch the pricing table";
    const B_RENAMED: &str = "Pricing table for launch";

    // 1. Chat A opens design mode on a fresh canvas and claims Page 1 as it is.
    let mut app = open_design_chat();
    app.wait_until("chat A's claim", |a| canvas_doc(a).is_some_and(|d| chat_pages(&d).len() == 1));
    let first = canvas_doc(&app).expect("saved canvas");
    let (chat_a, a_page) = chat_pages(&first).remove(0);
    assert_eq!(field(&pages(&first)[0], "id"), Some(a_page.as_str()));
    assert_eq!(pages(&first).iter().filter_map(|p| field(p, "name")).collect::<Vec<_>>(), ["Page 1"]);

    // 2. A's turn places a note on its page.
    let a_prompt = "Two chats test: note the Northwind hero.";
    let a_note = scripted(
        &app,
        a_prompt,
        vec![(
            "canvas_place_frame",
            args(&[("kind", "note"), ("title", "Northwind hero"), ("text", "A bigger headline")]),
        )],
        "Placed a note for the hero.",
    );
    app.send(a_prompt);
    app.wait_until("chat A's note reply", |_| a_note.state().completed);
    assert_eq!(a_note.state().error, None);
    app.wait_until("chat A's note", |a| frame(a, "Northwind hero").is_some());
    app.wait_until("chat A's reply to settle", |a| a.button("Stop generating").is_none());

    // 3. Chat B in the same workspace gets a page of its own, named after it.
    app.click_button("New Agent");
    choose_workspace(&mut app, WORKSPACE_NAME);
    send_first_message(&mut app, B_TITLE);
    type_slash_command(&mut app, "/design");
    wait_for_picker(&mut app, B_TITLE);
    assert!(frame(&app, "Northwind hero").is_none());
    app.wait_until("chat B's claim", |a| canvas_doc(a).is_some_and(|d| chat_pages(&d).len() == 2));
    let second = canvas_doc(&app).expect("saved canvas");
    let claims = chat_pages(&second);
    let (chat_b, b_claim) = claims.iter().find(|(id, _)| *id != chat_a).expect("chat B's claim").clone();
    let made = pages(&second).into_iter().find(|p| field(p, "namedFor") == Some(chat_b.as_str())).expect("B's page");
    assert_eq!(field(&made, "name"), Some(B_TITLE));
    let b_page = field(&made, "id").expect("page id").to_owned();
    assert_eq!(b_claim, b_page);
    assert!(claims.contains(&(chat_a.clone(), a_page.clone())), "chat A keeps its page: {claims:?}");

    // 4. B's turn places a note on B's page; each chat keeps its page across switches.
    let b_prompt = "Two chats test: note the pricing tiers.";
    let b_note = scripted(
        &app,
        b_prompt,
        vec![("canvas_place_frame", args(&[("kind", "note"), ("title", "Pricing tiers"), ("text", "Three tiers")]))],
        "Placed a note for the tiers.",
    );
    app.send(b_prompt);
    app.wait_until("chat B's note reply", |_| b_note.state().completed);
    assert_eq!(b_note.state().error, None);
    app.wait_until("chat B's note", |a| frame(a, "Pricing tiers").is_some());
    app.wait_until("chat B's reply to settle", |a| a.button("Stop generating").is_none());
    assert_eq!(frame_page(&canvas_doc(&app).expect("saved canvas"), "Pricing tiers"), Some(b_page.clone()));

    open_sidebar_chat(&mut app, A_TITLE);
    wait_for_picker(&mut app, "Page 1");
    app.wait_until("chat A's note again", |a| frame(a, "Northwind hero").is_some());
    assert!(frame(&app, "Pricing tiers").is_none());
    open_sidebar_chat(&mut app, B_TITLE);
    wait_for_picker(&mut app, B_TITLE);
    app.wait_until("chat B's note again", |a| frame(a, "Pricing tiers").is_some());
    assert!(frame(&app, "Northwind hero").is_none());

    // 5. B's picker marks its own page and counts A on Page 1, naming no chat.
    app.click_button(&format!("Page: {B_TITLE}"));
    app.wait_until("B's own page", |a| a.role("menuitemradio", &format!("{B_TITLE}, This chat")).is_some());
    assert!(app.role("menuitemradio", "Page 1, 1 chat").is_some());
    app.press("Escape");
    app.wait_until("the picker closes", |a| a.all("menuitemradio").is_empty());

    // 6. Aiden in B won't delete A's page without force.
    let delete_prompt = "Two chats test: delete Page 1.";
    let refused = scripted(
        &app,
        delete_prompt,
        vec![("canvas_page", args(&[("action", "delete"), ("page", "Page 1")]))],
        "Page 1 is another chat's page, so I left it.",
    );
    app.send(delete_prompt);
    app.wait_until("the refusal", |_| refused.state().completed);
    assert!(results_text(&refused).contains("1 other chat"), "{}", results_text(&refused));
    assert!(page(&canvas_doc(&app).expect("saved canvas"), &a_page).is_some());
    app.wait_until("the refusal to settle", |a| a.button("Stop generating").is_none());

    // 7. Renaming B from the sidebar renames the page made for it.
    open_chat_row_menu(&mut app, B_TITLE);
    app.click_role("menuitem", "Rename");
    app.wait_until("the Rename chat dialog", |a| a.role("dialog", "Rename chat").is_some());
    app.fill(aiden_shell::dialogs::RENAME_INPUT, B_RENAMED);
    app.click_button("Save");
    app.wait_until("the Rename chat dialog to close", |a| a.role("dialog", "Rename chat").is_none());
    wait_for_picker(&mut app, B_RENAMED);
    app.wait_until("the saved page name", |a| {
        canvas_doc(a).and_then(|d| page(&d, &b_page)).is_some_and(|p| field(&p, "name") == Some(B_RENAMED))
    });

    // 8. Deleting B takes its claim and mark off the canvas; its page and note stay.
    open_chat_row_menu(&mut app, B_RENAMED);
    app.click_role("menuitem", "Delete");
    app.wait_until("the Delete dialog", |a| a.role("alertdialog", "Delete this chat?").is_some());
    let dialog = app.role("alertdialog", "Delete this chat?").expect("the Delete dialog");
    let confirm = app
        .within(&dialog.info.path, "button")
        .into_iter()
        .find(|n| n.name() == Some("Delete"))
        .expect("the Delete button");
    app.h.click_node(&confirm);
    app.pump();
    app.wait_until("chat B leaves the sidebar", |a| sidebar_chat(a, B_RENAMED).is_none());
    app.wait_until("chat B's claim to go", |a| {
        canvas_doc(a).is_some_and(|d| chat_pages(&d).iter().map(|(id, _)| id).eq([&chat_a]))
    });
    let after = canvas_doc(&app).expect("saved canvas");
    let kept = page(&after, &b_page).expect("B's page stays");
    assert_eq!(field(&kept, "name"), Some(B_RENAMED));
    assert!(kept.get("namedFor").is_none());
    assert_eq!(frame_page(&after, "Pricing tiers"), Some(b_page));
}

/// The saved frames (`savedFrames`).
fn saved_frames(app: &AppHarness) -> Vec<Value> {
    canvas_doc(app).and_then(|doc| doc.get("frames").and_then(Value::as_array).cloned()).unwrap_or_default()
}

fn saved_kind(app: &AppHarness, kind: &str) -> Option<Value> {
    saved_frames(app).into_iter().find(|f| field(f, "kind") == Some(kind))
}

/// What one end of the saved connector holds: its frame and its height on the canvas.
fn saved_end(app: &AppHarness, index: usize) -> Option<(Option<String>, f64)> {
    let connector = saved_kind(app, "connector")?;
    let end = connector.get("ends")?.as_array()?.get(index)?.clone();
    Some((field(&end, "frameId").map(str::to_owned), end.get("y")?.as_f64()?))
}

/// The canvas pane's top left corner and size.
fn pane(app: &AppHarness) -> [f32; 4] {
    let rect = app.h.by_key("design-canvas-pane").expect("the canvas pane").info.rect;
    [rect[0], rect[1], rect[2], rect[3]]
}

/// Presses at the first point and drags through the rest (`dragThrough`), from the pane's top left.
fn drag_through(app: &mut AppHarness, points: &[(f32, f32)]) {
    let [x, y, w, h] = pane(app);
    let (first, rest) = points.split_first().expect("a first point");
    for (px, py) in points {
        assert!(*px < w && *py < h, "({px}, {py}) lies on the {w} x {h} pane");
    }
    app.h.rt.pointer_move(x + first.0, y + first.1);
    app.h.rt.pointer_down(x + first.0, y + first.1);
    app.pump();
    let mut from = *first;
    for to in rest {
        for step in 1..=6 {
            let at = step as f32 / 6.0;
            app.h.rt.pointer_move(x + from.0 + (to.0 - from.0) * at, y + from.1 + (to.1 - from.1) * at);
            app.pump();
        }
        from = *to;
    }
    app.h.rt.pointer_up(x + from.0, y + from.1);
    app.pump();
}

fn click_on_canvas(app: &mut AppHarness, at: (f32, f32)) {
    let [x, y, ..] = pane(app);
    app.h.click_at(x + at.0, y + at.1);
    app.pump();
}

fn click_empty_canvas(app: &mut AppHarness) {
    let [_, _, w, _] = pane(app);
    click_on_canvas(app, (w / 2.0, 6.0));
}

/// The live `role` named `name` inside the region `outer`.
fn inside(app: &AppHarness, outer: &Node, role: &str, name: &str) -> Option<Node> {
    app.within(&outer.info.path, role).into_iter().find(|n| n.name() == Some(name))
}

/// A button of the Canvas tools toolbar.
fn tool(app: &AppHarness, name: &str) -> Option<Node> {
    inside(app, &app.role("toolbar", "Canvas tools")?, "button", name)
}

#[track_caller]
fn click_tool(app: &mut AppHarness, name: &str) {
    app.wait_until(name, |a| tool(a, name).is_some_and(|n| a.hittable(&n)));
    let node = tool(app, name).expect("the tool");
    app.h.click_node(&node);
    app.pump();
}

#[track_caller]
fn wait_for_tool(app: &mut AppHarness, name: &str) {
    app.wait_until(&format!("{name} to be pressed"), |a| a.has_state("button", name, "checked"));
}

/// Keys of the live elements that start with `prefix`.
fn keyed(app: &AppHarness, prefix: &str) -> usize {
    app.h.elements().iter().filter(|e| e.key.as_deref().is_some_and(|key| key.starts_with(prefix))).count()
}

/// Double-clicks the canvas item called `name`.
#[track_caller]
fn double_click_item(app: &mut AppHarness, name: &str) {
    let node = frame(app, name).expect("the item");
    app.h.click_node(&node);
    app.h.click_node(&node);
    app.pump();
}

/// ts: the drawing tools make text, an artboard, shapes, an arrow that follows its boxes, and pencil and pen lines
#[test]
fn the_drawing_tools_make_every_kind_of_item_and_an_arrow_that_follows_its_boxes() {
    let mut app = open_design_chat();
    let kinds = |a: &AppHarness| -> Vec<String> {
        let of = |f: &Value| field(f, "shape").or_else(|| field(f, "kind")).unwrap_or_default().to_owned();
        saved_frames(a).iter().map(of).collect()
    };

    // Frame: drag out an artboard. The tool steps aside for Select once it has drawn.
    click_tool(&mut app, "Frame");
    wait_for_tool(&mut app, "Frame");
    drag_through(&mut app, &[(60.0, 120.0), (640.0, 560.0)]);
    wait_for_tool(&mut app, "Select");
    app.wait_until("the saved artboard", |a| kinds(a) == ["frame"]);

    // R and O draw shapes inside it, so they belong to it.
    app.press("r");
    drag_through(&mut app, &[(100.0, 200.0), (260.0, 300.0)]);
    app.press("o");
    drag_through(&mut app, &[(420.0, 200.0), (540.0, 320.0)]);
    app.wait_until("the saved shapes", |a| kinds(a) == ["frame", "rect", "oval"]);
    let saved = saved_frames(&app);
    let id = |at: usize| field(&saved[at], "id").map(str::to_owned);
    let (board, rect, oval) = (id(0), id(1), id(2));
    assert!(board.is_some() && rect.is_some() && oval.is_some());
    assert_eq!([field(&saved[1], "groupId"), field(&saved[2], "groupId")], [board.as_deref(); 2]);

    // Shift+L draws an arrow; its ends land on the two shapes and stay joined to them.
    app.press("Shift+L");
    drag_through(&mut app, &[(180.0, 250.0), (480.0, 260.0)]);
    app.wait_until("the arrow joined to both shapes", |a| {
        saved_end(a, 0).is_some_and(|end| end.0 == rect) && saved_end(a, 1).is_some_and(|end| end.0 == oval)
    });

    // Text: click to place, type, Escape to finish.
    app.press("t");
    click_on_canvas(&mut app, (100.0, 160.0));
    app.wait_until("the text field", |a| a.role("textbox", "Text").is_some());
    let text_field = app.role("textbox", "Text").expect("the text field").key().to_owned();
    app.wait_until("focus in the text", |a| a.h.focused().as_deref() == Some(text_field.as_str()));
    app.type_text("Sign-in flow");
    app.press("Escape");
    app.wait_until("the saved text", |a| {
        saved_kind(a, "text").is_some_and(|f| field(&f, "text") == Some("Sign-in flow"))
    });

    // A double-click on a shape edits its label.
    double_click_item(&mut app, "Rectangle");
    app.wait_until("the shape's label", |a| a.role("textbox", "Rectangle label").is_some());
    app.type_text("Sign in");
    app.press("Escape");
    app.wait_until("the labelled shape", |a| frame(a, "Rectangle: Sign in").is_some());

    // The pencil draws freehand and stays on; the pen clicks corners and finishes with Return.
    click_tool(&mut app, "Draw");
    app.click_starting("menuitem", "Pencil");
    drag_through(&mut app, &[(80.0, 660.0), (130.0, 610.0), (180.0, 680.0), (230.0, 615.0), (290.0, 670.0)]);
    wait_for_tool(&mut app, "Draw: Pencil");
    app.press("Shift+P");
    wait_for_tool(&mut app, "Draw: Pen");
    // Each press shows its point.
    let points = "design-draft-point";
    click_on_canvas(&mut app, (380.0, 560.0));
    app.wait_until("one pen point", |a| keyed(a, points) == 1);
    // A drag from the second point gives it a curve.
    drag_through(&mut app, &[(480.0, 640.0), (540.0, 640.0)]);
    app.wait_until("two pen points", |a| keyed(a, points) == 2);
    click_on_canvas(&mut app, (600.0, 570.0));
    app.wait_until("three pen points", |a| keyed(a, points) == 3);
    app.press("Enter");
    app.wait_until("the saved strokes", |a| {
        let strokes = saved_frames(a).into_iter().filter(|f| field(f, "kind") == Some("stroke"));
        let named = strokes.map(|f| match (f.get("handles"), f.get("points").and_then(Value::as_array)) {
            (Some(_), Some(points)) => format!("pen {}", points.len()),
            _ => "pencil".to_owned(),
        });
        named.eq(["pencil", "pen 3"])
    });
    click_empty_canvas(&mut app);

    // A selected arrow shows a handle at each end.
    click_on_canvas(&mut app, (340.0, 255.0));
    app.wait_until("the arrow's end handles", |a| keyed(a, "design-end-") == 2);
    click_empty_canvas(&mut app);
    app.wait_until("the handles to go", |a| keyed(a, "design-end-") == 0);

    // Moving the oval brings the arrow along.
    let before = saved_end(&app, 1).expect("the arrow's end").1;
    app.press("v");
    drag_through(&mut app, &[(480.0, 290.0), (480.0, 450.0)]);
    app.wait_until("the arrow to follow", |a| saved_end(a, 1).is_some_and(|end| end.1 > before + 100.0));

    // The Shapes menu lists its tools with their keys.
    click_tool(&mut app, "Shapes");
    app.wait_until("the Shapes menu", |a| {
        a.starting_with("menuitem", "Rectangle").is_some() && a.starting_with("menuitem", "Arrow").is_some()
    });
    app.press("Escape");
    app.wait_until("the Shapes menu to close", |a| a.all("menuitem").is_empty());

    // Deleting the rectangle leaves the arrow's end where it was; undo joins it again.
    let labelled = frame(&app, "Rectangle: Sign in").expect("the labelled shape");
    app.h.click_node(&labelled);
    app.pump();
    app.press("Backspace");
    app.wait_until("the arrow's loose end", |a| saved_end(a, 0).is_some_and(|end| end.0.is_none()));
    app.press("mod+z");
    app.wait_until("the arrow joined again", |a| saved_end(a, 0).is_some_and(|end| end.0 == rect));
}

/// `addNote`: the toolbar's Note, with its field focused.
#[track_caller]
fn add_note(app: &mut AppHarness) -> String {
    click_tool(app, "Note");
    app.wait_until("the note's focus", |a| {
        let field = a.role("textbox", "Note text");
        field.is_some_and(|node| a.h.focused().as_deref() == Some(node.key()))
    });
    app.h.focused().expect("the note's field")
}

/// Moves the caret by line, as the system's own keys do.
#[track_caller]
fn press_mac(app: &mut AppHarness, mac: &str, other: &str) {
    app.press(if cfg!(target_os = "macos") { mac } else { other });
}

/// A button of the toolbar called `bar` whose name starts with `name`.
#[track_caller]
fn click_in_bar(app: &mut AppHarness, bar: &str, name: &str) {
    let find = |a: &AppHarness| {
        let outer = a.role("toolbar", bar)?;
        a.within(&outer.info.path, "button").into_iter().find(|n| n.name().is_some_and(|n| n.starts_with(name)))
    };
    app.wait_until(name, |a| find(a).is_some_and(|node| a.hittable(&node)));
    let node = find(app).expect("the bar's button");
    app.h.click_node(&node);
    app.pump();
}

/// Whether the field keyed `key` has the caret. (`Harness::focused` names no key for a field whose
/// words hold a link.)
fn field_has_focus(app: &AppHarness, key: &str) -> bool {
    let edits = &app.state().design_pane.shell.note_edits;
    edits.iter().any(|(id, edit)| edit.focused && key.ends_with(id.as_str()))
}

/// What a rich field shows: its words, and the Markdown its marks and lists stand for.
fn field_words(app: &AppHarness, id: &str) -> Option<(String, String)> {
    let edit = app.state().design_pane.shell.note_edits.get(id)?;
    Some((edit.text.clone(), aiden_feature_design_mode::canvas_shell::text_editing::markdown_from_edit(edit)))
}

/// ts: notes and text take formatting from the bar above them: marks, a link, a list, size and colours
#[test]
fn notes_and_text_take_formatting_from_the_bar_above_them() {
    const FORMATTED: &str = "**Launch plan**\n- Draft pricing\n- Check [brief](https://example.com/brief)";
    const NOTE_BAR: &str = "Note formatting";
    const TEXT_BAR: &str = "Text formatting";
    let mut app = open_design_chat();

    // A new note: type three lines, then format them.
    let note = add_note(&mut app);
    app.type_text("Launch plan");
    app.press("Enter");
    app.type_text("Draft pricing");
    app.press("Enter");
    app.type_text("Check brief");
    app.wait_until("the note's bar", |a| a.role("toolbar", NOTE_BAR).is_some());

    // Link on the selected word opens the link field; a bare address gets https://.
    for _ in 0.."brief".len() {
        app.press("Shift+ArrowLeft");
    }
    click_in_bar(&mut app, NOTE_BAR, "Link");
    app.wait_until("the link field's focus", |a| {
        a.role("textbox", "Link address").is_some_and(|node| a.h.focused().as_deref() == Some(node.key()))
    });
    app.type_text("example.com/brief");
    app.press("Enter");
    app.wait_until("focus back in the note", |a| field_has_focus(a, &note));

    // The second and third lines become a bulleted list from the bar.
    app.press("ArrowUp");
    press_mac(&mut app, "mod+ArrowLeft", "Home");
    app.press("Shift+ArrowDown");
    press_mac(&mut app, "Shift+mod+ArrowRight", "Shift+End");
    click_in_bar(&mut app, NOTE_BAR, "Bulleted list");

    // The first line goes bold with the keyboard, and the bar shows it.
    press_mac(&mut app, "mod+ArrowUp", "Control+Home");
    press_mac(&mut app, "Shift+mod+ArrowRight", "Shift+End");
    app.press("mod+b");
    app.wait_until("Bold to be pressed", |a| a.has_state("button", "Bold", "checked"));
    app.wait_until("the saved note", |a| saved_kind(a, "note").is_some_and(|f| field(&f, "text") == Some(FORMATTED)));

    // Size and note colour apply to the whole note.
    click_in_bar(&mut app, NOTE_BAR, "Text size");
    app.click_role("menuitemradio", "Medium");
    click_in_bar(&mut app, NOTE_BAR, "Note colour");
    app.click_role("menuitemradio", "Yellow");
    app.wait_until("the saved size and colour", |a| {
        saved_kind(a, "note")
            .is_some_and(|f| field(&f, "size") == Some("medium") && field(&f, "fill") == Some("yellow"))
    });
    app.wait_until("focus still in the note", |a| field_has_focus(a, &note));
    let note_id = saved_kind(&app, "note").and_then(|f| field(&f, "id").map(str::to_owned)).expect("the note's id");
    // The marks are drawn, not written out.
    let shown = || Some(("Launch plan\nDraft pricing\nCheck brief".to_owned(), FORMATTED.to_owned()));
    assert_eq!(field_words(&app, &note_id), shown());
    app.press("Escape");

    // A text item: the bar works on all of it when nobody is editing it.
    app.press("t");
    click_on_canvas(&mut app, (60.0, 660.0));
    app.wait_until("the text field's focus", |a| {
        a.role("textbox", "Text").is_some_and(|node| a.h.focused().as_deref() == Some(node.key()))
    });
    app.type_text("Checkout");
    app.press("Escape");
    app.wait_until("the finished text", |a| frame(a, "Text: Checkout").is_some_and(|n| a.hittable(&n)));
    let text = frame(&app, "Text: Checkout").expect("the text");
    app.h.click_node(&text);
    app.pump();
    click_in_bar(&mut app, TEXT_BAR, "Italic");
    click_in_bar(&mut app, TEXT_BAR, "Text colour");
    app.click_role("menuitemradio", "Blue");
    app.wait_until("the saved text's look", |a| {
        saved_kind(a, "text")
            .is_some_and(|f| field(&f, "text") == Some("*Checkout*") && field(&f, "color") == Some("blue"))
    });
    press_mac(&mut app, "mod+ArrowRight", "End");
    app.press("Escape");

    // Comment opens a comment box on the text item.
    let text = frame(&app, "Text: Checkout").expect("the text");
    app.h.click_node(&text);
    app.pump();
    click_in_bar(&mut app, TEXT_BAR, "Comment on this text");
    app.wait_until("the comment box", |a| a.role("dialog", "New comment").is_some());
    let comment_box = app.role("dialog", "New comment").expect("the comment box");
    assert!(app.h.elements().iter().any(|e| {
        e.path.starts_with(&comment_box.info.path) && e.text.as_deref().is_some_and(|words| words.contains("Text"))
    }));
    let comment = inside(&app, &comment_box, "textbox", "Comment").expect("the comment's field");
    app.h.focus(comment.key());
    app.press("Escape");
    app.wait_until("the comment box to close", |a| a.role("dialog", "New comment").is_none());
    click_empty_canvas(&mut app);

    // After a reload the note reads back formatted, link and all.
    let text_id = saved_kind(&app, "text").and_then(|f| field(&f, "id").map(str::to_owned)).expect("the text's id");
    app.wait_until("the last save", |a| !a.state().design_pane.shell.sync.design_dirty());
    let mut app = app.relaunch();
    app.wait_until("the note again", |a| field_words(a, &note_id).is_some() && frame(a, "Text: Checkout").is_some());
    assert_eq!(field_words(&app, &note_id), shown());
    let text = frame(&app, "Text: Checkout").expect("the text");
    assert!(text.name() == Some("Text: Checkout"));
    assert_eq!(saved_kind(&app, "text").as_ref().and_then(|f| field(f, "id")), Some(text_id.as_str()));
}

fn design_page(title: &str, headline: &str, accent: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\" /><title>{title}</title></head>\
         <body><h1 style=\"color: {accent}\">{headline}</h1></body></html>"
    )
}

/// `answerNextPick` and `addFromMenu("File…")`.
#[track_caller]
fn add_file(app: &mut AppHarness, file: &std::path::Path) {
    click_tool(app, "Add");
    app.click_role("menuitem", "File…");
    app.answer_file_dialog(Some(file.to_owned()));
    let name = file.file_name().and_then(|n| n.to_str()).expect("a file name").to_owned();
    app.wait_until("the page's frame", |a| frame(a, &name).is_some());
}

const LAYERS: &str = aiden_feature_design_mode::panels::side_panel::SIDE_PANEL_LAYERS_LIST_KEY;

fn side_panel(app: &AppHarness) -> Option<Node> {
    app.role("complementary", "Side panel")
}

/// A control of the side panel.
#[track_caller]
fn click_in_panel(app: &mut AppHarness, role: &str, name: &str) {
    app.wait_until(name, |a| side_panel(a).and_then(|p| inside(a, &p, role, name)).is_some());
    let outer = side_panel(app).expect("the side panel");
    let node = inside(app, &outer, role, name).expect("the panel's control");
    app.h.click_node(&node);
    app.pump();
}

/// `fill` and Enter on a field of the side panel.
#[track_caller]
fn fill_in_panel(app: &mut AppHarness, name: &str, value: &str) {
    app.wait_until(name, |a| side_panel(a).and_then(|p| inside(a, &p, "textbox", name)).is_some());
    let outer = side_panel(app).expect("the side panel");
    let key = inside(app, &outer, "textbox", name).expect("the panel's field").key().to_owned();
    app.fill(&key, value);
    app.press("Enter");
}

#[track_caller]
fn choose_in_panel(app: &mut AppHarness, name: &str, choice: &str) {
    click_in_panel(app, "combobox", name);
    app.click_role("menuitemradio", choice);
}

/// The names in the Layers list, top to bottom.
fn layer_names(app: &AppHarness) -> Vec<String> {
    let Some(list) = app.h.by_key(LAYERS) else {
        return Vec::new();
    };
    let mut rows: Vec<Node> = app.within(&list.info.path, "button");
    rows.retain(|n| n.key().starts_with("design-layer-name-"));
    rows.sort_by(|a, b| a.info.rect[1].total_cmp(&b.info.rect[1]));
    rows.iter().filter_map(|n| n.name()).map(str::to_owned).collect()
}

#[track_caller]
fn wait_for_layers(app: &mut AppHarness, names: &[&str]) {
    app.wait_until(&format!("layers {names:?}"), |a| layer_names(a) == names);
}

#[track_caller]
fn layer_button(app: &AppHarness, name: &str) -> Node {
    let list = app.h.by_key(LAYERS).expect("the Layers list");
    inside(app, &list, "button", name).unwrap_or_else(|| panic!("{name} in the Layers list"))
}

#[track_caller]
fn click_layer_button(app: &mut AppHarness, name: &str) {
    let node = layer_button(app, name);
    app.h.click_node(&node);
    app.pump();
}

/// ts: the side panel edits the selected item, lists the page's layers to hide, lock, rename and reorder, and shows a page's code
#[test]
fn the_side_panel_edits_the_selected_item_and_lists_the_pages_layers() {
    use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
    let mut app = open_design_chat();
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    let hero = app.workspace_dir().join("design/hero.html");
    std::fs::create_dir_all(hero.parent().expect("a folder")).expect("design folder");
    std::fs::write(&hero, design_page("Hero", "Ship faster", "#3b6cf6")).expect("hero.html");

    add_file(&mut app, &hero);
    add_note(&mut app);
    app.type_text("Launch plan");
    click_empty_canvas(&mut app);

    // Scroll the page up out of the way, so there is room below it however small the window is.
    let hero_bottom = |a: &AppHarness| {
        let rect = frame(a, "hero.html").expect("the page").info.rect;
        rect[1] + rect[3] - pane(a)[1]
    };
    let resting = hero_bottom(&app);
    let height = pane(&app)[3];
    click_tool(&mut app, "Hand");
    drag_through(&mut app, &[(20.0, height - 20.0), (20.0, height - 420.0)]);
    app.wait_until("the page to scroll", |a| hero_bottom(a) < resting - 300.0);
    let top = hero_bottom(&app).round() + 24.0;
    assert!(top + 170.0 < height);
    click_tool(&mut app, "Frame");
    drag_through(&mut app, &[(60.0, top), (420.0, top + 160.0)]);
    app.press("r");
    drag_through(&mut app, &[(100.0, top + 30.0), (240.0, top + 110.0)]);
    let kinds = |a: &AppHarness| -> Vec<String> {
        let of = |f: &Value| field(f, "shape").or_else(|| field(f, "kind")).unwrap_or_default().to_owned();
        saved_frames(a).iter().map(of).collect()
    };
    app.wait_until("the saved items", |a| kinds(a) == ["file", "note", "frame", "rect"]);
    let shape = |a: &AppHarness| saved_frames(a).into_iter().find(|f| field(f, "shape") == Some("rect"));
    let number = |f: &Value, key: &str| f.get(key).and_then(Value::as_f64);

    // I opens the panel; Properties follows the selection.
    app.h.focus(CANVAS_REGION_KEY);
    app.press("i");
    app.wait_until("the side panel", |a| side_panel(a).is_some());
    assert!(app.has_state("button", "Hide side panel", "checked"));
    let rectangle = frame(&app, "Rectangle").expect("the rectangle");
    app.h.click_node(&rectangle);
    app.pump();
    app.wait_until("the rectangle's properties", |a| a.has_text("Rectangle"));
    fill_in_panel(&mut app, "Width", "300");
    fill_in_panel(&mut app, "Radius", "24");
    choose_in_panel(&mut app, "Fill", "Green");
    app.wait_until("the saved rectangle", |a| {
        shape(a).is_some_and(|f| {
            number(&f, "w") == Some(300.0) && number(&f, "radius") == Some(24.0) && field(&f, "fill") == Some("green")
        })
    });

    // An artboard takes a background and a layout guide drawn over it.
    let board = frame(&app, "Frame").expect("the artboard").info.rect;
    app.h.click_at(board[0] + 320.0, board[1] + 140.0);
    app.pump();
    app.wait_until("the artboard's properties", |a| a.has_text("Artboard"));
    choose_in_panel(&mut app, "Layout guide", "12 columns");
    choose_in_panel(&mut app, "Background", "Teal");
    app.wait_until("the saved artboard", |a| {
        saved_kind(a, "frame")
            .is_some_and(|f| field(&f, "guide") == Some("columns-12") && field(&f, "fill") == Some("teal"))
    });
    app.wait_until("the drawn guide", |a| keyed(a, "design-guide-column-") == 12);

    // Layers: front-most first, the rectangle under its artboard.
    click_in_panel(&mut app, "radio", "Layers");
    let at_rest = ["Launch plan", "hero.html", "Frame", "Rectangle"];
    let note_behind = ["hero.html", "Launch plan", "Frame", "Rectangle"];
    wait_for_layers(&mut app, &at_rest);
    let nested = app.role("list", "In Frame").expect("the artboard's own list");
    assert!(inside(&app, &nested, "button", "Rectangle").is_some());

    // ⌥↓ sends the note behind the page; dragging it onto the page's top half brings it back in front.
    let note_row = layer_button(&app, "Launch plan").key().to_owned();
    app.h.focus(&note_row);
    app.press("Alt+ArrowDown");
    wait_for_layers(&mut app, &note_behind);
    let saved_first = |a: &AppHarness| {
        saved_frames(a).iter().take(2).filter_map(|f| field(f, "kind").map(str::to_owned)).eq(["note", "file"])
    };
    app.wait_until("the saved order", saved_first);
    let from = layer_button(&app, "Launch plan").center();
    let onto = layer_button(&app, "hero.html").info.rect;
    app.h.rt.pointer_move(from.0, from.1);
    app.h.rt.pointer_down(from.0, from.1);
    app.pump();
    for step in 1..=6 {
        app.h.rt.pointer_move(from.0, from.1 + (onto[1] + 2.0 - from.1) * step as f32 / 6.0);
        app.pump();
    }
    app.wait_until("the landing line", |a| keyed(a, "design-layer-drop-") == 1);
    app.h.rt.pointer_up(from.0, onto[1] + 2.0);
    app.pump();
    wait_for_layers(&mut app, &at_rest);

    // The grip: Space picks the note up, ↓ moves it in a draft, Escape puts it back, and Enter drops a move.
    let grip = layer_button(&app, "Move Launch plan").key().to_owned();
    app.h.focus(&grip);
    app.press("Space");
    app.press("ArrowDown");
    wait_for_layers(&mut app, &note_behind);
    app.press("Escape");
    wait_for_layers(&mut app, &at_rest);
    assert_eq!(app.h.focused().as_deref(), Some(grip.as_str()));
    assert!(side_panel(&app).is_some());
    app.press("Space");
    app.press("ArrowDown");
    app.press("Enter");
    app.wait_until("the dropped order", saved_first);
    assert_eq!(app.h.focused().as_deref(), Some(grip.as_str()));
    app.press("Space");
    app.press("Home");
    app.press("Space");
    wait_for_layers(&mut app, &at_rest);

    // Hide takes a page off the canvas until Show; it stays in the list.
    click_layer_button(&mut app, "Hide hero.html");
    app.wait_until("the page to hide", |a| frame(a, "hero.html").is_none());
    app.wait_until("the saved hiding", |a| {
        saved_kind(a, "file").is_some_and(|f| f.get("hidden").and_then(Value::as_bool) == Some(true))
    });
    click_layer_button(&mut app, "Show hero.html");
    app.wait_until("the page again", |a| frame(a, "hero.html").is_some());

    // A locked rectangle can still be selected, but stays where it is and survives Delete.
    click_layer_button(&mut app, "Lock Rectangle");
    click_layer_button(&mut app, "Rectangle");
    app.wait_until("the saved lock", |a| {
        shape(a).is_some_and(|f| f.get("locked").and_then(Value::as_bool) == Some(true))
    });
    let place = |a: &AppHarness| shape(a).map(|f| (number(&f, "x"), number(&f, "y")));
    let before = place(&app);
    assert!(before.is_some());
    let rect = frame(&app, "Rectangle").expect("the rectangle").info.rect;
    let [x, y, ..] = pane(&app);
    let middle = (rect[0] + rect[2] / 2.0 - x, rect[1] + rect[3] / 2.0 - y);
    let [_, _, pane_w, pane_h] = pane(&app);
    let to = ((middle.0 + 120.0).min(pane_w - 4.0), (middle.1 + 60.0).min(pane_h - 4.0));
    drag_through(&mut app, &[middle, to]);
    let rect_id = shape(&app).and_then(|f| field(&f, "id").map(str::to_owned)).expect("the rectangle's id");
    assert!(app.state().design_pane.shell.selection.contains(&rect_id), "a locked item can be selected");
    app.h.focus(CANVAS_REGION_KEY);
    app.press("Backspace");
    app.advance_clock(1_000);
    app.wait_until("every save", |a| !a.state().design_pane.shell.sync.design_dirty());
    assert_eq!(place(&app), before);

    // A double-click renames from the list.
    let row = layer_button(&app, "Frame");
    app.h.click_node(&row);
    app.h.click_node(&row);
    app.pump();
    fill_in_panel(&mut app, "Name", "Mobile home");
    app.wait_until("the saved name", |a| {
        saved_kind(a, "frame").is_some_and(|f| field(&f, "title") == Some("Mobile home"))
    });

    // Code: the selected page's file, read only, and Copy puts it on the clipboard.
    click_layer_button(&mut app, "hero.html");
    click_in_panel(&mut app, "radio", "Code");
    app.wait_until("the page's code", |a| a.role("region", "Code").is_some() && a.has_text_containing("Ship faster"));
    click_in_panel(&mut app, "button", "Copy code");
    let source = std::fs::read_to_string(&hero).expect("hero.html");
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(source.as_str()));

    // I again closes it, and it comes back on the tab it was on.
    app.h.focus(CANVAS_REGION_KEY);
    app.press("i");
    app.wait_until("the side panel to close", |a| side_panel(a).is_none());
    app.click_button("Show side panel");
    app.wait_until("the Code tab again", |a| a.has_state("radio", "Code", "checked"));
}

#[cfg(target_os = "macos")]
fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine --release`",
        path.display()
    );
    path
}

/// Opens a frame's Download menu, picks `name` and saves it at `target`.
#[cfg(target_os = "macos")]
#[track_caller]
fn download_as(app: &mut AppHarness, frame: &str, name: &str, target: &std::path::Path) {
    app.click_button(&format!("Download {frame}"));
    app.click_role("menuitem", name);
    app.answer_file_dialog(Some(target.to_owned()));
    app.wait_until(&format!("the saved {name}"), |_| target.metadata().is_ok_and(|m| m.len() > 0));
}

/// The bar shown while presenting and what it says.
fn present_bar_says(app: &AppHarness, bar: &str, words: &str) -> bool {
    app.role("toolbar", bar).is_some_and(|bar| {
        app.h
            .elements()
            .iter()
            .any(|e| e.path.starts_with(&bar.info.path) && e.text.as_deref().is_some_and(|text| text.contains(words)))
    })
}

/// `expectPresentedAlone`: the frame's page fills the window along one side, nothing else in the
/// app draws over it, and no other item is drawn.
#[track_caller]
fn expect_presented_alone(app: &mut AppHarness, name: &str) {
    app.wait_until("the page to fill the window", |a| {
        let (width, height) = a.h.viewport();
        let cover = a.h.by_key("design-presenting").map(|n| n.info.rect);
        let Some(node) = frame(a, name) else {
            return false;
        };
        // Its title row is kept out of view, so the page is what lies below it.
        let zoom = a.state().design_pane.shell.viewport.zoom as f32;
        let title_row = aiden_design_core::app_frame::DESIGN_FRAME_HEADER_PX as f32 * zoom;
        let [x, y, w, h] = node.info.rect;
        let (y, h) = (y + title_row, h - title_row);
        let fits = x >= -1.0 && y >= -1.0 && x + w <= width + 1.0 && y + h <= height + 1.0;
        cover.is_some_and(|r| r == [0.0, 0.0, width, height])
            && fits
            && (w >= width * 0.85 || h >= height * 0.85)
            && keyed(a, "frame-node-") == 1
    });
    // Where the sidebar, the middle of the page and the Live control would be.
    let (width, height) = app.h.viewport();
    for (x, y) in [(60.0, 400.0), (width / 2.0, height / 2.0), (width * 0.45, height - 32.0)] {
        let hit = app.h.rt.element_at_with(x, y, rune::Pick::new().interactive(true));
        let hit = hit.map(|node| node.path().to_owned()).unwrap_or_default();
        assert!(hit.contains("design-presenting"), "({x}, {y}) lands on {hit}");
    }
}

/// The saved view of the canvas's first page (`savedViews`).
fn saved_view(app: &AppHarness) -> Option<Value> {
    let first = field(pages(&canvas_doc(app)?).first()?, "id")?.to_owned();
    let dir = std::fs::read_dir(app.paths().user_data.join("design-canvas-views")).ok()?;
    let files = dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json"));
    // A file holds one workspace: its chats, each with its own view.
    let chats = files.filter_map(|file| aiden_e2e::read_optional_json(&file)?.as_object().cloned());
    let mut views = chats.flat_map(|chats| chats.into_iter().map(|(_, view)| view).collect::<Vec<_>>());
    views.find_map(|view| view.get("viewports")?.get(&first).cloned())
}

/// ts: a page downloads as a PNG, a PDF and its own file, and Present walks the page and comes back
#[cfg(target_os = "macos")]
#[test]
fn a_page_downloads_in_every_format_and_present_walks_the_page_and_comes_back() {
    let mut app = open_design_chat();
    let engine = aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral();
    let engine = std::sync::Arc::new(engine);
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));
    let design = app.workspace_dir().join("design");
    let out = app.paths().user_data.join("downloads-test");
    std::fs::create_dir_all(&design).expect("design folder");
    std::fs::create_dir_all(&out).expect("downloads folder");
    let (hero, pricing) = (design.join("hero.html"), design.join("pricing.html"));
    std::fs::write(&hero, design_page("Hero", "Ship faster", "#3b6cf6")).expect("hero.html");
    std::fs::write(&pricing, design_page("Pricing", "Simple pricing", "#1f9d6b")).expect("pricing.html");

    add_file(&mut app, &hero);
    add_file(&mut app, &pricing);
    add_note(&mut app);
    app.type_text("Ship the pricing page next.");
    click_empty_canvas(&mut app);

    // Download: a 2× picture of the whole page, a PDF on A4, and the file itself.
    let png_path = out.join("hero.png");
    download_as(&mut app, "hero.html", "PNG image", &png_path);
    let png = std::fs::read(&png_path).expect("the PNG");
    assert!(png.len() > 1000);
    assert_eq!(&png[1..4], b"PNG");
    // A 1 280 px design width drawn at twice its pixels.
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().expect("a width")), 2560);

    app.click_button("Download hero.html");
    app.click_role("menuitemradio", "A4");
    app.wait_until("the saved paper", |a| {
        let frames = saved_frames(a);
        frames.iter().any(|f| field(f, "title") == Some("hero.html") && field(f, "paper") == Some("a4"))
    });
    let pdf_path = out.join("hero.pdf");
    download_as(&mut app, "hero.html", "PDF", &pdf_path);
    let pdf = String::from_utf8_lossy(&std::fs::read(&pdf_path).expect("the PDF")).into_owned();
    assert!(pdf.starts_with("%PDF-"));
    // A4 is 595 × 842 points.
    let media = pdf.split("MediaBox").nth(1).and_then(|rest| rest.split(['[', ']']).nth(1)).expect("a MediaBox");
    let sides: Vec<i64> = media.split_whitespace().filter_map(|n| n.parse::<f64>().ok()).map(|n| n as i64).collect();
    assert_eq!(sides, [0, 0, 595, 842], "{media}");

    let copy = out.join("hero-copy.html");
    download_as(&mut app, "hero.html", "Original file", &copy);
    assert_eq!(std::fs::read(&copy).expect("the copy"), std::fs::read(&hero).expect("hero.html"));

    // Present fills the window and walks the page in reading order, then gives the canvas back.
    // The view is reported 250 ms after the last move, on the app's clock, and then written.
    app.advance_clock(1_500);
    app.wait_until("the saved view", |a| saved_view(a).is_some());
    let before = saved_view(&app);
    app.click_button("Present this page");
    app.wait_until("the first slide", |a| present_bar_says(a, "Presentation", "1 of 3 · hero.html"));
    assert!(app.role("toolbar", "Canvas tools").is_none());
    expect_presented_alone(&mut app, "hero.html");
    assert!(frame(&app, "pricing.html").is_none());
    app.press("ArrowRight");
    app.wait_until("the second slide", |a| present_bar_says(a, "Presentation", "2 of 3 · pricing.html"));
    app.press("End");
    app.wait_until("the last slide", |a| present_bar_says(a, "Presentation", "3 of 3 · Note"));
    assert!(app.is_disabled("button", "Next frame"));
    app.press("Escape");
    app.wait_until("the canvas again", |a| {
        a.role("toolbar", "Presentation").is_none() && a.role("toolbar", "Canvas tools").is_some()
    });
    // Views are written at most once a second, so a moved view would be on disk by now.
    app.advance_clock(1_500);
    let moved = app.try_wait_until(1_500, &|a| saved_view(a) != before);
    assert!(!moved, "{:?} was {before:?}", saved_view(&app));

    // Open full window shows one page alone, taking input, until Close.
    app.click_button("Open hero.html in a full window");
    app.wait_until("the full window", |a| present_bar_says(a, "Full window", "hero.html"));
    assert!(app.state().design_pane.shell.entered.is_some(), "the page takes input");
    expect_presented_alone(&mut app, "hero.html (entered)");
    app.click_button("Close full window");
    app.wait_until("the canvas with all its items", |a| {
        a.role("toolbar", "Full window").is_none() && keyed(a, "frame-node-") == 3
    });
}

/// A real browser page, as `page_` writes it.
fn styled_page(title: &str, headline: &str, accent: &str) -> String {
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
fn tweakable_page(headline: &str) -> String {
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
const TUNABLE_PAGE: &str = r##"<!doctype html>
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
fn gradient_png() -> Vec<u8> {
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
fn open_live_design() -> (AppHarness, std::path::PathBuf) {
    let mut app = open_design_chat();
    use_real_engine(&mut app);
    let folder = app.workspace_dir().join("design");
    std::fs::create_dir_all(&folder).expect("design folder");
    (app, folder)
}

/// The saved id of the frame titled `title`.
#[track_caller]
fn frame_id(app: &mut AppHarness, title: &str) -> String {
    let find = |a: &AppHarness| {
        let frames = saved_frames(a);
        frames.iter().find(|f| field(f, "title") == Some(title)).and_then(|f| field(f, "id")).map(str::to_owned)
    };
    app.wait_until(&format!("the saved {title}"), |a| find(a).is_some());
    find(app).expect("the frame's id")
}

/// Adds a page and waits for the words in its heading.
#[track_caller]
fn add_live_page(app: &mut AppHarness, file: &std::path::Path, heading: &str) -> String {
    add_file(app, file);
    let id = frame_id(app, file.file_name().and_then(|n| n.to_str()).expect("a file name"));
    wait_page_text(app, &id, "h1", heading, 30);
    id
}

#[track_caller]
fn click_zoom(app: &mut AppHarness, name: &str) {
    click_in_bar(app, "Zoom", name);
}

/// `zoomPercent`.
#[track_caller]
fn zoom_percent(app: &AppHarness) -> u32 {
    let reset = app
        .all("button")
        .into_iter()
        .find_map(|node| node.name()?.strip_prefix("Zoom ")?.strip_suffix("%, reset to 100%")?.parse().ok());
    reset.expect("the zoom")
}

/// `zoomToFrame`.
#[track_caller]
fn zoom_to_frame(app: &mut AppHarness, title: &str) {
    click_zoom(app, "Fit to screen");
    click_title(app, title);
    app.press("Shift+2");
    app.wait_until("the page up close", |a| zoom_percent(a) >= 25);
}

/// Clicks a frame on its title, clear of its page.
#[track_caller]
fn click_title(app: &mut AppHarness, title: &str) {
    let id = frame_id(app, title);
    app.click_key(&format!("frame-title-{id}"));
}

/// Where the frame's page is drawn (`iframe.boundingBox()`).
fn page_box(app: &AppHarness, id: &str) -> Option<[f32; 4]> {
    app.h.by_key(&format!("file-frame-{id}-iframe-wrapper")).map(|node| node.info.rect)
}

/// The page's own answer, as a string.
fn page_says(app: &AppHarness, id: &str, expression: &str) -> Option<String> {
    page_eval(app, id, expression)?.as_str().map(str::to_owned)
}

#[track_caller]
fn wait_page_says(app: &mut AppHarness, id: &str, expression: &str, want: &str) {
    poll_until(app, 15, &format!("{expression} to be {want}"), |a| {
        page_says(a, id, expression).as_deref() == Some(want)
    });
}

fn style_of(selector: &str, property: &str) -> String {
    format!("getComputedStyle(document.querySelector({selector:?})).getPropertyValue({property:?}).trim()")
}

/// An attribute of the page's root, empty when it has none.
fn root_attribute(name: &str) -> String {
    format!("document.documentElement.getAttribute({name:?}) ?? ''")
}

/// Whether the entered page takes the keyboard (`tabindex`).
fn takes_keys(app: &AppHarness, id: &str) -> bool {
    app.state().design_pane.shell.file_nodes.get(id).and_then(|n| n.iframe()).is_some_and(|f| f.tab_index == 0)
}

/// Double-clicks the lower part of the page, as a person enters it, clear of the title that renames.
#[track_caller]
fn enter_page(app: &mut AppHarness, id: &str) {
    let [x, y, w, h] = page_box(app, id).expect("the page");
    app.h.click_at(x + w / 2.0, y + h * 0.8);
    app.h.click_at(x + w / 2.0, y + h * 0.8);
    app.wait_until("the page to take the keyboard", |a| takes_keys(a, id));
}

/// `dblclickInPage`: the middle of `selector`'s element, where the page is drawn.
#[track_caller]
fn double_click_in_page(app: &mut AppHarness, id: &str, selector: &str) {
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
fn saved_comments(app: &AppHarness) -> Vec<Value> {
    canvas_doc(app).and_then(|doc| doc.get("comments").and_then(Value::as_array).cloned()).unwrap_or_default()
}

/// Whether the node or anything in it shows `words`.
fn says(app: &AppHarness, outer: &Node, words: &str) -> bool {
    app.h.elements().iter().any(|e| {
        e.path.starts_with(&outer.info.path)
            && [&e.text, &e.label].into_iter().flatten().any(|text| text.contains(words))
    })
}

/// Clicks `role` `name` in the dialog or region found by `outer`.
#[track_caller]
fn click_inside(app: &mut AppHarness, outer: (&str, &str), role: &str, name: &str) {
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
fn open_tweaks(app: &mut AppHarness, title: &str) {
    click_title(app, title);
    app.h.focus(aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY);
    app.press("i");
    click_in_panel(app, "radio", "Tweaks");
}

#[track_caller]
fn focus_in_panel(app: &mut AppHarness, role: &str, name: &str) {
    app.wait_until(name, |a| side_panel(a).and_then(|p| inside(a, &p, role, name)).is_some());
    let outer = side_panel(app).expect("the side panel");
    let key = inside(app, &outer, role, name).expect("the control").key().to_owned();
    app.h.focus(&key);
}

/// The saved tweaks of the first frame, sorted by name.
fn saved_tweaks(app: &AppHarness) -> Option<Vec<(String, String)>> {
    let frames = saved_frames(app);
    let tweaks = frames.first()?.get("tweaks")?.as_object()?;
    let mut all: Vec<_> =
        tweaks.iter().map(|(k, v)| (k.to_string(), v.as_str().unwrap_or_default().to_owned())).collect();
    all.sort();
    Some(all)
}

fn pairs(of: &[(&str, &str)]) -> Option<Vec<(String, String)>> {
    Some(of.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
}

/// Every frame's place on the canvas, by title (`framePositions`).
fn frame_positions(app: &AppHarness) -> std::collections::BTreeMap<String, (i64, i64)> {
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

/// ts: the design canvas keeps notes and workspace pages across a reload, follows edits on disk and stops live pages when zoomed out
#[cfg(target_os = "macos")]
#[test]
fn the_design_canvas_keeps_notes_and_pages_follows_edits_and_stops_pages_when_zoomed_out() {
    on_big_stack(keeps_notes_and_pages);
}

#[cfg(target_os = "macos")]
fn keeps_notes_and_pages() {
    const NOTE_TEXT: &str = "Hero: a bigger headline and a softer call to action.";
    let (mut app, design) = open_live_design();
    let (hero, pricing, swatch) = (design.join("hero.html"), design.join("pricing.html"), design.join("swatch.png"));
    std::fs::write(&hero, styled_page("Hero", "Ship faster", "#3b6cf6")).expect("hero.html");
    std::fs::write(&pricing, styled_page("Pricing", "Simple pricing for every team", "#1f9d6b")).expect("pricing");
    std::fs::write(&swatch, gradient_png()).expect("swatch.png");

    // A note takes the focus as soon as it is added, ready for typing.
    add_note(&mut app);
    app.type_text(NOTE_TEXT);
    click_tool(&mut app, "Add");
    app.click_role("menuitem", "Group");
    app.wait_until("the group", |a| frame(a, "Group").is_some());

    // Workspace pages come in through the Open dialog and run live.
    let hero_id = add_live_page(&mut app, &hero, "Ship faster");
    let pricing_id = add_live_page(&mut app, &pricing, "Simple pricing for every team");
    click_tool(&mut app, "Add");
    app.click_role("menuitem", "Image…");
    app.answer_file_dialog(Some(swatch));
    app.wait_until("the picture", |a| {
        let picture = frame(a, "swatch.png").and_then(|n| inside(a, &n, "img", "swatch.png"));
        picture.is_some_and(|n| n.key().starts_with("image-") && !n.key().ends_with("-skeleton"))
    });

    // Fitting the selected page brings it up close, live, as the one selected frame.
    zoom_to_frame(&mut app, "hero.html");
    poll_until(&mut app, 15, "the live page", |a| page_text(a, &hero_id, "h1").is_some());
    assert_eq!(app.state().design_pane.shell.selection.len(), 1);
    click_tool(&mut app, "Add");
    app.wait_until("the Add menu", |a| a.role("menuitem", "Group").is_some());
    app.press("Escape");
    app.wait_until("the Add menu to close", |a| a.role("menuitem", "Group").is_none());

    // Everything is saved, then comes back where it was after a reload.
    app.wait_until("the saved canvas", |a| {
        let mut kinds: Vec<_> = saved_frames(a).iter().filter_map(|f| field(f, "kind").map(str::to_owned)).collect();
        kinds.sort();
        let zoom = saved_view(a).and_then(|v| v.get("zoom").and_then(Value::as_f64));
        kinds == ["file", "file", "group", "image", "note"]
            && saved_kind(a, "note").is_some_and(|f| field(&f, "text") == Some(NOTE_TEXT))
            && zoom.is_some_and(|zoom| zoom >= 0.25)
    });
    let before = frame_positions(&app);
    assert_eq!(
        before.keys().map(String::as_str).collect::<Vec<_>>(),
        ["Group", "Note", "hero.html", "pricing.html", "swatch.png"]
    );
    app.wait_until("the last save", |a| !a.state().design_pane.shell.sync.design_dirty());
    let mut app = app.relaunch();
    use_real_engine(&mut app);
    app.wait_until("the page's frame again", |a| frame(a, "hero.html").is_some());
    app.wait_until("every frame in its place", |a| frame_positions(a) == before);
    let note = saved_kind(&app, "note").and_then(|f| field(&f, "id").map(str::to_owned)).expect("the note");
    assert_eq!(field_words(&app, &note).map(|words| words.0).as_deref(), Some(NOTE_TEXT));
    wait_page_text(&mut app, &hero_id, "h1", "Ship faster", 30);

    // An edit on disk reaches the live page within two seconds.
    std::fs::write(&hero, styled_page("Hero", "Ship calmer", "#3b6cf6")).expect("save hero.html");
    wait_page_text(&mut app, &hero_id, "h1", "Ship calmer", 2);

    // Double-clicking a page enters it; a click outside leaves.
    enter_page(&mut app, &hero_id);
    click_empty_canvas(&mut app);
    app.wait_until("the page left", |a| !takes_keys(a, &hero_id));

    // A page removed from disk says so and offers to remove its frame.
    zoom_to_frame(&mut app, "pricing.html");
    poll_until(&mut app, 15, "the pricing page", |a| page_text(a, &pricing_id, "h1").is_some());
    std::fs::remove_file(&pricing).expect("remove pricing.html");
    poll_until(&mut app, 10, "File not found", |a| {
        frame(a, "pricing.html").is_some_and(|n| says(a, &n, "File not found"))
    });
    let gone = frame(&app, "pricing.html").expect("the pricing frame");
    assert!(inside(&app, &gone, "button", "Remove frame").is_some());

    // The same canvas at 1000 px, with the sidebar collapsed to give it room.
    app.resize((1000.0, 900.0));
    app.click_button("Hide sidebar");
    zoom_to_frame(&mut app, "hero.html");
    poll_until(&mut app, 15, "the live page", |a| page_box(a, &hero_id).is_some());
    enter_page(&mut app, &hero_id);
    click_empty_canvas(&mut app);
    app.click_button("Show sidebar");
    app.resize((1440.0, 900.0));

    // Zoomed out to 20 % or less, no page runs live: each shows its snapshot.
    while zoom_percent(&app) > 20 {
        click_zoom(&mut app, "Zoom out");
    }
    app.wait_until("no live page", |a| {
        a.state().design_pane.shell.file_nodes.values().all(|n| n.iframe().is_none()) && page_box(a, &hero_id).is_none()
    });
    assert!(frame(&app, "hero.html").is_some());

    // A frame is renamed from its title: double-click, type, Return.
    click_zoom(&mut app, "Fit to screen");
    click_title(&mut app, "Note");
    app.press("Shift+2");
    app.wait_until("the note up close", |a| zoom_percent(a) >= 100);
    let title = app.h.by_key(&format!("frame-title-{note}")).expect("the note's title");
    app.h.click_node(&title);
    app.h.click_node(&title);
    app.wait_until("the name field's focus", |a| {
        a.role("textbox", "Frame name").is_some_and(|n| a.h.focused().as_deref() == Some(n.key()))
    });
    let name = app.role("textbox", "Frame name").expect("the name field").key().to_owned();
    app.fill(&name, "Ideas");
    app.press("Enter");
    app.wait_until("the new name", |a| frame(a, "Ideas").is_some() && a.role("textbox", "Frame name").is_none());
    click_zoom(&mut app, "Fit to screen");

    // Pages: the picker adds an empty page and shows it; each page keeps its own frames.
    wait_for_picker(&mut app, "Page 1");
    app.click_button("Page: Page 1");
    app.click_role("menuitem", "New page");
    wait_for_picker(&mut app, "Page 2");
    assert!(frame(&app, "hero.html").is_none());
    app.wait_until("the empty page", |a| a.has_text("Ask Aiden to design something, or add a note."));
    add_note(&mut app);
    app.type_text("Second page");
    app.click_button("Page: Page 2");
    app.click_role("menuitemradio", "Page 1, This chat");
    wait_for_picker(&mut app, "Page 1");
    app.wait_until("the first page's frames", |a| frame(a, "hero.html").is_some());
    assert!(frame(&app, "Note").is_none());
    app.advance_clock(1_500);
    app.wait_until("both saved pages", |a| {
        let Some(doc) = canvas_doc(a) else { return false };
        let names: Vec<_> = pages(&doc).iter().filter_map(|p| field(p, "name").map(str::to_owned)).collect();
        let second = pages(&doc).get(1).and_then(|p| field(p, "id").map(str::to_owned));
        let frames = saved_frames(a);
        let on_second: Vec<_> = frames
            .iter()
            .filter(|f| second.is_some() && field(f, "pageId").map(str::to_owned) == second)
            .filter_map(|f| field(f, "text"))
            .collect();
        doc.get("version").and_then(Value::as_f64) == Some(3.0)
            && names == ["Page 1", "Page 2"]
            && page_on_screen(a) == field(&pages(&doc)[0], "id").map(str::to_owned)
            && frames.iter().any(|f| field(f, "title") == Some("Ideas"))
            && on_second == ["Second page"]
    });
}

/// The page the chat's saved view shows (`savedViews`).
fn page_on_screen(app: &AppHarness) -> Option<String> {
    let dir = std::fs::read_dir(app.paths().user_data.join("design-canvas-views")).ok()?;
    let files = dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json"));
    let chats = files.filter_map(|file| aiden_e2e::read_optional_json(&file)?.as_object().cloned());
    let mut shown = chats.flat_map(|chats| chats.into_iter().map(|(_, view)| view).collect::<Vec<_>>());
    shown.find_map(|view| field(&view, "pageId").map(str::to_owned))
}

/// Whether the fake model was sent this text (`modelSaw`).
fn model_saw(app: &AppHarness, text: &str) -> bool {
    app.provider.requests().iter().any(|request| format!("{:?}", request.body).contains(text))
}

/// ts: a comment on a page's element goes to Aiden with the next send and resolves after the page changes
#[cfg(target_os = "macos")]
#[test]
fn a_comment_on_a_pages_element_goes_to_aiden_and_resolves_after_the_page_changes() {
    on_big_stack(a_comment_goes_to_aiden);
}

#[cfg(target_os = "macos")]
fn a_comment_goes_to_aiden() {
    const WORDS: &str = "Make the headline bigger and warmer";
    const NEW: (&str, &str) = ("dialog", "New comment");
    const TRAY: (&str, &str) = ("region", "Design comments for Aiden");
    let comment_state = |a: &AppHarness| saved_comments(a).first().and_then(|c| field(c, "state").map(str::to_owned));
    let (mut app, design) = open_live_design();
    let hero = design.join("hero.html");
    std::fs::write(&hero, styled_page("Hero", "Ship faster", "#3b6cf6")).expect("hero.html");
    let id = add_live_page(&mut app, &hero, "Ship faster");
    zoom_to_frame(&mut app, "hero.html");
    click_empty_canvas(&mut app);

    // The comment tool; a click on the headline picks it inside the live page.
    app.click_button("Comment");
    wait_for_tool(&mut app, "Comment");
    poll_until(&mut app, 15, "the live page", |a| page_text(a, &id, "h1").is_some());
    let [x, y, w, _] = page_box(&app, &id).expect("the page");
    let scale = w / 1280.0;
    app.h.click_at(x + 140.0 * scale, y + 165.0 * scale);
    app.wait_until("the picked headline", |a| {
        a.role(NEW.0, NEW.1).is_some_and(|b| says(a, &b, "hero.html › h1 \"Ship faster\""))
    });
    assert!(app.has_state("checkbox", "Send to Aiden", "checked"));
    let comment_field = |a: &AppHarness| {
        let outer = a.role(NEW.0, NEW.1).expect("the comment box");
        inside(a, &outer, "textbox", "Comment").expect("the comment's field").key().to_owned()
    };
    let key = comment_field(&app);
    app.fill(&key, WORDS);
    app.press("Enter");
    app.wait_until("the box to close", |a| a.role(NEW.0, NEW.1).is_none());

    let pin = "Comment 1 on hero.html › h1 \"Ship faster\"";
    app.wait_until("the pin", |a| a.button(pin).is_some());
    app.wait_until("the tray", |a| a.role(TRAY.0, TRAY.1).is_some_and(|t| says(a, &t, "1 comment for Aiden")));
    click_inside(&mut app, TRAY, "button", "1 comment for Aiden");
    app.wait_until("the note in the tray", |a| a.role(TRAY.0, TRAY.1).is_some_and(|t| says(a, &t, WORDS)));
    app.wait_until("the saved comment", |a| {
        let saved = saved_comments(a);
        let [only] = saved.as_slice() else { return false };
        let anchor = only.get("anchor");
        field(only, "note") == Some(WORDS)
            && field(only, "state") == Some("open")
            && only.get("queued").and_then(Value::as_bool) == Some(true)
            && anchor.and_then(|a| field(a, "tag")) == Some("h1")
            && anchor.and_then(|a| field(a, "text")) == Some("Ship faster")
    });

    // Send gives Aiden the comments block; the comment turns sent and leaves the tray.
    click_inside(&mut app, TRAY, "button", "Send");
    app.wait_until("the comments block", |a| model_saw(a, "attached-design-comments"));
    assert!(model_saw(&app, WORDS));
    assert!(model_saw(&app, "Change only these elements unless told otherwise"));
    app.wait_until("the tray to go", |a| a.role(TRAY.0, TRAY.1).is_none());
    app.wait_until("the sent pin", |a| a.button(&format!("{pin}, sent to Aiden")).is_some());
    app.wait_until("the saved send", |a| comment_state(a).as_deref() == Some("sent"));

    // Aiden's edit reloads the page; the headline is still there, so the comment resolves.
    std::fs::write(&hero, styled_page("Hero", "Ship faster", "#c2410c")).expect("save hero.html");
    poll_until(&mut app, 10, "the resolved comment", |a| comment_state(a).as_deref() == Some("resolved"));
    app.wait_until("the pin to go", |a| a.starting_with("button", "Comment 1 on ").is_none());

    // All comments lists it under Resolved, and it can be opened and reopened.
    let canvas = design_canvas(&app).expect("the canvas");
    let all = inside(&app, &canvas, "button", "All comments").expect("All comments");
    app.h.click_node(&all);
    app.pump();
    let panel = ("dialog", "All comments");
    click_inside(&mut app, panel, "radio", "Resolved");
    app.wait_until("the resolved row", |a| a.role(panel.0, panel.1).is_some_and(|p| says(a, &p, WORDS)));
    let row = |a: &AppHarness| {
        let outer = a.role(panel.0, panel.1)?;
        a.within(&outer.info.path, "button").into_iter().find(|n| n.name().is_some_and(|n| n.contains(WORDS)))
    };
    app.wait_until("the row to press", |a| row(a).is_some_and(|n| a.hittable(&n)));
    let node = row(&app).expect("the row");
    app.h.click_node(&node);
    let opened = ("dialog", "Comment");
    app.wait_until("the opened comment", |a| a.role(opened.0, opened.1).is_some_and(|d| says(a, &d, "Resolved")));
    click_inside(&mut app, opened, "button", "Reopen");
    app.wait_until("the reopened comment", |a| comment_state(a).as_deref() == Some("open"));

    // A free pin on the canvas, with a mark drawn, kept as a plain comment.
    app.press("Escape");
    app.wait_until("the comment to close", |a| a.role(opened.0, opened.1).is_none());
    click_zoom(&mut app, "Fit to screen");
    click_zoom(&mut app, "Zoom out");
    click_zoom(&mut app, "Zoom out");
    let height = pane(&app)[3];
    let spot = (90.0, height - 150.0);
    click_on_canvas(&mut app, spot);
    app.wait_until("the free pin's box", |a| a.role(NEW.0, NEW.1).is_some_and(|b| says(a, &b, "Canvas")));
    click_inside(&mut app, NEW, "button", "Draw marks");
    let around = |dx: f32, dy: f32| (spot.0 + dx, spot.1 + dy);
    drag_through(&mut app, &[around(-40.0, -40.0), around(30.0, -70.0), around(100.0, -40.0)]);
    click_inside(&mut app, NEW, "checkbox", "Send to Aiden");
    let key = comment_field(&app);
    app.fill(&key, "Room for a testimonial here");
    click_inside(&mut app, NEW, "button", "Save");
    app.wait_until("both saved comments", |a| saved_comments(a).len() == 2);
    let free = saved_comments(&app).into_iter().find(|c| field(c, "note") == Some("Room for a testimonial here"));
    let marks = free.as_ref().and_then(|c| c.get("marks")).and_then(Value::as_array).map(|marks| marks.len());
    assert_eq!(marks, Some(1), "{free:?}");
    assert!(app.role(TRAY.0, TRAY.1).is_none());
}

/// ts: the Tweaks tab shows a page dark and changes the page's own controls, kept on the frame and not in its file
#[cfg(target_os = "macos")]
#[test]
fn the_tweaks_tab_shows_a_page_dark_and_changes_its_own_controls() {
    on_big_stack(tweaks_change_a_page);
}

#[cfg(target_os = "macos")]
fn tweaks_change_a_page() {
    let (mut app, design) = open_live_design();
    let file = design.join("tweaks.html");
    let original = tweakable_page("Ship faster");
    std::fs::write(&file, &original).expect("tweaks.html");
    let id = add_live_page(&mut app, &file, "Ship faster");
    let (theme, density) = (root_attribute("data-theme"), root_attribute("data-density"));
    let promo = "getComputedStyle(document.querySelector('.promo')).display";
    let button_fill = style_of("a.cta", "background-color");
    let background = style_of("body", "background-color");

    open_tweaks(&mut app, "tweaks.html");
    app.wait_until("the page's controls", |a| {
        side_panel(a).and_then(|p| inside(a, &p, "switch", "Promo banner")).is_some()
    });

    // Dark: the page's own dark look, through data-theme on its root.
    click_in_panel(&mut app, "switch", "Dark");
    wait_page_says(&mut app, &id, &theme, "dark");
    wait_page_says(&mut app, &id, &background, "rgb(22, 23, 26)");
    app.wait_until("the saved dark look", |a| saved_frames(a)[0].get("dark").and_then(Value::as_bool) == Some(true));

    // The page's declared controls.
    click_in_panel(&mut app, "radio", "compact");
    wait_page_says(&mut app, &id, &density, "compact");
    click_in_panel(&mut app, "switch", "Promo banner");
    wait_page_says(&mut app, &id, promo, "none");
    // A second pick lands too, after the first has redrawn the well.
    fill_in_panel(&mut app, "Accent", "#30a46c");
    wait_page_says(&mut app, &id, &button_fill, "rgb(48, 164, 108)");
    fill_in_panel(&mut app, "Accent", "#e5484d");
    wait_page_says(&mut app, &id, &button_fill, "rgb(229, 72, 77)");
    focus_in_panel(&mut app, "slider", "Corners");
    app.press("ArrowRight");
    app.press("ArrowRight");
    wait_page_says(&mut app, &id, &style_of("a.cta", "border-top-left-radius"), "12px");
    let want =
        pairs(&[("--accent", "#e5484d"), ("--radius", "12px"), ("data-density", "compact"), ("data-promo", "false")]);
    app.wait_until("the saved tweaks", |a| saved_tweaks(a) == want);
    assert_eq!(std::fs::read_to_string(&file).expect("tweaks.html"), original);

    // A change on disk reloads the page, and it comes back dark and tweaked.
    std::fs::write(&file, tweakable_page("Ship sooner")).expect("save tweaks.html");
    wait_page_text(&mut app, &id, "h1", "Ship sooner", 15);
    wait_page_says(&mut app, &id, &theme, "dark");
    wait_page_says(&mut app, &id, &density, "compact");
    wait_page_says(&mut app, &id, promo, "none");

    // Reset puts back what the file says; Dark stays until it is switched off.
    click_in_panel(&mut app, "button", "Reset tweaks");
    poll_until(&mut app, 15, "the file's own density", |a| {
        page_says(a, &id, &density).is_some_and(|now| now != "compact")
    });
    wait_page_says(&mut app, &id, promo, "block");
    app.wait_until("no saved tweaks", |a| saved_frames(a)[0].get("tweaks").is_none());
    assert_eq!(page_says(&app, &id, &theme).as_deref(), Some("dark"));
    click_in_panel(&mut app, "switch", "Dark");
    poll_until(&mut app, 15, "the light look", |a| page_says(a, &id, &theme).is_some_and(|now| now != "dark"));
    wait_page_says(&mut app, &id, &background, "rgb(251, 250, 247)");
}

/// ts: the Tweaks panel folds a component's controls, saves versions, makes them the page's defaults and floats over an entered page
#[cfg(target_os = "macos")]
#[test]
fn the_tweaks_panel_folds_saves_versions_makes_defaults_and_floats() {
    on_big_stack(tweaks_versions_and_defaults);
}

#[cfg(target_os = "macos")]
fn tweaks_versions_and_defaults() {
    let (mut app, design) = open_live_design();
    let file = design.join("picker.html");
    std::fs::write(&file, TUNABLE_PAGE).expect("picker.html");
    let on_disk = || std::fs::read_to_string(&file).expect("picker.html");
    let id = add_live_page(&mut app, &file, "Pick a time");
    let radius = style_of(".card", "border-top-left-radius");
    let in_panel =
        |a: &AppHarness, role: &str, name: &str| side_panel(a).and_then(|p| inside(a, &p, role, name)).is_some();
    open_tweaks(&mut app, "picker.html");

    // A typed value, between the slider's steps.
    fill_in_panel(&mut app, "Corners value", "14");
    wait_page_says(&mut app, &id, &radius, "14px");
    // The pad: two values at once, here from the keyboard.
    focus_in_panel(&mut app, "slider", "Shadow");
    app.press("Shift+ArrowRight");
    wait_page_says(&mut app, &id, &style_of(".card", "--shadow-y"), "18px");
    // Words, into the page's marked element.
    fill_in_panel(&mut app, "Headline", "Pick a slot");
    wait_page_text(&mut app, &id, "h1", "Pick a slot", 15);
    // The page's own button.
    click_in_panel(&mut app, "button", "Replay animation");
    wait_page_says(&mut app, &id, "document.body.dataset.replays ?? ''", "1");

    // A folder folds away.
    click_in_panel(&mut app, "button", "Shape");
    app.wait_until("the folded folder", |a| !in_panel(a, "slider", "Corners"));
    click_in_panel(&mut app, "button", "Shape");
    app.wait_until("the open folder", |a| in_panel(a, "slider", "Corners"));

    // Save this look as V2; V1 is the file as it is.
    click_in_panel(&mut app, "button", "Save version");
    app.wait_until("the saved version", |a| {
        let frames = saved_frames(a);
        let versions = frames[0].get("tweakVersions").and_then(Value::as_array);
        versions.is_some_and(|all| all.iter().filter_map(|v| field(v, "name")).eq(["V2"]))
    });
    app.wait_until("nothing new to save", |a| a.is_disabled("button", "Save version"));
    click_in_panel(&mut app, "button", "V1");
    wait_page_text(&mut app, &id, "h1", "Pick a time", 15);
    wait_page_says(&mut app, &id, &radius, "8px");
    click_in_panel(&mut app, "button", "V2");
    wait_page_text(&mut app, &id, "h1", "Pick a slot", 15);
    wait_page_says(&mut app, &id, &radius, "14px");
    assert_eq!(on_disk(), TUNABLE_PAGE);

    // Make default writes the values into the file, and the frame lets them go.
    click_in_panel(&mut app, "button", "Make default");
    app.wait_until("the toast", |a| a.has_text("Made these the page's defaults."));
    app.wait_until("no saved tweaks", |a| saved_frames(a)[0].get("tweaks").is_none());
    let baked = on_disk();
    assert!(baked.contains("--radius: 14px;"), "{baked}");
    assert!(baked.contains("<h1 data-aiden-text=\"headline\">Pick a slot</h1>"), "{baked}");
    wait_page_text(&mut app, &id, "h1", "Pick a slot", 15);
    wait_page_says(&mut app, &id, &radius, "14px");
    // Undo puts the file back, and the frame keeps the values again.
    app.click_role("button", "Undo");
    poll_until(&mut app, 15, "the file as it was", |_| on_disk() == TUNABLE_PAGE);
    let want = pairs(&[("--radius", "14px"), ("--shadow-y", "18px"), ("data-headline", "Pick a slot")]);
    app.wait_until("the frame's values again", |a| saved_tweaks(a) == want);
    app.wait_for_toasts_to_clear();

    // Inside the page, its controls float over the canvas when the side panel isn't showing them.
    app.click_button("Hide side panel");
    poll_until(&mut app, 15, "the page put back", |a| page_text(a, &id, "h1").is_some());
    enter_page(&mut app, &id);
    const FLOAT: (&str, &str) = ("region", "Tweaks");
    let dark_shown = |a: &AppHarness| {
        a.role(FLOAT.0, FLOAT.1).and_then(|f| inside(a, &f, "switch", "Dark")).is_some_and(|n| a.hittable(&n))
    };
    app.wait_until("the floating controls", dark_shown);
    click_inside(&mut app, FLOAT, "switch", "Dark");
    wait_page_says(&mut app, &id, &root_attribute("data-theme"), "dark");
    click_inside(&mut app, FLOAT, "button", "Tweaks");
    app.wait_until("the folded controls", |a| !dark_shown(a));
    click_inside(&mut app, FLOAT, "button", "Tweaks");
    app.wait_until("the controls again", dark_shown);
    app.press("Escape");
    poll_until(&mut app, 15, "the float to go", |a| a.role(FLOAT.0, FLOAT.1).is_none());

    // Show all lays out each version as its own page, in a new group.
    click_title(&mut app, "picker.html");
    app.h.focus(aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY);
    app.press("i");
    click_in_panel(&mut app, "button", "Show all");
    app.wait_until("the group", |a| saved_kind(a, "group").is_some());
    let frames = saved_frames(&app);
    let group = saved_kind(&app, "group").and_then(|g| field(&g, "id").map(str::to_owned)).expect("the group");
    let titles: Vec<_> =
        frames.iter().filter(|f| field(f, "groupId") == Some(&group)).filter_map(|f| field(f, "title")).collect();
    assert_eq!(titles, ["picker.html · V1", "picker.html · V2"]);
    // Zoomed out to show them all, each copy is an image named after it (its picture, or the
    // loading shape with the same name when the fit leaves pages too small to run).
    for title in ["picker.html · V1", "picker.html · V2"] {
        poll_until(&mut app, 30, title, |a| frame(a, title).and_then(|n| inside(a, &n, "img", title)).is_some());
    }
}

/// ts: words edited inside a page are written into its file and ⌘Z puts them back; a formatting change goes to Aiden
#[cfg(target_os = "macos")]
#[test]
fn words_edited_inside_a_page_are_written_into_its_file_and_undo_puts_them_back() {
    on_big_stack(words_edited_inside_a_page);
}

#[cfg(target_os = "macos")]
fn words_edited_inside_a_page() {
    const BAR: &str = "Page text formatting";
    let editing =
        |selector: &str| format!("document.querySelector({selector:?}).getAttribute('contenteditable') ?? ''");
    let (mut app, design) = open_live_design();
    let hero = design.join("hero.html");
    let original = styled_page("Hero", "Ship faster", "#3b6cf6");
    std::fs::write(&hero, &original).expect("hero.html");
    let on_disk = || std::fs::read_to_string(&hero).expect("hero.html");
    let id = add_live_page(&mut app, &hero, "Ship faster");
    enter_page(&mut app, &id);

    // A double-click inside the entered page edits that heading's words.
    double_click_in_page(&mut app, &id, "h1");
    wait_page_says(&mut app, &id, &editing("h1"), "true");
    app.wait_until("the bar", |a| a.role("toolbar", BAR).is_some());
    app.wait_until("the heading's style", |a| {
        a.role("toolbar", BAR).and_then(|bar| inside(a, &bar, "button", "Text style: Heading 1")).is_some()
    });
    app.press("mod+a");
    app.type_text("Ship sooner");
    wait_page_text(&mut app, &id, "h1", "Ship sooner", 15);
    app.press("Enter");
    let sooner = original.replace("Ship faster", "Ship sooner");
    poll_until(&mut app, 15, "the written words", |_| on_disk() == sooner);
    wait_page_text(&mut app, &id, "h1", "Ship sooner", 15);
    app.wait_until("the bar to go", |a| a.role("toolbar", BAR).is_none());

    // ⌘Z on the canvas writes the old words back.
    click_empty_canvas(&mut app);
    app.press("mod+z");
    poll_until(&mut app, 15, "the old words", |_| on_disk() == original);
    wait_page_text(&mut app, &id, "h1", "Ship faster", 15);

    // Bold is formatting, so it is queued for Aiden as a comment on that element and the file stays as it is.
    enter_page(&mut app, &id);
    double_click_in_page(&mut app, &id, "main p");
    wait_page_says(&mut app, &id, &editing("main p"), "true");
    app.press("mod+a");
    click_in_bar(&mut app, BAR, "Bold");
    wait_page_says(&mut app, &id, "String(document.querySelectorAll('main p b, main p strong').length)", "1");
    click_in_bar(&mut app, BAR, "Done");
    app.wait_until("the queued comment", |a| {
        let saved = saved_comments(a);
        let [only] = saved.as_slice() else { return false };
        only.get("queued").and_then(Value::as_bool) == Some(true)
            && only.get("anchor").and_then(|anchor| field(anchor, "tag")) == Some("p")
    });
    let queued = saved_comments(&app).remove(0);
    let note = field(&queued, "note").expect("the comment's words");
    assert!(note.contains("Make it:"), "{note}");
    assert!(["<b>", "<strong>"].iter().any(|tag| note.contains(&format!("{tag}Plan, build and ship"))), "{note}");
    assert_eq!(on_disk(), original);

    // Esc throws an edit away.
    double_click_in_page(&mut app, &id, "h1");
    wait_page_says(&mut app, &id, &editing("h1"), "true");
    app.press("mod+a");
    app.type_text("Never mind");
    wait_page_text(&mut app, &id, "h1", "Never mind", 15);
    app.press("Escape");
    wait_page_text(&mut app, &id, "h1", "Ship faster", 15);
    assert!(!app.try_wait_until(500, &|_| on_disk() != original), "{}", on_disk());
}
