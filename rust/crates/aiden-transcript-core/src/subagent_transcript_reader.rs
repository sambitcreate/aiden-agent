//! Saved helper-conversation reader (`renderer/lib/subagent-transcript-reader.ts`).
//!
//! Coalesces the re-reads of helpers' saved conversations. Each run has at most one read in flight
//! and one waiting, the waiting one keeps only the newest reason, and reads start at most once per
//! interval. A late or failed answer never overrides a newer one, and a chat switch drops every
//! answer still on its way.
//!
//! The React reader calls a promise-returning `read`; here the reader queues a
//! [`SubagentTranscriptReaderEvent::Read`] with a [`SubagentTranscriptReadTicket`] and the host
//! answers it with [`SubagentTranscriptReader::answer`]. Timers live in the reader: the host calls
//! [`SubagentTranscriptReader::fire_due_timers`] when its clock moves.

use std::collections::HashMap;
use std::sync::Arc;

use crate::subagent_transcript::SubagentTranscriptV1;

/// The quietest a helper's saved conversation is read again, per run.
pub const SUBAGENT_TRANSCRIPT_READ_INTERVAL_MS: f64 = 1_000.0;
/// Reads of a finished helper's saved conversation before an empty or unfinished copy is accepted.
pub const SUBAGENT_TRANSCRIPT_FINAL_READ_ATTEMPTS: u32 = 6;

/// `SubagentTranscriptReadRequest`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentTranscriptReadRequest {
    pub reason: String,
    pub skip_if_loaded_at: Option<u64>,
    pub final_copy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingRead {
    reason: String,
    skip_if_loaded_at: Option<u64>,
    forced: bool,
    final_copy: bool,
    attempt: u32,
}

/// One read the host must perform and answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTranscriptReadTicket {
    pub chat_id: String,
    pub run_id: String,
    generation: u64,
    run_instance: u64,
    seq: u64,
    read: PendingRead,
}

/// What the reader asks of / tells the host, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum SubagentTranscriptReaderEvent {
    /// `read(chatId, runId)`.
    Read(SubagentTranscriptReadTicket),
    /// `onTranscript`.
    Transcript { chat_id: String, transcript: SubagentTranscriptV1 },
    /// `onSettled`: `failed_reason` when the read was rejected.
    Settled { chat_id: String, run_id: String, failed_reason: Option<String> },
}

#[derive(Debug)]
struct RunReads {
    instance: u64,
    last_reason: Option<String>,
    in_flight: bool,
    pending: Option<PendingRead>,
    timer: Option<u64>,
    last_started_at: f64,
    seq: u64,
    answered_seq: u64,
    loaded_at: Option<u64>,
    finished: bool,
}

#[derive(Debug, Clone)]
struct Timer {
    id: u64,
    at: f64,
    run_id: String,
    run_instance: u64,
    generation: u64,
}

type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;
type IsFinal = Arc<dyn Fn(&SubagentTranscriptV1) -> bool + Send + Sync>;

fn merge_pending_reads(older: &PendingRead, newer: &PendingRead) -> PendingRead {
    let skip_if_loaded_at = match (older.skip_if_loaded_at, newer.skip_if_loaded_at) {
        (Some(a), Some(b)) => Some(a.max(b)),
        _ => None,
    };
    PendingRead {
        reason: newer.reason.clone(),
        skip_if_loaded_at,
        forced: older.forced || newer.forced,
        final_copy: older.final_copy || newer.final_copy,
        attempt: older.attempt.max(newer.attempt),
    }
}

/// `createSubagentTranscriptReader`.
pub struct SubagentTranscriptReader {
    min_interval_ms: f64,
    is_final: IsFinal,
    now: Clock,
    chat_id: Option<String>,
    generation: u64,
    runs: HashMap<String, RunReads>,
    next_instance: u64,
    next_timer: u64,
    timers: Vec<Timer>,
    events: Vec<SubagentTranscriptReaderEvent>,
}

impl std::fmt::Debug for SubagentTranscriptReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubagentTranscriptReader")
            .field("chat_id", &self.chat_id)
            .field("generation", &self.generation)
            .field("runs", &self.runs.len())
            .finish_non_exhaustive()
    }
}

impl SubagentTranscriptReader {
    /// `isFinal` defaults to any copy.
    pub fn new(min_interval_ms: f64, now: Clock, is_final: Option<IsFinal>) -> Self {
        Self {
            min_interval_ms,
            is_final: is_final.unwrap_or_else(|| Arc::new(|_| true)),
            now,
            chat_id: None,
            generation: 0,
            runs: HashMap::new(),
            next_instance: 0,
            next_timer: 0,
            timers: Vec::new(),
            events: Vec::new(),
        }
    }

    /// Takes what the reader queued for the host since the last call.
    pub fn take_events(&mut self) -> Vec<SubagentTranscriptReaderEvent> {
        std::mem::take(&mut self.events)
    }

    /// Whether a timer is waiting (the host keeps its clock ticking while one is).
    pub fn has_timers(&self) -> bool {
        !self.timers.is_empty()
    }

    fn for_chat(&mut self, next: Option<&str>) {
        if self.chat_id.as_deref() != next {
            self.reset(next);
        }
    }

    fn run_for(&mut self, run_id: &str) -> &mut RunReads {
        if !self.runs.contains_key(run_id) {
            self.next_instance += 1;
        }
        let instance = self.next_instance;
        self.runs.entry(run_id.to_owned()).or_insert_with(|| RunReads {
            instance,
            last_reason: None,
            in_flight: false,
            pending: None,
            timer: None,
            last_started_at: f64::NEG_INFINITY,
            seq: 0,
            answered_seq: 0,
            loaded_at: None,
            finished: false,
        })
    }

    fn covered_by_load(run: &RunReads, read: &PendingRead) -> bool {
        matches!((read.skip_if_loaded_at, run.loaded_at), (Some(skip), Some(loaded)) if loaded >= skip)
    }

    fn settle_idle(run: &mut RunReads) {
        if run.finished && !run.in_flight && run.pending.is_none() {
            run.last_reason = None;
        }
    }

    fn start(&mut self, run_id: &str, read: PendingRead) {
        let now = (self.now)();
        let chat_id = self.chat_id.clone();
        let generation = self.generation;
        let Some(run) = self.runs.get_mut(run_id) else { return };
        if !read.forced && Self::covered_by_load(run, &read) {
            if let Some(chat_id) = &chat_id {
                self.events.push(SubagentTranscriptReaderEvent::Settled {
                    chat_id: chat_id.clone(),
                    run_id: run_id.to_owned(),
                    failed_reason: None,
                });
            }
            Self::settle_idle(run);
            return;
        }
        let Some(chat_id) = chat_id else { return };
        run.in_flight = true;
        run.last_started_at = now;
        run.seq += 1;
        let ticket = SubagentTranscriptReadTicket {
            chat_id,
            run_id: run_id.to_owned(),
            generation,
            run_instance: run.instance,
            seq: run.seq,
            read,
        };
        self.events.push(SubagentTranscriptReaderEvent::Read(ticket));
    }

    /// Answers a read: `Ok(None)` when nothing is saved yet, `Err(())` when it was rejected.
    pub fn answer(&mut self, ticket: SubagentTranscriptReadTicket, result: Result<Option<SubagentTranscriptV1>, ()>) {
        let SubagentTranscriptReadTicket { chat_id, run_id, generation, run_instance, seq, read } = ticket;
        if generation != self.generation {
            return;
        }
        let is_final = Arc::clone(&self.is_final);
        let min_interval_ms = self.min_interval_ms;
        let Some(run) = self.runs.get_mut(&run_id).filter(|r| r.instance == run_instance) else { return };
        run.in_flight = false;
        match result {
            Ok(transcript) => {
                let mut read_again = None;
                if seq > run.answered_seq {
                    run.answered_seq = seq;
                    let copy = transcript.filter(|t| t.run_id == run_id);
                    let waiting_for_final = read.final_copy
                        && copy.as_ref().is_none_or(|c| !is_final(c))
                        && read.attempt + 1 < SUBAGENT_TRANSCRIPT_FINAL_READ_ATTEMPTS;
                    if waiting_for_final {
                        read_again = Some(PendingRead { forced: true, attempt: read.attempt + 1, ..read.clone() });
                    } else if let Some(loaded_at) = read.skip_if_loaded_at {
                        run.loaded_at = Some(run.loaded_at.map_or(loaded_at, |l| l.max(loaded_at)));
                    }
                    if let Some(copy) = copy {
                        self.events.push(SubagentTranscriptReaderEvent::Transcript {
                            chat_id: chat_id.clone(),
                            transcript: copy,
                        });
                    }
                    self.events.push(SubagentTranscriptReaderEvent::Settled {
                        chat_id: chat_id.clone(),
                        run_id: run_id.clone(),
                        failed_reason: None,
                    });
                }
                if let Some(again) = &read_again
                    && run.pending.is_none()
                    && run.timer.is_none()
                {
                    let wait = min_interval_ms * f64::from(again.attempt);
                    self.read_later(&run_id, again.clone(), wait);
                    return;
                }
                if let Some(again) = read_again
                    && let Some(pending) = run.pending.as_ref()
                {
                    run.pending = Some(merge_pending_reads(&again, pending));
                }
                self.drain(&run_id);
            }
            Err(()) => {
                if Self::covered_by_load(run, &read) {
                    if seq > run.answered_seq {
                        run.answered_seq = seq;
                        self.events.push(SubagentTranscriptReaderEvent::Settled {
                            chat_id,
                            run_id: run_id.clone(),
                            failed_reason: None,
                        });
                    }
                } else {
                    if run.last_reason.as_deref() == Some(read.reason.as_str()) {
                        run.last_reason = None;
                    }
                    if seq > run.answered_seq {
                        self.events.push(SubagentTranscriptReaderEvent::Settled {
                            chat_id,
                            run_id: run_id.clone(),
                            failed_reason: Some(read.reason),
                        });
                    }
                }
                self.drain(&run_id);
            }
        }
    }

    fn schedule(&mut self, run_id: &str, read: PendingRead) {
        let now = (self.now)();
        let min_interval_ms = self.min_interval_ms;
        let Some(run) = self.runs.get_mut(run_id) else { return };
        if run.in_flight || run.timer.is_some() {
            run.pending = Some(match run.pending.take() {
                Some(pending) => merge_pending_reads(&pending, &read),
                None => read,
            });
            return;
        }
        let wait = run.last_started_at + min_interval_ms - now;
        if wait <= 0.0 {
            self.start(run_id, read);
            return;
        }
        self.read_later(run_id, read, wait);
    }

    fn read_later(&mut self, run_id: &str, read: PendingRead, wait: f64) {
        let at = (self.now)() + wait;
        let generation = self.generation;
        self.next_timer += 1;
        let id = self.next_timer;
        let Some(run) = self.runs.get_mut(run_id) else { return };
        run.pending = Some(read);
        run.timer = Some(id);
        self.timers.push(Timer { id, at, run_id: run_id.to_owned(), run_instance: run.instance, generation });
    }

    /// Fires every timer that is due by the reader's clock.
    pub fn fire_due_timers(&mut self) {
        let now = (self.now)();
        let (due, rest): (Vec<Timer>, Vec<Timer>) =
            std::mem::take(&mut self.timers).into_iter().partition(|t| t.at <= now);
        self.timers = rest;
        for timer in due {
            if timer.generation != self.generation {
                continue;
            }
            let Some(run) = self.runs.get_mut(&timer.run_id).filter(|r| r.instance == timer.run_instance) else {
                continue;
            };
            if run.timer != Some(timer.id) {
                continue;
            }
            run.timer = None;
            if let Some(next) = run.pending.take() {
                self.start(&timer.run_id, next);
            }
        }
    }

    fn drain(&mut self, run_id: &str) {
        let Some(run) = self.runs.get_mut(run_id) else { return };
        if run.pending.is_some() && run.timer.is_none() {
            if let Some(next) = run.pending.take() {
                self.schedule(run_id, next);
            }
            return;
        }
        Self::settle_idle(run);
    }

    /// Reads once per reason, at most one read in flight per run.
    pub fn request(&mut self, chat_id: &str, run_id: &str, request: SubagentTranscriptReadRequest) {
        self.for_chat(Some(chat_id));
        let run = self.run_for(run_id);
        if run.last_reason.as_deref() == Some(request.reason.as_str()) {
            return;
        }
        run.last_reason = Some(request.reason.clone());
        self.schedule(
            run_id,
            PendingRead {
                reason: request.reason,
                skip_if_loaded_at: request.skip_if_loaded_at,
                forced: false,
                final_copy: request.final_copy,
                attempt: 0,
            },
        );
    }

    /// Reads again for a reason that failed, skipping the de-duplication.
    pub fn retry(&mut self, chat_id: &str, run_id: &str, reason: &str, final_copy: bool) {
        self.for_chat(Some(chat_id));
        let run = self.run_for(run_id);
        run.last_reason = Some(reason.to_owned());
        self.schedule(
            run_id,
            PendingRead { reason: reason.to_owned(), skip_if_loaded_at: None, forced: true, final_copy, attempt: 0 },
        );
    }

    /// Records a saved copy read elsewhere at this run revision.
    pub fn note_loaded(&mut self, chat_id: &str, run_id: &str, run_revision: u64) {
        self.for_chat(Some(chat_id));
        let run = self.run_for(run_id);
        run.loaded_at = Some(run.loaded_at.map_or(run_revision, |l| l.max(run_revision)));
    }

    /// The run finished: forget its reasons once its reads settle.
    pub fn finish(&mut self, run_id: &str) {
        if let Some(run) = self.runs.get_mut(run_id) {
            run.finished = true;
            Self::settle_idle(run);
        }
    }

    /// Moves to this chat; the chat already read leaves its reads alone.
    pub fn switch_chat(&mut self, chat_id: Option<&str>) {
        self.for_chat(chat_id);
    }

    /// Drops every run, and ignores answers still on their way.
    pub fn reset(&mut self, chat_id: Option<&str>) {
        self.generation += 1;
        self.timers.clear();
        self.runs.clear();
        self.chat_id = chat_id.map(str::to_owned);
    }
}
