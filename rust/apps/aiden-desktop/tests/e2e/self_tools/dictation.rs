//! `aiden_voice`'s search of what the person dictated, over dictations the app saved.

use aiden_e2e::{AppHarness, Options, ScriptedCall};
use aiden_json::json;
use aiden_voice::history::{DictationHistoryProvider, DictationHistoryStatus, resolve_dictation_history_policy};
use aiden_voice::history_store::DictationHistoryRecord;

use super::{ask, call, open_new_chat};

fn dictate(app: &AppHarness, id: &str, status: DictationHistoryStatus, text: &str) {
    let settings = app.state().services.settings.get_raw().unwrap_or_default();
    let policy = resolve_dictation_history_policy(&settings);
    let store = aiden_desktop::dictation::history_store(&app.paths().user_data, app.state().env.clock.clone(), policy);
    let saved = store.record(DictationHistoryRecord {
        id: id.to_owned(),
        status,
        text: text.to_owned(),
        raw_text: None,
        error: (status == DictationHistoryStatus::Failed).then(|| "Network down.".to_owned()),
        provider: DictationHistoryProvider::Openai,
        model_id: None,
        duration_seconds: 2.0,
        outcome: None,
        audio: None,
    });
    assert_eq!(saved, Ok(true));
}

fn search(query: Option<&str>) -> ScriptedCall {
    let mut search = call("aiden_voice", json!({ "action": "search_dictation_history" }));
    if let Some(query) = query {
        search.arguments.insert("query", query.into());
    }
    search
}

/// rust-only: a chat finds what the person dictated, also in a workspace that has no folder
/// (`workspace?.permission ?? "ask"`), and not in one with No Access
#[test]
fn a_chat_searches_the_saved_dictations_unless_its_workspace_gives_no_access() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    dictate(&app, "paint", DictationHistoryStatus::Completed, "Buy the Green paint");
    dictate(&app, "painter", DictationHistoryStatus::Completed, "Call the painter");
    dictate(&app, "silent", DictationHistoryStatus::Failed, "");

    app.with_app(|s| {
        s.services.stores.create_workspace("notes", Some("Notes"), Some("ask")).expect("a workspace without a folder");
        s.services.stores.create_workspace("closed", Some("Closed"), Some("none")).expect("a No Access workspace");
        s.reload_workspaces();
    });
    let find = |app: &mut AppHarness, prompt: &str| {
        let (answers, _) = ask(app, prompt, vec![search(Some("green")), search(None), search(Some("nothing like it"))]);
        answers.into_iter().map(|answer| answer.replace(' ', "")).collect::<Vec<_>>()
    };
    let check = |answers: &[String]| {
        assert!(answers[0].contains("\"count\":1") && answers[0].contains("BuytheGreenpaint"), "{answers:?}");
        assert!(answers[1].contains("\"count\":2") && answers[1].contains("Callthepainter"), "{answers:?}");
        assert!(!answers[1].contains("silent"), "a failed dictation without words is no result: {answers:?}");
        assert!(answers[2].contains("\"count\":0"), "{answers:?}");
    };
    check(&find(&mut app, "Dictation: in a folder."));
    open_new_chat(&mut app, "notes");
    check(&find(&mut app, "Dictation: without a folder."));

    open_new_chat(&mut app, "closed");
    let refused = find(&mut app, "Dictation: with no access.");
    assert!(refused.iter().all(|answer| answer.contains("unavailableinano-accesschat")), "{refused:?}");
}
