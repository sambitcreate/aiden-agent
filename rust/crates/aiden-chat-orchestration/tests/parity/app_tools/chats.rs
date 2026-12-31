//! `main/services/chat-manage-tool.test.ts`.
//!
//! port-of: main/services/chat-manage-tool.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::chats::{
    ChatManagePort, ChatSearch, ChatSetup, ManagedChat, Privilege, aiden_manage_chats_tool,
};
use aiden_json::{Value, json};
use aiden_tools::seam::{ToolCall, ToolSpec};
use pretty_assertions::assert_eq;

use super::{answer, at, call, is_outside, refused};

fn chat(id: &str, workspace: &str, privilege: Privilege) -> ManagedChat {
    ManagedChat {
        id: id.to_owned(),
        title: id.to_owned(),
        workspace_id: workspace.to_owned(),
        workspace_privilege: privilege,
        updated_at: 200,
        message_count: None,
        pinned: None,
        done: None,
        provider_id: None,
        model: None,
    }
}

type Search = Box<dyn Fn(&ChatSearch<'_>) + Send + Sync>;

struct Port {
    search: Search,
    configured: Mutex<Vec<ChatSetup>>,
}

impl ChatManagePort for Port {
    fn list(&self, _workspace: &str) -> Result<Vec<ManagedChat>, String> {
        Ok(vec![
            chat("chat-ask", "ws-ask", Privilege::Ask),
            chat("chat-other", "ws-ask", Privilege::Ask),
            chat("chat-full", "ws-full", Privilege::Full),
            chat("chat-other-ws", "ws-other", Privilege::Ask),
        ])
    }
    fn meta(&self, id: &str) -> Result<Option<ManagedChat>, String> {
        Ok(self.list("")?.into_iter().find(|chat| chat.id == id))
    }
    fn read(&self, _: &str, _: usize, _: usize, _: usize) -> Result<Vec<Value>, String> {
        Ok(vec![json!({ "id": "m1", "role": "user", "content": "hello", "createdAt": 100 })])
    }
    fn search(&self, search: &ChatSearch<'_>) -> Result<Vec<Value>, String> {
        (self.search)(search);
        Ok(vec![])
    }
    fn rename(&self, id: &str, title: &str) -> Result<Value, String> {
        Ok(json!({ "id": id, "title": title }))
    }
    fn triage(&self, _: &str, pinned: Option<bool>, done: Option<bool>) -> Result<Value, String> {
        Ok(json!({ "pinned": pinned == Some(true), "done": done == Some(true) }))
    }
    fn fork(&self, _: &str) -> Result<Value, String> {
        Ok(json!({ "id": "chat-fork" }))
    }
    fn create(&self, workspace: &str, title: Option<&str>) -> Result<Value, String> {
        Ok(json!({ "id": "chat-new", "title": title, "workspaceId": workspace }))
    }
    fn switch(&self, _: &str) -> Result<Value, String> {
        Ok(json!({ "status": "opened" }))
    }
    fn configure(&self, setup: &ChatSetup) -> Result<Value, String> {
        self.configured.lock().unwrap().push(setup.clone());
        Ok(json!({}))
    }
}

fn tool(search: impl Fn(&ChatSearch<'_>) + Send + Sync + 'static) -> (ToolSpec, Arc<Port>) {
    let port = Arc::new(Port { search: Box::new(search), configured: Mutex::default() });
    (aiden_manage_chats_tool("chat-ask", "ws-ask", Privilege::Ask, port.clone()), port)
}

#[test]
fn a_chat_reaches_only_its_own_workspace_and_never_more_access_than_it_has() {
    assert!(Privilege::Ask.may_reach(Privilege::None) && !Privilege::Ask.may_reach(Privilege::Full));
    assert_eq!(Privilege::parse("something new"), Privilege::Full);
    let (tool, _) = tool(|search| assert_eq!(search.privilege, Privilege::Ask));
    let listed = answer(&tool, json!({ "action": "list" }));
    let ids: Vec<&str> =
        at(&listed, "chats").as_array().unwrap().iter().filter_map(|chat| at(chat, "id").as_str()).collect();
    assert_eq!(ids, ["chat-ask", "chat-other"]);
    refused(&tool, json!({ "action": "read", "chatId": "chat-full" }), "higher-privilege workspace");
    refused(&tool, json!({ "action": "read", "chatId": "chat-other-ws" }), "different workspace");
    refused(&tool, json!({ "action": "list", "workspaceId": "ws-other" }), "Cross-workspace chat listing");
    refused(
        &tool,
        json!({ "action": "search", "query": "x", "workspaceId": "ws-other" }),
        "Cross-workspace chat search",
    );
    for action in ["rename", "pin", "done", "fork", "switch", "configure"] {
        let args = json!({ "action": action, "chatId": "chat-full", "title": "Hijack", "thinkingLevel": "high" });
        refused(&tool, args, "higher-privilege workspace");
    }
    refused(&tool, json!({ "action": "fork", "chatId": "chat-ask" }), "idle chatId");
}

#[test]
fn other_chats_words_taint_the_run_and_its_own_do_not() {
    let (tool, _) = tool(|_| {});
    assert!(is_outside(&call(&tool, json!({ "action": "search", "query": "hello" })).unwrap()));
    assert!(is_outside(&call(&tool, json!({ "action": "read", "chatId": "chat-other" })).unwrap()));
    assert!(!is_outside(&call(&tool, json!({ "action": "read" })).unwrap()));
}

#[test]
fn a_model_and_its_provider_change_together() {
    let (tool, port) = tool(|_| {});
    refused(&tool, json!({ "action": "configure", "model": "m" }), "both providerId and model");
    refused(&tool, json!({ "action": "configure" }), "Provide providerId, model, or thinkingLevel");
    call(&tool, json!({ "action": "configure", "providerId": "p", "model": "m", "thinkingLevel": "high" })).unwrap();
    let setup = port.configured.lock().unwrap().remove(0);
    assert_eq!((setup.chat_id.as_str(), setup.thinking_level.as_deref()), ("chat-ask", Some("high")));
}

/// ts: a search arriving as another finishes never makes three run at once
/// Two searches run at once, a waiting one gets the freed place before a newer one, and stopping a
/// waiting search ends it without using a place.
#[test]
fn at_most_two_searches_run_at_once_in_the_order_they_came() {
    let running = Arc::new(AtomicUsize::new(0));
    let (started, starts): (Sender<String>, Receiver<String>) = channel();
    let (finish, finishes) = channel::<()>();
    let finishes = Mutex::new(finishes);
    let peak = Arc::new(AtomicUsize::new(0));
    let (tool, _) = tool({
        let (running, peak) = (Arc::clone(&running), Arc::clone(&peak));
        let started = Mutex::new(started);
        move |search| {
            peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            started.lock().unwrap().send(search.query.to_owned()).unwrap();
            finishes.lock().unwrap().recv().unwrap();
            running.fetch_sub(1, Ordering::SeqCst);
        }
    });
    let wait = Duration::from_secs(20);
    std::thread::scope(|scope| {
        let run = |query: &'static str, signal: Option<AbortSignal>| {
            let tool = &tool;
            scope.spawn(move || {
                let args = json!({ "action": "search", "query": query });
                tool.call(&ToolCall::new(query, args), signal.as_ref()).map(|_| ()).map_err(|error| error.message)
            })
        };
        let first = run("one", None);
        assert_eq!(starts.recv_timeout(wait).unwrap(), "one");
        let second = run("two", None);
        assert_eq!(starts.recv_timeout(wait).unwrap(), "two");
        let stop = AbortSignal::new();
        let stopped = run("stopped", Some(stop.clone()));
        while stop.listener_count() == 0 {
            std::thread::yield_now();
        }
        stop.abort();
        assert_eq!(stopped.join().unwrap(), Err("Chat search was cancelled.".to_owned()));
        let third = run("three", None);
        assert!(starts.recv_timeout(Duration::from_millis(50)).is_err(), "a third search waits");
        for _ in 0..3 {
            finish.send(()).unwrap();
        }
        assert_eq!(starts.recv_timeout(wait).unwrap(), "three");
        for search in [first, second, third] {
            search.join().unwrap().unwrap();
        }
    });
    assert_eq!((peak.load(Ordering::SeqCst), running.load(Ordering::SeqCst)), (2, 0));
}
