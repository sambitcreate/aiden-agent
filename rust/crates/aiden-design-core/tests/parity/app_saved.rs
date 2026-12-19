//! port-of: renderer/shared/design-canvas/app-saved.test.ts

use aiden_design_core::app_saved::{
    DesignAppSaveWatchOff, DesignAppSaved, DesignAppSavedOwn, parse_design_app_save_watch_off, parse_design_app_saved,
};
use aiden_json::{Object, Value, json};

fn base_obj(over: &[(&str, Option<Value>)]) -> Value {
    let mut obj = Object::new();
    obj.insert("workspaceId", json!("ws-1"));
    obj.insert("appRoot", json!("apps/web"));
    obj.insert("elapsedMs", json!(300));
    for (k, v) in over {
        match v {
            Some(val) => {
                obj.insert(*k, val.clone());
            }
            None => {
                obj.remove(k);
            }
        }
    }
    Value::Object(obj)
}

/// ts: parseDesignAppSaved keeps elapsedMs 0–2300 and a single-line own name of at most 120 characters
#[test]
fn parse_design_app_saved_keeps_elapsed_ms_and_single_line_own_name() {
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[]))),
        Some(DesignAppSaved {
            workspace_id: "ws-1".to_owned(),
            app_root: "apps/web".to_owned(),
            elapsed_ms: 300,
            own: None,
        })
    );
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[("appRoot", Some(json!("."))), ("elapsedMs", Some(json!(0))),]))),
        Some(DesignAppSaved { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), elapsed_ms: 0, own: None })
    );
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[("elapsedMs", Some(json!(2300)))]))),
        Some(DesignAppSaved {
            workspace_id: "ws-1".to_owned(),
            app_root: "apps/web".to_owned(),
            elapsed_ms: 2300,
            own: None,
        })
    );
    for elapsed in [Some(json!(-1)), Some(json!(2301)), Some(json!(1.5)), Some(json!("300")), None] {
        assert_eq!(parse_design_app_saved(Some(&base_obj(&[("elapsedMs", elapsed.clone())]))), None, "{elapsed:?}");
    }
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[(
            "own",
            Some(json!({ "name": "Header\u{202e}.tsx\n", "count": 1 })),
        )]))),
        Some(DesignAppSaved {
            workspace_id: "ws-1".to_owned(),
            app_root: "apps/web".to_owned(),
            elapsed_ms: 300,
            own: Some(DesignAppSavedOwn { name: "Header.tsx".to_owned(), count: 1 }),
        })
    );
    let max_name = "a".repeat(120);
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[("own", Some(json!({ "name": max_name, "count": 2 })),)]))),
        Some(DesignAppSaved {
            workspace_id: "ws-1".to_owned(),
            app_root: "apps/web".to_owned(),
            elapsed_ms: 300,
            own: Some(DesignAppSavedOwn { name: max_name, count: 2 }),
        })
    );
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[("own", Some(json!({ "name": "a".repeat(121), "count": 1 })))]))),
        None
    );
    assert_eq!(parse_design_app_saved(Some(&base_obj(&[("own", Some(json!({ "name": "", "count": 1 })))]))), None);
    assert_eq!(parse_design_app_saved(Some(&base_obj(&[("workspaceId", Some(json!("")))]))), None);
    assert_eq!(parse_design_app_saved(Some(&base_obj(&[("appRoot", Some(json!("../x")))]))), None);
    assert_eq!(parse_design_app_saved(Some(&json!(null))), None);
}

/// ts: an appSaved with paths or a negative count is null
#[test]
fn an_app_saved_with_paths_or_a_negative_count_is_null() {
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[("own", Some(json!({ "name": "src/Header.tsx", "count": 1 })))]))),
        None
    );
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[("own", Some(json!({ "name": "src\\Header.tsx", "count": 1 })))]))),
        None
    );
    assert_eq!(parse_design_app_saved(Some(&base_obj(&[("paths", Some(json!(["src/Header.tsx"])))]))), None);
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[("own", Some(json!({ "name": "Header.tsx", "count": -1 })))]))),
        None
    );
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[("own", Some(json!({ "name": "Header.tsx", "count": 0 })))]))),
        None
    );
    assert_eq!(
        parse_design_app_saved(Some(&base_obj(&[("own", Some(json!({ "name": "Header.tsx", "count": 1.5 })))]))),
        None
    );
}

/// ts: parseDesignAppSaveWatchOff keeps a workspace, an app root and the run's since, and nothing else (S312, S314, S325)
#[test]
fn parse_design_app_save_watch_off_keeps_workspace_app_root_and_since_only() {
    assert_eq!(
        parse_design_app_save_watch_off(Some(&json!({ "workspaceId": "ws-1", "appRoot": "apps/web", "since": 3 }))),
        Some(DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: "apps/web".to_owned(), since: 3 })
    );
    assert_eq!(
        parse_design_app_save_watch_off(Some(&json!({ "workspaceId": "ws-1", "appRoot": ".", "since": 0 }))),
        Some(DesignAppSaveWatchOff { workspace_id: "ws-1".to_owned(), app_root: ".".to_owned(), since: 0 })
    );
    for val in [
        json!(null),
        json!({}),
        json!({ "workspaceId": "ws-1", "appRoot": "." }),
        json!({ "workspaceId": "", "appRoot": ".", "since": 1 }),
        json!({ "workspaceId": "ws-1", "appRoot": "../x", "since": 1 }),
        json!({ "workspaceId": "ws-1", "appRoot": ".", "since": -1 }),
        json!({ "workspaceId": "ws-1", "appRoot": ".", "since": 1.5 }),
        json!({ "workspaceId": "ws-1", "appRoot": ".", "since": 1, "code": "EMFILE" }),
    ] {
        assert_eq!(parse_design_app_save_watch_off(Some(&val)), None, "{val:?}");
    }
}
