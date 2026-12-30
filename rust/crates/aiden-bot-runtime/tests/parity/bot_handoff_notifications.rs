//! port-of: main/services/bot-runtime/bot-handoff-notifications.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::bot_access_requests::{BotAccessRequests, create_bot_access_requests};
use aiden_bot_runtime::bot_handoff_notifications::{
    BotHandoffNotification, BotHandoffNotifier, BotHandoffNotifierDeps, BotNotificationCard, NotifierBotName,
    NotifierOnClick, create_bot_handoff_notifier, watch_bot_access_requests, watch_bot_handoffs,
};
use aiden_bot_runtime::bot_handoffs::{BotHandoffs, create_bot_handoffs};
use aiden_bot_runtime::contracts::{BotHandoffKind, BotHandoffSource, BotPendingHandoff};
use aiden_bot_runtime::error::{BotError, BotResult};
use serde_json::json;

use crate::support::{access_input, handoff_card, handoff_request};

struct Setup {
    notifier: BotHandoffNotifier,
    shown: Arc<Mutex<Vec<BotHandoffNotification>>>,
    opened: Arc<Mutex<Vec<String>>>,
    errors: Arc<Mutex<Vec<String>>>,
    focused: Arc<AtomicBool>,
}

#[derive(Default)]
struct Overrides {
    bot_name: Option<NotifierBotName>,
    show: Option<Arc<dyn Fn(BotHandoffNotification) -> Result<(), String> + Send + Sync>>,
    on_click: Option<NotifierOnClick>,
    is_pending: Option<Arc<dyn Fn(&str, &str) -> bool + Send + Sync>>,
    previews: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl Setup {
    fn new() -> Self {
        Self::with(Overrides::default())
    }

    fn with(overrides: Overrides) -> Self {
        let shown = Arc::new(Mutex::new(Vec::<BotHandoffNotification>::new()));
        let opened = Arc::new(Mutex::new(Vec::<String>::new()));
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let focused = Arc::new(AtomicBool::new(false));
        let shown_sink = Arc::clone(&shown);
        let opened_sink = Arc::clone(&opened);
        let errors_sink = Arc::clone(&errors);
        let focus_sink = Arc::clone(&focused);
        let bot_name: NotifierBotName = overrides.bot_name.unwrap_or_else(|| {
            Arc::new(|bot_id| {
                let name = (bot_id == "bot:ada").then(|| "Ada".to_owned());
                Box::pin(async move { name })
            })
        });
        let show = overrides.show.unwrap_or_else(|| {
            Arc::new(move |notification| {
                shown_sink.lock().unwrap().push(notification);
                Ok(())
            })
        });
        let on_click: NotifierOnClick = overrides.on_click.unwrap_or_else(|| {
            Arc::new(move |bot_id| {
                let opened = Arc::clone(&opened_sink);
                let bot_id = bot_id.to_owned();
                Box::pin(async move {
                    opened.lock().unwrap().push(bot_id);
                    Ok(())
                })
            })
        });
        let notifier = create_bot_handoff_notifier(BotHandoffNotifierDeps {
            is_app_focused: Arc::new(move || focus_sink.load(Ordering::SeqCst)),
            show,
            bot_name,
            on_click,
            previews_enabled: overrides.previews.unwrap_or_else(|| Arc::new(|| true)),
            is_pending: overrides.is_pending,
            on_error: Some(Arc::new(move |stage, _error| errors_sink.lock().unwrap().push(stage.to_owned()))),
        });
        Self { notifier, shown, opened, errors, focused }
    }

    fn focus(&self, value: bool) {
        self.focused.store(value, Ordering::SeqCst);
    }

    fn bodies(&self) -> Vec<String> {
        self.shown.lock().unwrap().iter().map(|notice| notice.body.clone()).collect()
    }

    fn click(&self, index: usize) {
        let on_click = Arc::clone(&self.shown.lock().unwrap()[index].on_click);
        on_click();
    }
}

fn card(overrides: impl FnOnce(&mut BotPendingHandoff)) -> BotPendingHandoff {
    let mut value = handoff_card();
    overrides(&mut value);
    value
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(5)).await;
}

/// ts: a card that opens while Aiden is in the background says who needs what, and clicking it opens that Bot's chat
#[tokio::test]
async fn a_card_that_opens_while_aiden_is_in_the_background_says_who_needs_what_and_clicking_it_opens_that_bots_chat() {
    let setup = Setup::new();
    assert!(setup.notifier.opened(BotNotificationCard::Handoff(&card(|_| {}))).await);
    assert_eq!(setup.shown.lock().unwrap().len(), 1);
    assert_eq!(setup.shown.lock().unwrap()[0].title, "Ada");
    assert_eq!(setup.shown.lock().unwrap()[0].body, "Ada needs you to: Enter the 2FA code for your bank");
    setup.click(0);
    settle().await;
    assert_eq!(*setup.opened.lock().unwrap(), vec!["bot:ada"]);
}

/// ts: each card is announced once, however often its Bot's cards change
#[tokio::test]
async fn each_card_is_announced_once_however_often_its_bots_cards_change() {
    let setup = Setup::new();
    let first = setup.notifier.opened(BotNotificationCard::Handoff(&card(|_| {})));
    let again = setup.notifier.opened(BotNotificationCard::Handoff(&card(|_| {})));
    let (first, again) = tokio::join!(first, again);
    assert_eq!([first, again], [true, false]);
    assert!(!setup.notifier.opened(BotNotificationCard::Handoff(&card(|_| {}))).await);
    assert!(
        setup
            .notifier
            .opened(BotNotificationCard::Handoff(&card(|value| {
                value.wait_id = "w-2".to_owned();
                value.action = "Approve the payment".to_owned();
            })))
            .await
    );
    assert_eq!(
        setup.bodies(),
        vec!["Ada needs you to: Enter the 2FA code for your bank", "Ada needs you to: Approve the payment"]
    );
}

/// ts: nothing is posted while an Aiden window has focus, or for a Bot that is gone
#[tokio::test]
async fn nothing_is_posted_while_an_aiden_window_has_focus_or_for_a_bot_that_is_gone() {
    let setup = Setup::new();
    setup.focus(true);
    assert!(!setup.notifier.opened(BotNotificationCard::Handoff(&card(|_| {}))).await);
    setup.focus(false);
    assert!(
        !setup
            .notifier
            .opened(BotNotificationCard::Handoff(&card(|value| {
                value.bot_id = "bot:gone".to_owned();
                value.wait_id = "w-9".to_owned();
            })))
            .await
    );
    assert!(setup.shown.lock().unwrap().is_empty());
}

/// ts: a card answered while the Bot's name loads posts nothing
#[tokio::test]
async fn a_card_answered_while_the_bots_name_loads_posts_nothing() {
    let handoffs = create_bot_handoffs();
    let name_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let notify = Arc::new(tokio::sync::Notify::new());
    let slot = Arc::clone(&name_slot);
    let wake = Arc::clone(&notify);
    let bot_name: NotifierBotName = Arc::new(move |_| {
        let slot = Arc::clone(&slot);
        let wake = Arc::clone(&wake);
        Box::pin(async move {
            loop {
                if let Some(name) = slot.lock().unwrap().clone() {
                    return Some(name);
                }
                wake.notified().await;
            }
        })
    });
    let pending_handoffs = handoffs.clone();
    let setup = Setup::with(Overrides {
        bot_name: Some(bot_name),
        is_pending: Some(Arc::new(move |bot_id, wait_id| pending_handoffs.get(bot_id, wait_id).is_some())),
        ..Overrides::default()
    });
    let asked = handoffs.request(handoff_request());
    let posting = setup.notifier.opened(BotNotificationCard::Handoff(&handoffs.pending(Some("bot:ada"))[0]));
    handoffs.answer("bot:ada", "w-1", &json!({ "outcome": "done" }));
    asked.await.unwrap();
    *name_slot.lock().unwrap() = Some("Ada".to_owned());
    notify.notify_waiters();
    assert!(!posting.await);
    assert!(setup.shown.lock().unwrap().is_empty());
}

/// ts: the body is one line of at most 120 characters
#[tokio::test]
async fn the_body_is_one_line_of_at_most_120_characters() {
    let setup = Setup::new();
    setup
        .notifier
        .opened(BotNotificationCard::Handoff(&card(|value| {
            value.action = format!("Review\nand sign {}", "the long contract ".repeat(12));
        })))
        .await;
    let body = setup.shown.lock().unwrap()[0].body.clone();
    assert!(!body.contains('\n'));
    assert!(body.chars().count() <= 120, "{} characters", body.chars().count());
    assert!(body.starts_with("Ada needs you to: Review and sign the long contract"));
    assert!(body.ends_with('…'));
}

/// ts: a notification that cannot be shown, or a click that cannot navigate, is reported and never thrown
#[tokio::test]
async fn a_notification_that_cannot_be_shown_or_a_click_that_cannot_navigate_is_reported_and_never_thrown() {
    let broken = Setup::with(Overrides {
        show: Some(Arc::new(|_| Err("notifications are unavailable".to_owned()))),
        ..Overrides::default()
    });
    assert!(!broken.notifier.opened(BotNotificationCard::Handoff(&card(|_| {}))).await);
    assert_eq!(*broken.errors.lock().unwrap(), vec!["delivery"]);

    let lost = Setup::with(Overrides {
        on_click: Some(Arc::new(|_| Box::pin(async { Err(BotError::new("no window")) }))),
        ..Overrides::default()
    });
    lost.notifier.opened(BotNotificationCard::Handoff(&card(|_| {}))).await;
    lost.click(0);
    settle().await;
    assert_eq!(*lost.errors.lock().unwrap(), vec!["navigation"]);
}

/// ts: watching the hand-offs announces each card as its Bot opens it, once, and nothing after watching stops
#[tokio::test]
async fn watching_the_hand_offs_announces_each_card_as_its_bot_opens_it_once_and_nothing_after_watching_stops() {
    let handoffs = create_bot_handoffs();
    let setup = Setup::with(Overrides {
        bot_name: Some(Arc::new(|bot_id| {
            let name = match bot_id {
                "bot:ada" => Some("Ada".to_owned()),
                "bot:bea" => Some("Bea".to_owned()),
                _ => None,
            };
            Box::pin(async move { name })
        })),
        ..Overrides::default()
    });
    let stop = watch_bot_handoffs(&handoffs, &setup.notifier);
    let bank = handoffs.request(handoff_request());
    settle().await;
    assert_eq!(setup.bodies(), vec!["Ada needs you to: Enter the 2FA code for your bank"]);
    let invite = handoffs.request(aiden_bot_runtime::bot_handoffs::BotHandoffRequest {
        bot_id: "bot:bea".to_owned(),
        wait_id: "w-b".to_owned(),
        action: "Accept the invite".to_owned(),
        ..handoff_request()
    });
    settle().await;
    assert_eq!(
        aiden_bot_runtime::bot_handoffs::answer_outcome_str(handoffs.answer(
            "bot:ada",
            "w-1",
            &json!({ "outcome": "done" })
        )),
        "answered"
    );
    bank.await.unwrap();
    let payment = handoffs.request(aiden_bot_runtime::bot_handoffs::BotHandoffRequest {
        wait_id: "w-2".to_owned(),
        action: "Approve the payment".to_owned(),
        ..handoff_request()
    });
    settle().await;
    let titles: Vec<(String, String)> =
        setup.shown.lock().unwrap().iter().map(|notice| (notice.title.clone(), notice.body.clone())).collect();
    assert_eq!(
        titles,
        vec![
            ("Ada".to_owned(), "Ada needs you to: Enter the 2FA code for your bank".to_owned()),
            ("Bea".to_owned(), "Bea needs you to: Accept the invite".to_owned()),
            ("Ada".to_owned(), "Ada needs you to: Approve the payment".to_owned()),
        ]
    );
    stop.call();
    handoffs.answer("bot:ada", "w-2", &json!({ "outcome": "skipped" }));
    handoffs.answer("bot:bea", "w-b", &json!({ "outcome": "done" }));
    let _ = tokio::join!(payment, invite);
    let later = handoffs.request(aiden_bot_runtime::bot_handoffs::BotHandoffRequest {
        wait_id: "w-3".to_owned(),
        action: "Sign the lease".to_owned(),
        ..handoff_request()
    });
    settle().await;
    assert_eq!(setup.shown.lock().unwrap().len(), 3, "nothing is posted once watching stops");
    handoffs.answer("bot:ada", "w-3", &json!({ "outcome": "done" }));
    later.await.unwrap();
}

/// ts: an access card notifies once per attempt only away from the app; watching cleanup stops delivery
#[tokio::test]
async fn an_access_card_notifies_once_per_attempt_only_away_from_the_app_watching_cleanup_stops_delivery() {
    let requests = create_bot_access_requests();
    let pending_requests = requests.clone();
    let setup = Setup::with(Overrides {
        is_pending: Some(Arc::new(move |bot_id, wait_id| pending_requests.get(bot_id, wait_id).is_some())),
        ..Overrides::default()
    });
    let stop = watch_bot_access_requests(&requests, &setup.notifier);
    let ask = || requests.request(access_input(|input| input.bot_id = "bot:ada".to_owned()));
    let answer = || {
        let requests = requests.clone();
        let wait_id = requests.pending(None)[0].wait_id.clone();
        async move {
            requests
                .answer(
                    "bot:ada",
                    &wait_id,
                    aiden_bot_runtime::contracts::BotAccessChoice::NotNow,
                    crate::support::no_authorize(),
                    None,
                )
                .await
                .unwrap();
        }
    };
    let first = ask();
    settle().await;
    let card = requests.pending(None)[0].clone();
    let repeat = setup.notifier.opened(BotNotificationCard::Access(&card));
    settle().await;
    assert!(!repeat.await);
    assert_eq!(setup.bodies(), vec!["Ada needs you to: use Taxes"]);
    setup.click(0);
    settle().await;
    assert_eq!(*setup.opened.lock().unwrap(), vec!["bot:ada"]);
    answer().await;
    first.await.unwrap();
    setup.focus(true);
    let focused = ask();
    settle().await;
    assert_eq!(setup.shown.lock().unwrap().len(), 1);
    setup.focus(false);
    let pending_card = requests.pending(None)[0].clone();
    assert!(
        !setup.notifier.opened(BotNotificationCard::Access(&pending_card)).await,
        "a card seen while focused stays quiet"
    );
    answer().await;
    focused.await.unwrap();
    let next = ask();
    settle().await;
    assert_eq!(setup.shown.lock().unwrap().len(), 2, "reapproval has a new wait id even with the same logical id");
    answer().await;
    next.await.unwrap();
    stop.call();
    let later = ask();
    settle().await;
    assert_eq!(setup.shown.lock().unwrap().len(), 2);
    answer().await;
    later.await.unwrap();
}

/// ts: an access card settled or focused while its name loads never notifies, and racing opens read its name only once
#[tokio::test]
async fn an_access_card_settled_or_focused_while_its_name_loads_never_notifies_and_racing_opens_read_its_name_only_once()
 {
    for race in ["settled", "focused"] {
        let requests = create_bot_access_requests();
        let slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let notify = Arc::new(tokio::sync::Notify::new());
        let slot_clone = Arc::clone(&slot);
        let wake = Arc::clone(&notify);
        let reads = Arc::new(Mutex::new(0u32));
        let read_count = Arc::clone(&reads);
        let pending_requests = requests.clone();
        let setup = Setup::with(Overrides {
            bot_name: Some(Arc::new(move |_| {
                *read_count.lock().unwrap() += 1;
                let slot = Arc::clone(&slot_clone);
                let wake = Arc::clone(&wake);
                Box::pin(async move {
                    loop {
                        if let Some(name) = slot.lock().unwrap().clone() {
                            return Some(name);
                        }
                        wake.notified().await;
                    }
                })
            })),
            is_pending: Some(Arc::new(move |bot_id, wait_id| pending_requests.get(bot_id, wait_id).is_some())),
            ..Overrides::default()
        });
        let stop = watch_bot_access_requests(&requests, &setup.notifier);
        let mut asked = requests.request(access_input(|input| input.bot_id = "bot:ada".to_owned()));
        for _ in 0..50 {
            if *reads.lock().unwrap() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(*reads.lock().unwrap(), 1);
        let card = requests.pending(None)[0].clone();
        assert!(!setup.notifier.opened(BotNotificationCard::Access(&card)).await);
        assert_eq!(*reads.lock().unwrap(), 1);
        if race == "settled" {
            requests
                .answer(
                    "bot:ada",
                    &card.wait_id,
                    aiden_bot_runtime::contracts::BotAccessChoice::NotNow,
                    crate::support::no_authorize(),
                    None,
                )
                .await
                .unwrap();
            asked.as_mut().await.unwrap();
        } else {
            setup.focus(true);
        }
        *slot.lock().unwrap() = Some("Ada".to_owned());
        notify.notify_waiters();
        settle().await;
        assert!(setup.shown.lock().unwrap().is_empty());
        if race == "focused" {
            requests
                .answer(
                    "bot:ada",
                    &card.wait_id,
                    aiden_bot_runtime::contracts::BotAccessChoice::NotNow,
                    crate::support::no_authorize(),
                    None,
                )
                .await
                .unwrap();
            asked.as_mut().await.unwrap();
        }
        stop.call();
    }
}

#[allow(dead_code)]
fn _unused(
    _: &BotHandoffs,
    _: &str,
    _: BotAccessRequests,
    _: BotResult<()>,
    _: BotHandoffKind,
    _: BotHandoffSource,
    _: &dyn Fn(),
) {
}

/// rust-only (a main v0.75 title): when previewsEnabled is false, handoff and access request banners emit only the Bot name and fixed phrase
#[tokio::test]
async fn with_previews_off_both_cards_show_only_the_bots_name_and_the_phrase() {
    let setup = Setup::with(Overrides { previews: Some(Arc::new(|| false)), ..Overrides::default() });
    let handoff = card(|c| {
        c.wait_id = "w-priv-1".to_owned();
        c.action = "Enter the 2FA code 491820".to_owned();
    });
    assert!(setup.notifier.opened(BotNotificationCard::Handoff(&handoff)).await);
    let requests = create_bot_access_requests();
    let asked = requests.request(access_input(|input| {
        input.bot_id = "bot:ada".to_owned();
        input.label = "Bank account".to_owned();
    }));
    let access = requests.pending(None).remove(0);
    assert!(setup.notifier.opened(BotNotificationCard::Access(&access)).await);
    drop(asked);
    let shown: Vec<(String, String)> =
        setup.shown.lock().unwrap().iter().map(|notice| (notice.title.clone(), notice.body.clone())).collect();
    let phrase = ("Ada".to_owned(), "Needs your input".to_owned());
    assert_eq!(shown, [phrase.clone(), phrase]);
    setup.click(0);
    settle().await;
    assert_eq!(*setup.opened.lock().unwrap(), ["bot:ada"]);
}

/// rust-only (a main v0.75 title): when previewsEnabled is true, handoff actions strip Markdown and scrub secrets
#[tokio::test]
async fn with_previews_on_an_action_has_neither_markdown_nor_a_key() {
    let setup = Setup::new();
    let key = "ghp_1234567890abcdef1234567890abcdef1234";
    let handoff = card(|c| c.action = format!("**Approve** token `{key}`"));
    assert!(setup.notifier.opened(BotNotificationCard::Handoff(&handoff)).await);
    let body = setup.bodies().remove(0);
    assert!(body.starts_with("Ada needs you to: Approve token [REDACTED") && !body.contains(key), "{body}");
}

/// rust-only: the setting is read before the last look at the window, so a window that came to the front meanwhile gets no banner
/// (main/services/bot-runtime/bot-handoff-notifications.ts:87-91 at 949c8031c2)
#[tokio::test]
async fn a_window_that_comes_to_the_front_while_the_setting_is_read_gets_no_banner() {
    let focused = Arc::new(Mutex::new(None::<Arc<AtomicBool>>));
    let slot = Arc::clone(&focused);
    let previews = Arc::new(move || {
        slot.lock().unwrap().as_ref().unwrap().store(true, Ordering::SeqCst);
        true
    });
    let setup = Setup::with(Overrides { previews: Some(previews), ..Overrides::default() });
    *focused.lock().unwrap() = Some(Arc::clone(&setup.focused));
    assert!(!setup.notifier.opened(BotNotificationCard::Handoff(&card(|_| {}))).await);
    assert!(setup.bodies().is_empty());
}
