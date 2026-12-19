//! port-of: renderer/design/app-frame-error-card.test.tsx

use aiden_design_core::app_frame_errors::{DesignAppFrameError, PageErrorKind};
use aiden_feature_design_mode::frame_helpers::app_frame_error_card::{
    AppFrameErrorCardHost, AppFrameErrorCardProps, AppFrameErrorCardState, ERROR_CARD_LOGS_KEY, ERROR_CARD_TOGGLE_KEY,
    ErrorCardLogs, ErrorCardSource, app_frame_error_card, is_error_card_clamped,
};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use rune::{Cx, El};

use crate::{all_texts, inside_key, states_for_role};

struct FakeErrorCardHost {
    error: DesignAppFrameError,
    source: Option<ErrorCardSource>,
    logs: Option<ErrorCardLogs>,
    has_show_page: bool,
    has_reload: bool,
    has_retry: bool,
    state: AppFrameErrorCardState,
    pressed: Vec<String>,
}

impl FakeErrorCardHost {
    fn new(error: DesignAppFrameError) -> Self {
        Self {
            error,
            source: None,
            logs: None,
            has_show_page: true,
            has_reload: true,
            has_retry: true,
            state: AppFrameErrorCardState::default(),
            pressed: Vec::new(),
        }
    }
}

impl AppFrameErrorCardHost for FakeErrorCardHost {
    fn error_card_state_mut(&mut self) -> &mut AppFrameErrorCardState {
        &mut self.state
    }
    fn on_fix(&mut self) {
        self.pressed.push("fix".to_owned());
    }
    fn on_copy(&mut self) {
        self.pressed.push("copy".to_owned());
    }
    fn on_show_page(&mut self) {
        self.pressed.push("show".to_owned());
    }
    fn on_reload(&mut self) {
        self.pressed.push("reload".to_owned());
    }
    fn on_retry(&mut self) {
        self.pressed.push("retry".to_owned());
    }
}

fn render_card(host: &FakeErrorCardHost, _cx: &mut Cx<FakeErrorCardHost>) -> El {
    let p = Pal::fallback(Scheme::Dark);
    let t = Type::at(14.0, 12.0);
    let props = AppFrameErrorCardProps {
        error: &host.error,
        source: host.source.as_ref(),
        logs: host.logs.as_ref(),
        has_show_page: host.has_show_page,
        has_reload: host.has_reload,
        has_retry: host.has_retry,
    };
    app_frame_error_card::<FakeErrorCardHost>(&props, &host.state, &p, &t)
}

fn mount(host: FakeErrorCardHost) -> Harness<FakeErrorCardHost> {
    let mut h = Harness::mount(host, render_card, (640.0, 600.0), true);
    h.settle();
    h
}

fn button_names(h: &Harness<FakeErrorCardHost>) -> Vec<String> {
    h.all_by_role("button").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

/// ts: a page error is a group named by its heading, with the message, +N more, the source and who reported it
#[test]
fn page_error_is_group_named_by_heading_with_message_more_source_and_reporter() {
    let mut host = FakeErrorCardHost::new(DesignAppFrameError::Page {
        kind: PageErrorKind::Error,
        message: "Cannot read properties of undefined".to_owned(),
        at: None,
        more: 2,
    });
    host.source = Some(ErrorCardSource::Found("src/Probe.tsx:12".to_owned()));
    let mut h = mount(host);

    let group = h.by_role("group", "Error in this page").expect("error card group");
    let group_key = group.key().to_owned();
    let elems = h.elements();
    let group_texts: Vec<String> = elems
        .iter()
        .enumerate()
        .filter(|(i, _)| inside_key(&elems, *i, &group_key))
        .filter_map(|(_, e)| e.text.clone())
        .collect();
    assert!(group_texts.iter().any(|t| t == "Cannot read properties of undefined"));
    assert!(group_texts.iter().any(|t| t == "+2 more"));
    assert!(group_texts.iter().any(|t| t == "src/Probe.tsx:12"));
    assert!(group_texts.iter().any(|t| t == "Reported by the page."));

    assert_eq!(button_names(&h), vec!["Fix with Aiden", "Copy", "Show page"]);
    for name in ["Fix with Aiden", "Copy", "Show page"] {
        let btn = h.by_role("button", name).expect("action button");
        h.click_node(&btn);
        h.settle();
    }
    assert_eq!(h.state().pressed, vec!["fix", "copy", "show"]);
}

/// ts: a page error whose source main didn't find says so, and one still resolving says nothing
#[test]
fn page_error_source_missing_vs_pending() {
    let mut host = FakeErrorCardHost::new(DesignAppFrameError::Page {
        kind: PageErrorKind::Error,
        message: "Boom".to_owned(),
        at: None,
        more: 0,
    });
    host.source = Some(ErrorCardSource::Missing);
    let h = mount(host);
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "Source not found in the app's files."));
    assert!(!texts.iter().any(|t| t == "+0 more"));

    let mut host_pending = FakeErrorCardHost::new(DesignAppFrameError::Page {
        kind: PageErrorKind::Error,
        message: "Boom".to_owned(),
        at: None,
        more: 0,
    });
    host_pending.source = Some(ErrorCardSource::Pending);
    let h_pending = mount(host_pending);
    assert!(!all_texts(&h_pending).iter().any(|t| t == "Source not found in the app's files."));
}

/// ts: a load error offers Reload and Show page, with no source line
#[test]
fn load_error_offers_reload_and_show_page_with_no_source_line() {
    let host = FakeErrorCardHost::new(DesignAppFrameError::Load {
        message: "The app's server refused the connection.".to_owned(),
    });
    let mut h = mount(host);

    assert!(h.by_role("group", "The page didn't load").is_some());
    let texts = all_texts(&h);
    assert!(texts.iter().any(|t| t == "The app's server refused the connection."));
    assert!(!texts.iter().any(|t| t == "Reported by the page."));
    assert_eq!(button_names(&h), vec!["Fix with Aiden", "Copy", "Reload", "Show page"]);

    let reload = h.by_role("button", "Reload").expect("Reload button");
    h.click_node(&reload);
    h.settle();
    assert_eq!(h.state().pressed, vec!["reload"]);
}

/// ts: a server error shows the last output in a labelled region and offers Retry, not Show page
#[test]
fn server_error_shows_last_output_region_and_retry_not_show_page() {
    let mut host = FakeErrorCardHost::new(DesignAppFrameError::Server {
        message: "The app's dev server stopped (exit code 1).".to_owned(),
        exit_code: Some(1),
        signal: None,
    });
    host.logs = Some(ErrorCardLogs::Lines(vec!["VITE v6 ready".to_owned(), "Error: EADDRINUSE".to_owned()]));
    let h = mount(host);

    assert!(h.by_role("group", "The app's dev server stopped").is_some());
    let region = h.by_role("region", "Last output").expect("Last output region");
    assert!(region.info.focusable, "the output scrolls with the keyboard");
    let elems = h.elements();
    let lines: Vec<String> = elems
        .iter()
        .enumerate()
        .filter(|(i, e)| e.key.as_deref() != Some(ERROR_CARD_LOGS_KEY) && inside_key(&elems, *i, ERROR_CARD_LOGS_KEY))
        .filter_map(|(_, e)| e.text.clone())
        .collect();
    assert_eq!(lines, vec!["VITE v6 ready", "Error: EADDRINUSE"]);
    assert_eq!(button_names(&h), vec!["Fix with Aiden", "Copy", "Retry"]);
}

/// ts: an attached server's card says Aiden can't see its output
#[test]
fn attached_server_card_says_output_unseen() {
    let mut host = FakeErrorCardHost::new(DesignAppFrameError::Server {
        message: "The app's dev server stopped.".to_owned(),
        exit_code: None,
        signal: None,
    });
    host.logs = Some(ErrorCardLogs::Unseen);
    let h = mount(host);

    assert!(all_texts(&h).iter().any(|t| t == "Aiden can't see this server's output."));
    assert!(h.by_role("region", "Last output").is_none());
}

/// ts: the message holding </script> and a bidi override renders as text
#[test]
fn message_with_script_tag_and_bidi_override_renders_as_plain_text() {
    let message = "</script><img src=x onerror=alert(1)> \u{202e}gnp.exe";
    let host = FakeErrorCardHost::new(DesignAppFrameError::Page {
        kind: PageErrorKind::Error,
        message: message.to_owned(),
        at: None,
        more: 0,
    });
    let h = mount(host);

    assert!(all_texts(&h).iter().any(|t| t == message));
    assert!(h.all_by_role("img").is_empty());
}

/// ts: a long message is clamped with Show all, which shows it whole
#[test]
fn long_message_is_clamped_with_show_all_toggle() {
    let long_msg = "x ".repeat(300).trim().to_owned();
    let host = FakeErrorCardHost::new(DesignAppFrameError::Page {
        kind: PageErrorKind::Error,
        message: long_msg.clone(),
        at: None,
        more: 0,
    });
    let mut h = mount(host);

    assert!(all_texts(&h).iter().any(|t| t == &long_msg));
    assert!(is_error_card_clamped(&h.state().error, &h.state().state));
    let toggle = h.by_role("button", "Show all").expect("Show all button");
    assert!(!states_for_role(&h, "button", "Show all").contains(&"expanded".to_owned()));

    h.click_node(&toggle);
    h.settle();
    assert!(!is_error_card_clamped(&h.state().error, &h.state().state));
    assert!(h.by_role("button", "Show less").is_some());
    assert!(states_for_role(&h, "button", "Show less").contains(&"expanded".to_owned()));
}

/// ts: a different long message in the same card starts clamped again
#[test]
fn different_long_message_in_same_card_starts_clamped_again() {
    let first = "a ".repeat(300).trim().to_owned();
    let second = "b ".repeat(300).trim().to_owned();
    let host = FakeErrorCardHost::new(DesignAppFrameError::Page {
        kind: PageErrorKind::Error,
        message: first,
        at: None,
        more: 0,
    });
    let mut h = mount(host);

    assert!(h.click(ERROR_CARD_TOGGLE_KEY));
    h.settle();
    assert!(!is_error_card_clamped(&h.state().error, &h.state().state));

    let second_clone = second.clone();
    h.update(move |s, _| {
        s.error = DesignAppFrameError::Load { message: second_clone };
    });
    h.settle();

    assert!(all_texts(&h).iter().any(|t| t == &second));
    assert!(is_error_card_clamped(&h.state().error, &h.state().state));
    assert!(h.by_role("button", "Show all").is_some());
}

#[test]
fn server_error_log_region_scrolls_past_max_height() {
    let mut host = FakeErrorCardHost::new(DesignAppFrameError::Server {
        message: "The app's dev server stopped (exit code 1).".to_owned(),
        exit_code: Some(1),
        signal: None,
    });
    host.logs = Some(ErrorCardLogs::Lines((0..30).map(|i| format!("log line {i}")).collect()));
    let mut h = mount(host);

    let region_rect = h.by_key(ERROR_CARD_LOGS_KEY).expect("log region").info.rect;
    assert!(region_rect[3] <= 160.5, "log region is clamped to max_h(160), got {}", region_rect[3]);
    let before_y = h.by_key("app-frame-error-log-0").expect("first log line").info.rect[1];

    assert!(h.wheel(ERROR_CARD_LOGS_KEY, -120.0));
    h.settle();
    let after_neg = h.by_key("app-frame-error-log-0").expect("first log line after wheel").info.rect[1];
    if (after_neg - before_y).abs() < 1.0 {
        assert!(h.wheel(ERROR_CARD_LOGS_KEY, 120.0));
        h.settle();
    }
    let after_y = h.by_key("app-frame-error-log-0").expect("first log line after scroll").info.rect[1];
    assert!(
        (after_y - before_y).abs() >= 1.0,
        "log region must scroll when log lines exceed 160px (before={before_y}, after={after_y})"
    );
}
