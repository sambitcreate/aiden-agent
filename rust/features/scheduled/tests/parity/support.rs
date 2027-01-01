//! Shared fakes for the Scheduled parity tests: a view host that records saves the way the
//! React tests' `onSave` and IPC fakes do, and small tree queries.

use aiden_feature_scheduled::editor::{
    CodemodeTarget, ConnectorSourceList, EditorAction, PreparedScript, ScheduledEditorState,
};
use aiden_feature_scheduled::host::{
    ScheduledBotRoutineItem, ScheduledLook, ScheduledViewHost, ScheduledViewState, TaskLinkRevealView,
    TaskLinkStateView,
};
use aiden_feature_scheduled::task_view::render_scheduled_tasks_view_with_overlays;
use aiden_rune_test::Harness;
use aiden_schedule::application::AppTestCodemodeInput;
use aiden_schedule::mcp_push::McpPushEventDescriptor;
use aiden_schedule::trigger::ScheduledTaskCodemodeTestResult;
use aiden_schedule::types::{ScheduledTaskInput, ScheduledTaskQuietHours};
use aiden_ui::{Pal, Type};
use rune::{Cx, El};

/// The view's look at the harness viewport.
pub fn look() -> ScheduledLook {
    ScheduledLook::new(Pal::fallback(aiden_theme::Scheme::Light), Type::at(14.0, 13.0)).with_viewport(VIEWPORT)
}

/// Tall enough that the editor dialog's body never scrolls.
pub const VIEWPORT: (f32, f32) = (1100.0, 3200.0);

/// The fake Scheduled view host (`installBotTestIpc` + `onSave`).
#[derive(Default)]
pub struct MockView {
    pub state: ScheduledViewState,
    pub saved: Vec<ScheduledTaskInput>,
    pub save_attempts: usize,
    /// `onSave` throws this.
    pub save_error: Option<String>,
    /// `schedule:prepareScript`.
    pub prepare: Option<Result<PreparedScript, String>>,
    /// `schedule:preview`.
    pub preview: Vec<i64>,
    /// `findSources`.
    pub sources: Option<Result<ConnectorSourceList, String>>,
    pub source_runs: Vec<u64>,
    pub source_stops: usize,
    pub sources_calls: usize,
    pub now: i64,
    pub paused: Vec<String>,
    pub resumed: Vec<String>,
    pub deleted: Vec<String>,
    /// `requestAssistantAutomationComposer` calls.
    pub created_with_aiden: Vec<Option<String>>,
    /// `schedule:trigger-link:state` answers.
    pub link_state: Option<TaskLinkStateView>,
    /// `schedule:trigger-link:rotate` answer.
    pub link_reveal: Option<TaskLinkRevealView>,
    /// `schedule:trigger-link:rotate` fails with this.
    pub link_reveal_error: Option<String>,
    pub link_state_calls: usize,
    pub rotated: Vec<String>,
    /// `schedule:testCodemode`: what each call sent, and the answer (none leaves it running).
    pub dry_runs: Vec<(CodemodeTarget, u64, AppTestCodemodeInput)>,
    pub dry_run_answer: Option<Result<ScheduledTaskCodemodeTestResult, String>>,
    /// `schedule:mcpEvents`: the servers asked, and the answer.
    pub event_loads: Vec<String>,
    pub events_answer: Option<Result<Vec<McpPushEventDescriptor>, String>>,
    /// `scheduleApi.settings({ quietHours, dailyNotificationLimit })`.
    pub notification_saves: Vec<(ScheduledTaskQuietHours, u32)>,
    pub notification_save_fails: bool,
    pub routine_runs: Vec<(String, i64)>,
    pub routine_toggles: Vec<(String, bool)>,
    pub opened_bots: Vec<String>,
}

impl ScheduledViewHost for MockView {
    fn scheduled_view_state(&self) -> &ScheduledViewState {
        &self.state
    }
    fn scheduled_view_state_mut(&mut self) -> &mut ScheduledViewState {
        &mut self.state
    }
    fn scheduled_create_with_aiden(&mut self, suggestion: Option<String>) {
        self.created_with_aiden.push(suggestion);
    }
    fn scheduled_pause_task(&mut self, task_id: String) {
        if let Some(t) = self.state.tasks.iter_mut().find(|t| t.id == task_id) {
            t.enabled = false;
        }
        self.paused.push(task_id);
    }
    fn scheduled_resume_task(&mut self, task_id: String) {
        if let Some(t) = self.state.tasks.iter_mut().find(|t| t.id == task_id) {
            t.enabled = true;
        }
        self.resumed.push(task_id);
    }
    fn scheduled_run_now(&mut self, _task_id: String) {}
    fn scheduled_delete_task(&mut self, task_id: String) {
        self.state.tasks.retain(|t| t.id != task_id);
        self.deleted.push(task_id);
    }
    fn scheduled_editor_save(&mut self) {
        let Some(input) = self.state.editor.as_ref().map(ScheduledEditorState::save_input) else {
            return;
        };
        self.save_attempts += 1;
        match &self.save_error {
            Some(error) => {
                let error = error.clone();
                if let Some(ed) = self.state.editor.as_mut() {
                    ed.save_error = Some(error);
                }
            }
            None => {
                self.saved.push(input);
                self.state.editor = None;
            }
        }
    }
    fn scheduled_preview(&self, _cron: &str, _timezone: &str) -> Result<Vec<i64>, String> {
        Ok(self.preview.clone())
    }
    fn scheduled_prepare_script(
        &mut self,
        _script: &str,
        _workspace_id: Option<&str>,
    ) -> Result<PreparedScript, String> {
        self.prepare.clone().unwrap_or_else(|| Err("Could not prepare this script for review.".to_owned()))
    }
    fn scheduled_stop_find_connector_sources(&mut self) {
        self.source_stops += 1;
    }

    fn scheduled_start_find_connector_sources(&mut self, run: u64) {
        self.sources_calls += 1;
        self.source_runs.push(run);
        if let Some(result) = self.sources.clone() {
            self.scheduled_editor_action(EditorAction::SourcesFound { run, result });
        }
    }
    fn scheduled_trigger_link_state(&mut self, _task_id: &str) -> Result<TaskLinkStateView, String> {
        self.link_state_calls += 1;
        Ok(self.link_state.clone().unwrap_or_default())
    }
    fn scheduled_rotate_trigger_link(&mut self, task_id: &str) -> Result<TaskLinkRevealView, String> {
        self.rotated.push(task_id.to_owned());
        if let Some(error) = &self.link_reveal_error {
            return Err(error.clone());
        }
        Ok(self.link_reveal.clone().unwrap_or_else(|| TaskLinkRevealView {
            url: "http://127.0.0.1:49220/hooks/tasks/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            secret: None,
        }))
    }
    fn scheduled_now_ms(&self) -> i64 {
        self.now
    }
    fn scheduled_start_codemode_test(&mut self, target: CodemodeTarget, run: u64, input: AppTestCodemodeInput) {
        self.dry_runs.push((target, run, input));
        if let Some(result) = self.dry_run_answer.clone() {
            self.scheduled_editor_action(EditorAction::CodemodeTested { target, run, result: Box::new(result) });
        }
    }
    fn scheduled_start_mcp_events(&mut self, run: u64, server_id: String) {
        self.event_loads.push(server_id);
        if let Some(result) = self.events_answer.clone() {
            self.scheduled_editor_action(EditorAction::McpEventsLoaded { run, result });
        }
    }
    fn scheduled_save_notification_settings(&mut self, quiet_hours: ScheduledTaskQuietHours, daily_limit: u32) -> bool {
        self.notification_saves.push((quiet_hours, daily_limit));
        !self.notification_save_fails
    }
    fn scheduled_run_bot_routine(&mut self, routine: &ScheduledBotRoutineItem) {
        self.routine_runs.push((routine.routine_id.clone(), routine.updated_at));
    }
    fn scheduled_toggle_bot_routine(&mut self, routine: &ScheduledBotRoutineItem, enabled: bool) {
        self.routine_toggles.push((routine.routine_id.clone(), enabled));
    }
    fn scheduled_open_bot(&mut self, bot_id: &str) {
        self.opened_bots.push(bot_id.to_owned());
    }
}

/// The Scheduled view with its overlays, as the desktop mounts it.
pub fn view(s: &MockView, _cx: &mut Cx<MockView>) -> El {
    render_scheduled_tasks_view_with_overlays(s, &look())
}

/// Mount the view.
pub fn mount(host: MockView) -> Harness<MockView> {
    let mut h = Harness::mount(host, view, VIEWPORT, false);
    h.settle();
    h
}

/// The editor open on `initial` (`<ScheduledTaskEditor open initial=…>`).
pub fn mount_editor(initial: ScheduledTaskInput, setup: impl FnOnce(&mut MockView)) -> Harness<MockView> {
    let mut host = MockView { preview: vec![1_900_000_000_000], ..MockView::default() };
    setup(&mut host);
    let scripts = host.state.editor.as_ref().map(|ed| ed.scripts.clone()).unwrap_or_default();
    let assistant_owned = host.state.editor.as_ref().is_some_and(|ed| ed.assistant_owned);
    let mut ed = ScheduledEditorState::new(initial);
    ed.scripts = scripts;
    ed.assistant_owned = assistant_owned;
    host.state.editor = Some(ed);
    mount(host)
}

/// A node's `states` (`checked`, `disabled`, `expanded`, …) from the accessibility tree.
pub fn states<S>(h: &Harness<S>, role: &str, name: &str) -> Vec<String> {
    h.tree()
        .as_array()
        .and_then(|nodes| {
            nodes.iter().find(|n| {
                n.get("role").and_then(|r| r.as_str()) == Some(role)
                    && n.get("name").and_then(|r| r.as_str()) == Some(name)
            })
        })
        .and_then(|n| n.get("states"))
        .and_then(|s| s.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

pub fn is_disabled<S>(h: &Harness<S>, role: &str, name: &str) -> bool {
    states(h, role, name).iter().any(|s| s == "disabled")
}

pub fn is_checked<S>(h: &Harness<S>, role: &str, name: &str) -> bool {
    states(h, role, name).iter().any(|s| s == "checked")
}

/// Every text and label on screen.
pub fn texts<S>(h: &Harness<S>) -> Vec<String> {
    h.elements().into_iter().filter(|e| !e.inert).filter_map(|e| e.text.or(e.label)).collect()
}

/// `getByText(exact)`.
pub fn has_text<S>(h: &Harness<S>, needle: &str) -> bool {
    h.elements().into_iter().any(|e| !e.inert && e.text.as_deref() == Some(needle))
}

/// `getByText(/needle/)`.
pub fn has_text_containing<S>(h: &Harness<S>, needle: &str) -> bool {
    h.elements().into_iter().any(|e| !e.inert && e.text.as_deref().is_some_and(|t| t.contains(needle)))
}

/// Click the element with this role and accessible name.
pub fn click_named<S>(h: &mut Harness<S>, role: &str, name: &str) {
    let node = h.by_role(role, name).unwrap_or_else(|| panic!("no {role} named {name:?}"));
    h.click_node(&node);
    h.settle();
}

/// TS `reviewAndSave`: Review task, then Create/Save task.
pub fn review_and_save(h: &mut Harness<MockView>) {
    assert!(!is_disabled(h, "button", "Review task"), "Review task is enabled");
    click_named(h, "button", "Review task");
    assert!(has_text(h, "Review your task"), "the review step opens");
    let label = if h.by_role("button", "Save task").is_some() { "Save task" } else { "Create task" };
    click_named(h, "button", label);
}

/// The texts inside the element keyed `key`, in order.
pub fn subtree_texts<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    let Some(root) = h.by_key(key) else {
        return Vec::new();
    };
    let [x, y, w, hh] = root.info.rect;
    h.elements()
        .into_iter()
        .filter(|e| !e.inert)
        .filter(|e| {
            let [ex, ey, ew, eh] = e.rect;
            ex >= x - 0.5 && ey >= y - 0.5 && ex + ew <= x + w + 0.5 && ey + eh <= y + hh + 0.5
        })
        .filter_map(|e| e.text)
        .collect()
}

/// Replaces the text of the field keyed `key`, as `fireEvent.change` does.
pub fn fill<S: 'static>(h: &mut Harness<S>, key: &str, value: &str) {
    assert!(h.by_key(key).is_some(), "no field {key}");
    h.focus(key);
    h.settle();
    h.press("cmd+a");
    if value.is_empty() {
        h.press("backspace");
    } else {
        h.type_text(value);
    }
    h.settle();
}

/// Opens the select named `label` and picks the option named `option`.
pub fn choose(h: &mut Harness<MockView>, label: &str, option: &str) {
    click_named(h, "combobox", label);
    click_named(h, "option", option);
}
