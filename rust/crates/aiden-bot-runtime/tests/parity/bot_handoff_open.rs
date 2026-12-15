//! port-of: main/services/bot-runtime/bot-handoff-open.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_handoff_open::{BotHandoffOpenFrom, BotHandoffOpened, BotHandoffOpeners, open_bot_handoff};
use aiden_bot_runtime::contracts::{
    BotHandoffKind, BotHandoffRule, BotHandoffSource, BotHandoffTarget, BotPendingHandoff, HandoffOpenUrl,
};
use aiden_bot_runtime::error::{BotError, BotResult};

fn card(mut overrides: impl FnMut(&mut BotPendingHandoff)) -> BotPendingHandoff {
    let mut value = BotPendingHandoff {
        bot_id: "bot:ada".to_owned(),
        wait_id: "w-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code for your bank".to_owned(),
        why: None,
        open: None,
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        takes_note: None,
    };
    overrides(&mut value);
    value
}

fn link() -> Option<HandoffOpenUrl> {
    Some(HandoffOpenUrl { url: "https://bank.example/verify".to_owned() })
}

fn sign_in() -> BotPendingHandoff {
    card(|value| {
        value.kind = BotHandoffKind::SignIn;
        value.action = "Sign in to github.com".to_owned();
        value.origin = Some("https://github.com".to_owned());
        value.open = Some(HandoffOpenUrl { url: "https://github.com/login".to_owned() });
    })
}

struct Recorded {
    openers: BotHandoffOpeners,
    calls: Arc<Mutex<Vec<String>>>,
}

fn openers(browser: Option<bool>, computer: Option<bool>) -> Recorded {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let external_calls = Arc::clone(&calls);
    let focus_calls = Arc::clone(&calls);
    let mut result = BotHandoffOpeners::new(
        move |url| {
            external_calls.lock().unwrap().push(format!("external {url}"));
            Box::pin(async { Ok(()) })
        },
        move |bot_id| {
            focus_calls.lock().unwrap().push(format!("chat {bot_id}"));
            Box::pin(async { Ok(()) })
        },
    );
    if let Some(browser) = browser {
        let calls = Arc::clone(&calls);
        result.bot_browser = Some(Arc::new(move |bot_id, wait_id, url, hold| {
            calls.lock().unwrap().push(format!("browser {bot_id} {wait_id} {} {hold}", url.unwrap_or("undefined")));
            Box::pin(async move { Ok(browser) })
        }));
    }
    if let Some(computer) = computer {
        let calls = Arc::clone(&calls);
        result.bot_computer = Some(Arc::new(move |bot_id, wait_id, url| {
            calls.lock().unwrap().push(format!("computer {bot_id} {wait_id} {}", url.unwrap_or("undefined")));
            Box::pin(async move { Ok(computer) })
        }));
    }
    Recorded { openers: result, calls }
}

async fn open(
    prompt: &BotPendingHandoff,
    from: BotHandoffOpenFrom,
    browser: Option<bool>,
    computer: Option<bool>,
) -> (String, Vec<String>) {
    let recorded = openers(browser, computer);
    let opened = open_bot_handoff(prompt, from, &recorded.openers).await.unwrap();
    (aiden_bot_runtime::bot_handoff_open::opened_str(opened).to_owned(), recorded.calls.lock().unwrap().clone())
}

/// ts: Open on the Mac takes the person to the card's page: the Bot's own browser when it has one, else the system browser
#[tokio::test]
async fn open_on_the_mac_takes_the_person_to_the_cards_page_the_bots_own_browser_when_it_has_one_else_the_system_browser()
 {
    assert_eq!(
        open(&card(|value| value.open = link()), BotHandoffOpenFrom::Desktop, None, None).await,
        ("external".to_owned(), vec!["external https://bank.example/verify".to_owned()])
    );
    assert_eq!(
        open(&card(|value| value.open = link()), BotHandoffOpenFrom::Desktop, Some(false), None).await,
        (
            "external".to_owned(),
            vec![
                "browser bot:ada w-1 https://bank.example/verify handoff".to_owned(),
                "external https://bank.example/verify".to_owned()
            ]
        )
    );
    assert_eq!(
        open(&card(|value| value.open = link()), BotHandoffOpenFrom::Desktop, Some(true), None).await,
        ("browser".to_owned(), vec!["browser bot:ada w-1 https://bank.example/verify handoff".to_owned()])
    );
    assert_eq!(open(&card(|_| {}), BotHandoffOpenFrom::Desktop, Some(true), None).await, ("none".to_owned(), vec![]));
}

/// ts: Open from a phone brings the Bot's chat forward on the Mac and leaves the page to the phone
#[tokio::test]
async fn open_from_a_phone_brings_the_bots_chat_forward_on_the_mac_and_leaves_the_page_to_the_phone() {
    for prompt in [card(|value| value.open = link()), card(|_| {})] {
        assert_eq!(
            open(&prompt, BotHandoffOpenFrom::Phone, Some(true), None).await,
            ("focused".to_owned(), vec!["chat bot:ada".to_owned()])
        );
    }
}

/// ts: a sign-in opens where the Bot will use it: its browser or its computer, and nothing when it has neither
#[tokio::test]
async fn a_sign_in_opens_where_the_bot_will_use_it_its_browser_or_its_computer_and_nothing_when_it_has_neither() {
    assert_eq!(
        open(&sign_in(), BotHandoffOpenFrom::Desktop, Some(true), Some(true)).await,
        ("browser".to_owned(), vec!["browser bot:ada w-1 https://github.com/login sign_in".to_owned()])
    );
    assert_eq!(
        open(
            &card(|value| {
                *value = sign_in();
                value.target = Some(BotHandoffTarget::Computer);
            }),
            BotHandoffOpenFrom::Desktop,
            Some(true),
            Some(true)
        )
        .await,
        ("computer".to_owned(), vec!["computer bot:ada w-1 https://github.com/login".to_owned()])
    );
    assert_eq!(open(&sign_in(), BotHandoffOpenFrom::Desktop, None, None).await, ("none".to_owned(), vec![]));
    assert_eq!(
        open(
            &card(|value| {
                *value = sign_in();
                value.target = Some(BotHandoffTarget::Computer);
            }),
            BotHandoffOpenFrom::Desktop,
            Some(true),
            Some(false)
        )
        .await,
        ("none".to_owned(), vec!["computer bot:ada w-1 https://github.com/login".to_owned()])
    );
}

/// ts: a sign-in from a phone brings the chat forward first, then opens on the Mac where the Bot can use it
#[tokio::test]
async fn a_sign_in_from_a_phone_brings_the_chat_forward_first_then_opens_on_the_mac_where_the_bot_can_use_it() {
    assert_eq!(
        open(&sign_in(), BotHandoffOpenFrom::Phone, Some(true), None).await,
        (
            "browser".to_owned(),
            vec!["chat bot:ada".to_owned(), "browser bot:ada w-1 https://github.com/login sign_in".to_owned()]
        )
    );
    assert_eq!(
        open(&sign_in(), BotHandoffOpenFrom::Phone, None, None).await,
        ("focused".to_owned(), vec!["chat bot:ada".to_owned()])
    );
}

/// ts: a step on the Bot's own screen opens there, never in the system browser, from the Mac or a phone
#[tokio::test]
async fn a_step_on_the_bots_own_screen_opens_there_never_in_the_system_browser_from_the_mac_or_a_phone() {
    let in_browser = card(|value| {
        value.action = "Choose the delivery slot".to_owned();
        value.open = link();
        value.target = Some(BotHandoffTarget::Browser);
    });
    assert_eq!(
        open(&in_browser, BotHandoffOpenFrom::Desktop, Some(true), None).await,
        ("browser".to_owned(), vec!["browser bot:ada w-1 https://bank.example/verify handoff".to_owned()])
    );
    assert_eq!(
        open(&in_browser, BotHandoffOpenFrom::Desktop, Some(false), None).await,
        ("none".to_owned(), vec!["browser bot:ada w-1 https://bank.example/verify handoff".to_owned()])
    );
    assert_eq!(
        open(
            &card(|value| value.target = Some(BotHandoffTarget::Browser)),
            BotHandoffOpenFrom::Desktop,
            Some(true),
            None
        )
        .await,
        ("browser".to_owned(), vec!["browser bot:ada w-1 undefined handoff".to_owned()])
    );
    assert_eq!(
        open(
            &card(|value| value.target = Some(BotHandoffTarget::Browser)),
            BotHandoffOpenFrom::Phone,
            Some(true),
            None
        )
        .await,
        ("browser".to_owned(), vec!["chat bot:ada".to_owned(), "browser bot:ada w-1 undefined handoff".to_owned()])
    );
    assert_eq!(
        open(
            &card(|value| value.target = Some(BotHandoffTarget::Browser)),
            BotHandoffOpenFrom::Phone,
            Some(false),
            None
        )
        .await,
        ("focused".to_owned(), vec!["chat bot:ada".to_owned(), "browser bot:ada w-1 undefined handoff".to_owned()])
    );
    assert_eq!(
        open(&in_browser, BotHandoffOpenFrom::Phone, Some(true), None).await,
        (
            "browser".to_owned(),
            vec!["chat bot:ada".to_owned(), "browser bot:ada w-1 https://bank.example/verify handoff".to_owned()]
        )
    );
    let on_computer = card(|value| {
        value.action = "Approve the payment in the bank app".to_owned();
        value.target = Some(BotHandoffTarget::Computer);
    });
    assert_eq!(
        open(&on_computer, BotHandoffOpenFrom::Desktop, None, Some(true)).await,
        ("computer".to_owned(), vec!["computer bot:ada w-1 undefined".to_owned()])
    );
    assert_eq!(
        open(&on_computer, BotHandoffOpenFrom::Phone, None, Some(true)).await,
        ("computer".to_owned(), vec!["chat bot:ada".to_owned(), "computer bot:ada w-1 undefined".to_owned()])
    );
    assert_eq!(
        open(&on_computer, BotHandoffOpenFrom::Phone, None, None).await,
        ("focused".to_owned(), vec!["chat bot:ada".to_owned()])
    );
}

/// ts: a link that is not a plain https page is never opened, whoever asks
#[tokio::test]
async fn a_link_that_is_not_a_plain_https_page_is_never_opened_whoever_asks() {
    for url in
        ["http://bank.example/verify", "javascript:alert(1)", "https://ada:secret@bank.example/", "file:///etc/passwd"]
    {
        assert_eq!(
            open(
                &card(|value| value.open = Some(HandoffOpenUrl { url: url.to_owned() })),
                BotHandoffOpenFrom::Desktop,
                Some(true),
                None
            )
            .await,
            ("none".to_owned(), vec![]),
            "{url}"
        );
        assert_eq!(
            open(
                &card(|value| {
                    *value = sign_in();
                    value.open = Some(HandoffOpenUrl { url: url.to_owned() });
                }),
                BotHandoffOpenFrom::Desktop,
                Some(true),
                None
            )
            .await,
            ("none".to_owned(), vec![]),
            "{url}"
        );
    }
}

/// ts: when the Bot's browser fails to open an action's page, the system browser opens it instead
#[tokio::test]
async fn when_the_bots_browser_fails_to_open_an_actions_page_the_system_browser_opens_it_instead() {
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let external_calls = Arc::clone(&calls);
    let mut ops = BotHandoffOpeners::new(
        move |url| {
            external_calls.lock().unwrap().push(format!("external {url}"));
            Box::pin(async { Ok(()) })
        },
        |_| Box::pin(async { panic!("the Mac's own Open never moves the chat") }),
    );
    ops.bot_browser = Some(Arc::new(|_, _, _, _| {
        Box::pin(async { Err(BotError::new("Close a browser tab before opening more than 20.")) })
    }));
    let recorded = Arc::clone(&errors);
    ops.on_opener_error = Some(Arc::new(move |error| recorded.lock().unwrap().push(error)));
    let opened = open_bot_handoff(&card(|value| value.open = link()), BotHandoffOpenFrom::Desktop, &ops).await.unwrap();
    assert_eq!(aiden_bot_runtime::bot_handoff_open::opened_str(opened), "external");
    assert_eq!(*calls.lock().unwrap(), vec!["external https://bank.example/verify"]);
    assert_eq!(*errors.lock().unwrap(), vec!["Close a browser tab before opening more than 20."]);
}

/// ts: a sign-in the Bot's browser can't open says why on the Mac, and from a phone still brings the chat forward
#[tokio::test]
async fn a_sign_in_the_bots_browser_cant_open_says_why_on_the_mac_and_from_a_phone_still_brings_the_chat_forward() {
    let mut failing = BotHandoffOpeners::new(
        |_| Box::pin(async { panic!("a sign-in never opens in the system browser") }),
        |_| Box::pin(async { Ok(()) }),
    );
    failing.bot_browser = Some(Arc::new(|_, _, _, _| {
        Box::pin(async { Err(BotError::new("Close a browser tab before opening more than 20.")) })
    }));
    let error = open_bot_handoff(&sign_in(), BotHandoffOpenFrom::Desktop, &failing).await.unwrap_err();
    assert!(error.message().contains("Close a browser tab"));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let focused = Arc::new(Mutex::new(Vec::<String>::new()));
    let focused_sink = Arc::clone(&focused);
    let mut phone = failing.clone();
    phone.focus_chat = Arc::new(move |bot_id| {
        focused_sink.lock().unwrap().push(bot_id.to_owned());
        Box::pin(async { Ok(()) })
    });
    let error_sink = Arc::clone(&errors);
    phone.on_opener_error = Some(Arc::new(move |error| error_sink.lock().unwrap().push(error)));
    let opened = open_bot_handoff(&sign_in(), BotHandoffOpenFrom::Phone, &phone).await.unwrap();
    assert_eq!(opened, BotHandoffOpened::Focused);
    assert_eq!(*focused.lock().unwrap(), vec!["bot:ada"]);
    assert_eq!(errors.lock().unwrap().len(), 1);
}

/// ts: a rule's card opens the page only in the Bot's own tab: never the person's browser, where the step would act on their own session
#[tokio::test]
async fn a_rules_card_opens_the_page_only_in_the_bots_own_tab_never_the_persons_browser() {
    let ruled = card(|value| {
        value.action = "Make a purchase".to_owned();
        value.open = Some(HandoffOpenUrl { url: "https://shop.example/cart".to_owned() });
        value.source = BotHandoffSource::Rule;
        value.rule = Some(BotHandoffRule { id: "default.purchase".to_owned(), label: "Make a purchase".to_owned() });
    });
    assert_eq!(
        open(&ruled, BotHandoffOpenFrom::Desktop, Some(true), None).await,
        ("browser".to_owned(), vec!["browser bot:ada w-1 https://shop.example/cart handoff".to_owned()])
    );
    assert_eq!(
        open(&ruled, BotHandoffOpenFrom::Desktop, Some(false), None).await,
        ("none".to_owned(), vec!["browser bot:ada w-1 https://shop.example/cart handoff".to_owned()])
    );
    assert_eq!(open(&ruled, BotHandoffOpenFrom::Desktop, None, None).await, ("none".to_owned(), vec![]));
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut ops = BotHandoffOpeners::new(
        |_| Box::pin(async { panic!("the system browser has the person's cart, not the Bot's") }),
        |_| Box::pin(async { panic!("the Mac's own Open never moves the chat") }),
    );
    ops.bot_browser = Some(Arc::new(|_, _, _, _| {
        Box::pin(async { Err(BotError::new("Close a browser tab before opening more than 20.")) })
    }));
    let sink = Arc::clone(&errors);
    ops.on_opener_error = Some(Arc::new(move |error| sink.lock().unwrap().push(error)));
    let opened = open_bot_handoff(&ruled, BotHandoffOpenFrom::Desktop, &ops).await.unwrap();
    assert_eq!(opened, BotHandoffOpened::None);
    assert_eq!(errors.lock().unwrap().len(), 1);
}

#[allow(dead_code)]
fn _unused(_: BotResult<()>) {}
