//! A task without a model of its own follows the saved app default, as `prepareLlm` in
//! `main/services/schedule-execution.ts:478-505` does, and nothing else.

use aiden_e2e::{AppHarness, Options};
use aiden_feature_models::ModelSelection;
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_feature_scheduled::editor::{APP_DEFAULT_PROVIDER, EditorAction, EditorSelect};

use crate::scheduled_storage_mcp::{recorded_runs, run_field, save_scheduled_task, stored_tasks};

fn choose(app: &mut AppHarness, provider: &str, model: &str) {
    let (provider_id, model) = (provider.to_owned(), model.to_owned());
    app.h.update(move |s, _| {
        s.providers.selection = ModelSelection { provider_id, model, thinking_level: None };
        s.save_selection();
    });
    app.pump();
}

/// A saved task on "App default (follows your selection)"; its id.
fn save_unpinned(app: &mut AppHarness, name: &str, prompt: &str) -> String {
    let (id, _) = save_scheduled_task(app, name, prompt);
    let edited = id.clone();
    app.h.update(move |s, _| {
        s.scheduled_open_edit(edited);
        s.scheduled_editor_action(EditorAction::Choose(EditorSelect::Provider, APP_DEFAULT_PROVIDER.to_owned()));
        s.scheduled_editor_review();
        s.scheduled_editor_save();
    });
    app.pump();
    let tasks = stored_tasks(&app.paths().user_data);
    let task = tasks.iter().find(|task| run_field(task, "id") == Some(id.as_str())).expect("the saved task");
    assert_eq!(run_field(task, "providerId"), None, "{task:?}");
    id
}

/// Runs the task by hand; the result and error of that run.
fn run(app: &mut AppHarness, task_id: &str) -> (String, String) {
    let ids = |a: &AppHarness| -> Vec<String> {
        recorded_runs(a, task_id).iter().filter_map(|run| run_field(run, "id").map(str::to_owned)).collect()
    };
    let before = ids(app);
    let ended = |a: &AppHarness| {
        recorded_runs(a, task_id).into_iter().find(|run| {
            let new = run_field(run, "id").is_some_and(|id| before.iter().all(|old| old != id));
            new && run_field(run, "result").is_some_and(|result| result != "running")
        })
    };
    // The record is written before the window hears of the end, and it takes no **Run now** until then.
    app.wait_until("the last run to be over", |a| a.state().scheduled_view_state().busy_task_id.is_none());
    let id = task_id.to_owned();
    app.h.update(move |s, _| {
        s.scheduled_run_now(id.clone());
        assert_eq!(s.scheduled_view_state().busy_task_id, Some(id), "Run now was not taken");
    });
    app.wait_until("the run to be recorded", |a| ended(a).is_some());
    let run = ended(app).expect("the run");
    let of = |key: &str| run_field(&run, key).unwrap_or_default().to_owned();
    (of("result"), of("error"))
}

fn asked(app: &AppHarness, prompt: &str) -> usize {
    app.provider.requests().iter().filter(|request| aiden_json::to_string(&request.body).contains(prompt)).count()
}

/// Rust-only: the window keeps the saved default when its provider is gone and shows it as unavailable
/// (`use-model-selection.ts:304-326`), and nothing runs on a provider nobody chose.
#[test]
fn a_task_on_an_app_default_that_is_gone_says_so_and_goes_to_no_other_provider() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let working = app.state().providers.selection.clone();
    let never_ran = save_unpinned(&mut app, "Never ran", "Follow the default, first task.");
    let ran = save_unpinned(&mut app, "Ran before", "Follow the default, second task.");
    assert_eq!(run(&mut app, &ran).0, "success");
    let before = asked(&app, "second task.");
    choose(&mut app, "deleted-provider", "some-model");
    let mut app = app.relaunch();
    app.wait_until("the providers", |a| a.state().providers.loaded);
    assert_eq!(app.state().providers.selection.provider_id, "deleted-provider", "the window keeps the choice");

    for task in [&never_ran, &ran] {
        assert_eq!(run(&mut app, task), ("error".to_owned(), "The task provider no longer exists.".to_owned()));
    }
    assert_eq!(asked(&app, "first task."), 0);
    assert_eq!(asked(&app, "second task."), before);
    let settings = app.state().services.settings.get().expect("the settings");
    assert_eq!(settings.last_provider_id.as_deref(), Some("deleted-provider"), "the choice stays");

    choose(&mut app, &working.provider_id, &working.model);
    assert_eq!(run(&mut app, &never_ran).0, "success");
    assert_ne!(asked(&app, "first task."), 0);
}
