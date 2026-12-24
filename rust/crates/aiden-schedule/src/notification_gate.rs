//! Quiet hours, daily notification cap, and single morning digest timer for scheduled tasks
//! (`main/services/schedule-notification-gate.ts`, PR #1084 + #1154).

use std::collections::VecDeque;

use time::{Duration, PrimitiveDateTime, Time};

use crate::notification::format_notification_body;
use crate::settings::SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX;
use crate::types::ScheduledTaskQuietHours;
use crate::tz::{to_local_datetime, utc_offset_secs};

/// Default daily cap on scheduled-task OS notifications (`0` = unlimited, max 50).
pub const DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT: u32 = 20;
/// Maximum deferred notifications held during quiet hours (newest kept).
pub const MAX_DEFERRED_SCHEDULED_NOTIFICATIONS: usize = 50;
/// Bounded wall-clock timer slice while waiting for quiet hours to end (`DIGEST_TIMER_SLICE_MS`).
pub const DIGEST_TIMER_SLICE_MS: i64 = 30_000;
/// Title of a digest of more than one task (`schedule-execution.ts:232`).
pub const SCHEDULED_DIGEST_TITLE: &str = "Scheduled tasks";

/// Active notification policy resolved from settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationGatePolicy {
    pub quiet_hours: Option<ScheduledTaskQuietHours>,
    /// `0` = unlimited; clamped to `0..=50` (defaults to `20`).
    pub daily_limit: u32,
    /// IANA timezone quiet hours and days are read in.
    pub time_zone: String,
}

impl Default for NotificationGatePolicy {
    fn default() -> Self {
        Self { quiet_hours: None, daily_limit: DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT, time_zone: "UTC".to_owned() }
    }
}

impl NotificationGatePolicy {
    pub fn normalized_limit(&self) -> u32 {
        if self.daily_limit <= SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX {
            self.daily_limit
        } else {
            DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT
        }
    }
}

/// One notification deferred during quiet hours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredScheduledNotification {
    pub task_id: String,
    pub task_name: String,
    pub body: String,
    pub chat_id: Option<String>,
    pub queued_at: i64,
    /// When the quiet hours it was held in end.
    pub deliver_after: i64,
}

/// Pure decision returned by [`decide_scheduled_notification`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduledNotificationDecision {
    /// Task has `notify: false`.
    SkipDisabled,
    /// Daily notification cap reached (`sent_today >= limit > 0`).
    SuppressDailyCap,
    /// Inside quiet hours; defer until `flush_at_ms`.
    DeferQuietHours { flush_at_ms: i64 },
    /// Deliver immediately.
    DeliverNow,
}

/// Action returned by [`ScheduledNotificationGate::notify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationGateAction {
    Skipped,
    SuppressedByCap,
    Deferred { flush_at_ms: i64, queued_count: usize },
    Deliver { title: String, body: String, chat_id: Option<String> },
}

/// Digest produced when quiet hours end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledDigestDelivery {
    pub title: String,
    pub body: String,
    pub chat_id: Option<String>,
    pub item_count: usize,
}

fn parse_hh_mm(value: &str) -> Option<u32> {
    let (hh, mm) = value.split_once(':')?;
    if hh.len() != 2 || mm.len() != 2 {
        return None;
    }
    let h: u32 = hh.parse().ok()?;
    let m: u32 = mm.parse().ok()?;
    if h >= 24 || m >= 60 {
        return None;
    }
    Some(h * 60 + m)
}

fn local_datetime(now_ms: i64, time_zone: &str) -> Option<PrimitiveDateTime> {
    to_local_datetime(time_zone, now_ms.div_euclid(1_000))
}

/// The instant of a wall-clock time, settling DST by re-checking the offset (`gate.ts zonedInstant`).
fn zoned_instant(local: PrimitiveDateTime, time_zone: &str) -> Option<i64> {
    let guess = local.assume_utc().unix_timestamp();
    let mut instant = guess;
    for _ in 0..3 {
        let settled = guess - i64::from(utc_offset_secs(time_zone, instant)?);
        if settled == instant {
            break;
        }
        instant = settled;
    }
    Some(instant * 1_000)
}

/// Local calendar day (`YYYY-MM-DD`) of `now_ms` in `time_zone`.
pub fn local_day_key(now_ms: i64, time_zone: &str) -> String {
    match local_datetime(now_ms, time_zone) {
        Some(dt) => format!("{:04}-{:02}-{:02}", dt.year(), dt.month() as u8, dt.day()),
        None => "1970-01-01".to_owned(),
    }
}

/// Whether `now_ms` falls inside `quiet_hours` (supports overnight ranges like `22:00`..`07:00`).
pub fn in_quiet_hours(now_ms: i64, quiet_hours: Option<&ScheduledTaskQuietHours>, time_zone: &str) -> bool {
    let Some(qh) = quiet_hours.filter(|q| q.enabled) else {
        return false;
    };
    let (Some(start), Some(end)) = (parse_hh_mm(&qh.start), parse_hh_mm(&qh.end)) else {
        return false;
    };
    if start == end {
        return false;
    }
    let Some(dt) = local_datetime(now_ms, time_zone) else {
        return false;
    };
    let minute = u32::from(dt.hour()) * 60 + u32::from(dt.minute());
    if start < end { minute >= start && minute < end } else { minute >= start || minute < end }
}

/// Epoch ms when `quiet_hours` ends relative to `now_ms` (returns `now_ms` if not in quiet hours).
pub fn quiet_hours_end_ms(now_ms: i64, quiet_hours: &ScheduledTaskQuietHours, time_zone: &str) -> i64 {
    if !in_quiet_hours(now_ms, Some(quiet_hours), time_zone) {
        return now_ms;
    }
    let Some(end_min) = parse_hh_mm(&quiet_hours.end) else {
        return now_ms;
    };
    let end = Time::from_hms((end_min / 60) as u8, (end_min % 60) as u8, 0).ok();
    let (Some(dt), Some(end)) = (local_datetime(now_ms, time_zone), end) else {
        return now_ms;
    };
    (0..3)
        .filter_map(|day| zoned_instant(PrimitiveDateTime::new(dt.date(), end) + Duration::days(day), time_zone))
        .find(|candidate| *candidate > now_ms)
        .unwrap_or(now_ms + 24 * 3_600_000)
}

/// Pure notification gate decision (`decideScheduledNotification`).
pub fn decide_scheduled_notification(
    task_notify: bool,
    policy: &NotificationGatePolicy,
    sent_today: u32,
    now_ms: i64,
) -> ScheduledNotificationDecision {
    if !task_notify {
        return ScheduledNotificationDecision::SkipDisabled;
    }
    if let Some(qh) = policy.quiet_hours.as_ref()
        && in_quiet_hours(now_ms, Some(qh), &policy.time_zone)
    {
        let flush_at_ms = quiet_hours_end_ms(now_ms, qh, &policy.time_zone);
        return ScheduledNotificationDecision::DeferQuietHours { flush_at_ms };
    }
    let limit = policy.normalized_limit();
    if limit > 0 && sent_today >= limit {
        return ScheduledNotificationDecision::SuppressDailyCap;
    }
    ScheduledNotificationDecision::DeliverNow
}

/// Format a concise digest body (<= 120 chars) for deferred quiet-hours notifications.
pub fn format_scheduled_digest_body(items: &[DeferredScheduledNotification]) -> String {
    if items.is_empty() {
        return String::new();
    }
    if let [one] = items {
        let body = format_notification_body(&one.body);
        let raw = if body.is_empty() { one.task_name.clone() } else { format!("{}: {body}", one.task_name) };
        return format_notification_body(&raw);
    }
    let mut unique_names: Vec<&str> = Vec::new();
    for item in items {
        let trimmed = item.task_name.trim();
        if !trimmed.is_empty() && !unique_names.contains(&trimmed) {
            unique_names.push(trimmed);
        }
    }
    let preview: String = unique_names.into_iter().take(3).collect::<Vec<_>>().join(", ");
    let raw = if preview.is_empty() {
        format!("{} task updates while you were away", items.len())
    } else {
        format!("{} task updates while you were away ({preview})", items.len())
    };
    format_notification_body(&raw)
}

/// Stateful notification gate tracking local-day count, quiet-hours deferral queue (max 50),
/// and single morning digest deadline (`DIGEST_TIMER_SLICE_MS = 30s`).
#[derive(Debug, Default)]
pub struct ScheduledNotificationGate {
    day_key: String,
    sent_today: u32,
    deferred: VecDeque<DeferredScheduledNotification>,
    digest_due_at: Option<i64>,
    disposed: bool,
}

impl ScheduledNotificationGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sent_today(&self) -> u32 {
        self.sent_today
    }

    pub fn deferred_len(&self) -> usize {
        self.deferred.len()
    }

    pub fn digest_due_at(&self) -> Option<i64> {
        self.digest_due_at
    }

    /// Bounded timer slice (`<= 30s`) until the morning digest is due, or `None` if nothing deferred.
    pub fn next_digest_slice_ms(&self, now_ms: i64) -> Option<u64> {
        if self.disposed || self.deferred.is_empty() {
            return None;
        }
        let target = self.digest_due_at?;
        let remaining = target.saturating_sub(now_ms).clamp(0, DIGEST_TIMER_SLICE_MS);
        u64::try_from(remaining).ok()
    }

    fn rollover_day(&mut self, now_ms: i64, time_zone: &str) {
        let today = local_day_key(now_ms, time_zone);
        if self.day_key != today {
            self.day_key = today;
            self.sent_today = 0;
        }
    }

    /// Evaluate and record one scheduled notification under `policy` at `now_ms`.
    #[allow(clippy::too_many_arguments)]
    pub fn notify(
        &mut self,
        task_id: &str,
        task_name: &str,
        task_notify: bool,
        body: &str,
        chat_id: Option<String>,
        policy: &NotificationGatePolicy,
        now_ms: i64,
    ) -> NotificationGateAction {
        if self.disposed {
            return NotificationGateAction::Skipped;
        }
        self.rollover_day(now_ms, &policy.time_zone);
        match decide_scheduled_notification(task_notify, policy, self.sent_today, now_ms) {
            ScheduledNotificationDecision::SkipDisabled => NotificationGateAction::Skipped,
            ScheduledNotificationDecision::SuppressDailyCap => NotificationGateAction::SuppressedByCap,
            ScheduledNotificationDecision::DeferQuietHours { flush_at_ms } => {
                while self.deferred.len() >= MAX_DEFERRED_SCHEDULED_NOTIFICATIONS {
                    self.deferred.pop_front();
                }
                self.deferred.push_back(DeferredScheduledNotification {
                    task_id: task_id.to_owned(),
                    task_name: task_name.to_owned(),
                    body: body.to_owned(),
                    chat_id,
                    queued_at: now_ms,
                    deliver_after: flush_at_ms,
                });
                self.arm();
                NotificationGateAction::Deferred { flush_at_ms, queued_count: self.deferred.len() }
            }
            ScheduledNotificationDecision::DeliverNow => {
                self.sent_today = self.sent_today.saturating_add(1);
                NotificationGateAction::Deliver {
                    title: task_name.to_owned(),
                    body: format_notification_body(body),
                    chat_id,
                }
            }
        }
    }

    fn arm(&mut self) {
        self.digest_due_at = self.deferred.iter().map(|item| item.deliver_after).min();
    }

    /// Flush deferred quiet-hours notifications as a single morning digest if quiet hours ended.
    pub fn flush_due(&mut self, policy: &NotificationGatePolicy, now_ms: i64) -> Option<ScheduledDigestDelivery> {
        if self.disposed || self.deferred.is_empty() {
            self.digest_due_at = None;
            return None;
        }
        if let Some(qh) = policy.quiet_hours.as_ref()
            && in_quiet_hours(now_ms, Some(qh), &policy.time_zone)
        {
            self.digest_due_at = Some(quiet_hours_end_ms(now_ms, qh, &policy.time_zone));
            return None;
        }
        self.rollover_day(now_ms, &policy.time_zone);
        // Quiet hours turned off release everything; otherwise each waits for its own window's end.
        let off = policy
            .quiet_hours
            .as_ref()
            .is_none_or(|q| !q.enabled || q.start == q.end || parse_hh_mm(&q.start).and(parse_hh_mm(&q.end)).is_none());
        let (items, kept): (Vec<_>, Vec<_>) = self
            .deferred
            .drain(..)
            .partition(|item: &DeferredScheduledNotification| off || item.deliver_after <= now_ms);
        self.deferred = VecDeque::from(kept);
        self.arm();
        if items.is_empty() {
            return None;
        }
        self.sent_today = self.sent_today.saturating_add(1);
        let chat_id = if items.len() == 1 { items[0].chat_id.clone() } else { None };
        let title = if items.len() == 1 { items[0].task_name.clone() } else { SCHEDULED_DIGEST_TITLE.to_owned() };
        let body = format_scheduled_digest_body(&items);
        Some(ScheduledDigestDelivery { title, body, chat_id, item_count: items.len() })
    }

    pub fn dispose(&mut self) {
        self.disposed = true;
        self.deferred.clear();
        self.digest_due_at = None;
    }
}
