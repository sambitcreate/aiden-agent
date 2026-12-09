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

mod update_banner {
    use aiden_feature_settings::Look;
    use aiden_feature_settings::fake::{FakeSettingsHost, FakeToast};
    use aiden_feature_settings::update_banner::{ACTION_KEY, BANNER_KEY, DISMISS_KEY, copy, update_banner};
    use aiden_rune_test::Harness;
    use aiden_settings_core::SettingsSection;
    use aiden_updater::{AppUpdateCheckOutcome, AppUpdateErrorKind, AppUpdateRestartResult, AppUpdateSnapshot};
    use rune::{Cx, El, col};

    const BLOCKED: &str = "Wait for the current Git operation to finish before restarting.";

    fn footer(s: &FakeSettingsHost, blocked: Option<&str>) -> El {
        // Motion on, so the banner's entrance is observable.
        let look = Look { m: aiden_ui::Motion::new(false), ..Look::fallback(false) };
        let mut column = col().key("footer").w(272.0).px(8.0).pt(8.0).fill(look.p.window_base);
        if let Some(banner) = update_banner(s, blocked.map(str::to_owned), s.app_icon.as_ref(), &look) {
            column = column.child(banner);
        }
        column
    }

    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        footer(s, None)
    }

    fn blocked_view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        footer(s, Some(BLOCKED))
    }

    fn mount(
        update: AppUpdateSnapshot,
        view: fn(&FakeSettingsHost, &mut Cx<FakeSettingsHost>) -> El,
    ) -> Harness<FakeSettingsHost> {
        let mut host = FakeSettingsHost::new(SettingsSection::About);
        host.update = update;
        let mut h = Harness::mount(host, view, (288.0, 240.0), false);
        h.settle();
        h
    }

    fn set(h: &mut Harness<FakeSettingsHost>, update: AppUpdateSnapshot) {
        h.update(|s, _| {
            s.update = update;
            aiden_feature_settings::update_banner::sync_update_banner(s);
        });
        h.settle();
    }

    fn texts(h: &Harness<FakeSettingsHost>) -> Vec<String> {
        h.elements().into_iter().filter_map(|e| e.text).collect()
    }

    fn action(h: &Harness<FakeSettingsHost>) -> (String, bool) {
        let node = h.by_key(ACTION_KEY).expect("action button");
        let name = node.name().unwrap_or_default().to_owned();
        let disabled = crate::states(h, ACTION_KEY).iter().any(|s| s == "disabled");
        (name, disabled)
    }

    fn downloading(percent: Option<f64>) -> AppUpdateSnapshot {
        AppUpdateSnapshot::Downloading { version: "0.67.0".into(), percent, transferred: None, total: None }
    }

    fn snap(h: &mut Harness<FakeSettingsHost>, name: &str) {
        let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
        if let Some(dir) = env.get("AIDEN_SNAP_DIR") {
            let _ = h.snap_to(std::path::Path::new(dir).join(name));
        }
    }

    /// ts: update banner reports progress, failure recovery, and a guarded restart action
    #[test]
    fn update_banner_reports_progress_failure_recovery_and_a_guarded_restart_action() {
        // Idle and checking say nothing.
        let mut h = mount(aiden_updater::IDLE_APP_UPDATE_SNAPSHOT, view);
        assert!(h.by_key(BANNER_KEY).is_none());
        set(&mut h, AppUpdateSnapshot::Checking { version: None });
        assert!(h.by_key(BANNER_KEY).is_none());

        // Downloading: the version, then the floored percentage and a named progress bar.
        set(&mut h, downloading(None));
        let shown = texts(&h);
        for line in [copy::DOWNLOADING, "Aiden Agent 0.67.0", copy::PREPARING, copy::HIDE] {
            assert!(shown.iter().any(|t| t == line), "{line} in {shown:?}");
        }
        assert!(h.by_key(&format!("{BANNER_KEY}-progress")).is_none());
        set(&mut h, downloading(Some(42.7)));
        assert!(texts(&h).iter().any(|t| t == "42% downloaded"));
        let bar = h.by_role("progressbar", copy::PROGRESS_LABEL).expect("progress bar");
        assert!(bar.info.rect[2] > 0.0);
        snap(&mut h, "update-banner-downloading.png");

        // A failed download offers Try again, which starts a fresh check.
        set(
            &mut h,
            AppUpdateSnapshot::Error { version: Some("0.67.0".into()), error: AppUpdateErrorKind::DownloadFailed },
        );
        let shown = texts(&h);
        assert!(shown.iter().any(|t| t == copy::DOWNLOAD_FAILED));
        assert!(shown.iter().any(|t| t == copy::CHECK_CONNECTION));
        assert_eq!(action(&h), (copy::TRY_AGAIN.to_owned(), false));
        h.update(|s, _| s.check_result = Ok(AppUpdateCheckOutcome::Ready));
        h.click(ACTION_KEY);
        h.settle();
        assert_eq!(h.state().checks, 1);
        assert_eq!(action(&h), (copy::RETRYING.to_owned(), true));
        snap(&mut h, "update-banner-retrying.png");
        // An unavailable build stops retrying and says so.
        h.update(|s, _| {
            s.ui.update_banner.retrying = false;
            s.check_result = Ok(AppUpdateCheckOutcome::Unavailable);
        });
        h.click(ACTION_KEY);
        h.settle();
        assert_eq!(action(&h), (copy::TRY_AGAIN.to_owned(), false));
        assert!(h.state().toasts.contains(&FakeToast::Error(copy::UNAVAILABLE.into())));
        // A failed check without a version says "Update check failed".
        set(&mut h, AppUpdateSnapshot::Error { version: None, error: AppUpdateErrorKind::CheckFailed });
        assert!(texts(&h).iter().any(|t| t == copy::CHECK_FAILED));

        // Ready: Later and Update and restart; a refused restart toasts and re-enables.
        set(&mut h, AppUpdateSnapshot::Ready { version: "0.67.0".into() });
        let shown = texts(&h);
        for line in [copy::READY, "Aiden Agent 0.67.0", copy::RESTART_TO_FINISH, copy::LATER] {
            assert!(shown.iter().any(|t| t == line), "{line} in {shown:?}");
        }
        snap(&mut h, "update-banner-ready.png");
        assert_eq!(action(&h), (copy::UPDATE_AND_RESTART.to_owned(), false));
        h.click(ACTION_KEY);
        h.settle();
        assert_eq!(h.state().restarts, 1);
        assert!(h.state().toasts.contains(&FakeToast::Error("Aiden could not restart into the update.".into())));
        assert_eq!(action(&h), (copy::UPDATE_AND_RESTART.to_owned(), false));
        // An accepted restart keeps the button busy.
        h.update(|s, _| s.restart_result = Some(AppUpdateRestartResult::Accepted));
        h.click(ACTION_KEY);
        h.settle();
        assert_eq!(action(&h), (copy::RESTARTING.to_owned(), true));
        snap(&mut h, "update-banner-restarting.png");

        // Later hides this version; a newer one shows again.
        let mut h = mount(AppUpdateSnapshot::Ready { version: "0.67.0".into() }, view);
        h.click(DISMISS_KEY);
        h.settle();
        assert!(h.by_key(BANNER_KEY).is_none());
        set(&mut h, AppUpdateSnapshot::Ready { version: "0.68.0".into() });
        assert!(h.by_key(BANNER_KEY).is_some());

        // A blocked restart (Git work in flight) says why and disables the restart.
        let h = mount(AppUpdateSnapshot::Ready { version: "0.67.0".into() }, blocked_view);
        assert!(texts(&h).iter().any(|t| t == BLOCKED));
        assert_eq!(action(&h), (copy::UPDATE_AND_RESTART.to_owned(), true));
        assert_eq!(h.state().restarts, 0);
    }

    /// ts: update-ready banner uses the Aiden mark and shared compact-surface motion
    #[test]
    fn update_ready_banner_uses_the_aiden_mark_and_shared_compact_surface_motion() {
        let mut h = mount(AppUpdateSnapshot::Ready { version: "0.67.0".into() }, view);
        // The 32 pt Aiden mark, hidden from assistive tech, leads the card.
        let mark = h.by_key(&format!("{BANNER_KEY}-mark")).expect("Aiden mark");
        assert_eq!((mark.info.rect[2], mark.info.rect[3]), (32.0, 32.0));
        let banner = h.by_key(BANNER_KEY).unwrap().info.rect;
        assert_eq!(mark.info.rect[0] - banner[0], 12.0, "px-3");
        assert_eq!(mark.info.rect[1] - banner[1], 12.0, "py-3");
        // It enters from below (translateY(4px)) and lands in place within 150 ms.
        h.click(DISMISS_KEY);
        h.settle();
        assert!(h.by_key(BANNER_KEY).is_none());
        h.update(|s, _| s.update = AppUpdateSnapshot::Ready { version: "0.68.0".into() });
        h.advance(16.0);
        let presented = |h: &Harness<FakeSettingsHost>| {
            let key = h.by_key(BANNER_KEY).expect("banner").info.key.expect("key");
            h.rt.presented(&key).expect("presented banner").0
        };
        let entering = presented(&h);
        h.advance(200.0);
        let landed = presented(&h);
        assert!(entering[1] > landed[1], "enters from below: {entering:?} vs {landed:?}");
        assert_eq!(landed[1], banner[1], "lands in place");
    }
}

/// ts: About exposes the observable updater lifecycle and retry in the initiating surface
#[test]
fn about_exposes_the_observable_updater_lifecycle_and_retry_in_the_initiating_surface() {
    use aiden_feature_settings::about::{UPDATE_KEY, copy};
    use aiden_updater::{AppUpdateErrorKind, AppUpdateRestartResult, AppUpdateSnapshot, UpdateCapabilities};
    let mut host = FakeSettingsHost::new(SettingsSection::About);
    host.update_caps = Some(UpdateCapabilities {
        platform: aiden_core::Platform::MacOs,
        app_updates: true,
        app_update_needs_password: false,
    });
    let mut h = crate::mount_shell(host);
    h.settle();
    let label = |h: &Harness<FakeSettingsHost>| {
        h.by_key(UPDATE_KEY).expect("Software update control").name().unwrap_or_default().to_owned()
    };
    let disabled = |h: &Harness<FakeSettingsHost>| crate::states(h, UPDATE_KEY).iter().any(|s| s == "disabled");
    assert!(h.by_label("Software update").is_some());
    assert_eq!(label(&h), copy::CHECK);
    h.click(UPDATE_KEY);
    h.settle();
    assert_eq!(h.state().checks, 1);

    let show = |h: &mut Harness<FakeSettingsHost>, snapshot: AppUpdateSnapshot| {
        h.update(|s, _| s.update = snapshot);
        h.settle();
    };
    show(
        &mut h,
        AppUpdateSnapshot::Downloading {
            version: "0.67.0".into(),
            percent: Some(10.0),
            transferred: None,
            total: None,
        },
    );
    assert_eq!((label(&h), disabled(&h)), (copy::DOWNLOADING.to_owned(), true));
    show(
        &mut h,
        AppUpdateSnapshot::Error { version: Some("0.67.0".into()), error: AppUpdateErrorKind::DownloadFailed },
    );
    assert_eq!((label(&h), disabled(&h)), (copy::TRY_AGAIN.to_owned(), false));
    h.click(UPDATE_KEY);
    h.settle();
    assert_eq!(h.state().checks, 2, "Try again re-checks from About");
    show(&mut h, AppUpdateSnapshot::Ready { version: "0.67.0".into() });
    assert_eq!(label(&h), copy::UPDATE_AND_RESTART);
    h.update(|s, _| s.restart_result = Some(AppUpdateRestartResult::Accepted));
    h.click(UPDATE_KEY);
    h.settle();
    assert_eq!(h.state().restarts, 1);
}
