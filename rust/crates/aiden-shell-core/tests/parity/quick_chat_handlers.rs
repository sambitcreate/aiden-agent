//! port-of: main/handlers/quick-chat.test.ts

use std::sync::{Arc, Mutex};

use aiden_json::json;
use aiden_shell_core::quick_chat::{
    QuickChatExpandResult, QuickChatHandoffCompletePayload, QuickChatOpenSource, QuickChatWindowMode,
};
use aiden_shell_core::quick_chat_handlers::{
    DesktopHandoffTicketStore, ExpansionReportInfo, QuickChatEventSender, QuickChatHandlerCore, QuickChatHandlerHooks,
    QuickChatWindowControlPort,
};

struct RecordingWindowPort {
    log: Arc<Mutex<Vec<String>>>,
}

impl QuickChatWindowControlPort for RecordingWindowPort {
    fn toggle_quick_chat(&self, source: QuickChatOpenSource) -> bool {
        self.log.lock().unwrap().push(format!("toggle:{}", source.as_str()));
        true
    }
    fn hide_quick_chat(&self) {
        self.log.lock().unwrap().push("hide".to_owned());
    }
    fn set_quick_chat_mode(&self, mode: QuickChatWindowMode) {
        self.log.lock().unwrap().push(format!("mode:{}", mode.as_str()));
    }
    fn suppress_quick_chat_blur_hide(&self, duration_ms: Option<u64>) {
        let suffix = duration_ms.map_or_else(|| "default".to_owned(), |v| v.to_string());
        self.log.lock().unwrap().push(format!("suppress:{suffix}"));
    }
    fn reset_quick_chat_blur_suppression(&self) {
        self.log.lock().unwrap().push("reset-suppress".to_owned());
    }
    fn notify_quick_chat_handoff_complete(&self, payload: QuickChatHandoffCompletePayload) {
        self.log.lock().unwrap().push(format!("handoff-complete:{}", payload.kind()));
    }
}

type NavigateHook = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;
type AccessHook = Box<dyn Fn(QuickChatEventSender, &str) -> Result<(), String> + Send + Sync>;
type InspectHook = Box<dyn Fn(&str) -> Result<ExpansionReportInfo, String> + Send + Sync>;
type ReportSink = Box<dyn FnOnce(ExpansionReportInfo) + Send>;
type BeginReportHook = Box<dyn Fn() -> ReportSink + Send + Sync>;

struct TestHooks {
    navigate: NavigateHook,
    assert_access: Option<AccessHook>,
    inspect_state: Option<InspectHook>,
    begin_report: Option<BeginReportHook>,
}

impl QuickChatHandlerHooks for TestHooks {
    fn navigate_main_window(&self, path: &str) -> Result<(), String> {
        (self.navigate)(path)
    }
    fn assert_chat_access(&self, sender: QuickChatEventSender, chat_id: &str) -> Result<(), String> {
        if let Some(f) = &self.assert_access { f(sender, chat_id) } else { Ok(()) }
    }
    fn begin_expansion_report(&self) -> Option<Box<dyn FnOnce(ExpansionReportInfo) + Send>> {
        self.begin_report.as_ref().map(|f| f())
    }
    fn inspect_chat_expansion_state(&self, chat_id: &str) -> Result<ExpansionReportInfo, String> {
        if let Some(f) = &self.inspect_state {
            f(chat_id)
        } else {
            Ok(ExpansionReportInfo { during_stream: false, was_ephemeral: false })
        }
    }
}

/// ts: quickChat handlers enforce sender gates across toggle, hide, setMode, suppressBlur, openSettings, and expandToMain
#[test]
fn quick_chat_handlers_enforce_sender_gates() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let tickets = Arc::new(Mutex::new(DesktopHandoffTicketStore::new()));
    let nav_log = Arc::clone(&log);
    let core = QuickChatHandlerCore::new(
        Arc::new(RecordingWindowPort { log: Arc::clone(&log) }),
        tickets,
        Arc::new(TestHooks {
            navigate: Box::new(move |p| {
                nav_log.lock().unwrap().push(format!("nav:{p}"));
                Ok(())
            }),
            assert_access: None,
            inspect_state: None,
            begin_report: None,
        }),
    );

    // quickChat:toggle allows mainWindow and quickChat, rejects untrusted.
    assert!(core.toggle(QuickChatEventSender::MainWindow).unwrap());
    assert!(core.toggle(QuickChatEventSender::QuickChat).unwrap());
    assert!(core.toggle(QuickChatEventSender::Untrusted).unwrap_err().contains("Untrusted"));

    // quickChat-only handlers reject BOTH mainWindow and untrusted senders.
    for sender in [QuickChatEventSender::MainWindow, QuickChatEventSender::Untrusted] {
        assert!(core.hide(sender).unwrap_err().contains("Untrusted"));
        assert!(core.set_mode(sender, "starter").unwrap_err().contains("Untrusted"));
        assert!(core.suppress_blur(sender, Some(100.0)).unwrap_err().contains("Untrusted"));
        assert!(core.open_settings(sender, "providers").unwrap_err().contains("Untrusted"));
        assert!(core.expand_to_main(sender, &json!({"kind": "draft"})).unwrap_err().contains("Untrusted"));
    }

    // Valid quickChat calls succeed.
    assert!(core.hide(QuickChatEventSender::QuickChat).unwrap());
    assert!(core.set_mode(QuickChatEventSender::QuickChat, "modal").unwrap());
    assert!(core.suppress_blur(QuickChatEventSender::QuickChat, Some(1200.0)).unwrap());
    assert!(core.open_settings(QuickChatEventSender::QuickChat, "providers").unwrap());
    assert!(
        core.open_settings(QuickChatEventSender::QuickChat, "not-a-section")
            .unwrap_err()
            .contains("Invalid settings section")
    );

    assert_eq!(
        *log.lock().unwrap(),
        vec![
            "toggle:command",
            "toggle:command",
            "hide",
            "mode:modal",
            "suppress:1200",
            "hide",
            "nav:/quick-chat-handoff/settings/providers",
        ]
    );
}

/// ts: quickChat:expandToMain creates tickets, notifies on claim, and cleans up tickets + blur suppression on navigation failure
#[test]
fn quick_chat_expand_to_main_creates_tickets_notifies_on_claim_and_cleans_up_on_failure() {
    // 1. Draft expand succeeds and hides quick chat + sends handoff-complete ONLY after navigation confirms.
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let tickets = Arc::new(Mutex::new(DesktopHandoffTicketStore::new()));
    let nav_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let claimed_text = Arc::new(Mutex::new(None::<String>));

    let nav_paths_c = Arc::clone(&nav_paths);
    let tickets_c = Arc::clone(&tickets);
    let log_c = Arc::clone(&log);
    let claimed_text_c = Arc::clone(&claimed_text);
    let draft_core = QuickChatHandlerCore::new(
        Arc::new(RecordingWindowPort { log: Arc::clone(&log) }),
        Arc::clone(&tickets),
        Arc::new(TestHooks {
            navigate: Box::new(move |path| {
                nav_paths_c.lock().unwrap().push(path.to_owned());
                let id = path.strip_prefix("/quick-chat-handoff/draft/").unwrap();
                let claimed = tickets_c.lock().unwrap().claim_draft(id).unwrap();
                *claimed_text_c.lock().unwrap() = Some(claimed.text);
                assert!(
                    !log_c.lock().unwrap().iter().any(|e| e == "handoff-complete:draft"),
                    "must not clear Quick Chat draft before main window confirms open",
                );
                Ok(())
            }),
            assert_access: None,
            inspect_state: None,
            begin_report: None,
        }),
    );

    let draft_result = draft_core
        .expand_to_main(
            QuickChatEventSender::QuickChat,
            &json!({ "kind": "draft", "workspaceId": "ws-1", "text": "hello", "attachments": [] }),
        )
        .unwrap();
    assert_eq!(draft_result, QuickChatExpandResult { ok: true });
    assert_eq!(nav_paths.lock().unwrap().len(), 1);
    assert!(nav_paths.lock().unwrap()[0].starts_with("/quick-chat-handoff/draft/"));
    assert_eq!(claimed_text.lock().unwrap().as_deref(), Some("hello"));
    assert!(log.lock().unwrap().iter().any(|e| e == "handoff-complete:draft"));
    assert!(log.lock().unwrap().iter().any(|e| e == "hide"));

    // 2. Draft expand that claims ticket and then fails MUST NOT clear or hide Quick Chat.
    let fail_log = Arc::new(Mutex::new(Vec::<String>::new()));
    let fail_tickets = Arc::new(Mutex::new(DesktopHandoffTicketStore::new()));
    let fail_tickets_c = Arc::clone(&fail_tickets);
    let failing_draft = QuickChatHandlerCore::new(
        Arc::new(RecordingWindowPort { log: Arc::clone(&fail_log) }),
        Arc::clone(&fail_tickets),
        Arc::new(TestHooks {
            navigate: Box::new(move |path| {
                let id = path.strip_prefix("/quick-chat-handoff/draft/").unwrap();
                let _ = fail_tickets_c.lock().unwrap().claim_draft(id);
                Err("Main window is busy".to_owned())
            }),
            assert_access: None,
            inspect_state: None,
            begin_report: None,
        }),
    );
    let failed_draft_res = failing_draft
        .expand_to_main(
            QuickChatEventSender::QuickChat,
            &json!({ "kind": "draft", "workspaceId": "ws-1", "text": "keep my typed text", "attachments": [] }),
        )
        .unwrap();
    assert_eq!(failed_draft_res, QuickChatExpandResult { ok: false });
    assert!(!fail_log.lock().unwrap().iter().any(|e| e == "handoff-complete:draft"));
    assert!(!fail_log.lock().unwrap().iter().any(|e| e == "hide"));
    assert!(fail_log.lock().unwrap().iter().any(|e| e == "reset-suppress"));

    // 3. Chat expand failure runs deferred detach immediately (via abandonChat).
    let chat_fail_log = Arc::new(Mutex::new(Vec::<String>::new()));
    let chat_fail_tickets = Arc::new(Mutex::new(DesktopHandoffTicketStore::new()));
    let deferred_detach_ran = Arc::new(Mutex::new(false));
    let registered_deferred = Arc::new(Mutex::new(false));

    let tickets_ref = Arc::clone(&chat_fail_tickets);
    let ran_ref = Arc::clone(&deferred_detach_ran);
    let reg_ref = Arc::clone(&registered_deferred);
    let failing_chat = QuickChatHandlerCore::new(
        Arc::new(RecordingWindowPort { log: Arc::clone(&chat_fail_log) }),
        Arc::clone(&chat_fail_tickets),
        Arc::new(TestHooks {
            navigate: Box::new(move |_| {
                let ran_inner = Arc::clone(&ran_ref);
                let ok = tickets_ref.lock().unwrap().defer_detach_if_pending(
                    "chat-fail",
                    "quick-doc-1",
                    Box::new(move || {
                        *ran_inner.lock().unwrap() = true;
                    }),
                );
                *reg_ref.lock().unwrap() = ok;
                Err("Main window unavailable".to_owned())
            }),
            assert_access: None,
            inspect_state: None,
            begin_report: None,
        }),
    );

    let failed_chat = failing_chat
        .expand_to_main(
            QuickChatEventSender::QuickChat,
            &json!({ "kind": "chat", "chatId": "chat-fail", "draftText": "unsent" }),
        )
        .unwrap();
    assert_eq!(failed_chat, QuickChatExpandResult { ok: false });
    assert!(*registered_deferred.lock().unwrap(), "deferred detach must register for pending ticket");
    assert!(*deferred_detach_ran.lock().unwrap(), "failed chat expand must run deferred detach immediately");
    assert!(
        chat_fail_tickets.lock().unwrap().claim_chat("chat-fail").is_none(),
        "failed expand must clean up its ticket"
    );
    assert!(chat_fail_log.lock().unwrap().iter().any(|e| e == "reset-suppress"));
}

/// ts: quickChat:expandToMain captures analytics reporter before async lookup and reports once on claim only
#[test]
fn quick_chat_expand_to_main_captures_analytics_reporter_before_lookup_and_reports_once_on_claim() {
    let order = Arc::new(Mutex::new(Vec::<String>::new()));
    let reported = Arc::new(Mutex::new(Vec::<ExpansionReportInfo>::new()));
    let tickets = Arc::new(Mutex::new(DesktopHandoffTicketStore::new()));

    let order_nav = Arc::clone(&order);
    let order_begin = Arc::clone(&order);
    let order_inspect = Arc::clone(&order);
    let reported_c = Arc::clone(&reported);
    let core = QuickChatHandlerCore::new(
        Arc::new(RecordingWindowPort { log: Arc::new(Mutex::new(Vec::new())) }),
        Arc::clone(&tickets),
        Arc::new(TestHooks {
            navigate: Box::new(move |_| {
                order_nav.lock().unwrap().push("navigate".to_owned());
                Ok(())
            }),
            assert_access: None,
            inspect_state: Some(Box::new(move |_| {
                order_inspect.lock().unwrap().push("inspect".to_owned());
                Ok(ExpansionReportInfo { during_stream: true, was_ephemeral: true })
            })),
            begin_report: Some(Box::new(move || {
                order_begin.lock().unwrap().push("capture-consent".to_owned());
                let order_emit = Arc::clone(&order_begin);
                let reported_emit = Arc::clone(&reported_c);
                Box::new(move |info| {
                    order_emit.lock().unwrap().push("emit".to_owned());
                    reported_emit.lock().unwrap().push(info);
                }) as Box<dyn FnOnce(ExpansionReportInfo) + Send>
            })),
        }),
    );

    core.expand_to_main(QuickChatEventSender::QuickChat, &json!({ "kind": "chat", "chatId": "chat-ephem" })).unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["capture-consent", "inspect", "navigate"]);
    assert_eq!(reported.lock().unwrap().len(), 0, "must not report before main claims ticket");

    let claimed = tickets.lock().unwrap().claim_chat("chat-ephem").unwrap();
    if let Some(cb) = claimed.on_claimed {
        cb();
    }
    assert_eq!(*reported.lock().unwrap(), vec![ExpansionReportInfo { during_stream: true, was_ephemeral: true }]);
}

/// ts: quickChat:expandToMain enforces assertChatAccess before creating a ticket or suppressing blur
#[test]
fn quick_chat_expand_to_main_enforces_assert_chat_access_before_creating_ticket_or_suppressing_blur() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let tickets = Arc::new(Mutex::new(DesktopHandoffTicketStore::new()));
    let navigated = Arc::new(Mutex::new(0usize));
    let nav_c = Arc::clone(&navigated);

    let core = QuickChatHandlerCore::new(
        Arc::new(RecordingWindowPort { log: Arc::clone(&log) }),
        Arc::clone(&tickets),
        Arc::new(TestHooks {
            navigate: Box::new(move |_| {
                *nav_c.lock().unwrap() += 1;
                Ok(())
            }),
            assert_access: Some(Box::new(|_, chat_id| {
                if chat_id != "chat-owned" {
                    Err("Unauthorized Quick Chat conversation access.".to_owned())
                } else {
                    Ok(())
                }
            })),
            inspect_state: None,
            begin_report: None,
        }),
    );

    let err = core
        .expand_to_main(QuickChatEventSender::QuickChat, &json!({ "kind": "chat", "chatId": "chat-other" }))
        .unwrap_err();
    assert!(err.contains("Unauthorized Quick Chat conversation access"));
    assert!(!log.lock().unwrap().iter().any(|e| e.starts_with("suppress:")));
    assert_eq!(*navigated.lock().unwrap(), 0);
    assert!(tickets.lock().unwrap().claim_chat("chat-other").is_none());
}

/// ts: quickChat:expandToMain preserves ephemeral flag on draft handoff and analytics
#[test]
fn quick_chat_expand_to_main_preserves_ephemeral_flag_on_draft_handoff_and_analytics() {
    let tickets = Arc::new(Mutex::new(DesktopHandoffTicketStore::new()));
    let reported = Arc::new(Mutex::new(Vec::<ExpansionReportInfo>::new()));
    let claimed_info = Arc::new(Mutex::new(None::<(bool, String)>));

    let tickets_c = Arc::clone(&tickets);
    let claimed_c = Arc::clone(&claimed_info);
    let reported_c = Arc::clone(&reported);
    let core = QuickChatHandlerCore::new(
        Arc::new(RecordingWindowPort { log: Arc::new(Mutex::new(Vec::new())) }),
        Arc::clone(&tickets),
        Arc::new(TestHooks {
            navigate: Box::new(move |nav_path| {
                let id = nav_path.strip_prefix("/quick-chat-handoff/draft/").unwrap();
                let claimed = tickets_c.lock().unwrap().claim_draft(id).unwrap();
                *claimed_c.lock().unwrap() = Some((claimed.ephemeral, claimed.text));
                Ok(())
            }),
            assert_access: None,
            inspect_state: None,
            begin_report: Some(Box::new(move || {
                let rep = Arc::clone(&reported_c);
                Box::new(move |info| rep.lock().unwrap().push(info))
            })),
        }),
    );

    let result = core
        .expand_to_main(
            QuickChatEventSender::QuickChat,
            &json!({
                "kind": "draft",
                "workspaceId": "default",
                "text": "Quick note",
                "attachments": [],
                "ephemeral": true
            }),
        )
        .unwrap();
    assert_eq!(result, QuickChatExpandResult { ok: true });
    assert_eq!(*claimed_info.lock().unwrap(), Some((true, "Quick note".to_owned())));
    assert_eq!(*reported.lock().unwrap(), vec![ExpansionReportInfo { during_stream: false, was_ephemeral: true }]);
}
