//! Quiet hours and a daily cap on what a Bot sends unprompted:
//! `main/services/bot-delivery/gate.ts`.

use std::collections::HashSet;
use std::sync::Arc;

use time::{Date, Duration, Month, PrimitiveDateTime};

use super::funnel::{BotDeliveryFunnelGate, BotDeliveryInput};
use super::log::{BotDeliveryClass, BotDeliveryLog, BotDeliveryRow, delivery_visible_at};
use crate::bot_store::BotStore;
use crate::types::{BotInterruptions, default_bot_interruptions};

/// Classes that count toward, and are limited by, the daily cap.
pub const BOT_DELIVERY_COUNTED_CLASSES: [BotDeliveryClass; 3] =
    [BotDeliveryClass::RoutineResult, BotDeliveryClass::PeerResult, BotDeliveryClass::Proposal];

fn is_counted(class: BotDeliveryClass) -> bool {
    BOT_DELIVERY_COUNTED_CLASSES.contains(&class)
}

/// What the gate decides for one delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotDeliveryDecision {
    /// Deliver now.
    Now,
    /// Defer until quiet hours end.
    Defer {
        /// Epoch ms when quiet hours end.
        until: i64,
    },
    /// Suppress past the daily cap.
    Suppress {
        /// Always `daily_limit`.
        reason: &'static str,
        /// Digest key for the one limit note of the day.
        digest_key: String,
    },
}

#[derive(Debug, Clone, Copy)]
struct WallClock {
    year: i32,
    month: u8,
    day: u8,
    minutes: u32,
}

fn wall_clock(at: i64, time_zone: &str) -> WallClock {
    let secs = at.div_euclid(1000);
    let Some((year, month, day, hour, minute)) = crate::timezone::local_parts(time_zone, secs) else {
        return WallClock { year: 1970, month: 1, day: 1, minutes: 0 };
    };
    WallClock { year, month, day, minutes: u32::from(hour) * 60 + u32::from(minute) }
}

fn utc_ms(year: i32, month: u8, day: u8, minutes: i64) -> i64 {
    let hour = (minutes / 60) as u8;
    let minute = (minutes % 60) as u8;
    let Some(date) = Month::try_from(month).ok().and_then(|m| Date::from_calendar_date(year, m, day).ok()) else {
        return 0;
    };
    let Some(time) = time::Time::from_hms(hour, minute, 0).ok() else { return 0 };
    PrimitiveDateTime::new(date, time).assume_utc().unix_timestamp() * 1000
}

/// The UTC instant of a wall-clock time in `time_zone`, settling DST by re-checking the offset.
pub fn zoned_instant(year: i32, month: u8, day: u8, minutes: u32, time_zone: &str) -> i64 {
    let guess = utc_ms(year, month, day, i64::from(minutes));
    let mut instant = guess;
    for _ in 0..3 {
        let seen = wall_clock(instant, time_zone);
        let seen_utc = utc_ms(seen.year, seen.month, seen.day, i64::from(seen.minutes));
        let drift = seen_utc - guess;
        if drift == 0 {
            break;
        }
        instant -= drift;
    }
    instant
}

fn clock_minutes(text: &str) -> u32 {
    let mut parts = text.split(':');
    let hours: u32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let minutes: u32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    hours * 60 + minutes
}

/// Whether `at` falls inside quiet hours, which may cross midnight.
pub fn in_quiet_hours(settings: &BotInterruptions, at: i64, time_zone: &str) -> bool {
    let quiet = &settings.quiet_hours;
    if !quiet.enabled || quiet.start == quiet.end {
        return false;
    }
    let now = wall_clock(at, time_zone).minutes;
    let from = clock_minutes(&quiet.start);
    let to = clock_minutes(&quiet.end);
    if from < to { now >= from && now < to } else { now >= from || now < to }
}

/// The next moment quiet hours end after `at`.
pub fn quiet_hours_end(settings: &BotInterruptions, at: i64, time_zone: &str) -> i64 {
    let end = clock_minutes(&settings.quiet_hours.end);
    let today = wall_clock(at, time_zone);
    for offset in 0..3i64 {
        let Some(date) = Month::try_from(today.month)
            .ok()
            .and_then(|m| Date::from_calendar_date(today.year, m, today.day).ok())
            .and_then(|d| d.checked_add(Duration::days(offset)))
        else {
            continue;
        };
        let candidate = zoned_instant(date.year(), u8::from(date.month()), date.day(), end, time_zone);
        if candidate > at {
            return candidate;
        }
    }
    at + 24 * 3_600_000
}

/// The start of the local day containing `at`, and its date key.
pub fn local_day(at: i64, time_zone: &str) -> (i64, String) {
    let today = wall_clock(at, time_zone);
    let key = format!("{:04}-{:02}-{:02}", today.year, today.month, today.day);
    (zoned_instant(today.year, today.month, today.day, 0, time_zone), key)
}

/// Input to [`decide_bot_delivery`].
#[derive(Debug, Clone)]
pub struct BotDeliveryGateInput<'a> {
    /// Bot interruption settings.
    pub settings: &'a BotInterruptions,
    /// Delivery class.
    pub class: BotDeliveryClass,
    /// Bot id.
    pub bot_id: &'a str,
    /// Current time (epoch ms).
    pub now: i64,
    /// IANA timezone.
    pub time_zone: &'a str,
    /// Counted deliveries sent already today.
    pub sent_today: u32,
}

/// Decide whether a Bot delivery goes now, defers, or is suppressed.
pub fn decide_bot_delivery(input: &BotDeliveryGateInput<'_>) -> BotDeliveryDecision {
    if input.class == BotDeliveryClass::Digest {
        return BotDeliveryDecision::Now;
    }
    if in_quiet_hours(input.settings, input.now, input.time_zone) {
        return BotDeliveryDecision::Defer { until: quiet_hours_end(input.settings, input.now, input.time_zone) };
    }
    if input.class == BotDeliveryClass::Issue {
        return BotDeliveryDecision::Now;
    }
    if input.sent_today >= input.settings.daily_limit {
        let (_, key) = local_day(input.now, input.time_zone);
        return BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: format!("digest:limit:{key}") };
    }
    BotDeliveryDecision::Now
}

/// `createBotDeliveryGate` dependencies.
pub trait BotDeliveryGateDeps {
    /// Read the Bot's interruption settings.
    fn settings(&self, bot_id: &str) -> Result<BotInterruptions, String>;
    /// Counted deliveries sent today.
    fn sent_today(&self, bot_id: &str, day_start: i64, now: i64) -> Result<u32, String>;
    /// IANA timezone.
    fn time_zone(&self) -> String;
}

/// The gate as the funnel uses it.
pub fn create_bot_delivery_gate(
    deps: &dyn BotDeliveryGateDeps,
    input: &BotDeliveryGateInput<'_>,
) -> Result<BotDeliveryDecision, String> {
    let time_zone = deps.time_zone();
    let settings = deps.settings(input.bot_id)?;
    let sent_today = if is_counted(input.class) {
        let (day_start, _) = local_day(input.now, &time_zone);
        deps.sent_today(input.bot_id, day_start, input.now)?
    } else {
        0
    };
    let decision = decide_bot_delivery(&BotDeliveryGateInput {
        settings: &settings,
        class: input.class,
        bot_id: input.bot_id,
        now: input.now,
        time_zone: &time_zone,
        sent_today,
    });
    Ok(decision)
}

/// The gate over a host's stored Bots and delivery log.
pub struct StoredBotDeliveryGate {
    /// Each Bot's interruption settings.
    pub bots: Arc<BotStore>,
    /// What was already sent.
    pub log: BotDeliveryLog,
    /// The person's IANA time zone.
    pub time_zone: fn() -> String,
}

impl BotDeliveryGateDeps for StoredBotDeliveryGate {
    fn settings(&self, bot_id: &str) -> Result<BotInterruptions, String> {
        let bot = self.bots.get(bot_id).map_err(|error| error.to_string())?;
        Ok(bot.and_then(|bot| bot.interruptions).unwrap_or_else(default_bot_interruptions))
    }

    fn sent_today(&self, bot_id: &str, day_start: i64, now: i64) -> Result<u32, String> {
        Ok(counted_today(&self.log.list(bot_id).map_err(|error| error.to_string())?, day_start, now))
    }

    fn time_zone(&self) -> String {
        (self.time_zone)()
    }
}

impl BotDeliveryFunnelGate for StoredBotDeliveryGate {
    fn decide(&self, input: &BotDeliveryInput, now: i64) -> Result<BotDeliveryDecision, String> {
        // The gate reads the settings, the day's count and the time zone itself.
        let unread = default_bot_interruptions();
        let input = BotDeliveryGateInput {
            settings: &unread,
            class: input.class,
            bot_id: &input.bot_id,
            now,
            time_zone: "",
            sent_today: 0,
        };
        create_bot_delivery_gate(self, &input)
    }

    fn review_held(&self, input: &BotDeliveryInput, now: i64) -> Result<Option<BotDeliveryDecision>, String> {
        self.decide(input, now).map(Some)
    }

    fn quiet_until(&self, bot_id: &str, at: i64) -> Result<Option<i64>, String> {
        let (settings, time_zone) = (self.settings(bot_id)?, (self.time_zone)());
        Ok(in_quiet_hours(&settings, at, &time_zone).then(|| quiet_hours_end(&settings, at, &time_zone)))
    }
}

/// Proactive notifications that reached the person today.
pub fn counted_today(rows: &[BotDeliveryRow], day_start: i64, now: i64) -> u32 {
    let mut digests = HashSet::new();
    let mut count = 0u32;
    for row in rows {
        if !is_counted(row.class) || row.suppressed || row.quiet || row.banner_suppressed {
            continue;
        }
        let Some(visible_at) = delivery_visible_at(row) else { continue };
        if visible_at < day_start || visible_at > now {
            continue;
        }
        if let Some(covered) = &row.covered_by {
            digests.insert(covered.clone());
        } else {
            count += 1;
        }
    }
    count + digests.len() as u32
}
