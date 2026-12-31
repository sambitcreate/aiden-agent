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
//!
//! port-of: renderer/lib/use-settings-save.test.tsx

use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use aiden_json::Value;
use aiden_settings_core::{
    DEFAULT_SAVE_ERROR_TITLE, PARTIAL_APPLY_TITLE, save_failure_message, settings_effects_failure_detail,
};
use aiden_ui::components::save_banner::{DISMISS_LABEL, SaveBanner, settings_save_banner};
use rune::{El, Tx};

use crate::Look;
use crate::host::SettingsHost;

/// Per-call options mirroring `SaveSettingsOptions` in `use-settings-save.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveOptions {
    /// Whether the control reflects the change optimistically (default `true`; set `false` for
    /// security/privacy controls that must wait for persistence).
    pub optimistic: bool,
}

impl Default for SaveOptions {
    fn default() -> Self {
        Self { optimistic: true }
    }
}

impl SaveOptions {
    /// Security/privacy controls that wait for confirmed persistence (`optimistic: false`).
    #[must_use]
    pub const fn non_optimistic() -> Self {
        Self { optimistic: false }
    }
}

type WriteFn = dyn Fn(&mut dyn SettingsHost) -> Result<(), String>;

/// A write that is more than a `settings:set` patch (`QueuedSaveTask`, `useSettingsSaveQueue`). It
/// reads the latest settings when it runs, and Retry runs it again.
#[derive(Clone)]
pub struct SaveWrite(Rc<WriteFn>);

impl std::fmt::Debug for SaveWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SaveWrite")
    }
}

impl PartialEq for SaveWrite {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// One queued write waiting to run in FIFO order.
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedSave {
    /// What to save. A save with its own `write` names its keys here and nothing else.
    pub patch: Value,
    pub write: Option<SaveWrite>,
    pub failure: String,
    pub options: SaveOptions,
    pub sequence: u64,
}

/// One failed save retained until superseded, retried successfully, or dismissed.
#[derive(Debug, Clone, PartialEq)]
pub struct FailedSave {
    pub patch: Value,
    pub write: Option<SaveWrite>,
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

    fn is_entry_retryable(&self, entry: &FailedSave) -> bool {
        if entry.keys.is_empty() {
            return true;
        }
        entry.keys.iter().all(|key| self.key_latest_sequence.get(key) == Some(&entry.sequence))
    }

    fn record_failure(&mut self, failure: FailedSave) {
        self.failed.retain(|existing| existing.signature != failure.signature);
        self.failed.push(failure);
    }

    fn clear_failures_covered_by(&mut self, keys: &[String]) {
        self.failed.retain(|entry| entry.keys.is_empty() || !entry.keys.iter().all(|k| keys.contains(k)));
    }

    /// Enqueues a write into the FIFO queue without executing it yet.
    pub fn enqueue(&mut self, patch: Value, failure: impl Into<String>, options: SaveOptions) -> u64 {
        self.enqueue_write(patch, None, failure, options)
    }

    fn enqueue_write(
        &mut self,
        patch: Value,
        write: Option<SaveWrite>,
        failure: impl Into<String>,
        options: SaveOptions,
    ) -> u64 {
        self.sequence += 1;
        let sequence = self.sequence;
        for key in keys_of_patch(&patch) {
            self.key_latest_sequence.insert(key, sequence);
        }
        self.pending.push_back(QueuedSave { patch, write, failure: failure.into(), options, sequence });
        self.saving = true;
        sequence
    }

    /// Drains all queued writes in strict FIFO order using `runner`.
    pub fn drain<F>(&mut self, mut runner: F) -> bool
    where
        F: FnMut(&Value) -> Result<(), String>,
    {
        self.drain_writes(|item| runner(&item.patch))
    }

    fn drain_writes(&mut self, mut runner: impl FnMut(&QueuedSave) -> Result<(), String>) -> bool {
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
        self.enqueue(patch, failure, options);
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
            write: None,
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
        F: FnMut(&QueuedSave) -> Result<(), String>,
    {
        let keys = keys_of_patch(&item.patch);
        let signature = failure_signature(&keys);
        match runner(&item) {
            Ok(()) => {
                self.clear_failures_covered_by(&keys);
                true
            }
            Err(raw_error) => {
                if let Some(partial_detail) = settings_effects_failure_detail(&raw_error) {
                    let message = format!(
                        "{} Aiden saved this change, but could not apply everything: {partial_detail}",
                        item.failure
                    );
                    self.record_failure(FailedSave {
                        patch: item.patch,
                        write: item.write,
                        failure: item.failure,
                        message,
                        title: Some(PARTIAL_APPLY_TITLE.to_owned()),
                        options: item.options,
                        keys,
                        signature,
                        persisted: true,
                        sequence: item.sequence,
                    });
                    return false;
                }
                let message = save_failure_message(&raw_error, &item.failure);
                self.record_failure(FailedSave {
                    patch: item.patch,
                    write: item.write,
                    failure: item.failure,
                    message,
                    title: None,
                    options: item.options,
                    keys,
                    signature,
                    persisted: false,
                    sequence: item.sequence,
                });
                false
            }
        }
    }

    /// The failed saves Retry replays, oldest first: those no newer change has overtaken.
    #[must_use]
    pub fn retryable(&self) -> Vec<FailedSave> {
        self.failed.iter().filter(|entry| self.is_entry_retryable(entry)).cloned().collect()
    }

    /// Replays every still-current failed save in FIFO order using `runner`.
    pub fn retry_with<F>(&mut self, mut runner: F) -> bool
    where
        F: FnMut(&Value) -> Result<(), String>,
    {
        self.retry_writes(|item| runner(&item.patch))
    }

    fn retry_writes(&mut self, mut runner: impl FnMut(&QueuedSave) -> Result<(), String>) -> bool {
        let retryable = self.retryable();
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
                QueuedSave {
                    patch: entry.patch,
                    write: entry.write,
                    failure: entry.failure,
                    options: entry.options,
                    sequence,
                },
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

fn run_write(host: &mut dyn SettingsHost, item: &QueuedSave) -> Result<(), String> {
    match &item.write {
        Some(write) => (write.0)(host),
        None => host.save_settings(&item.patch),
    }
}

/// Runs a write of `scope` that is more than a settings patch (`queue.enqueue`). `keys` name what
/// it changes: a later write of the same keys takes its place. Returns whether it was saved.
pub fn save_task(
    host: &mut dyn SettingsHost,
    scope: &str,
    keys: &[&str],
    failure: &str,
    write: impl Fn(&mut dyn SettingsHost) -> Result<(), String> + 'static,
) -> bool {
    let mut state = host.settings_ui().save_state(scope).cloned().unwrap_or_default();
    let patch = Value::Object(keys.iter().map(|key| (*key, Value::Null)).collect());
    state.enqueue_write(patch, Some(SaveWrite(Rc::new(write))), failure, SaveOptions::default());
    let ok = state.drain_writes(|item| run_write(host, item));
    host.settings_ui_mut().saves.insert(scope.to_owned(), state);
    ok
}

/// Replays all still-current failed saves in `ui.saves[scope]`.
pub fn retry_scope(host: &mut dyn SettingsHost, scope: &str) -> bool {
    let Some(mut state) = host.settings_ui().save_state(scope).cloned() else {
        return false;
    };
    let ok = state.retry_writes(|item| run_write(host, item));
    host.settings_ui_mut().saves.insert(scope.to_owned(), state);
    ok
}

/// Dismisses the inline save banner for `scope`.
pub fn dismiss_scope(host: &mut dyn SettingsHost, scope: &str) {
    if let Some(state) = host.settings_ui_mut().saves.get_mut(scope) {
        state.dismiss();
    }
}

/// `<SettingsSaveBanner save={...} />` for `scope`, or nothing while its saves are clean.
pub fn save_banner<H: SettingsHost + 'static>(host: &H, scope: &'static str, mb: f32, look: &Look) -> Option<El> {
    save_banner_labelled(host, scope, mb, DISMISS_LABEL, look)
}

/// [`save_banner`] whose Dismiss button has its own name (`dismissLabel`).
pub fn save_banner_labelled<H: SettingsHost + 'static>(
    host: &H,
    scope: &'static str,
    mb: f32,
    dismiss_label: &str,
    look: &Look,
) -> Option<El> {
    banner_over(host, scope, vec![scope], (mb, dismiss_label), retry_scope_of::<H>, look)
}

/// How a banner replays one scope.
pub type RetryScope<H> = fn(&mut H, &'static str);

fn retry_scope_of<H: SettingsHost + 'static>(host: &mut H, scope: &'static str) {
    let _ = retry_scope(host, scope);
}

/// One banner over the saves of several scopes (`combineSettingsSaveControllers`): Retry replays
/// each scope that can through `retry`, and Dismiss clears them all.
pub fn save_banner_over<H: SettingsHost + 'static>(
    host: &H,
    key: &str,
    scopes: Vec<&'static str>,
    mb: f32,
    retry: RetryScope<H>,
    look: &Look,
) -> Option<El> {
    banner_over(host, key, scopes, (mb, DISMISS_LABEL), retry, look)
}

fn banner_over<H: SettingsHost + 'static>(
    host: &H,
    key: &str,
    scopes: Vec<&'static str>,
    (mb, dismiss_label): (f32, &str),
    retry: RetryScope<H>,
    look: &Look,
) -> Option<El> {
    let states: Vec<&SettingsSaveState> =
        scopes.iter().filter_map(|scope| host.settings_ui().save_state(scope)).collect();
    let combined = combine_save_states(&states)?;
    let dismissed = scopes.clone();
    Some(settings_save_banner(
        &format!("settings-save-banner-{key}"),
        &SaveBanner {
            title: &combined.title,
            error: &combined.error,
            can_retry: combined.can_retry,
            retrying: combined.saving,
            mb,
            dismiss_label,
        },
        move |h: &mut H, _tx: &mut Tx| {
            for scope in scopes.iter().copied() {
                if h.settings_ui().save_state(scope).is_some_and(SettingsSaveState::can_retry) {
                    retry(h, scope);
                }
            }
        },
        move |h: &mut H, _tx: &mut Tx| {
            for scope in dismissed.iter().copied() {
                dismiss_scope(h, scope);
            }
        },
        &look.p,
        &look.t,
    ))
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    /// ts: useSettingsSave applies optimistic updates immediately and serializes rapid writes in FIFO order without disabling controls
    #[test]
    fn fifo_queue_runs_writes_in_order() {
        let mut state = SettingsSaveState::default();
        state.enqueue(json!({"approvalMode": "ask"}), "Failed.", SaveOptions::default());
        state.enqueue(json!({"approvalMode": "auto"}), "Failed.", SaveOptions::default());
        assert_eq!(state.pending.len(), 2);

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

    /// ts: useSettingsSave rolls back only failed keys, preserves concurrent updates from other groups, and supports Retry and Dismiss via SettingsSaveBanner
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

    /// ts: a post-persistence effect failure keeps the saved value and surfaces a partially applied error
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
