//! port-of: main/services/os-notification-main.test.ts
//!
//! Port of main's `main/services/os-notification-main.test.ts` (#1197, 949c8031c2), which this
//! branch's TypeScript does not have yet.

use std::cell::{Cell, RefCell};

use aiden_config::{ConfigRoots, StoreHooks};
use aiden_goals::{GoalCause, GoalSource, GoalStatus, GoalView, goal_notification_category, settled_goal_notification};

use super::*;
use crate::app::{AppEvent, UiEvent, UiSender, WakeSlot};

fn post(text: BannerText<'_>, previews: bool) -> (String, String) {
    let posted = RefCell::new(None);
    let shown = post_banner(text, &|| false, &|| previews, |banner| {
        *posted.borrow_mut() = Some((banner.title, banner.body));
        Ok(())
    });
    assert_eq!(shown, Ok(true));
    posted.into_inner().expect("a banner")
}

fn text<'a>(title: &'a str, body: &'a str, category: NotificationCategory) -> BannerText<'a> {
    BannerText { title, fallback: "Aiden", body, category }
}

/// ts: gateway redacts all four sender categories when notificationPreviews is false
#[test]
fn with_previews_off_every_sender_shows_only_its_phrase() {
    let goal = GoalView {
        id: "goal-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        objective: "Rotate production AWS root keys".to_owned(),
        status: GoalStatus::Done,
        cause: Some(GoalCause::Done),
        reason: Some("Rotated key AKIAIOSFODNN7EXAMPLE".to_owned()),
        rounds: 2,
        max_rounds: 10,
        stalls: 0,
        source: GoalSource::Slash,
        set_at: 1,
        updated_at: 2,
        revision: 3,
        check: None,
        window_wanted: None,
    };
    let notice = settled_goal_notification(&goal).expect("a notice");
    for (sent, title, body) in [
        (
            text("Morning brief", "Secret portfolio balance: $912,400", NotificationCategory::ScheduledTask),
            "Morning brief",
            "New update in chat",
        ),
        (
            text("Ada", "Failed to sign into payroll.internal with error 403", NotificationCategory::Error),
            "Ada",
            "Stopped with an error",
        ),
        (
            text("Ada", "Ada needs you to: Enter the 2FA code 839201", NotificationCategory::NeedsInput),
            "Ada",
            "Needs your input",
        ),
        (text(&notice.title, &notice.body, goal_notification_category(goal.status)), "Goal done", "New update in chat"),
    ] {
        assert_eq!(post(sent, false), (title.to_owned(), body.to_owned()));
    }
}

/// ts: gateway formats clean single-line previews when notificationPreviews is true
#[test]
fn with_previews_on_the_text_is_one_clean_line() {
    let raw = "**Done!**\nToken `ghp_1234567890abcdef1234567890abcdef1234` was rotated.";
    let (title, body) = post(text("Ada", raw, NotificationCategory::BotUpdate), true);
    assert_eq!(title, "Ada");
    assert!(body.starts_with("Done! Token [REDACTED") && !body.contains("1234567890"), "{body}");
    assert!(!body.contains(['*', '`', '\n']), "{body}");
}

/// ts: gateway honors focus suppression before and after reading settings
#[test]
fn a_window_that_comes_to_the_front_while_the_setting_is_read_gets_no_banner() {
    let focused = Cell::new(false);
    let reads = Cell::new(0);
    let previews = || {
        reads.set(reads.get() + 1);
        focused.set(true);
        true
    };
    let hello = text("Ada", "Hello", NotificationCategory::BotUpdate);
    for expected_reads in [1, 1] {
        let shown = post_banner(hello, &|| focused.get(), &previews, |_| panic!("no banner"));
        assert_eq!(shown, Ok(false));
        assert_eq!(reads.get(), expected_reads, "a window in front from the start asks nothing");
    }
}

/// ts: gateway wires click navigation and isolates delivery/navigation errors
#[test]
fn a_click_reaches_the_window_and_a_banner_that_cannot_be_shown_is_reported() {
    use std::sync::{Arc, Mutex};

    struct Screen(Mutex<Vec<BannerClick>>, Result<(), ()>);
    impl PairingRequestNotifierSystem for Screen {
        fn is_supported(&self) -> bool {
            true
        }
        fn notify(&self, _content: &PairingRequestNotificationContent, click: BannerClick) -> Result<(), ()> {
            self.0.lock().unwrap().push(click);
            self.1
        }
    }

    let env =
        crate::launch::launch_env(&aiden_core::EnvSnapshot::empty(), aiden_core::Platform::current(), (1200.0, 800.0));
    let (ui, events) = UiSender::channel(WakeSlot::default());
    let banners = Banners::for_launch(&env, ui);
    let sent = text("Ada", "Private text", NotificationCategory::BotUpdate);
    let place = BannerPlace::Bot("ada".to_owned());
    let show = || {
        post_banner(sent, &|| false, &|| true, |banner| {
            banners.show(&banner.title, &banner.body, banners.opening(place.clone()))
        })
    };
    assert!(!banners.is_supported(), "a test shows nothing by itself");
    let screen = Arc::new(Screen(Mutex::default(), Ok(())));
    banners.set_backend(Arc::clone(&screen) as Arc<dyn PairingRequestNotifierSystem>);
    assert_eq!(show(), Ok(true));
    assert!(events.try_recv().is_err(), "nothing opens before the click");
    screen.0.lock().unwrap()[0]();
    let clicked = events.try_recv().expect("the click");
    assert!(matches!(clicked, UiEvent::App(AppEvent::BannerClicked(opened)) if opened == place));

    banners.set_backend(Arc::new(Screen(Mutex::default(), Err(()))));
    assert_eq!(show(), Err("System notification could not be posted.".to_owned()));
}

/// ts: gateway fails closed when reading notificationPreviews throws
#[test]
fn a_choice_that_cannot_be_read_counts_as_off() {
    let profile = tempfile::tempdir().expect("a profile");
    let file = profile.path().join("settings.json");
    let stored = || {
        let [portable, user_data, home] = ["portable", "", "home"].map(|name| profile.path().join(name));
        message_previews(&PortableConfigStores::new(ConfigRoots { portable, user_data, home }, StoreHooks::default()))
    };
    let read = |contents: &[u8]| {
        std::fs::write(&file, contents).expect("written");
        stored()
    };
    assert!(stored(), "a new profile shows previews");
    assert!(read(br#"{"settings":{}}"#));
    assert!(read(br#"{"settings":{"notificationPreviews":true}}"#));
    assert!(!read(br#"{"settings":{"notificationPreviews":false}}"#), "the choice saved by Electron");
    assert!(!read(br#"{"settings":{"notificationPreviews":fal"#), "a damaged file");
    drop(std::fs::remove_file(&file));
    std::fs::create_dir(&file).expect("a folder in its place");
    let secret = "Secret 2FA code 491820";
    let previews = stored();
    assert!(!previews, "a file that cannot be read");
    let shown = post(text("Ada", secret, NotificationCategory::NeedsInput), previews);
    assert_eq!(shown, ("Ada".to_owned(), "Needs your input".to_owned()));
}
