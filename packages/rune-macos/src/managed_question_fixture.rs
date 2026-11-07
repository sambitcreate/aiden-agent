//! Disposable managed-daemon acceptance through the real Runtime and controller.
use super::*;
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use std::time::{Duration, Instant};

struct FixtureStorage(std::path::PathBuf);
impl Drop for FixtureStorage {
    fn drop(&mut self) {
        ACTIVE.with(|slot| {
            if let Some(mut c) = slot.borrow_mut().take() {
                c.reset_stream();
            }
        });
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn pump(
    rt: &mut Runtime<UiState>,
    wakes: &mpsc::Receiver<()>,
    deadline: Instant,
    predicate: impl Fn(&UiState) -> bool,
) -> Result<(), String> {
    loop {
        rt.frame(0.0);
        if let Some(error) = &rt.state.error {
            return Err(format!("Managed question controller failed: {error}"));
        }
        if predicate(&rt.state) && rt.state.pending_actions.is_empty() {
            return Ok(());
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("Managed question fixture exceeded its deadline.")?;
        match wakes.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Err("Managed question wake channel closed.".into()),
        }
    }
}

pub(super) fn run(client: Client, workspace_id: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let workspaces: Vec<_> = client
        .workspaces()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|w| w.id == workspace_id)
        .collect();
    let providers: Vec<_> = client
        .models()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|p| p.id == "question-process")
        .map(|mut p| {
            p.models.retain(|m| m.id == "fixture");
            p
        })
        .collect();
    if workspaces.len() != 1 || providers.len() != 1 || providers[0].models.len() != 1 {
        return Err(
            "The isolated fixture needs one scratch workspace and its synthetic model.".into(),
        );
    }
    let storage =
        FixtureStorage(std::env::temp_dir().join(format!("rune-managed-question-{}", key())));
    std::fs::create_dir(&storage.0).map_err(|_| "Could not create private fixture storage.")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&storage.0, std::fs::Permissions::from_mode(0o700))
            .map_err(|_| "Could not protect fixture storage.")?;
    }
    let (sender, receiver) = mpsc::channel();
    let wake: Waker = Arc::new(move || {
        let _ = sender.send(());
    });
    let mut state = UiState::default();
    state.host_mode = Some(HostMode::Remote);
    state.set_action_waker(wake.clone());
    let mut controller = Controller::new(wake);
    controller.ledger_directory = Some(storage.0.clone());
    controller.update(&mut state, Update::Connected(client, workspaces, providers));
    ACTIVE.with(|slot| *slot.borrow_mut() = Some(controller));
    let mut rt = Runtime::new(
        state,
        crate::ui::view,
        (1200.0, 800.0),
        Env::new(false, 1.0),
    );
    rt.poll = Some(poll);
    pump(&mut rt, &receiver, deadline, |s| {
        !s.loading && s.selected_workspace.is_some()
    })?;
    rt.state.dispatch(UiAction::NewChat);
    rt.frame(0.0);
    rt.state.draft.replace_text("Ask for a route");
    rt.state.dispatch(UiAction::Send);
    pump(&mut rt, &receiver, deadline, |s| {
        s.pending_question
            .as_ref()
            .is_some_and(|q| q.display == QuestionDisplayState::Ready)
    })?;
    let question = rt
        .state
        .pending_question
        .as_ref()
        .ok_or("No native question.")?;
    if question.prompt().questions.len() != 1
        || question.prompt().questions[0].options[0].label != "Safe (Recommended)"
        || question.answers()
            != vec![QuestionAnswer::Option {
                question_index: 0,
                answer: "Safe (Recommended)".into(),
            }]
    {
        return Err(
            "Native question lost its raw label or changed Aiden's starting answers.".into(),
        );
    }
    let focused: Vec<_> = rt.elements().into_iter().filter(|e| e.focused).collect();
    if focused.len() != 1 || focused[0].key.as_deref() != Some("question-option-0") {
        return Err("Native question did not acquire keyboard focus.".into());
    }
    let ax = rt.accessibility_tree();
    let ax_key = ax
        .nodes
        .iter()
        .find(|(id, _)| *id == ax.focus)
        .and_then(|(_, node)| node.author_id());
    if ax_key != Some("question-option-0") {
        return Err("Native question accessibility focus disagrees with keyboard focus.".into());
    }
    let binding = ACTIVE
        .with(|slot| slot.borrow().as_ref().and_then(|c| c.question.clone()))
        .ok_or("No controller question owner.")?;
    rt.key(KeyEvent {
        key: Key::Text("1".into()),
        mods: Mods::default(),
    });
    rt.frame(0.0);
    if rt.state.pending_question.as_ref().map(|q| q.answers())
        != Some(vec![QuestionAnswer::Option {
            question_index: 0,
            answer: "Safe (Recommended)".into(),
        }])
    {
        return Err("Keyboard selection did not preserve the raw answer.".into());
    }
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    pump(&mut rt, &receiver, deadline, |s| {
        !s.busy
            && s.pending_question.is_none()
            && s.messages
                .iter()
                .any(|m| m.role == "assistant" && m.text == "Question complete")
            && s.question_recaps.len() == 1
            && s.question_recaps[0].recap.outcome == QuestionRecapOutcome::Answered
            && s.question_recaps[0].recap.items.len() == 1
            && s.question_recaps[0].recap.items[0].answer
                == QuestionRecapAnswer::Option("Safe".into())
            && idempotency::unresolved_response_in(
                binding.client.connection(),
                &binding.durable_target(),
                Some(&storage.0),
            )
            .is_ok_and(|guard| guard.is_none())
    })?;
    println!(
        "Verified managed daemon, native keyboard question, raw answer, definite receipt and saved continuation."
    );
    Ok(())
}
