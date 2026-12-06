//! port-of: renderer/components/chat-sidebar.test.tsx

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::host::SettingsUi;
use aiden_feature_settings::shell::{SIDEBAR_WIDTH_KEY, SPLIT_KEY};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use aiden_shell::fake::{Call, FakeShell};
use aiden_shell::split::chat_shell;
use aiden_ui::platform::Host;
use rune::{Cx, El, el};

use crate::a11y_node;

fn chat_view(s: &FakeShell, cx: &mut Cx<FakeShell>) -> El {
    let page = el().key("conversation").role("main").label("Conversation").focusable(true).grow(1.0).w_full();
    chat_shell(s, cx, page)
}

fn mount_chat(width: f32) -> Harness<FakeShell> {
    let mut s = FakeShell::new(Host::MacOs, (1280.0, 800.0));
    s.data.workspaces = vec![FakeShell::workspace("w1", "Aiden", 1.0)];
    s.ui.split = aiden_ui::components::shell::SplitView::with_limits(
        aiden_ui::components::shell::SidebarLimits::APP,
        false,
        width,
        1280.0,
    );
    let mut h = Harness::mount(s, chat_view, (1280.0, 800.0), false);
    h.settle();
    h
}

fn mount_settings(width: f32) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
    host.ui = SettingsUi::with_sidebar(SettingsSection::Appearance, 1280.0, false, width);
    let mut h = crate::mount_shell(host);
    h.settle();
    h
}

fn divider_range<S>(h: &Harness<S>, key: &str) -> (Option<f64>, Option<f64>, Option<f64>) {
    let range = &a11y_node(h, key).expect("divider a11y node")["range"];
    (range[0].as_f64(), range[1].as_f64(), range[2].as_f64())
}

/// ts: settings reuses the chat sidebar width so the chrome does not jump
#[test]
fn settings_reuses_the_chat_sidebar_width_so_the_chrome_does_not_jump() {
    // Both routes start at 272 within [236, 340], so opening Settings never shifts the chrome.
    let mut chat = mount_chat(f32::NAN);
    let chat_w = chat.by_key("shell-sidebar").expect("chat sidebar").info.rect[2];
    assert_eq!(chat_w, 272.0);
    assert_eq!(divider_range(&chat, "shell-divider"), (Some(272.0), Some(236.0), Some(340.0)));

    let settings_default = mount_settings(f32::NAN);
    let settings_w = settings_default.by_key(&format!("{SPLIT_KEY}-sidebar")).expect("settings sidebar").info.rect[2];
    assert_eq!(settings_w, chat_w);
    assert_eq!(
        divider_range(&settings_default, &format!("{SPLIT_KEY}-divider")),
        (Some(272.0), Some(236.0), Some(340.0))
    );

    // Resizing the chat sidebar persists under the shared `aiden-agent.sidebar-width` key,
    // and Settings reuses that width immediately; resizing Settings uses the same key.
    chat.focus("shell-divider");
    chat.press("ArrowRight");
    chat.settle();
    let persisted = chat
        .state()
        .calls
        .iter()
        .rev()
        .find_map(|c| match c {
            Call::Persist(k, v) if k == SIDEBAR_WIDTH_KEY => v.parse::<f32>().ok(),
            _ => None,
        })
        .expect("chat persisted sidebar width");
    assert_eq!(persisted, 288.0);
    assert_eq!(chat.by_key("shell-sidebar").unwrap().info.rect[2], 288.0);

    let mut settings_resized = mount_settings(persisted);
    assert_eq!(
        settings_resized.by_key(&format!("{SPLIT_KEY}-sidebar")).unwrap().info.rect[2],
        288.0,
        "Settings reuses the chat sidebar width without jumping"
    );

    settings_resized.focus(&format!("{SPLIT_KEY}-divider"));
    settings_resized.press("ArrowRight");
    settings_resized.settle();
    assert!(
        settings_resized.state().sidebar_persists.iter().any(|(k, v)| k == SIDEBAR_WIDTH_KEY && v == "304"),
        "Settings persists to the shared `{SIDEBAR_WIDTH_KEY}` key, never `aiden-agent-settings`: {:?}",
        settings_resized.state().sidebar_persists
    );
    assert!(
        !settings_resized.state().sidebar_persists.iter().any(|(k, _)| k.contains("aiden-agent-settings")),
        "Settings must not use a separate storage key"
    );
    assert_eq!(settings_resized.by_key(&format!("{SPLIT_KEY}-sidebar")).unwrap().info.rect[2], 304.0);
}
