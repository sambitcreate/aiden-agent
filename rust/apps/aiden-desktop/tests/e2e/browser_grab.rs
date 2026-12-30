//! port-of: renderer/components/composer-browser-grab.test.tsx
//!
//! Its Edit-in-Fork case runs here in the real app (the other composer cases are in
//! `features/composer/tests/parity/composer_browser_grab.rs`). The rest is Rust-only (the
//! Electron app grabs through `webContents` and has no e2e twin): Element Grab runs the TS in-page
//! runtime (`main/services/browser/grab-runtime`) in the bundled CEF engine's isolated world. The
//! toolbar's Grab element button starts it, a real click on a loopback page picks an element,
//! the composer shows its chip, and the sent message saves `grabbedElements` and gives the model
//! the `<attached-browser-elements>` context (`startGrab` → `runGrabLoop` → `sanitizeRawGrabPayload`
//! → `browserElementGrabDelivery` → `onSend(…, { grabbedElements })`).

use aiden_e2e::{AppHarness, Options};

#[cfg(target_os = "macos")]
fn bundled_browser_engine() -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
    assert!(
        path.is_file(),
        "the real browser engine is missing at {}: run `cargo xtask build-browser-engine`",
        path.display()
    );
    path
}

#[cfg(target_os = "macos")]
/// A loopback page with one hero section at a fixed place.
fn spawn_page_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = [0u8; 2048];
            drop(stream.read(&mut buf));
            let body = "<!doctype html><title>Grab fixture</title><body style='margin:0'><main>\
                <section class='hero' style='position:absolute;left:20px;top:20px;width:320px;height:140px;\
                background:#eef'><h1 style='margin:0;font-size:20px'>Hero</h1></section></main></body>";
            drop(stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            ));
        }
    });
    port
}

#[cfg(target_os = "macos")]
fn page_title(app: &AppHarness, tab_id: &str) -> String {
    let value = app.h.state().services.browser.engine().interact(
        tab_id,
        "evaluate",
        serde_json::json!({ "expression": "document.title" }),
    );
    value.ok().and_then(|v| v.get("value").and_then(serde_json::Value::as_str).map(str::to_owned)).unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn tab_grabbing(app: &AppHarness, tab_id: &str) -> bool {
    let ws = app.h.state().active_browser_workspace_id();
    app.h.state().services.browser.get_state(&ws).tabs.iter().any(|t| t.id == tab_id && t.grabbing == Some(true))
}

fn saved_user_messages(user_data: &std::path::Path) -> Vec<serde_json::Value> {
    let Ok(raw) = std::fs::read_to_string(user_data.join("chats").join("index.json")) else {
        return Vec::new();
    };
    let metas: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap_or_default();
    metas
        .iter()
        .filter_map(|m| m.get("id").and_then(serde_json::Value::as_str))
        .filter_map(|id| std::fs::read_to_string(user_data.join("chats").join(format!("{id}.json"))).ok())
        .filter_map(|body| serde_json::from_str::<serde_json::Value>(&body).ok())
        .flat_map(|chat| chat.get("messages").and_then(serde_json::Value::as_array).cloned().unwrap_or_default())
        .filter(|m| m.get("role").and_then(serde_json::Value::as_str) == Some("user"))
        .collect()
}

#[cfg(target_os = "macos")]
#[test]
fn grab_element_picks_a_real_page_element_into_the_composer_and_the_message_carries_it() {
    let port = spawn_page_server();
    let url = format!("http://127.0.0.1:{port}/");
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let engine = std::sync::Arc::new(
        aiden_browser::engine::SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral(),
    );
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(engine));

    // Open the page from the Browser launcher, as a person does.
    let launch_url = url.clone();
    app.h.update(move |s, tx| {
        s.browser.launcher_url = rune::TextEdit::new(&launch_url);
        s.browser_open_from_launcher(tx);
    });
    let tab_id = app.h.state().visible_browser_active_tab().expect("the opened tab").id;
    assert!(
        app.try_wait_until(30_000, &|a| page_title(a, &tab_id) == "Grab fixture"),
        "the real engine loads the loopback page"
    );

    // The toolbar starts Element Grab; the tab reports grabbing once the runtime takes clicks.
    app.click_button("Grab element");
    app.wait_until("grabbing starts", |a| tab_grabbing(a, &tab_id));
    assert!(app.button("Stop grabbing").is_some(), "the toolbar offers to stop");
    // The runtime lives in Aiden's isolated world, never the page's own globals.
    let page_sees_runtime = app.h.state().services.browser.engine().interact(
        &tab_id,
        "evaluate",
        serde_json::json!({ "expression": "typeof window.__aidenGrabStart" }),
    );
    assert_eq!(
        page_sees_runtime.ok().and_then(|v| v.get("value").cloned()),
        Some(serde_json::json!("undefined")),
        "the page cannot reach the grab runtime"
    );

    // A real (trusted) click on the hero section picks it.
    app.h
        .state()
        .services
        .browser
        .engine()
        .interact(&tab_id, "click", serde_json::json!({ "x": 180, "y": 120 }))
        .expect("click the page");
    app.wait_until("the grabbed element reaches the composer", |a| !a.h.state().composer.grabbed_elements.is_empty());
    app.wait_until("grabbing stops after the pick", |a| !tab_grabbing(a, &tab_id));

    let element = app.h.state().composer.grabbed_elements[0].clone();
    assert_eq!(element.tag_name, "section");
    assert!(element.selector.contains("hero"), "selector names the section: {}", element.selector);
    assert_eq!(element.page_url, url);
    assert_eq!(element.page_title.as_deref(), Some("Grab fixture"));
    assert!(element.html_snippet.contains("Hero"), "{}", element.html_snippet);
    let label = element.label.clone();
    assert!(app.has_text_containing(&format!("Added {label} to this message.")), "the composer says what it added");
    // The chip is in the composer's list with its own inspect and remove controls.
    assert!(app.button(&format!("Inspect browser element {label}")).is_some(), "the chip is shown");
    assert!(app.button(&format!("Remove {label}")).is_some(), "the chip can be removed");
    assert!(app.button("Grab element").is_some(), "the toolbar is back to Grab element");

    // An empty-text send is allowed and the message keeps the element.
    let user_data = app.paths().user_data.clone();
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("the user message is saved with its element", |_| {
        saved_user_messages(&user_data).iter().any(|m| {
            m.get("grabbedElements").and_then(serde_json::Value::as_array).is_some_and(|els| {
                els.iter().any(|e| e.get("id").and_then(serde_json::Value::as_str) == Some(&element.id))
            })
        })
    });
    assert!(app.h.state().composer.grabbed_elements.is_empty(), "the chip clears on send");
    app.wait_until("the model hears the element", |a| {
        a.provider.requests().iter().any(|r| {
            let body = aiden_json::to_string(&r.body);
            body.contains("<attached-browser-elements>") && body.contains("Grab fixture")
        })
    });
}

const ONE_PIXEL_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

/// `makeCapture({ id, label, selector, componentName })` with its 1px thumbnail.
fn capture(
    id: &str,
    label: &str,
    selector: &str,
    component: &str,
) -> aiden_shared::browser_element_grab::GrabbedElementCapture {
    let element = aiden_json::json!([{
        "version": 1,
        "id": id,
        "label": label,
        "framework": "react",
        "componentName": component,
        "tagName": "section",
        "selector": selector,
        "htmlSnippet": "<section class=\"hero\"><h1>Hero</h1></section>",
        "boundingBox": { "x": 10, "y": 20, "width": 640, "height": 240 },
        "pageUrl": "http://localhost:3000/",
        "capturedAt": 1_700_000_000_000_i64,
    }]);
    let element = aiden_shared::browser_element_grab::parse_grabbed_elements(
        Some(&element),
        aiden_shared::browser_element_grab::GrabbedElementsParseMode::Stored,
    )
    .expect("a valid element")
    .expect("one element")
    .remove(0);
    aiden_shared::browser_element_grab::GrabbedElementCapture {
        element,
        thumbnail: Some(aiden_shared::browser_element_grab::GrabbedElementThumbnail {
            data: ONE_PIXEL_PNG_B64.to_owned(),
            mime_type: "image/png".to_owned(),
            width: 320,
            height: 120,
        }),
        keep_active: None,
    }
}

/// `deliverGrab(capture)`: the workspace's mounted composer takes it.
fn deliver_grab(app: &mut AppHarness, capture: aiden_shared::browser_element_grab::GrabbedElementCapture) {
    app.h.update(move |s, tx| {
        assert!(aiden_desktop::browser_grab::deliver(s, &capture, tx), "the composer takes the grab");
    });
    app.pump();
}

fn chip_ids(app: &AppHarness) -> Vec<String> {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && e.role == "listitem")
        .filter_map(|e| e.key)
        .filter_map(|k| {
            k.rsplit('/').next().and_then(|last| last.strip_prefix("grabbed-element-chip-")).map(str::to_owned)
        })
        .collect()
}

fn thumb_id(id: &str) -> String {
    aiden_shared::browser_element_grab::grabbed_element_thumbnail_id(id).expect("thumbnail id")
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git").arg("-C").arg(dir).args(args).status().expect("git should run");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn bar_button(app: &AppHarness, name: &str) -> Option<aiden_e2e::Node> {
    let bar = app.role("group", "Composer workspace bar")?;
    app.within(&bar.info.path, "button").into_iter().find(|n| n.name() == Some(name))
}

fn radio_in(app: &AppHarness, group: &str, prefix: &str) -> Option<aiden_e2e::Node> {
    let g = app.role("radiogroup", group)?;
    app.within(&g.info.path, "radio").into_iter().find(|n| n.name().is_some_and(|name| name.starts_with(prefix)))
}

fn click_node(app: &mut AppHarness, what: &str, find: impl Fn(&AppHarness) -> Option<aiden_e2e::Node>) {
    app.wait_until(what, |a| find(a).is_some_and(|n| a.hittable(&n)));
    let node = find(app).expect(what);
    app.h.click_node(&node);
    app.pump();
}

fn texts_under(app: &AppHarness, key: &str) -> String {
    let Some(node) = app.h.by_key(key) else { return String::new() };
    let prefix = format!("{}/", node.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|n| n.path == node.info.path || n.path.starts_with(&prefix))
        .filter_map(|n| n.text.or(n.label))
        .collect::<Vec<_>>()
        .join(" ")
}

/// port-of: renderer/components/composer-browser-grab.test.tsx (its last case needs chat switching,
/// Edit in fork and a cancelled worktree send, which only the app has). The Rust app starts a
/// worktree send only from a new draft, so the cancelled-worktree restore runs in a draft composer
/// rather than the forked chat's; every chip and thumbnail assertion is kept.
/// ts: Edit-in-Fork seeds and cancelled-worktree restore repopulate grabbed chips and thumbnails
#[test]
fn edit_in_fork_seeds_and_cancelled_worktree_restore_repopulate_grabbed_chips_and_thumbnails() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    let status = std::process::Command::new("git").args(["init", "-b", "main"]).arg(&ws).status().expect("git init");
    assert!(status.success());
    git(
        &ws,
        &["-c", "user.email=e2e@example.com", "-c", "user.name=Aiden E2E", "commit", "--allow-empty", "-m", "init"],
    );
    app.resize((1280.0, 800.0));
    app.h.update(|s, _| {
        s.workspace_folder.cached_branch = None;
        s.sync();
    });
    app.finish_lm_studio_onboarding();
    let user_data = app.paths().user_data.clone();

    // A chat whose second prompt carries a grabbed element and its thumbnail.
    app.send("Plan the landing page");
    app.wait_until("first reply", |a| a.has_text_containing(aiden_e2e::E2E_ASSISTANT_RESPONSE));
    deliver_grab(&mut app, capture("el-fork", "<LandingHeroClient />", "main > section.hero", "LandingHeroClient"));
    app.send("Fix the hero padding");
    app.wait_until("the grabbed prompt is saved", |_| {
        saved_user_messages(&user_data).iter().any(|m| m.get("grabbedElements").is_some())
    });
    app.wait_until("both replies settle", |a| {
        a.state().turns.live.is_empty()
            && a.all("button").into_iter().filter(|n| n.name() == Some("Edit in fork")).count() == 2
    });

    // Edit in fork seeds the prompt, its grabbed element and the linked thumbnail.
    let edit_buttons: Vec<_> = app.all("button").into_iter().filter(|n| n.name() == Some("Edit in fork")).collect();
    let second_edit_key = edit_buttons[1].info.key.clone().expect("second Edit in fork key");
    let source_id = app.state().open_chat_id().expect("the source chat").to_owned();
    app.h.focus(&second_edit_key);
    app.h.press("Space");
    app.pump();
    app.wait_until("the fork opens", |a| a.state().open_chat_id().is_some_and(|id| id != source_id));
    let fork_id = app.state().open_chat_id().expect("the fork").to_owned();
    assert_eq!(app.state().composer.edit.text, "Fix the hero padding");
    assert!(chip_ids(&app).contains(&"el-fork".to_owned()), "forked chip mounts");
    assert!(app.state().composer.attachments.iter().any(|a| a.id == thumb_id("el-fork")));

    // Switching away to another chat and returning: the seeded grabbed thumbnail persists in memory.
    app.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: source_id.clone() }));
    app.pump();
    assert!(!chip_ids(&app).contains(&"el-fork".to_owned()), "the chip stays with its own chat");
    let back = fork_id.clone();
    app.h.update(move |s, _| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: back }));
    app.pump();
    assert!(chip_ids(&app).contains(&"el-fork".to_owned()), "forked chip persists after chat switch");

    // Sending confirms the forked thumbnail (survived chat switch) is attached with its element.
    app.click_button("Send message");
    let fork_file = user_data.join("chats").join(format!("{fork_id}.json"));
    let fork_prompt = || -> Option<serde_json::Value> {
        let chat: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&fork_file).ok()?).ok()?;
        chat["messages"].as_array()?.iter().find(|m| m["content"] == "Fix the hero padding").cloned()
    };
    app.wait_until("the forked prompt is saved", |_| fork_prompt().is_some());
    let sent = fork_prompt().expect("the forked send");
    let ids: Vec<String> = sent["attachments"]
        .as_array()
        .expect("attachments")
        .iter()
        .filter_map(|a| a.get("id").and_then(serde_json::Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(ids, vec![thumb_id("el-fork")]);
    assert_eq!(sent["grabbedElements"][0]["id"], "el-fork");

    // Restore unsent message (cancelled worktree send) into the mounted composer.
    app.click_button("New chat in Aiden E2E workspace");
    app.pump();
    deliver_grab(&mut app, capture("el-worktree", "<Footer />", "footer", "Footer"));
    app.h.update(|s, tx| {
        use aiden_composer_core::{review_comments::ReviewComment, text_quotes};
        use aiden_desktop::composer::chips::{Recipient, add_quote, add_review_comment};
        let draft = s.composer_chat_id();
        let comment = ReviewComment::on_file("rc", "footer.css", "footer {}", 1, 1, "Make it stick");
        assert!(add_review_comment(s, Recipient::Chat(&draft), comment, tx));
        let source = text_quotes::QuoteSource::File { path: "docs/footer.md".to_owned() };
        let quote = text_quotes::TextQuoteInput { source, text: "The footer stays in view.".to_owned() };
        assert!(add_quote(s, Recipient::Chat(&draft), quote, tx));
    });
    click_node(&mut app, "the main branch button", |a| bar_button(a, "main"));
    click_node(&mut app, "the New worktree radio", |a| radio_in(a, "Work in", "New worktree"));
    {
        use aiden_desktop::worktree_send::{BRANCH_NAME_INPUT_KEY, BRANCH_NAME_ROW_KEY};
        app.click_key(BRANCH_NAME_ROW_KEY);
        app.wait_until("the Branch name textbox", |a| a.h.by_key(BRANCH_NAME_INPUT_KEY).is_some());
        app.h.focus(BRANCH_NAME_INPUT_KEY);
        // `main` is checked out here, so Git refuses it and the send waits for a decision.
        app.type_text("main");
        app.press("Enter");
        app.wait_until("the Branch name row shows the name", |a| texts_under(a, BRANCH_NAME_ROW_KEY).contains("main"));
    }
    app.press("Escape");
    app.send("Keep footer sticky");
    app.wait_until("the failure card", |a| a.h.by_key(aiden_desktop::worktree_send::SEND_FAILURE_KEY).is_some());
    assert!(chip_ids(&app).is_empty(), "the chip went with the send");
    assert!(app.state().composer.chips.is_empty(), "the comment and the quote went with it");
    app.click_button("Cancel");
    assert_eq!(app.state().composer.edit.text, "Keep footer sticky");
    assert!(chip_ids(&app).contains(&"el-worktree".to_owned()));
    let chips = &app.state().composer.chips;
    assert_eq!((chips.review_comments.len(), chips.quotes.len()), (1, 1));
    assert!(app.state().composer.attachments.iter().any(|a| a.id == thumb_id("el-worktree")));
}
