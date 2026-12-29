//! What `canvas_read` tells the model beyond the frames (`snapshot` and `isLive` in
//! `createDesignTurnTools`, `main/services/llm-client.ts`).

use aiden_json::Object;

use super::*;

/// Runs a turn and gives its results.
fn ask(app: &mut AppHarness, prompt: &str, calls: Vec<(&str, Object)>) -> String {
    let scenario = scripted(app, prompt, calls, "Done.");
    app.send(prompt);
    app.wait_until("the turn to end", |a| scenario.state().completed && a.state().turns.live.is_empty());
    assert_eq!(scenario.state().error, None);
    results_text(&scenario)
}

fn picture() -> Vec<(&'static str, Object)> {
    let mut asked = Object::new();
    asked.insert("snapshot", Value::Bool(true));
    vec![("canvas_read", asked)]
}

/// The pictures in the newest chat request, as data URLs.
fn pictures(app: &AppHarness) -> Vec<String> {
    let requests = app.provider.requests();
    let chat = requests.iter().rev().find(|request| request.url.ends_with("/chat/completions")).expect("a request");
    let messages = chat.body.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    let parts = messages.iter().filter_map(|message| message.get("content").and_then(Value::as_array)).flatten();
    parts.filter_map(|part| part.get("image_url")?.get("url")?.as_str()).map(str::to_owned).collect()
}

/// rust-only: `snapshot: true` shows the model the canvas the person sees, and says so when the
/// canvas is not on screen
#[test]
fn canvas_read_shows_the_model_the_canvas_on_screen() {
    let mut app = open_design_chat();
    let note = args(&[("kind", "note"), ("title", "Hero"), ("text", "A bigger headline")]);
    ask(&mut app, "Picture test: add a note.", vec![("canvas_place_frame", note)]);
    app.wait_until("the note", |a| frame(a, "Hero").is_some());

    let seen = ask(&mut app, "Picture test: look at the canvas.", picture());
    assert!(seen.contains(r#"\"snapshot\":\"attached\""#), "{seen}");
    let shown = pictures(&app);
    let [shown] = shown.as_slice() else { panic!("{} pictures", shown.len()) };
    let png = shown.strip_prefix("data:image/png;base64,").expect("a PNG");
    let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, png).expect("base64");
    let drawn = image::load_from_memory(&bytes).expect("a picture").to_rgba8();
    let canvas = design_canvas(&app).expect("the canvas").info.rect;
    let (ratio, wanted) = (f64::from(drawn.width()) / f64::from(drawn.height()), canvas[2] / canvas[3]);
    assert!((ratio - f64::from(wanted)).abs() < 0.02, "{ratio} for {canvas:?}");
    let first = *drawn.get_pixel(0, 0);
    assert!(drawn.pixels().any(|pixel| *pixel != first), "the note is drawn");

    // Stacked behind the chat, the canvas is not on screen.
    app.resize((640.0, 900.0));
    app.wait_until("the chat alone", |a| design_canvas(a).is_none());
    let unseen = ask(&mut app, "Picture test: look once more.", picture());
    assert!(unseen.contains(r#"\"snapshot\":\"unavailable\""#), "{unseen}");
    assert!(unseen.contains("The canvas is not on screen right now."), "{unseen}");
}

/// rust-only: a page only a chat that is gone used is nobody's, so Aiden may delete it
#[test]
fn a_page_of_a_chat_that_is_gone_is_nobody_s() {
    let mut app = open_design_chat();
    let add = vec![("canvas_page", args(&[("action", "add"), ("name", "Old ideas")]))];
    ask(&mut app, "Pages test: add a page.", add);
    let named = |doc: &Value| pages(doc).into_iter().find(|page| field(page, "name") == Some("Old ideas"));
    app.wait_until("the page", |a| canvas_doc(a).as_ref().and_then(named).is_some());

    // Another chat's claim, left by an app that could not take it off.
    let mut doc = canvas_doc(&app).expect("saved canvas");
    let page = field(&named(&doc).expect("the page"), "id").expect("its id").to_owned();
    let claims = doc.as_object_mut().and_then(|doc| doc.get_mut("chatPages")).and_then(Value::as_object_mut);
    claims.expect("the claims").insert("chat-that-is-gone", Value::from(page.as_str()));
    let folder = app.paths().user_data.join("design-canvases");
    let mut files = std::fs::read_dir(folder).expect("the canvases").flatten().map(|entry| entry.path());
    let file = files.find(|path| path.extension().is_some_and(|e| e == "json")).expect("the saved canvas");
    std::fs::write(file, aiden_json::to_string(&doc)).expect("write the canvas");

    let delete = vec![("canvas_page", args(&[("action", "delete"), ("page", "Old ideas")]))];
    let deleted = ask(&mut app, "Pages test: delete the old page.", delete);
    assert!(!deleted.contains("other chat"), "{deleted}");
    app.wait_until("the page to go", |a| canvas_doc(a).is_some_and(|doc| named(&doc).is_none()));
}
