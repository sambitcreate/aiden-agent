//! The single Bot delivery funnel: `main/services/bot-delivery/funnel.ts`.

#![allow(clippy::type_complexity)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use crate::delivery::gate::{BOT_DELIVERY_COUNTED_CLASSES, BotDeliveryDecision};
use crate::delivery::log::{
    BotDeliveryAppendInput, BotDeliveryChannel, BotDeliveryClass, BotDeliveryLog, BotDeliveryLogError,
    BotDeliveryPublication, BotDeliveryRow, FnPublication,
};

/// Limit note body (`BOT_DELIVERY_LIMIT_NOTE`).
pub const BOT_DELIVERY_LIMIT_NOTE: &str = "More updates are in the chat.";
/// Request id prefix for non-routine deliveries (`BOT_DELIVERY_REQUEST_PREFIX`).
pub const BOT_DELIVERY_REQUEST_PREFIX: &str = "bot-delivery:";

/// Away digest body (`awayDigestBody`).
pub fn away_digest_body(count: usize) -> String {
    format!("While you were away: {count} update{}.", if count == 1 { "" } else { "s" })
}

/// Minimal routine task info carried on a routine result delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotDeliveryRoutineTask {
    /// Routine id.
    pub id: String,
    /// Whether notifications are enabled for this routine.
    pub notify: bool,
}

/// Input to `BotDeliveryFunnel::deliver` (`BotDeliveryInput`).
#[derive(Clone)]
pub struct BotDeliveryInput {
    /// Bot id.
    pub bot_id: String,
    /// Delivery class.
    pub class: BotDeliveryClass,
    /// Optional phone audience gate (`"bot:access-requests"`).
    pub required_capability: Option<String>,
    /// Stable dedupe key.
    pub dedupe_key: String,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Display status (`"succeeded" | "failed" | "info"`).
    pub status: String,
    /// Optional routine task.
    pub routine_task: Option<BotDeliveryRoutineTask>,
    /// Optional request id.
    pub request_id: Option<String>,
    /// Optional chat id.
    pub chat_id: Option<String>,
    /// Quiet flag.
    pub quiet: Option<bool>,
    /// Host-only publication fence.
    pub publication: Option<Arc<dyn BotDeliveryPublication>>,
}

/// Outcome of `BotDeliveryFunnel::deliver`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotDeliveryOutcome {
    /// Delivered to channels.
    Sent,
    /// Deferred for quiet hours.
    Deferred,
    /// Suppressed (quiet, daily limit, or peer-owned).
    Suppressed,
    /// Already fully sent.
    Duplicate,
}

/// Gate port for `BotDeliveryFunnel` (`BotDeliveryGate`).
pub trait BotDeliveryFunnelGate: Send + Sync {
    /// Decide whether to deliver now, defer, or suppress.
    fn decide(&self, input: &BotDeliveryInput, now: i64) -> Result<BotDeliveryDecision, String>;
    /// Optional review of a held group when quiet hours end.
    fn review_held(&self, _input: &BotDeliveryInput, _now: i64) -> Result<Option<BotDeliveryDecision>, String> {
        Ok(None)
    }
    /// Optional quiet-hours end timestamp if `at` is currently in quiet hours.
    fn quiet_until(&self, _bot_id: &str, _at: i64) -> Result<Option<i64>, String> {
        Ok(None)
    }
}

/// Always-now gate (`ALWAYS_NOW_GATE`).
pub struct AlwaysNowGate;

impl BotDeliveryFunnelGate for AlwaysNowGate {
    fn decide(&self, _input: &BotDeliveryInput, _now: i64) -> Result<BotDeliveryDecision, String> {
        Ok(BotDeliveryDecision::Now)
    }
}

/// Dependencies for `BotDeliveryFunnel`.
pub struct BotDeliveryFunnelDeps {
    /// Durable delivery log.
    pub log: BotDeliveryLog,
    /// Quiet-hours / daily-cap gate.
    pub gate: Arc<dyn BotDeliveryFunnelGate>,
    /// Send to Mac banner.
    pub mac: Arc<dyn Fn(&BotDeliveryInput) -> Result<(), String> + Send + Sync>,
    /// Send to Telegram.
    pub telegram: Arc<dyn Fn(&BotDeliveryInput) -> Result<(), String> + Send + Sync>,
    /// Clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Optional peer final ownership check.
    pub owns_peer_final: Option<Arc<dyn Fn(&str, &str) -> Result<bool, String> + Send + Sync>>,
    /// Optional peer root publication lookup.
    pub peer_publication:
        Option<Arc<dyn Fn(&str, &str) -> Result<Option<Arc<dyn BotDeliveryPublication>>, String> + Send + Sync>>,
    /// Optional peer root settled callback.
    pub peer_settled: Option<Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>>,
    /// Optional peer root pending callback.
    pub peer_pending: Option<Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>>,
    /// Optional Bot display name lookup.
    pub bot_name: Option<Arc<dyn Fn(&str) -> Result<Option<String>, String> + Send + Sync>>,
    /// Optional in-front check (errors mean not in front).
    pub in_front: Option<Arc<dyn Fn(&str) -> Result<bool, String> + Send + Sync>>,
}

fn row_roots(row: &BotDeliveryRow) -> Vec<String> {
    if let Some(ref ids) = row.peer_root_ids {
        ids.clone()
    } else if row.class == BotDeliveryClass::PeerResult
        && let Some(ref rid) = row.request_id
    {
        vec![rid.clone()]
    } else {
        Vec::new()
    }
}

fn input_of(row: &BotDeliveryRow) -> BotDeliveryInput {
    BotDeliveryInput {
        bot_id: row.bot_id.clone(),
        class: row.class,
        required_capability: row.required_capability.clone(),
        dedupe_key: row.dedupe_key.clone(),
        title: row.title.clone(),
        body: row.body.clone(),
        status: row.status.clone(),
        routine_task: None,
        request_id: row.request_id.clone(),
        chat_id: None,
        quiet: None,
        publication: None,
    }
}

fn is_counted_class(class: BotDeliveryClass) -> bool {
    BOT_DELIVERY_COUNTED_CLASSES.contains(&class)
}

/// The single Bot delivery funnel (`createBotDeliveryFunnel`).
#[derive(Clone)]
pub struct BotDeliveryFunnel {
    inner: Arc<FunnelInner>,
}

struct FunnelInner {
    deps: BotDeliveryFunnelDeps,
    serial: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl FunnelInner {
    fn bot_lock(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.serial.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn roots_publication(&self, bot_id: &str, roots: &[String]) -> Option<Arc<dyn BotDeliveryPublication>> {
        if roots.is_empty() {
            return None;
        }
        let lookup = self.deps.peer_publication.as_ref()?.clone();
        let bid = bot_id.to_owned();
        let roots_owned = roots.to_vec();
        Some(Arc::new(FnPublication::new(None, move || {
            for id in &roots_owned {
                let Some(current) = lookup(&bid, id)? else {
                    return Err("This delayed peer result belongs to a retired Bot.".to_owned());
                };
                current.assert_current()?;
            }
            Ok(())
        })))
    }

    fn settled(&self, row: &BotDeliveryRow) -> Result<(), String> {
        if row.peer_settled_at.is_some() || row_roots(row).is_empty() {
            return Ok(());
        }
        let bot_id = row.bot_id.clone();
        let peer_pending = self.deps.peer_pending.clone();
        let peer_settled = self.deps.peer_settled.clone();
        self.deps
            .log
            .settle_peer_references(
                &row.bot_id,
                &row.id,
                |facts| {
                    if let Some(ref cb) = peer_pending {
                        for root in &facts.pending {
                            cb(&bot_id, root)?;
                        }
                    }
                    if let Some(ref cb) = peer_settled {
                        for root in &facts.settled {
                            cb(&bot_id, root)?;
                        }
                    }
                    Ok(())
                },
                (self.deps.now)(),
            )
            .map_err(|e| e.to_string())
    }

    fn send(&self, row: &BotDeliveryRow, mut input: BotDeliveryInput, at: i64) -> Result<BotDeliveryOutcome, String> {
        let roots = row_roots(row);
        if let Some(stored_pub) = self.roots_publication(&row.bot_id, &roots)
            && let Some(lookup) = self.deps.peer_publication.as_ref()
        {
            let Some(first) = lookup(&row.bot_id, &roots[0])? else {
                return Err("This peer result belongs to a retired Bot.".to_owned());
            };
            let orig = input.publication.clone();
            let inc = orig.as_ref().and_then(|p| p.incarnation()).or_else(|| first.incarnation()).map(str::to_owned);
            input.publication = Some(Arc::new(FnPublication::new(inc, move || {
                if let Some(ref o) = orig {
                    o.assert_current()?;
                }
                stored_pub.assert_current()
            })));
        }
        if let Some(ref p) = input.publication {
            p.assert_current()?;
        }
        let sending = if row.class == BotDeliveryClass::RoutineResult {
            input.clone()
        } else {
            let mut s = input.clone();
            s.request_id = Some(format!("{BOT_DELIVERY_REQUEST_PREFIX}{}", row.id));
            s
        };
        let pub_ref = input.publication.as_deref();
        if row.quiet {
            self.deps.log.mark_sent(&row.bot_id, &row.id, at, pub_ref).map_err(|e| e.to_string())?;
            self.settled(row)?;
            return Ok(BotDeliveryOutcome::Suppressed);
        }
        let mut delivered = false;
        if row.mac_sent_at.is_none() {
            if let Some(p) = pub_ref {
                p.assert_current()?;
            }
            (self.deps.mac)(&sending)?;
            self.deps
                .log
                .mark_channel(&row.bot_id, &row.id, BotDeliveryChannel::Mac, at, pub_ref)
                .map_err(|e| e.to_string())?;
            delivered = true;
        }
        if row.telegram_sent_at.is_none() {
            if let Some(p) = pub_ref {
                p.assert_current()?;
            }
            (self.deps.telegram)(&sending)?;
            self.deps
                .log
                .mark_channel(&row.bot_id, &row.id, BotDeliveryChannel::Telegram, at, pub_ref)
                .map_err(|e| e.to_string())?;
            delivered = true;
        }
        self.deps.log.mark_sent(&row.bot_id, &row.id, at, pub_ref).map_err(|e| e.to_string())?;
        self.settled(row)?;
        Ok(if delivered { BotDeliveryOutcome::Sent } else { BotDeliveryOutcome::Duplicate })
    }

    fn limit_note(
        &self,
        bot_id: &str,
        key: Option<&str>,
        at: i64,
        peer_root_ids: &[String],
        publication: Option<Arc<dyn BotDeliveryPublication>>,
    ) -> Result<(), String> {
        let Some(key) = key else { return Ok(()) };
        let pub_ref = publication.as_deref();
        if let Some(note) = self.deps.log.find(bot_id, key).map_err(|e| e.to_string())? {
            if !peer_root_ids.is_empty() {
                self.deps.log.add_peer_roots(bot_id, &note.id, peer_root_ids, pub_ref).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        let title =
            self.deps.bot_name.as_ref().and_then(|f| f(bot_id).ok().flatten()).unwrap_or_else(|| "Your Bot".to_owned());
        let (row, _) = self
            .deps
            .log
            .append(
                BotDeliveryAppendInput {
                    row: BotDeliveryRow {
                        bot_id: bot_id.to_owned(),
                        class: BotDeliveryClass::Digest,
                        dedupe_key: key.to_owned(),
                        title,
                        body: BOT_DELIVERY_LIMIT_NOTE.to_owned(),
                        status: "info".to_owned(),
                        created_at: at,
                        deliver_after: at,
                        peer_root_ids: if peer_root_ids.is_empty() { None } else { Some(peer_root_ids.to_vec()) },
                        ..BotDeliveryRow::default()
                    },
                    stamp_now: false,
                },
                pub_ref,
            )
            .map_err(|e| e.to_string())?;
        let mut note_input = input_of(&row);
        note_input.publication = publication;
        let _ = (self.send(&row, note_input, at)).ok();
        Ok(())
    }

    fn record(&self, input: &BotDeliveryInput, at: i64) -> Result<(BotDeliveryRow, bool), String> {
        let mut quiet = input.quiet == Some(true) || input.routine_task.as_ref().is_some_and(|t| !t.notify);
        if !quiet
            && let Some(ref in_front) = self.deps.in_front
            && in_front(&input.bot_id).unwrap_or(false)
        {
            quiet = true;
        }
        let decision = if quiet { BotDeliveryDecision::Now } else { self.deps.gate.decide(input, at)? };
        if let BotDeliveryDecision::Suppress { ref digest_key, .. } = decision {
            let roots = if input.class == BotDeliveryClass::PeerResult
                && let Some(ref rid) = input.request_id
            {
                vec![rid.clone()]
            } else {
                Vec::new()
            };
            self.limit_note(
                &input.bot_id,
                if digest_key.is_empty() { None } else { Some(digest_key.as_str()) },
                at,
                &roots,
                input.publication.clone(),
            )?;
        }
        if let Some(ref p) = input.publication {
            p.assert_current()?;
        }
        let (deliver_after, suppressed, stamp_now, is_now) = match decision {
            BotDeliveryDecision::Now => (at, false, true, true),
            BotDeliveryDecision::Defer { until } => (until, false, false, false),
            BotDeliveryDecision::Suppress { .. } => (at, true, false, false),
        };
        let peer_root_ids = if input.class == BotDeliveryClass::PeerResult {
            input.request_id.as_ref().map(|r| vec![r.clone()])
        } else {
            None
        };
        let (row, _) = self
            .deps
            .log
            .append(
                BotDeliveryAppendInput {
                    row: BotDeliveryRow {
                        bot_id: input.bot_id.clone(),
                        class: input.class,
                        required_capability: input.required_capability.clone(),
                        dedupe_key: input.dedupe_key.clone(),
                        title: input.title.clone(),
                        body: input.body.clone(),
                        routine_id: input.routine_task.as_ref().map(|t| t.id.clone()),
                        request_id: input.request_id.clone(),
                        status: input.status.clone(),
                        created_at: at,
                        deliver_after,
                        suppressed,
                        quiet,
                        peer_root_ids,
                        ..BotDeliveryRow::default()
                    },
                    stamp_now,
                },
                input.publication.as_deref(),
            )
            .map_err(|e| e.to_string())?;
        Ok((row, is_now))
    }

    fn flush_bot(&self, bot_id: &str, at: i64) -> Result<Option<i64>, String> {
        let retained = self.deps.log.list(bot_id).map_err(|e| e.to_string())?;
        for row in &retained {
            let ready = row.suppressed
                || row.quiet
                || (row.sent_at.is_some()
                    && match row.covered_by.as_deref() {
                        None => true,
                        Some(cov) => retained.iter().any(|d| d.dedupe_key == cov && d.sent_at.is_some()),
                    });
            if ready {
                self.settled(row)?;
            }
        }
        let mut rows = Vec::new();
        for row in retained {
            let roots = row_roots(&row);
            if let Some(p) = self.roots_publication(bot_id, &roots)
                && p.assert_current().is_err()
            {
                continue;
            }
            rows.push(row);
        }

        let held: Vec<&BotDeliveryRow> = rows
            .iter()
            .filter(|r| !r.quiet && !r.suppressed && r.sent_at.is_none() && r.deliver_after > r.created_at)
            .collect();
        let mut due: Vec<BotDeliveryRow> =
            held.iter().filter(|r| r.deliver_after <= at).map(|r| (*r).clone()).collect();
        let later: Vec<i64> = held.iter().filter(|r| r.deliver_after > at).map(|r| r.deliver_after).collect();

        let digests: Vec<BotDeliveryRow> = rows
            .iter()
            .filter(|r| r.class == BotDeliveryClass::Digest && r.sent_at.is_none() && !r.suppressed)
            .cloned()
            .collect();
        let quiet_until =
            if !due.is_empty() || !digests.is_empty() { self.deps.gate.quiet_until(bot_id, at)? } else { None };
        for row in &digests {
            if quiet_until.is_some() && row.dedupe_key.starts_with("digest:away:") {
                continue;
            }
            let _ = (self.send(row, input_of(row), at)).ok();
        }
        for row in rows.iter().filter(|r| r.quiet && r.sent_at.is_none()) {
            let p = self.roots_publication(bot_id, &row_roots(row));
            self.deps.log.mark_sent(&row.bot_id, &row.id, at, p.as_deref()).map_err(|e| e.to_string())?;
        }
        if let Some(qu) = quiet_until {
            let min_val = later.iter().copied().fold(qu, i64::min);
            return Ok(Some(min_val));
        }

        let unreleased: Vec<&BotDeliveryRow> = due
            .iter()
            .filter(|r| r.released_at.is_none() && r.mac_sent_at.is_none() && r.telegram_sent_at.is_none())
            .collect();
        let counted: Vec<&BotDeliveryRow> = unreleased.iter().copied().filter(|r| is_counted_class(r.class)).collect();
        let decision =
            if let Some(first) = counted.first() { self.deps.gate.review_held(&input_of(first), at)? } else { None };
        if let Some(BotDeliveryDecision::Defer { until }) = decision {
            let min_val = later.iter().copied().fold(until, i64::min);
            return Ok(Some(min_val));
        }
        let mut suppressed_ids = HashSet::new();
        if let Some(BotDeliveryDecision::Suppress { ref digest_key, .. }) = decision {
            let mut root_set = Vec::new();
            for r in &counted {
                for root in row_roots(r) {
                    if !root_set.contains(&root) {
                        root_set.push(root);
                    }
                }
            }
            let pub_fence = self.roots_publication(bot_id, &root_set);
            self.limit_note(
                bot_id,
                if digest_key.is_empty() { None } else { Some(digest_key.as_str()) },
                at,
                &root_set,
                pub_fence,
            )?;
            for r in &counted {
                suppressed_ids.insert(r.id.clone());
            }
        }
        if !unreleased.is_empty() {
            let ids: Vec<String> = unreleased.iter().map(|r| r.id.clone()).collect();
            let mut all_roots = Vec::new();
            for r in &unreleased {
                for root in row_roots(r) {
                    if !all_roots.contains(&root) {
                        all_roots.push(root);
                    }
                }
            }
            let pub_fence = self.roots_publication(bot_id, &all_roots);
            self.deps
                .log
                .release_held(bot_id, &ids, at, &suppressed_ids, pub_fence.as_deref())
                .map_err(|e| e.to_string())?;
        }

        due.retain(|r| !suppressed_ids.contains(&r.id));
        let issues: Vec<&BotDeliveryRow> = due.iter().filter(|r| r.class == BotDeliveryClass::Issue).collect();
        let others: Vec<&BotDeliveryRow> = due.iter().filter(|r| r.class != BotDeliveryClass::Issue).collect();
        for row in issues {
            let _ = (self.send(row, input_of(row), at)).ok();
        }
        if others.len() == 1 {
            let _ = (self.send(others[0], input_of(others[0]), at)).ok();
        } else if others.len() > 1 {
            let digest = |group: &[&BotDeliveryRow]| -> Result<(), BotDeliveryLogError> {
                let mut ids: Vec<String> = group.iter().map(|r| r.id.clone()).collect();
                ids.sort();
                let mut peer_root_ids = Vec::new();
                for r in group {
                    for root in row_roots(r) {
                        if !peer_root_ids.contains(&root) {
                            peer_root_ids.push(root);
                        }
                    }
                }
                let publication = self.roots_publication(bot_id, &peer_root_ids);
                let mut h = Sha256::new();
                h.update(ids.join("\0").as_bytes());
                let digest_bytes = h.finalize();
                let mut hex_str = String::with_capacity(32);
                for b in &digest_bytes[..16] {
                    hex_str.push_str(&format!("{b:02x}"));
                }
                let dedupe_key = format!("digest:away:{hex_str}");
                let title = self
                    .deps
                    .bot_name
                    .as_ref()
                    .and_then(|f| f(bot_id).ok().flatten())
                    .unwrap_or_else(|| "Your Bot".to_owned());
                let (summary, _) = self.deps.log.append(
                    BotDeliveryAppendInput {
                        row: BotDeliveryRow {
                            bot_id: bot_id.to_owned(),
                            class: BotDeliveryClass::Digest,
                            dedupe_key,
                            title,
                            body: away_digest_body(group.len()),
                            peer_root_ids: if peer_root_ids.is_empty() { None } else { Some(peer_root_ids) },
                            status: "info".to_owned(),
                            created_at: at,
                            deliver_after: at,
                            ..BotDeliveryRow::default()
                        },
                        stamp_now: false,
                    },
                    publication.as_deref(),
                )?;
                self.deps.log.mark_covered(bot_id, &ids, &summary.dedupe_key, at, publication.as_deref())?;
                let mut inp = input_of(&summary);
                inp.publication = publication;
                let _ = (self.send(&summary, inp, at)).ok();
                Ok(())
            };
            if let Err(BotDeliveryLogError::HistoryFull(_)) = digest(&others) {
                let first = others[others.len() - 1];
                let _ = (self.send(first, input_of(first), at)).ok();
                let remainder = &others[..others.len() - 1];
                if remainder.len() == 1 {
                    let _ = (self.send(remainder[0], input_of(remainder[0]), at)).ok();
                } else if remainder.len() > 1 {
                    let _ = (digest(remainder)).ok();
                }
            }
        }
        Ok(later.into_iter().min())
    }

    fn deliver_once(&self, input: &BotDeliveryInput) -> Result<BotDeliveryOutcome, String> {
        if input.class == BotDeliveryClass::RoutineResult
            && let Some(ref rid) = input.request_id
            && let Some(ref owns) = self.deps.owns_peer_final
            && owns(&input.bot_id, rid)?
        {
            return Ok(BotDeliveryOutcome::Suppressed);
        }
        if let Some(ref p) = input.publication {
            p.assert_current()?;
        }
        let at = (self.deps.now)();
        let stored = self.deps.log.find(&input.bot_id, &input.dedupe_key).map_err(|e| e.to_string())?;
        let (row, created_now) = match stored {
            Some(ref r) => (r.clone(), None),
            None => {
                let (r, now_flag) = self.record(input, at)?;
                (r, Some(now_flag))
            }
        };
        if row.suppressed {
            self.settled(&row)?;
            return Ok(BotDeliveryOutcome::Suppressed);
        }
        if row.sent_at.is_some() {
            self.settled(&row)?;
            return Ok(BotDeliveryOutcome::Duplicate);
        }
        let is_deferred = match created_now {
            Some(now_flag) => !now_flag,
            None => row.deliver_after > at,
        };
        if is_deferred {
            return Ok(BotDeliveryOutcome::Deferred);
        }
        if stored.is_some() && row.deliver_after > row.created_at {
            self.flush_bot(&input.bot_id, at)?;
            let released = self.deps.log.find(&input.bot_id, &input.dedupe_key).map_err(|e| e.to_string())?;
            if let Some(ref rel) = released
                && rel.suppressed
            {
                self.settled(rel)?;
                return Ok(BotDeliveryOutcome::Suppressed);
            }
            return Ok(if released.and_then(|r| r.sent_at).is_none() {
                BotDeliveryOutcome::Deferred
            } else {
                BotDeliveryOutcome::Sent
            });
        }
        self.send(&row, input.clone(), at)
    }
}

impl BotDeliveryFunnel {
    /// Create a new Bot delivery funnel.
    pub fn new(deps: BotDeliveryFunnelDeps) -> Self {
        Self { inner: Arc::new(FunnelInner { deps, serial: Mutex::new(HashMap::new()) }) }
    }

    /// Deliver one Bot notification through the gate, log, and channels.
    pub fn deliver(&self, input: &BotDeliveryInput) -> Result<BotDeliveryOutcome, String> {
        let lock = self.inner.bot_lock(&input.bot_id);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        self.inner.deliver_once(input)
    }

    /// Flush due held rows and incomplete digests across all Bots.
    pub fn flush(&self, at: i64) -> Result<Option<i64>, String> {
        let mut next: Option<i64> = None;
        for bot_id in self.inner.deps.log.bot_ids().map_err(|e| e.to_string())? {
            let lock = self.inner.bot_lock(&bot_id);
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if let Ok(Some(bot_next)) = self.inner.flush_bot(&bot_id, at) {
                next = Some(match next {
                    None => bot_next,
                    Some(cur) => cur.min(bot_next),
                });
            }
        }
        Ok(next)
    }
}
