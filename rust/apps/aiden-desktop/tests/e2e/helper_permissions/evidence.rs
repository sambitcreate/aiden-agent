//! What a failed check about a helper's card says: what each scripted model asked for and was told,
//! which cards reached the window and how each one ended, and how the helpers' runs stand. A run
//! that ends without its card may have been refused, may have worked without asking, or may never
//! have asked, and only this tells them apart.

use std::cell::RefCell;
use std::fmt::{Debug, Formatter};
use std::ops::Deref;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_e2e::{AppHarness, DEFAULT_WAIT_MS};

type Log = Arc<Mutex<Vec<String>>>;

thread_local! {
    /// The cards of the app this test launched last.
    static CARDS: RefCell<Log> = RefCell::default();
}

/// Notes from now on each card that reaches `app`'s window and how it ends.
pub(super) fn follow_cards(app: &AppHarness) {
    let log = Log::default();
    CARDS.with(|cards| cards.replace(Arc::clone(&log)));
    let runs = &app.state().services.host_runs;
    let reader = Arc::downgrade(runs);
    let open = Mutex::new(Vec::<(String, String)>::new());
    // The app's registry goes with the app, and this listener with it.
    drop(runs.on_change(Arc::new(move |run, removed| {
        let Some(runs) = reader.upgrade() else { return };
        let mut open = open.lock().unwrap_or_else(PoisonError::into_inner);
        let mut log = log.lock().unwrap_or_else(PoisonError::into_inner);
        open.retain(|(run_id, card)| {
            let waits = run_id != &run.run_id || (!removed && run.pending_approval_ids.contains(card));
            if !waits {
                let how = runs.resolution(card).map(|resolved| resolved.resolution);
                log.push(format!("card {card} ended: {how:?} (its turn: {:?}, removed: {removed})", run.state));
            }
            waits
        });
        for card in &run.pending_approval_ids {
            if open.iter().any(|(_, known)| known == card) {
                continue;
            }
            open.push((run.run_id.clone(), card.clone()));
            let asks = runs.pending_prompt(card).map(|prompt| aiden_json::to_string(&prompt.payload.into()));
            log.push(format!("card {card} asked: {}", asks.unwrap_or_default()));
        }
    })));
}

/// Everything known about the helpers of `app` so far.
pub(super) fn what_happened(app: &AppHarness) -> String {
    let mut lines = Vec::new();
    for (prompt, state) in app.provider.tool_scenario_states() {
        lines.push(format!("model for {prompt:?}: {state:?}"));
    }
    let cards = CARDS.with(|cards| cards.borrow().lock().unwrap_or_else(PoisonError::into_inner).clone());
    lines.push(format!("cards: {}", if cards.is_empty() { "none was ever asked" } else { "" }));
    lines.extend(cards);
    for view in app.state().open_chat_subagent_views() {
        lines.push(format!("run: {view:?}"));
    }
    lines.join("\n  ")
}

/// Waits for `what`; a wait that fails says what the helpers did.
pub(super) fn wait_for_helpers(app: &mut AppHarness, what: &str, done: impl Fn(&AppHarness) -> bool) {
    if !app.try_wait_until(DEFAULT_WAIT_MS, &done) {
        let story = what_happened(app);
        panic!("timed out waiting for {what}\n  {story}\ntree: {}", app.h.tree());
    }
}

/// The cards a test allowed, each as `(allow label, screen text)`. Printed, it also says what else
/// happened.
#[derive(Clone)]
pub(crate) struct Cards {
    pub(super) allowed: Vec<(String, String)>,
    pub(super) story: String,
}

impl Deref for Cards {
    type Target = Vec<(String, String)>;

    fn deref(&self) -> &Self::Target {
        &self.allowed
    }
}

impl Debug for Cards {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}\n  {}", self.allowed, self.story)
    }
}
