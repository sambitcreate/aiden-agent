//! What a design turn tells the model about the canvas on its own (`canvasStatusLine`,
//! `createWrittenPageInspector` and `enteredCanvasTools` in `main/services/llm-client.ts`).

use aiden_json::Object;

use super::*;

const NOTED: &str = "Design canvas when this was noted: ";

/// Every chat request so far, as text.
fn asked(app: &AppHarness) -> Vec<String> {
    let requests = app.provider.requests();
    let chats = requests.iter().filter(|request| request.url.ends_with("/chat/completions"));
    chats.map(|request| aiden_json::to_string(&request.body)).collect()
}

/// The requests of the turn that starts with `prompt`: the scenario's own, in order.
fn turn_of(app: &mut AppHarness, prompt: &str, calls: Vec<(&str, Object)>) -> (Vec<String>, String) {
    let scenario = scripted(app, prompt, calls, "Done.");
    app.send(prompt);
    wait_for_turn(app, &scenario);
    let requests = asked(app).into_iter().filter(|request| request.contains(prompt)).collect();
    (requests, results_text(&scenario))
}

/// The canvas lines in the chat's history. A request shows its model the latest one.
fn noted(app: &AppHarness) -> usize {
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    let entries = app.state().services.sessions.branch_values(&chat_id).expect("the chat's history");
    entries.iter().filter(|entry| aiden_json::to_string(entry).contains(NOTED)).count()
}

/// Waits for the scenario's last reply; a page may be drawn on the way.
#[track_caller]
fn wait_for_turn(app: &mut AppHarness, scenario: &aiden_e2e::ToolScenarioHandle) {
    crate::design_live_styles::helpers::poll_until(app, 60, "the turn to end", |a| {
        scenario.state().completed && a.state().turns.live.is_empty()
    });
    assert_eq!(scenario.state().error, None);
}

fn note(title: &str) -> (&'static str, Object) {
    ("canvas_place_frame", args(&[("kind", "note"), ("title", title), ("text", "A bigger headline")]))
}

/// rust-only: the canvas line goes out with a turn's first request when it changed, with the
/// person's selection, and once a turn
#[test]
fn a_design_turn_starts_with_what_is_on_the_canvas() {
    let mut app = open_design_chat();
    let read = || vec![("canvas_read", Object::new())];
    let (first, _) = turn_of(&mut app, "Notes test: put a note there.", vec![note("Hero")]);
    assert_eq!(first.len(), 2, "one tool call, then the reply");
    for request in &first {
        assert_eq!(request.matches(NOTED).count(), 1, "{request}");
        assert!(request.contains(&format!("{NOTED}The canvas is empty.")), "{request}");
    }
    app.wait_until("the note", |a| frame(a, "Hero").is_some());
    assert_eq!(noted(&app), 1);
    click_empty_canvas(&mut app);

    let (second, _) = turn_of(&mut app, "Notes test: read it.", read());
    assert!(second[0].contains(&format!("{NOTED}The canvas has 1 frame, 0 open comments.")), "{}", second[0]);
    assert_eq!(noted(&app), 2);
    // Nothing changed: the history already says it.
    let (third, _) = turn_of(&mut app, "Notes test: read it again.", read());
    assert!(third[0].contains(&format!("{NOTED}The canvas has 1 frame, 0 open comments.")), "{}", third[0]);
    assert_eq!(noted(&app), 2);

    let hero = frame(&app, "Hero").expect("the note");
    app.h.click_node(&hero);
    app.pump();
    let (fourth, _) = turn_of(&mut app, "Notes test: make this shorter.", read());
    assert!(fourth[0].contains("The person has selected "), "{}", fourth[0]);
    assert_eq!(noted(&app), 3, "said once in a turn");
}

/// rust-only: a chat hears of its own comments only; the canvas is the workspace's
#[test]
fn the_canvas_line_counts_the_chats_own_comments() {
    let mut app = open_design_chat();
    click_empty_canvas(&mut app);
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
    click_in_bar(&mut app, "Text formatting", "Comment on this text");
    app.wait_until("the comment box", |a| a.role("dialog", "New comment").is_some());
    let comment_box = app.role("dialog", "New comment").expect("the comment box");
    let comment = inside(&app, &comment_box, "textbox", "Comment").expect("the comment's field");
    app.fill(comment.key(), "Say Pay now");
    app.press("Enter");
    let saved = |a: &AppHarness| {
        let doc = canvas_doc(a);
        doc.and_then(|doc| doc.get("comments").and_then(Value::as_array).cloned()).unwrap_or_default()
    };
    app.wait_until("the saved comment", |a| saved(a).len() == 1);
    assert_eq!(field(&saved(&app)[0], "state"), Some("open"));

    app.click_button("New Agent");
    choose_workspace(&mut app, WORKSPACE_NAME);
    send_first_message(&mut app, "Sketch the pricing table");
    type_slash_command(&mut app, "/design");
    wait_for_picker(&mut app, "Sketch the pricing table");
    let (asked, _) = turn_of(&mut app, "Notes test: look around.", vec![("canvas_read", Object::new())]);
    assert!(asked[0].contains("1 frame, 0 open comments."), "{}", asked[0]);
    assert_eq!(field(&saved(&app)[0], "state"), Some("open"));
}

/// rust-only: design mode comes on in the middle of a turn
#[test]
fn a_turn_that_enters_design_mode_hears_of_the_canvas_from_then_on() {
    let mut app = launched();
    choose_workspace(&mut app, WORKSPACE_NAME);
    send_first_message(&mut app, "Design the Northwind landing page");
    let prompt = "Notes test: lay out two directions.";
    let reason = "Comparing two directions is easier side by side.";
    let calls = vec![("design_mode", args(&[("action", "enter"), ("reason", reason)])), ("canvas_read", Object::new())];
    let scenario = scripted(&app, prompt, calls, "The canvas is open.");
    app.send(prompt);
    let card = "Aiden asks to open design mode";
    app.wait_until("the card", |a| a.role("group", card).is_some());
    app.click_button("Enter design mode");
    wait_for_turn(&mut app, &scenario);
    let requests: Vec<String> = asked(&app).into_iter().filter(|request| request.contains(prompt)).collect();
    assert_eq!(requests.len(), 4, "the tool is loaded, then two calls and the reply");
    for request in &requests[..2] {
        assert!(!request.contains(NOTED), "{request}");
    }
    for request in &requests[2..] {
        assert_eq!(request.matches(NOTED).count(), 1, "{request}");
    }
}

/// rust-only: the offer to draft a DESIGN.md is made once
#[test]
fn an_app_without_a_design_md_is_offered_one_once() {
    const OFFER: &str = "Before you design in it, ask the person once with ask_user_question";
    let mut app = open_design_chat();
    let folder = app.workspace_dir();
    std::fs::create_dir_all(folder.join("src")).expect("the app's folder");
    std::fs::write(
        folder.join("package.json"),
        r#"{"name":"shop","scripts":{"dev":"vite"},"devDependencies":{"vite":"8.0.0"}}"#,
    )
    .expect("package.json");
    std::fs::write(folder.join("index.html"), "<!doctype html><title>Shop</title>").expect("index.html");
    let (first, _) = turn_of(&mut app, "Notes test: look around.", vec![("canvas_read", Object::new())]);
    assert_eq!(first[0].matches(OFFER).count(), 1, "{}", first[0]);
    let (second, _) = turn_of(&mut app, "Notes test: look again.", vec![("canvas_read", Object::new())]);
    assert!(!second[0].contains(OFFER), "{}", second[0]);
    assert!(second[0].contains("No DESIGN.md for"), "{}", second[0]);
}

/// rust-only: a design page Aiden writes is drawn, and the next request says what is wrong with
/// it; canvas_inspect says the same when asked
#[cfg(target_os = "macos")]
#[test]
fn a_design_page_is_checked_after_each_write() {
    on_big_stack(checks_each_written_page);
}

#[cfg(target_os = "macos")]
fn checks_each_written_page() {
    const CHECKED: &str = "Checked the page you just wrote";
    let (mut app, _) = open_live_design();
    let broken = r#"<!doctype html><html><head><title>Hero</title><link rel="stylesheet" href="gone.css"></head>
<body><h1>Ship faster</h1><script>
throw new Error("no such price");
</script></body></html>"#;
    let whole = "<!doctype html><html><head><title>Hero</title></head><body><h1>Ship faster</h1></body></html>";
    let write = |page: &str| ("write_file", args(&[("path", "design/hero.html"), ("content", page)]));
    let place = args(&[("kind", "file"), ("title", "Hero"), ("path", "design/hero.html")]);
    let (requests, _) = turn_of(
        &mut app,
        "Notes test: draw the hero.",
        vec![write(whole), ("canvas_place_frame", place), write(broken), write(whole)],
    );
    let [_, unplaced, placed, checked, clean] = requests.as_slice() else { panic!("{} requests", requests.len()) };
    assert!(!unplaced.contains(CHECKED), "no frame shows it yet: {unplaced}");
    assert!(!placed.contains(CHECKED), "{placed}");
    assert_eq!(checked.matches(CHECKED).count(), 1, "{checked}");
    assert!(checked.contains("did not load: there is no such file in the workspace"), "{checked}");
    assert!(checked.contains("gone.css"), "{checked}");
    assert!(checked.contains("A script failed on line 3"), "{checked}");
    assert!(checked.contains("no such price"), "{checked}");
    assert!(clean.contains("no problems found") && !clean.contains("A script failed"), "{clean}");

    // The tool draws the same page when Aiden asks.
    let (_, before) = turn_of(&mut app, "Notes test: write it badly.", vec![write(broken)]);
    assert!(!before.contains("gone.css"), "the write itself says nothing: {before}");
    let id = frame_id(&mut app, "Hero");
    let inspect = vec![("canvas_inspect", args(&[("frameId", &id)]))];
    let (_, seen) = turn_of(&mut app, "Notes test: check the hero.", inspect);
    assert!(seen.contains("gone.css") && seen.contains("no such price"), "{seen}");
}
