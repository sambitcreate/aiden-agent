//! port-of: main/services/browser/approval.test.ts

use aiden_browser::policies::{
    BrowserApprovalExpiredError, BrowserApprovalTarget, assert_browser_tool_approval, prepare_browser_tool_approval,
};
use serde_json::json;

fn target() -> BrowserApprovalTarget {
    BrowserApprovalTarget {
        workspace_id: "workspace".to_owned(),
        tab_id: "tab-a".to_owned(),
        url: "https://example.test/settings".to_owned(),
        document_revision: "1:1".to_owned(),
        control_revision: 3,
    }
}

fn assert_expired<T: std::fmt::Debug>(res: Result<T, BrowserApprovalExpiredError>, expected_fragment: &str) {
    let err = res.expect_err("expected BrowserApprovalExpiredError");
    assert!(
        err.to_string().contains(expected_fragment),
        "expected BrowserApprovalExpiredError containing {expected_fragment:?}, got {err}"
    );
}

/// ts: approval binds omitted tabId to the exact reviewed tab and displays its page
#[test]
fn approval_binds_omitted_tab_id_to_the_exact_reviewed_tab_and_displays_its_page() {
    let args = json!({ "locator": "role=button[name='Save']" });
    let t = target();
    let approval = prepare_browser_tool_approval("browser_click", &args, t.clone()).unwrap();
    assert_eq!(approval.target.tab_id, "tab-a");
    assert!(approval.summary.contains("https://example.test/settings"));
    assert_browser_tool_approval(
        &approval,
        "browser_click",
        &json!({ "locator": "role=button[name='Save']", "tabId": "tab-a" }),
        &t,
    )
    .unwrap();
    let mut other = t;
    other.tab_id = "tab-b".to_owned();
    assert_expired(assert_browser_tool_approval(&approval, "browser_click", &args, &other), "tab changed");
}

/// ts: navigation start, same-URL reload, commit and human takeover expire approval
#[test]
fn navigation_start_same_url_reload_commit_and_human_takeover_expire_approval() {
    let args = json!({ "locator": "role=button[name='Save']" });
    let t = target();
    let approval = prepare_browser_tool_approval("browser_click", &args, t.clone()).unwrap();
    let mut c1 = t.clone();
    c1.document_revision = "2:1".to_owned();
    let mut c2 = t.clone();
    c2.document_revision = "2:2".to_owned();
    let mut c3 = t.clone();
    c3.control_revision = 4;
    let mut c4 = t.clone();
    c4.url = "https://other.test/settings".to_owned();
    let mut c5 = t;
    c5.workspace_id = "other".to_owned();
    assert_expired(assert_browser_tool_approval(&approval, "browser_click", &args, &c1), "page navigated");
    assert_expired(assert_browser_tool_approval(&approval, "browser_click", &args, &c2), "page navigated");
    assert_expired(assert_browser_tool_approval(&approval, "browser_click", &args, &c3), "user took control");
    assert_expired(assert_browser_tool_approval(&approval, "browser_click", &args, &c4), "page navigated");
    assert_expired(assert_browser_tool_approval(&approval, "browser_click", &args, &c5), "tab changed");
}

/// ts: approved action arguments cannot be changed or redirected after review
#[test]
fn approved_action_arguments_cannot_be_changed_or_redirected_after_review() {
    let args = json!({ "text": "reviewed text", "clear": true, "locator": "input[name=title]" });
    let t = target();
    let approval = prepare_browser_tool_approval("browser_type", &args, t.clone()).unwrap();
    for (changed, expected) in [
        (json!({ "text": "different", "clear": true, "locator": "input[name=title]" }), "arguments changed"),
        (json!({ "text": "reviewed text", "clear": false, "locator": "input[name=title]" }), "arguments changed"),
        (
            json!({ "text": "reviewed text", "clear": true, "locator": "input[name=title]", "tabId": "tab-b" }),
            "stale target",
        ),
        (json!({ "text": "reviewed text", "clear": true, "locator": "input[name=password]" }), "arguments changed"),
    ] {
        assert_expired(assert_browser_tool_approval(&approval, "browser_type", &changed, &t), expected);
    }
    assert_expired(assert_browser_tool_approval(&approval, "browser_evaluate", &args, &t), "tool changed");
    assert_browser_tool_approval(
        &approval,
        "browser_type",
        &json!({ "locator": "input[name=title]", "clear": true, "text": "reviewed text" }),
        &t,
    )
    .unwrap();
}

/// ts: captured target cannot drift with a mutable state object
#[test]
fn captured_target_cannot_drift_with_a_mutable_state_object() {
    let mut state = target();
    let approval = prepare_browser_tool_approval("browser_press", &json!({ "key": "Enter" }), state.clone()).unwrap();
    state.document_revision = "5:5".to_owned();
    assert_eq!(approval.target.document_revision, "1:1");
    assert_expired(
        assert_browser_tool_approval(&approval, "browser_press", &json!({ "key": "Enter" }), &state),
        "page navigated",
    );
}

/// ts: invalid targets and non-mutating tools cannot mint this approval
#[test]
fn invalid_targets_and_non_mutating_tools_cannot_mint_this_approval() {
    let mut bad_tab = target();
    bad_tab.tab_id = String::new();
    // TS also tries `controlRevision: NaN`; `control_revision` is a `u64`, so a non-integer
    // revision cannot be constructed (the production check keeps TS's safe-integer bound).
    let mut bad_rev = target();
    bad_rev.document_revision = String::new();
    for invalid in [bad_tab, bad_rev] {
        assert_expired(
            prepare_browser_tool_approval("browser_click", &json!({ "x": 1, "y": 2 }), invalid),
            "stale target",
        );
    }
    assert_expired(prepare_browser_tool_approval("browser_snapshot", &json!({}), target()), "stale target");
    assert_expired(
        prepare_browser_tool_approval("browser_click", &json!({ "tabId": "tab-b", "x": 1, "y": 2 }), target()),
        "stale target",
    );
}
