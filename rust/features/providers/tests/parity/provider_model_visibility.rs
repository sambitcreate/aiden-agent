//! port-of: renderer/components/settings/provider-model-visibility.test.tsx

use aiden_feature_providers::dialogs;
use aiden_feature_providers::fake::{FakeProvidersHost, builtin};
use aiden_feature_providers::model_visibility::VisibilityChange;
use aiden_feature_providers::{ProvidersReply, ProvidersRequest};
use aiden_json::json;
use aiden_rune_test::Harness;

use crate::{click, has_text, mount, states};

const HIDE_ALL: &str = "model-visibility-hide-all-google";
const SHOW_ALL: &str = "model-visibility-show-all-google";
const MANAGE: &str = "model-visibility-manage-google";
const CONTROLS: &str = "model-visibility-controls-google";

/// Google's setup dialog with Advanced open; `hidden` of its two models hidden.
fn open(hidden: &[&str], scope: Option<&str>) -> Harness<FakeProvidersHost> {
    let google = builtin("google", "Google", &["gemini-pro", "gemini-flash"], true);
    let mut host = FakeProvidersHost::with_providers(vec![google.clone()]);
    host.hidden =
        (!hidden.is_empty()).then(|| json!({ "google": { "defaultVisibility": "shown", "exceptions": hidden } }));
    host.gemini_scope = scope.map(str::to_owned);
    let mut h = mount(host);
    h.update(|s, tx| dialogs::open_builtin_setup(s, &google, Some("api_key"), tx));
    h.settle();
    click(&mut h, "builtin-provider-advanced");
    h
}

fn disabled(h: &Harness<FakeProvidersHost>, key: &str) -> bool {
    states(h, key).contains(&"disabled".to_owned())
}

/// ts: provider visibility keeps bulk state visible and discloses individual controls accessibly
#[test]
fn provider_visibility_keeps_bulk_state_visible_and_discloses_individual_controls_accessibly() {
    let mut h = open(&["gemini-pro"], None);
    assert!(h.by_role("button", "Hide all").is_some());
    assert!(h.by_role("button", "Show all").is_some());
    assert!(has_text(&h, "1 shown · 1 hidden"));
    assert!(h.by_role("button", "Manage individual models").is_some());
    assert!(states(&h, MANAGE).contains(&"collapsed".to_owned()), "{:?}", states(&h, MANAGE));
    assert!(h.by_key(CONTROLS).is_none());
    click(&mut h, MANAGE);
    assert!(states(&h, MANAGE).contains(&"expanded".to_owned()));
    assert!(h.by_key(CONTROLS).is_some());
    assert_eq!(h.all_by_role("switch").len(), 2);

    let all = open(&["gemini-pro", "gemini-flash"], None);
    assert!(has_text(&all, "All models are hidden from new model selections"));
    assert!(all.by_key(HIDE_ALL).is_none(), "nothing is left to hide");
}

/// ts: bulk visibility is atomic and disables every competing mutation while pending
#[test]
fn bulk_visibility_is_atomic_and_disables_every_competing_mutation_while_pending() {
    for (key, label, hide) in [(HIDE_ALL, "Hiding…", true), (SHOW_ALL, "Showing…", false)] {
        let mut h = open(&["gemini-pro"], None);
        click(&mut h, MANAGE);
        click(&mut h, key);
        let sent: Vec<_> = h.state().requests.iter().map(|(_, request)| request.clone()).collect();
        let change = if hide {
            VisibilityChange::HideAll { models: vec!["gemini-pro".to_owned(), "gemini-flash".to_owned()] }
        } else {
            VisibilityChange::ShowAll
        };
        assert_eq!(sent, [ProvidersRequest::SetVisibility { provider_id: "google".to_owned(), change }]);
        assert!(h.by_role("button", label).is_some());
        let switches: Vec<String> = h.all_by_role("switch").iter().map(|node| node.key().to_owned()).collect();
        assert_eq!(switches.len(), 2);
        for control in [HIDE_ALL, SHOW_ALL].into_iter().chain(switches.iter().map(String::as_str)) {
            let control = control.rsplit('/').next().unwrap();
            assert!(disabled(&h, control), "{control} while {label}");
        }
        h.update(|s, tx| s.respond(ProvidersReply::Visibility(Err("Read-only profile.".to_owned())), tx));
        h.settle();
        assert!(!disabled(&h, HIDE_ALL) && !disabled(&h, SHOW_ALL));
        assert_eq!(h.state().toasts.len(), 1, "the failure is reported");
    }
}

/// ts: transcription-only policy explains the gate instead of exposing no-op controls
#[test]
fn transcription_only_policy_explains_the_gate_instead_of_exposing_no_op_controls() {
    let h = open(&[], Some("transcription_only"));
    assert!(has_text(&h, "hidden by transcription-only access"));
    assert!(has_text(&h, "Change Gemini access to Full models"));
    for key in [HIDE_ALL, SHOW_ALL, MANAGE, CONTROLS] {
        assert!(h.by_key(key).is_none(), "{key}");
    }
}
