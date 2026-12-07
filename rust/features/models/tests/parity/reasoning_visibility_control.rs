//! port-of: renderer/components/reasoning-visibility-control.test.tsx

use aiden_feature_models::Look;
use aiden_feature_models::thinking::reasoning_visibility_control;
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{a11y_node, states};

struct State {
    visible: bool,
    disabled: bool,
    changes: Vec<bool>,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let look = Look::fallback(false);
    rune::row().fill(look.p.window_base).padding(40.0).child(reasoning_visibility_control(
        "reasoning",
        s.visible,
        s.disabled,
        |s: &mut State, v| s.changes.push(v),
        &look.p,
        &look.t,
    ))
}

fn mount(visible: bool, disabled: bool) -> Harness<State> {
    Harness::mount(State { visible, disabled, changes: Vec::new() }, view, (300.0, 200.0), false)
}

/// ts: renders an accessible local reasoning visibility switch
#[test]
fn renders_an_accessible_local_reasoning_visibility_switch() {
    let mut visible = mount(true, false);
    let node = a11y_node(&visible, "reasoning").expect("the switch");
    assert_eq!(node["role"], "switch");
    assert!(states(&visible, "reasoning").iter().any(|s| s == "checked"));
    assert_eq!(node["name"], "Hide local model reasoning");
    assert!(visible.elements().iter().any(|e| e.text.as_deref() == Some("Reasoning")));
    assert!(visible.click("reasoning"));
    assert_eq!(visible.state().changes, [false], "a press flips the visibility");

    let mut hidden = mount(false, true);
    let node = a11y_node(&hidden, "reasoning").expect("the switch");
    assert!(!states(&hidden, "reasoning").iter().any(|s| s == "checked"));
    assert_eq!(node["name"], "Show local model reasoning");
    assert!(states(&hidden, "reasoning").iter().any(|s| s == "disabled"));
    hidden.click("reasoning");
    assert!(hidden.state().changes.is_empty(), "a disabled switch never changes");
}
