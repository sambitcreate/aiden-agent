//! port-of: main/services/bot-runtime/bot-suggestion-budget.test.ts

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_suggestion_budget::{
    BOT_SUGGESTION_BUDGET_PER_WINDOW, BotSuggestionBudget, BotSuggestionBudgetDeps, BotSuggestionKind,
    BotSuggestionOfferOptions, create_bot_suggestion_budget,
};
use tempfile::TempDir;

const HOUR: i64 = 60 * 60 * 1_000;
const BASE_AT: i64 = 1_794_474_000_000; // 2026-11-12T09:00:00Z

struct Harness {
    _root: TempDir,
    root_path: std::path::PathBuf,
    clock: Arc<AtomicI64>,
    budget: BotSuggestionBudget,
    shown: Arc<Mutex<Vec<String>>>,
}

impl Harness {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().to_path_buf();
        let clock = Arc::new(AtomicI64::new(BASE_AT));
        let rp = root_path.clone();
        let clk = Arc::clone(&clock);
        let budget = create_bot_suggestion_budget(BotSuggestionBudgetDeps {
            profile_dir: Arc::new(move || rp.clone()),
            now: Arc::new(move || clk.load(Ordering::SeqCst)),
        });
        Self { _root: root, root_path, clock, budget, shown: Arc::new(Mutex::new(Vec::new())) }
    }

    async fn offer(&self, bot_id: &str, label: &str, kind: BotSuggestionKind) -> bool {
        let shown = Arc::clone(&self.shown);
        let label = label.to_owned();
        self.budget
            .offer(
                bot_id,
                kind,
                move || async move {
                    shown.lock().unwrap().push(label);
                    true
                },
                BotSuggestionOfferOptions::default(),
            )
            .await
            .unwrap()
    }
}

/// ts: a Bot offers at most three suggestions of any kind in a rolling day; the fourth is never shown
#[tokio::test]
async fn a_bot_offers_at_most_three_suggestions_of_any_kind_in_a_rolling_day_the_fourth_is_never_shown() {
    let h = Harness::new();
    assert_eq!(BOT_SUGGESTION_BUDGET_PER_WINDOW, 3);
    assert!(h.offer("bot-a", "routine", BotSuggestionKind::Routine).await);
    h.clock.fetch_add(HOUR, Ordering::SeqCst);
    assert!(h.offer("bot-a", "skill", BotSuggestionKind::Skill).await);
    h.clock.fetch_add(HOUR, Ordering::SeqCst);
    assert!(h.offer("bot-a", "lesson", BotSuggestionKind::Lesson).await);
    h.clock.fetch_add(HOUR, Ordering::SeqCst);
    assert!(!h.offer("bot-a", "fourth", BotSuggestionKind::Routine).await);
    assert_eq!(*h.shown.lock().unwrap(), vec!["routine", "skill", "lesson"]);
    assert_eq!(h.budget.remaining("bot-a").await, 0);
}

/// ts: the window rolls: a slot comes back 24 hours after the suggestion that used it, not at midnight
#[tokio::test]
async fn the_window_rolls_a_slot_comes_back_24_hours_after_the_suggestion_that_used_it_not_at_midnight() {
    let h = Harness::new();
    let first = h.clock.load(Ordering::SeqCst);
    h.offer("bot-a", "one", BotSuggestionKind::Routine).await;
    h.clock.store(first + 2 * HOUR, Ordering::SeqCst);
    h.offer("bot-a", "two", BotSuggestionKind::Routine).await;
    h.offer("bot-a", "three", BotSuggestionKind::Routine).await;
    h.clock.store(first + 24 * HOUR - 1, Ordering::SeqCst);
    assert!(!h.offer("bot-a", "too soon", BotSuggestionKind::Routine).await);
    h.clock.store(first + 24 * HOUR, Ordering::SeqCst);
    assert_eq!(h.budget.remaining("bot-a").await, 1);
    assert!(h.offer("bot-a", "four", BotSuggestionKind::Routine).await);
    assert!(!h.offer("bot-a", "five", BotSuggestionKind::Routine).await);
    h.clock.store(first + 26 * HOUR, Ordering::SeqCst);
    assert_eq!(h.budget.remaining("bot-a").await, 2);
    assert_eq!(*h.shown.lock().unwrap(), vec!["one", "two", "three", "four"]);
}

/// ts: a suggestion that was not shown costs nothing, and each Bot has its own budget
#[tokio::test]
async fn a_suggestion_that_was_not_shown_costs_nothing_and_each_bot_has_its_own_budget() {
    let h = Harness::new();
    assert!(
        !h.budget
            .offer("bot-a", BotSuggestionKind::Routine, || async { false }, BotSuggestionOfferOptions::default())
            .await
            .unwrap()
    );
    assert_eq!(h.budget.remaining("bot-a").await, 3);
    for label in ["a1", "a2", "a3"] {
        h.offer("bot-a", label, BotSuggestionKind::Routine).await;
    }
    assert!(h.offer("bot-b", "b1", BotSuggestionKind::Routine).await);
    assert_eq!(h.budget.remaining("bot-b").await, 2);
}

/// ts: the count survives a restart, and offers made at once never get past the limit
#[tokio::test]
async fn the_count_survives_a_restart_and_offers_made_at_once_never_get_past_the_limit() {
    let h = Harness::new();
    h.offer("bot-a", "before restart", BotSuggestionKind::Routine).await;
    let rp = h.root_path.clone();
    let clk = Arc::clone(&h.clock);
    let restarted = create_bot_suggestion_budget(BotSuggestionBudgetDeps {
        profile_dir: Arc::new(move || rp.clone()),
        now: Arc::new(move || clk.load(Ordering::SeqCst)),
    });
    assert_eq!(restarted.remaining("bot-a").await, 2);
    let mut handles = Vec::new();
    for label in ["x", "y", "z"] {
        let r = restarted.clone();
        let shown = Arc::clone(&h.shown);
        handles.push(tokio::spawn(async move {
            r.offer(
                "bot-a",
                BotSuggestionKind::Skill,
                move || async move {
                    shown.lock().unwrap().push(label.to_owned());
                    true
                },
                BotSuggestionOfferOptions::default(),
            )
            .await
            .unwrap()
        }));
    }
    let mut ok_count = 0;
    for handle in handles {
        if handle.await.unwrap() {
            ok_count += 1;
        }
    }
    assert_eq!(ok_count, 2);
    assert_eq!(h.shown.lock().unwrap().len(), 3);
}

/// ts: moving the clock back never refills the budget: suggestions stamped in the future stay counted
#[tokio::test]
async fn moving_the_clock_back_never_refills_the_budget_suggestions_stamped_in_the_future_stay_counted() {
    let h = Harness::new();
    for label in ["one", "two", "three"] {
        assert!(h.offer("bot-a", label, BotSuggestionKind::Routine).await);
    }
    h.clock.fetch_sub(48 * HOUR, Ordering::SeqCst);
    assert_eq!(h.budget.remaining("bot-a").await, 0);
    assert!(!h.offer("bot-a", "after the change", BotSuggestionKind::Routine).await);
    h.clock.fetch_add(24 * HOUR + 1, Ordering::SeqCst);
    assert!(!h.offer("bot-a", "a day later", BotSuggestionKind::Routine).await);
    h.clock.fetch_add(48 * HOUR, Ordering::SeqCst);
    assert!(h.offer("bot-a", "once the clock caught up", BotSuggestionKind::Routine).await);
    assert_eq!(*h.shown.lock().unwrap(), vec!["one", "two", "three", "once the clock caught up"]);
}

/// ts: one the person asked for shows even with the window full, and still counts
#[tokio::test]
async fn one_the_person_asked_for_shows_even_with_the_window_full_and_still_counts() {
    let h = Harness::new();
    for label in ["one", "two"] {
        assert!(h.offer("bot-a", label, BotSuggestionKind::Routine).await);
    }
    let always = |label: &'static str| {
        let b = h.budget.clone();
        let shown = Arc::clone(&h.shown);
        async move {
            b.offer(
                "bot-a",
                BotSuggestionKind::Routine,
                move || async move {
                    shown.lock().unwrap().push(label.to_owned());
                    true
                },
                BotSuggestionOfferOptions { always: true },
            )
            .await
            .unwrap()
        }
    };
    assert!(always("asked").await);
    assert!(!h.offer("bot-a", "own idea", BotSuggestionKind::Routine).await);
    assert!(always("asked again").await);
    assert_eq!(*h.shown.lock().unwrap(), vec!["one", "two", "asked", "asked again"]);
}
