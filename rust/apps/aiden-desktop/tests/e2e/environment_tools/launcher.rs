//! The New tab page (`renderer/components/workspace-tool-launcher.tsx`) through the running app:
//! every tool, why one cannot open, and Quick View.

use aiden_desktop::environment_ui::launcher::{LAUNCHER_MORE_KEY, LAUNCHER_QUICK_VIEW_KEY};
use aiden_desktop::environment_ui::{EnvironmentTab, QUICK_VIEW_SURFACE_KEY};
use aiden_e2e::{AppHarness, Options};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

const FOLDER_REASON: &str = "Choose a folder and enable workspace access";

fn launch(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 900.0));
    app
}

fn open_launcher(app: &mut AppHarness) {
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("the launcher", |a| a.h.by_key("environment-new-tab-panel").is_some());
}

fn tools(app: &AppHarness) -> Vec<String> {
    let page = app.h.by_key("environment-new-tab-panel").expect("launcher");
    app.within(&page.info.path, "button").iter().filter_map(|b| b.name().map(str::to_owned)).collect()
}

fn disabled(app: &AppHarness, tool: &str) -> bool {
    let node = app.h.by_key(&format!("env-launch-{tool}")).expect("the tool");
    let name = node.name().expect("its name").to_owned();
    app.is_disabled("button", &name)
}

#[test]
fn the_new_tab_page_offers_every_tool() {
    let mut app = launch(Options::default().with_workspace("Aiden E2E workspace"));
    open_launcher(&mut app);
    let first = tools(&app);
    assert_eq!(first[..5], ["Changes", "Files", "Terminal", "Context", "Browser"], "{first:?}");
    assert!(first.ends_with(&["More tools…".to_owned(), "Quick View".to_owned()]), "{first:?}");
    assert!(!app.has_text(FOLDER_REASON));

    app.click_key(LAUNCHER_MORE_KEY);
    app.wait_until("Subagents", |a| tools(a).contains(&"Subagents".to_owned()));
    assert!(tools(&app).contains(&"Fewer tools".to_owned()));
    app.click_key("env-launch-subagents");
    app.wait_until("the Subagents tab", |a| a.state().environment_ui.active_tab == EnvironmentTab::Subagents);

    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::NewTab, tx));
    app.wait_until("the launcher", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    assert!(!tools(&app).contains(&"Subagents".to_owned()), "a new page starts with the short list");
    app.click_key("env-launch-review");
    app.wait_until("Review", |a| a.state().environment_ui.active_tab == EnvironmentTab::Review);

    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::NewTab, tx));
    app.click_key(LAUNCHER_QUICK_VIEW_KEY);
    app.wait_until("Quick View", |a| a.h.by_key(QUICK_VIEW_SURFACE_KEY).is_some());
    assert!(app.state().environment_ui.tools_open, "the panel stays open");
}

#[test]
fn a_tool_that_cannot_open_says_why() {
    let mut app = launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("none"));
    open_launcher(&mut app);
    for tool in ["review", "files", "terminal"] {
        assert!(disabled(&app, tool), "{tool} needs the folder");
    }
    assert!(app.has_text(FOLDER_REASON));
    assert!(!disabled(&app, "context") && !disabled(&app, "browser"));
}
