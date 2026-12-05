//! port-of: main/services/startup-ipc-admission.test.ts

use std::cell::RefCell;
use std::rc::Rc;

use aiden_json::{Value, json};
use aiden_shell_core::startup_gate::{InvokeOutcome, StartupGate, StartupGateError};

/// ts: holds invokes until startup admission opens, then answers them in arrival order
#[test]
fn holds_until_open_in_order() {
    let mut gate = StartupGate::new();
    let reads: Rc<RefCell<Vec<String>>> = Rc::default();
    let r = reads.clone();
    gate.handle("chats:list", move |_| {
        r.borrow_mut().push("chats:list".into());
        Ok(json!(["reconciled"]))
    })
    .unwrap();
    let r = reads.clone();
    gate.handle("settings:get", move |args| {
        let key = args.first().cloned().unwrap_or(Value::Null);
        r.borrow_mut().push(format!("settings:get:{}", key.as_str().unwrap_or("undefined")));
        Ok(json!({ "key": key }))
    })
    .unwrap();

    let InvokeOutcome::Held(list) = gate.invoke("chats:list", vec![]) else { panic!("held") };
    let InvokeOutcome::Held(settings) = gate.invoke("settings:get", vec![json!("appearance")]) else { panic!("held") };
    assert!(reads.borrow().is_empty(), "no handler may run before reconciliation");
    assert!(!gate.is_open());

    let answers = gate.open();
    assert_eq!(answers, vec![(list, Ok(json!(["reconciled"]))), (settings, Ok(json!({ "key": "appearance" })))]);
    assert_eq!(*reads.borrow(), ["chats:list", "settings:get:appearance"]);
}

/// ts: handlers registered after admission opens run immediately
#[test]
fn handlers_after_open_run_immediately() {
    let mut gate = StartupGate::new();
    gate.open();
    assert!(gate.open().is_empty());
    gate.handle("app:version", |_| Ok(json!("1.2.3"))).unwrap();
    assert_eq!(gate.invoke("app:version", vec![]), InvokeOutcome::Done(Ok(json!("1.2.3"))));
}

/// ts: held invokes still surface handler failures to the caller
#[test]
fn held_invokes_surface_failures() {
    let mut gate = StartupGate::new();
    gate.handle("chats:delete", |_| Err("chat is locked".into())).unwrap();
    let InvokeOutcome::Held(pending) = gate.invoke("chats:delete", vec![]) else { panic!("held") };
    let answers = gate.open();
    assert_eq!(answers, vec![(pending, Err("chat is locked".to_owned()))]);
}

/// ts: keeps duplicate registration errors from the underlying ipcMain
#[test]
fn duplicate_registration_errors() {
    let mut gate = StartupGate::new();
    gate.handle("app:ready", |_| Ok(Value::Bool(true))).unwrap();
    let error = gate.handle("app:ready", |_| Ok(Value::Bool(false))).unwrap_err();
    assert_eq!(error, StartupGateError::DuplicateHandler("app:ready".into()));
    assert!(error.to_string().contains("second handler"));
}
