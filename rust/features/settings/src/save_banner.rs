//! Shared settings persistence state machine and inline error banner (`UI-10`, PR #1141),
//! ported from `renderer/lib/use-settings-save.ts` and
//! `renderer/components/settings/settings-save-banner.tsx`.
//!
//! - Tracks failed writes per key signature so a later success on an unrelated control never
//!   swallows an earlier failure; Retry replays all still-current failures in FIFO order.
//! - Distinguishes ordinary save failures from post-persistence effect failures carrying
//!   `AIDEN_SETTINGS_EFFECTS_FAILED:` (`PARTIAL_APPLY_TITLE = "Saved, but not fully applied"`),
//!   keeping persisted values without rolling back.
//! - Renders a soft-red `Callout` (`role="alert"`) with Retry and Dismiss buttons and no
//!   decorative borders or duplicate error toasts.

use std::collections::{BTreeMap, VecDeque};

use aiden_icons::lucide;
use aiden_json::Value;
use aiden_settings_core::{DEFAULT_SAVE_ERROR_TITLE, PARTIAL_APPLY_TITLE, settings_effects_failure_detail};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, icon, row, text};

use crate::Look;
use crate::host::SettingsHost;

/// Per-call options mirroring `SaveSettingsOptions` in `use-settings-save.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveOptions {
    /// Whether to append the backend error detail after the authored failure copy (default `true`).
    pub error_text: bool,
    /// Whether the control reflects the change optimistically (default `true`; set `false` for
    /// security/privacy controls that must wait for persistence).
    pub optimistic: bool,
    /// Optional revision watermark for debounced live-preview saves.
    pub revision: Option<u64>,
}

impl Default for SaveOptions {
    fn default() -> Self {
        Self { error_text: true, optimistic: true, revision: None }
    }
}

impl SaveOptions {
    /// Security/privacy controls that wait for confirmed persistence (`optimistic: false`).
    #[must_use]
    pub const fn non_optimistic() -> Self {
        Self { error_text: true, optimistic: false, revision: None }
    }

    /// Revision-tracked save (e.g. Appearance live preview).
    #[must_use]
    pub const fn with_revision(mut self, revision: u64) -> Self {
        self.revision = Some(revision);
        self
    }

    /// Show only the authored failure copy without appending backend detail.
    #[must_use]
    pub const fn authored_only(mut self) -> Self {
        self.error_text = false;
        self
    }
}

/// One queued write waiting to run in FIFO order.
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedSave {
    pub patch: Value,
    pub failure: String,
    pub options: SaveOptions,
    pub sequence: u64,
}

/// One failed save retained until superseded, retried successfully, or dismissed.
#[derive(Debug, Clone, PartialEq)]
pub struct FailedSave {
    pub patch: Value,
    pub failure: String,
    pub message: String,
    pub title: Option<String>,
    pub options: SaveOptions,
    pub keys: Vec<String>,
    pub signature: String,
    /// True when the write reached disk and only post-persistence effects failed (no rollback).
    pub persisted: bool,
    pub sequence: u64,
}

/// Per-page / per-controller settings persistence state (`useSettingsSave`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettingsSaveState {
    pub saving: bool,
    sequence: u64,
    latest_revision: Option<u64>,
    key_latest_sequence: BTreeMap<String, u64>,
    failed: Vec<FailedSave>,
    pending: VecDeque<QueuedSave>,
}

/// Combined read-only view for rendering one banner over multiple independent controllers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombinedSaveBanner {
    pub saving: bool,
    pub title: String,
    pub error: String,
    pub can_retry: bool,
}

fn keys_of_patch(patch: &Value) -> Vec<String> {
    let mut keys: Vec<String> = patch.as_object().map(|obj| obj.keys().cloned().collect()).unwrap_or_default();
    keys.sort();
    keys
}

fn failure_signature(keys: &[String]) -> String {
    keys.join("\0")
}

fn format_error_message(raw_error: &str, failure: &str, options: SaveOptions) -> String {
    if !options.error_text {
        return failure.to_owned();
    }
    let detail = raw_error.trim();
    if detail.is_empty() || detail == failure { failure.to_owned() } else { format!("{failure} {detail}") }
}

impl SettingsSaveState {
    /// Combined error message across all retained key failures, or `None` when clean.
    #[must_use]
    pub fn error(&self) -> Option<String> {
        if self.failed.is_empty() {
            return None;
        }
        Some(self.failed.iter().map(|f| f.message.as_str()).collect::<Vec<_>>().join(" "))
    }

    /// Shared banner title when every retained failure agrees on a custom title (such as
    /// [`PARTIAL_APPLY_TITLE`]), else `None` (which renders [`DEFAULT_SAVE_ERROR_TITLE`]).
    #[must_use]
    pub fn error_title(&self) -> Option<&str> {
        let first = self.failed.first()?.title.as_deref()?;
        self.failed.iter().all(|f| f.title.as_deref() == Some(first)).then_some(first)
    }

    /// Resolved heading title for the inline banner.
    #[must_use]
    pub fn resolved_title(&self) -> &str {
        self.error_title().unwrap_or(DEFAULT_SAVE_ERROR_TITLE)
    }

    /// Whether there is at least one still-current failed write that Retry can replay.
    #[must_use]
    pub fn can_retry(&self) -> bool {
        self.failed.iter().any(|entry| self.is_entry_retryable(entry))
    }

    /// Whether any retained failure represents a persisted write whose post-persist effects failed.
    #[must_use]
    pub fn has_partial_apply_failure(&self) -> bool {
        self.failed.iter().any(|entry| entry.persisted)
    }

    /// Current retained failure entries (for tests and callers inspecting partial-apply state).
    #[must_use]
    pub fn failures(&self) -> &[FailedSave] {
        &self.failed
    }

    /// Number of queued writes not yet drained.
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    fn is_entry_retryable(&self, entry: &FailedSave) -> bool {
        if let Some(rev) = entry.options.revision
            && self.latest_revision != Some(rev)
        {
            return false;
        }
        if entry.keys.is_empty() {
            return true;
        }
        entry.keys.iter().all(|key| self.key_latest_sequence.get(key) == Some(&entry.sequence))
    }

    fn is_revision_current(&self, revision: Option<u64>) -> bool {
        revision.is_none() || self.latest_revision == revision
    }

    fn record_failure(&mut self, failure: FailedSave) {
        self.failed.retain(|existing| existing.signature != failure.signature);
        self.failed.push(failure);
    }

    fn clear_failures_covered_by(&mut self, keys: &[String], revision: Option<u64>) {
        if self.failed.is_empty() {
            return;
        }
        self.failed.retain(|entry| {
            if !entry.keys.is_empty() && entry.keys.iter().all(|k| keys.contains(k)) {
                return false;
            }
            if let (Some(rev), Some(entry_rev)) = (revision, entry.options.revision)
                && entry_rev < rev
            {
                return false;
            }
            true
        });
    }

    /// Enqueues a write into the FIFO queue without executing it yet.
    pub fn enqueue(&mut self, patch: Value, failure: impl Into<String>, options: SaveOptions) -> u64 {
        if let Some(rev) = options.revision {
            self.latest_revision = Some(rev);
        }
        self.sequence += 1;
        let sequence = self.sequence;
        for key in keys_of_patch(&patch) {
            self.key_latest_sequence.insert(key, sequence);
        }
        self.pending.push_back(QueuedSave { patch, failure: failure.into(), options, sequence });
        self.saving = true;
        sequence
    }

    /// Drains all queued writes in strict FIFO order using `runner`.
    pub fn drain<F>(&mut self, mut runner: F) -> bool
    where
        F: FnMut(&Value) -> Result<(), String>,
    {
        let mut all_ok = true;
        while let Some(item) = self.pending.pop_front() {
            if !self.execute_item(item, &mut runner) {
                all_ok = false;
            }
        }
        self.saving = !self.pending.is_empty();
        all_ok
    }

    /// Saves a single patch immediately (updating per-key sequence watermarks and retaining
    /// failures per key signature). Returns `true` if persisted and fully applied.
    pub fn save_with<F>(
        &mut self,
        patch: Value,
        failure: impl Into<String>,
        options: SaveOptions,
        mut runner: F,
    ) -> bool
    where
        F: FnMut(&Value) -> Result<(), String>,
    {
        let seq = self.enqueue(patch, failure, options);
        let _ = seq;
        self.drain(&mut runner)
    }

    /// Records a follow-up failure after a write already persisted on disk (for example a secondary
    /// host call or query refresh that failed after `settings:set` succeeded).
    pub fn record_partial_apply_after_save(&mut self, patch: Value, failure: impl Into<String>, detail: &str) {
        self.sequence += 1;
        let sequence = self.sequence;
        let keys = keys_of_patch(&patch);
        for key in &keys {
            self.key_latest_sequence.insert(key.clone(), sequence);
        }
        let failure = failure.into();
        let detail = detail.trim();
        let detail = if detail.is_empty() { "Follow-up update failed." } else { detail };
        let message = format!("{failure} Aiden saved the change, but could not finish updating: {detail}");
        let signature = failure_signature(&keys);
        self.record_failure(FailedSave {
            patch,
            failure,
            message,
            title: Some(PARTIAL_APPLY_TITLE.to_owned()),
            options: SaveOptions::default(),
            keys,
            signature,
            persisted: true,
            sequence,
        });
    }

    fn execute_item<F>(&mut self, item: QueuedSave, runner: &mut F) -> bool
    where
        F: FnMut(&Value) -> Result<(), String>,
    {
        if !self.is_revision_current(item.options.revision) {
            return false;
        }
        let keys = keys_of_patch(&item.patch);
        let signature = failure_signature(&keys);
        match runner(&item.patch) {
            Ok(()) => {
                if !self.is_revision_current(item.options.revision) {
                    return false;
                }
                self.clear_failures_covered_by(&keys, item.options.revision);
                true
            }
            Err(raw_error) => {
                if let Some(partial_detail) = settings_effects_failure_detail(&raw_error) {
                    if self.is_revision_current(item.options.revision) {
                        let message = format!(
                            "{} Aiden saved this change, but could not apply everything: {partial_detail}",
                            item.failure
                        );
                        self.record_failure(FailedSave {
                            patch: item.patch,
                            failure: item.failure,
                            message,
                            title: Some(PARTIAL_APPLY_TITLE.to_owned()),
                            options: item.options,
                            keys,
                            signature,
                            persisted: true,
                            sequence: item.sequence,
                        });
                    }
                    return false;
                }
                if self.is_revision_current(item.options.revision) {
                    let message = format_error_message(&raw_error, &item.failure, item.options);
                    self.record_failure(FailedSave {
                        patch: item.patch,
                        failure: item.failure,
                        message,
                        title: None,
                        options: item.options,
                        keys,
                        signature,
                        persisted: false,
                        sequence: item.sequence,
                    });
                }
                false
            }
        }
    }

    /// Replays every still-current failed save in FIFO order using `runner`.
    /// Does not rewind `latest_revision`.
    pub fn retry_with<F>(&mut self, mut runner: F) -> bool
    where
        F: FnMut(&Value) -> Result<(), String>,
    {
        let retryable: Vec<FailedSave> =
            self.failed.iter().filter(|entry| self.is_entry_retryable(entry)).cloned().collect();
        if retryable.is_empty() {
            return false;
        }
        let mut all_ok = true;
        for entry in retryable {
            self.sequence += 1;
            let sequence = self.sequence;
            for key in &entry.keys {
                self.key_latest_sequence.insert(key.clone(), sequence);
            }
            let ok = self.execute_item(
                QueuedSave { patch: entry.patch, failure: entry.failure, options: entry.options, sequence },
                &mut runner,
            );
            if !ok {
                all_ok = false;
            }
        }
        all_ok
    }

    /// Clears all retained failures (`dismiss()`).
    pub fn dismiss(&mut self) {
        self.failed.clear();
    }

    /// Drops any not-yet-run queued writes (`cancelPending()`).
    pub fn cancel_pending(&mut self) {
        self.pending.clear();
        self.saving = false;
    }
}

/// Combines multiple independent save controllers into one banner summary
/// (`combineSettingsSaveControllers`).
#[must_use]
pub fn combine_save_states(states: &[&SettingsSaveState]) -> Option<CombinedSaveBanner> {
    let failing: Vec<&SettingsSaveState> = states.iter().copied().filter(|s| s.error().is_some()).collect();
    if failing.is_empty() {
        return None;
    }
    let error = failing.iter().filter_map(|s| s.error()).collect::<Vec<_>>().join(" ");
    let first_title = failing[0].error_title();
    let title = if let Some(t) = first_title
        && failing.iter().all(|s| s.error_title() == Some(t))
    {
        t.to_owned()
    } else {
        DEFAULT_SAVE_ERROR_TITLE.to_owned()
    };
    Some(CombinedSaveBanner {
        saving: states.iter().any(|s| s.saving),
        title,
        error,
        can_retry: failing.iter().any(|s| s.can_retry()),
    })
}

/// Runs a `settings:set` patch through `host.save_settings` and updates `ui.saves[scope]`.
/// Returns `true` if persisted and fully applied.
pub fn save_patch(host: &mut dyn SettingsHost, scope: &str, patch: Value, failure: &str, options: SaveOptions) -> bool {
    let mut state = host.settings_ui().save_state(scope).cloned().unwrap_or_default();
    let ok = state.save_with(patch, failure, options, |p| host.save_settings(p));
    host.settings_ui_mut().saves.insert(scope.to_owned(), state);
    ok
}

/// Replays all still-current failed saves in `ui.saves[scope]` through `host.save_settings`.
pub fn retry_scope(host: &mut dyn SettingsHost, scope: &str) -> bool {
    let Some(mut state) = host.settings_ui().save_state(scope).cloned() else {
        return false;
    };
    let ok = state.retry_with(|p| host.save_settings(p));
    host.settings_ui_mut().saves.insert(scope.to_owned(), state);
    ok
}

/// Dismisses the inline save banner for `scope`.
pub fn dismiss_scope(host: &mut dyn SettingsHost, scope: &str) {
    if let Some(state) = host.settings_ui_mut().saves.get_mut(scope) {
        state.dismiss();
    }
}

/// Shared accessible inline error banner (`<SettingsSaveBanner />`):
/// soft-red `Callout` (`role="alert"`), `CircleAlert` icon, title + detail, Retry and Dismiss
/// buttons, no decorative border and no duplicate toast.
pub fn save_banner<H: SettingsHost + 'static>(host: &H, scope: &'static str, mb: f32, look: &Look) -> Option<El> {
    let state = host.settings_ui().save_state(scope)?;
    let error = state.error()?;
    let title = state.resolved_title().to_owned();
    let can_retry = state.can_retry();
    let retrying = state.saving;
    Some(render_banner::<H>(
        &format!("settings-save-banner-{scope}"),
        &title,
        &error,
        can_retry,
        retrying,
        mb,
        Box::new(move |h: &mut H, _tx: &mut Tx| {
            let _ = retry_scope(h, scope);
        }),
        Box::new(move |h: &mut H, _tx: &mut Tx| dismiss_scope(h, scope)),
        look,
    ))
}

/// Action callback for [`render_banner`].
pub type BannerAction<H> = Box<dyn Fn(&mut H, &mut Tx)>;

/// Lower-level banner renderer for pages that supply custom Retry/Dismiss callbacks (such as
/// Appearance's debounced save controller).
#[allow(clippy::too_many_arguments, reason = "explicit banner props mirror SettingsSaveBannerProps")]
pub fn render_banner<H: 'static>(
    key: &str,
    title: &str,
    error: &str,
    can_retry: bool,
    retrying: bool,
    mb: f32,
    on_retry: BannerAction<H>,
    on_dismiss: BannerAction<H>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let status = p.status(Tone::Red);
    let mut actions = row().items_center().gap(6.0);
    if can_retry {
        actions = actions.child(
            Button::new(format!("{key}-retry"), "Retry")
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(retrying)
                .on_press(move |h: &mut H, tx: &mut Tx| on_retry(h, tx))
                .build(p, t),
        );
    }
    actions = actions.child(
        Button::new(format!("{key}-dismiss"), "Dismiss")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::X)
            .icon_only()
            .on_press(move |h: &mut H, tx: &mut Tx| on_dismiss(h, tx))
            .build(p, t),
    );
    let copy_col = col()
        .min_w(0.0)
        .grow(1.0)
        .gap(2.0)
        .child(text(title.to_owned()).font(t.small_strong).color(status.ink).wrap())
        .child(text(error.to_owned()).font(t.small).color(status.ink).wrap());
    row()
        .key(key.to_owned())
        .role("alert")
        .w_full()
        .items_start()
        .justify_between()
        .gap(12.0)
        .padding(12.0)
        .mb(mb)
        .radius(RADII.card)
        .fill(status.surface)
        .child(
            row()
                .min_w(0.0)
                .grow(1.0)
                .items_start()
                .gap(10.0)
                .child(icon(&lucide::CIRCLE_ALERT, 16.0).color(status.ink).mt(2.0).a11y_hidden())
                .child(copy_col),
        )
        .child(actions)
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    #[test]
    fn fifo_queue_runs_writes_in_order() {
        let mut state = SettingsSaveState::default();
        state.enqueue(json!({"approvalMode": "ask"}), "Failed.", SaveOptions::default());
        state.enqueue(json!({"approvalMode": "auto"}), "Failed.", SaveOptions::default());
        assert_eq!(state.pending_len(), 2);

        let mut seen = Vec::new();
        let ok = state.drain(|patch| {
            seen.push(patch.clone());
            Ok(())
        });
        assert!(ok);
        assert_eq!(seen, vec![json!({"approvalMode": "ask"}), json!({"approvalMode": "auto"})]);
        assert!(!state.saving);
        assert!(state.error().is_none());
    }

    #[test]
    fn unrelated_success_preserves_earlier_key_failure_and_retry_replays_only_current() {
        let mut state = SettingsSaveState::default();
        assert!(!state.save_with(
            json!({"approvalMode": "auto"}),
            "Couldn't change approvals.",
            SaveOptions::default(),
            |_| Err("Disk full".into()),
        ));
        assert_eq!(state.error().as_deref(), Some("Couldn't change approvals. Disk full"));
        assert_eq!(state.resolved_title(), DEFAULT_SAVE_ERROR_TITLE);
        assert!(state.can_retry());

        // Succeeding on an unrelated key must NOT swallow the approvalMode failure.
        assert!(state.save_with(
            json!({"childChats": false}),
            "Couldn't change child chats.",
            SaveOptions::default(),
            |_| Ok(()),
        ));
        assert_eq!(state.error().as_deref(), Some("Couldn't change approvals. Disk full"));

        // Retry replays the failed approvalMode patch and clears it on success.
        let mut replayed = Vec::new();
        assert!(state.retry_with(|p| {
            replayed.push(p.clone());
            Ok(())
        }));
        assert_eq!(replayed, vec![json!({"approvalMode": "auto"})]);
        assert!(state.error().is_none());
        assert!(!state.can_retry());
    }

    #[test]
    fn partial_apply_error_sets_partial_title_and_persisted_flag() {
        let mut state = SettingsSaveState::default();
        let err = aiden_settings_core::settings_effects_failure_error("hotkey busy");
        assert!(!state.save_with(
            json!({"botMessaging": false}),
            "Couldn't change Bot messaging.",
            SaveOptions::non_optimistic(),
            |_| Err(err.clone()),
        ));
        assert_eq!(state.resolved_title(), PARTIAL_APPLY_TITLE);
        assert!(state.has_partial_apply_failure());
        assert!(
            state.error().unwrap().contains("Aiden saved this change, but could not apply everything: hotkey busy")
        );
        assert!(state.can_retry());
        state.dismiss();
        assert!(state.error().is_none());
    }

    #[test]
    fn combine_save_states_merges_errors_and_shared_partial_title() {
        let mut a = SettingsSaveState::default();
        let mut b = SettingsSaveState::default();
        let err = aiden_settings_core::settings_effects_failure_error("effect failed");
        let _ = a.save_with(json!({"a": 1}), "A failed.", SaveOptions::default(), |_| Err(err.clone()));
        let _ = b.save_with(json!({"b": 2}), "B failed.", SaveOptions::default(), |_| Err(err.clone()));
        let combined = combine_save_states(&[&a, &b]).unwrap();
        assert_eq!(combined.title, PARTIAL_APPLY_TITLE);
        assert!(combined.error.contains("A failed."));
        assert!(combined.error.contains("B failed."));
        assert!(combined.can_retry);

        let mut c = SettingsSaveState::default();
        let _ = c.save_with(json!({"c": 3}), "C failed.", SaveOptions::default(), |_| Err("disk full".into()));
        let mixed = combine_save_states(&[&a, &c]).unwrap();
        assert_eq!(mixed.title, DEFAULT_SAVE_ERROR_TITLE);
    }
}
