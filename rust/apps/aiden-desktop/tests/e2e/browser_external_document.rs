//! Rust-only e2e (no TS spec twin): a chat file link's "Open in system browser" goes through
//! `resolveExternalWorkspaceDocument` (`browser:open-file-external`), as
//! `main/services/browser/external-document.test.ts` specifies: a workspace HTML file opens by its
//! real path, a symlink that escapes the workspace is refused with the resolver's message.

use aiden_e2e::{AppHarness, Options, ToolScenario};

fn context_click_link(app: &mut AppHarness, name: &str) {
    let link = app.role("link", name).unwrap_or_else(|| panic!("link {name}"));
    let (x, y) = link.center();
    app.h.rt.secondary_down(x, y);
    app.h.rt.secondary_up(x, y);
    app.h.rt.frame(0.0);
    app.pump();
}

#[test]
fn a_chat_file_link_opens_in_the_system_browser_only_through_the_workspace_document_resolver() {
    let mut app = AppHarness::launch(Options::default().with_workspace("prompt-lab"));
    // The workspace as configured (on macOS under the `/var` symlink); the resolver opens real paths.
    let workspace = app.workspace_dir().to_path_buf();
    let real_workspace = std::fs::canonicalize(&workspace).expect("workspace folder");
    std::fs::create_dir_all(workspace.join("thermostat")).unwrap();
    std::fs::write(workspace.join("thermostat").join("index.html"), "<h1>hi</h1>").unwrap();
    let outside = workspace.parent().unwrap().join("outside.html");
    std::fs::write(&outside, "<h1>outside</h1>").unwrap();
    std::os::unix::fs::symlink(&outside, workspace.join("escape.html")).unwrap();

    app.finish_lm_studio_onboarding();
    let prompt = "File link scenario: share the page.";
    let page = format!("file://{}", workspace.join("thermostat/index.html").display());
    let escape = format!("file://{}", workspace.join("escape.html").display());
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![],
            final_text: format!("Open [the page]({page}) or [the escape]({escape})."),
        })
        .expect("enqueue file link reply");
    app.send(prompt);
    app.wait_until("the page link", |a| a.role("link", "the page").is_some());
    assert_eq!(scenario.state().error, None);
    app.advance_clock(1000);

    context_click_link(&mut app, "the page");
    app.wait_until("file link menu", |a| a.role("menuitem", "Open in system browser").is_some());
    app.click_role("menuitem", "Open in system browser");
    app.wait_until("page opened", |a| !a.opener.requests().is_empty());
    assert_eq!(
        app.opener.requests(),
        vec![aiden_core::OpenRequest::Path(real_workspace.join("thermostat").join("index.html"))]
    );

    context_click_link(&mut app, "the escape");
    app.wait_until("file link menu", |a| a.role("menuitem", "Open in system browser").is_some());
    app.click_role("menuitem", "Open in system browser");
    app.wait_until("refusal toast", |a| a.has_text_containing("Aiden can only open files inside this workspace."));
    assert_eq!(app.opener.requests().len(), 1, "the escaping link is never handed to the system");
}
