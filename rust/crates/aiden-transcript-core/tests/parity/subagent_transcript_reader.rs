//! port-of: renderer/lib/subagent-transcript-reader.test.ts
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_transcript_core::subagent_transcript::{SubagentTranscriptEntry, SubagentTranscriptV1};
use aiden_transcript_core::subagent_transcript_reader::{
    SUBAGENT_TRANSCRIPT_FINAL_READ_ATTEMPTS, SubagentTranscriptReadRequest, SubagentTranscriptReadTicket,
    SubagentTranscriptReader, SubagentTranscriptReaderEvent,
};

fn transcript(run_id: &str, revision: u64, open: bool) -> SubagentTranscriptV1 {
    let mut entries = vec![SubagentTranscriptEntry::Task { text: "Find the parser.".into(), previous_run_id: None }];
    if open {
        entries.push(SubagentTranscriptEntry::Message {
            text: "Still writ".into(),
            steps: vec![],
            started_at: 1_000.0,
            finished_at: None,
        });
    }
    SubagentTranscriptV1 { version: 1, run_id: run_id.into(), revision, trimmed: false, entries }
}

fn req(reason: &str, skip: Option<u64>, final_copy: bool) -> SubagentTranscriptReadRequest {
    SubagentTranscriptReadRequest { reason: reason.into(), skip_if_loaded_at: skip, final_copy }
}

#[derive(Debug, Clone, PartialEq)]
struct Settled {
    chat_id: String,
    run_id: String,
    failed_reason: Option<String>,
}

fn settled(chat: &str, run: &str, failed: Option<&str>) -> Settled {
    Settled { chat_id: chat.into(), run_id: run.into(), failed_reason: failed.map(str::to_owned) }
}

/// A reader whose reads, clock and timers the test drives by hand.
struct Harness {
    reader: SubagentTranscriptReader,
    clock: Arc<AtomicU64>,
    reads: Vec<Option<SubagentTranscriptReadTicket>>,
    read_chats: Vec<String>,
    read_runs: Vec<String>,
    transcripts: Vec<(String, SubagentTranscriptV1)>,
    settled: Vec<Settled>,
}

impl Harness {
    fn new() -> Self {
        let clock = Arc::new(AtomicU64::new(10_000));
        let c = Arc::clone(&clock);
        // The tests' stand-in for a final copy: every message is closed.
        let is_final = Arc::new(|value: &SubagentTranscriptV1| {
            value.entries.iter().all(|e| match e {
                SubagentTranscriptEntry::Message { finished_at, .. } => finished_at.is_some(),
                SubagentTranscriptEntry::Task { .. } => true,
            })
        });
        let reader =
            SubagentTranscriptReader::new(1_000.0, Arc::new(move || c.load(Ordering::SeqCst) as f64), Some(is_final));
        Self {
            reader,
            clock,
            reads: vec![],
            read_chats: vec![],
            read_runs: vec![],
            transcripts: vec![],
            settled: vec![],
        }
    }

    fn collect(&mut self) {
        for event in self.reader.take_events() {
            match event {
                SubagentTranscriptReaderEvent::Read(ticket) => {
                    self.read_chats.push(ticket.chat_id.clone());
                    self.read_runs.push(ticket.run_id.clone());
                    self.reads.push(Some(ticket));
                }
                SubagentTranscriptReaderEvent::Transcript { chat_id, transcript } => {
                    self.transcripts.push((chat_id, transcript))
                }
                SubagentTranscriptReaderEvent::Settled { chat_id, run_id, failed_reason } => {
                    self.settled.push(Settled { chat_id, run_id, failed_reason })
                }
            }
        }
    }

    fn request(&mut self, chat: &str, run: &str, r: SubagentTranscriptReadRequest) {
        self.reader.request(chat, run, r);
        self.collect();
    }

    fn reads_len(&mut self) -> usize {
        self.collect();
        self.reads.len()
    }

    fn resolve(&mut self, index: usize, value: Option<SubagentTranscriptV1>) {
        let ticket = self.reads[index].take().expect("read still pending");
        self.reader.answer(ticket, Ok(value));
        self.collect();
    }

    fn reject(&mut self, index: usize) {
        let ticket = self.reads[index].take().expect("read still pending");
        self.reader.answer(ticket, Err(()));
        self.collect();
    }

    fn advance(&mut self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
        self.reader.fire_due_timers();
        self.collect();
    }

    fn last_settled(&self) -> Option<&Settled> {
        self.settled.last()
    }

    fn last_revision(&self) -> Option<u64> {
        self.transcripts.last().map(|(_, t)| t.revision)
    }
}

/// ts: an empty answer for a helper with nothing saved yet is not a failure
#[test]
fn an_empty_answer_for_a_helper_with_nothing_saved_yet_is_not_a_failure() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("join", None, false));
    assert_eq!(h.reads_len(), 1);
    h.resolve(0, None);
    assert_eq!(h.settled, vec![settled("chat-1", "run-a", None)]);
    assert!(h.transcripts.is_empty());
}

/// ts: only a rejected read is a failure, and the same reason can be asked again after it
#[test]
fn only_a_rejected_read_is_a_failure_and_the_same_reason_can_be_asked_again_after_it() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("gap:3", None, false));
    h.reject(0);
    assert_eq!(h.last_settled(), Some(&settled("chat-1", "run-a", Some("gap:3"))));

    h.advance(1_000);
    h.request("chat-1", "run-a", req("gap:3", None, false));
    assert_eq!(h.reads_len(), 2);
    h.resolve(1, Some(transcript("run-a", 4, false)));
    assert_eq!(h.last_settled(), Some(&settled("chat-1", "run-a", None)));
    assert_eq!(h.last_revision(), Some(4));
}

/// ts: each run has one read in flight and at most one trailing read, at most once a second
#[test]
fn each_run_has_one_read_in_flight_and_at_most_one_trailing_read_at_most_once_a_second() {
    let mut h = Harness::new();
    for revision in 10..20 {
        h.request("chat-1", "run-a", req(&format!("run:running:{revision}"), Some(revision), false));
    }
    assert_eq!(h.reads_len(), 1, "one read in flight");
    h.resolve(0, Some(transcript("run-a", 5, false)));
    assert_eq!(h.reads_len(), 1, "the trailing read waits out the interval");

    h.advance(999);
    assert_eq!(h.reads_len(), 1);
    h.advance(1);
    assert_eq!(h.reads_len(), 2, "one trailing read for the newest revision");
    h.resolve(1, Some(transcript("run-a", 9, false)));
    h.advance(5_000);
    assert_eq!(h.reads_len(), 2, "nothing more was asked");
    assert_eq!(h.transcripts.iter().map(|(_, t)| t.revision).collect::<Vec<_>>(), vec![5, 9]);
}

/// ts: another run is read on its own schedule
#[test]
fn another_run_is_read_on_its_own_schedule() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("join:1", Some(1), false));
    h.request("chat-1", "run-b", req("join:1", Some(1), false));
    assert_eq!(h.read_runs, vec!["run-a", "run-b"]);
}

/// ts: a read that fails while a newer one waits leaves the newer answer standing
#[test]
fn a_read_that_fails_while_a_newer_one_waits_leaves_the_newer_answer_standing() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("run:running:40", Some(40), false));
    h.request("chat-1", "run-a", req("run:running:41", Some(41), false));
    h.reject(0);
    h.advance(1_000);
    assert_eq!(h.reads_len(), 2, "the newer reason is still read");
    h.resolve(1, Some(transcript("run-a", 9, false)));
    assert_eq!(
        h.settled.iter().map(|s| s.failed_reason.clone()).collect::<Vec<_>>(),
        vec![Some("run:running:40".to_owned()), None]
    );
    assert_eq!(h.last_revision(), Some(9));
}

/// ts: a finished helper whose last state was already read is not read again
#[test]
fn a_finished_helper_whose_last_state_was_already_read_is_not_read_again() {
    let mut h = Harness::new();
    h.reader.note_loaded("chat-1", "run-a", 50);
    h.request("chat-1", "run-a", req("run:completed:50", Some(50), false));
    assert_eq!(h.reads_len(), 0);

    h.request("chat-1", "run-b", req("run:completed:12", Some(12), false));
    h.resolve(0, Some(transcript("run-b", 3, false)));
    h.reader.finish("run-b");
    h.advance(5_000);
    h.request("chat-1", "run-b", req("run:completed:12", Some(12), false));
    h.advance(5_000);
    assert_eq!(h.reads_len(), 1);
}

/// ts: a gap waiting behind a skipped reason is still read
#[test]
fn a_gap_waiting_behind_a_skipped_reason_is_still_read() {
    let mut h = Harness::new();
    h.reader.note_loaded("chat-1", "run-a", 30);
    h.request("chat-1", "run-a", req("run:running:29", Some(29), false));
    assert_eq!(h.reads_len(), 0);
    h.request("chat-1", "run-a", req("gap:4", None, false));
    assert_eq!(h.reads_len(), 1);
}

/// ts: Try again reads a failed reason even though it was asked before
#[test]
fn try_again_reads_a_failed_reason_even_though_it_was_asked_before() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("run:completed:7", Some(7), false));
    h.reject(0);
    h.advance(1_000);
    h.reader.retry("chat-1", "run-a", "run:completed:7", false);
    assert_eq!(h.reads_len(), 2);
}

/// ts: a chat switch drops answers still on their way and forgets every reason
#[test]
fn a_chat_switch_drops_answers_still_on_their_way_and_forgets_every_reason() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("join", None, false));
    h.reader.switch_chat(Some("chat-2"));
    h.resolve(0, Some(transcript("run-a", 3, false)));
    assert!(h.transcripts.is_empty());
    assert!(h.settled.is_empty());

    h.request("chat-1", "run-a", req("join", None, false));
    assert_eq!(h.reads_len(), 2);
    assert_eq!(h.read_chats[1], "chat-1");
}

/// ts: staying on the same chat keeps the reads already started for it
#[test]
fn staying_on_the_same_chat_keeps_the_reads_already_started_for_it() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("join", None, false));
    h.reader.switch_chat(Some("chat-1"));
    h.resolve(0, Some(transcript("run-a", 3, false)));
    assert_eq!(h.last_revision(), Some(3));
    h.request("chat-1", "run-a", req("join", None, false));
    assert_eq!(h.reads_len(), 1, "the reason it already read is not read again");
}

/// ts: a read that fails after the copy arrived another way is not a failure
#[test]
fn a_read_that_fails_after_the_copy_arrived_another_way_is_not_a_failure() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("run:completed:12", Some(12), false));
    h.reader.note_loaded("chat-1", "run-a", 12);
    h.reject(0);
    assert_eq!(h.settled, vec![settled("chat-1", "run-a", None)]);
}

/// ts: a failure clears once a newer request finds its copy already read
#[test]
fn a_failure_clears_once_a_newer_request_finds_its_copy_already_read() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("run:running:40", Some(40), false));
    h.reject(0);
    assert_eq!(h.last_settled(), Some(&settled("chat-1", "run-a", Some("run:running:40"))));

    h.reader.note_loaded("chat-1", "run-a", 41);
    h.advance(1_000);
    h.request("chat-1", "run-a", req("run:running:41", Some(41), false));
    assert_eq!(h.reads_len(), 1, "nothing new to read");
    assert_eq!(h.last_settled(), Some(&settled("chat-1", "run-a", None)));
}

/// ts: a finished helper with nothing saved yet is read again until its final copy lands
#[test]
fn a_finished_helper_with_nothing_saved_yet_is_read_again_until_its_final_copy_lands() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("final:7", Some(7), true));
    h.reader.finish("run-a");
    h.resolve(0, None);
    assert_eq!(h.last_settled(), Some(&settled("chat-1", "run-a", None)), "not a failure");

    h.request("chat-1", "run-a", req("run:completed:7", Some(7), true));
    h.advance(1_000);
    assert_eq!(h.reads_len(), 2);
    h.resolve(1, Some(transcript("run-a", 4, true)));
    assert_eq!(h.last_revision(), Some(4), "the unfinished copy still shows meanwhile");

    h.advance(1_999);
    assert_eq!(h.reads_len(), 2, "each read waits longer than the one before");
    h.advance(1);
    assert_eq!(h.reads_len(), 3);
    h.resolve(2, Some(transcript("run-a", 5, false)));
    assert_eq!(h.last_revision(), Some(5));

    h.advance(60_000);
    h.request("chat-1", "run-a", req("final:7", Some(7), true));
    h.advance(60_000);
    assert_eq!(h.reads_len(), 3);
}

/// ts: a finished helper whose final copy never lands is read a bounded number of times
#[test]
fn a_finished_helper_whose_final_copy_never_lands_is_read_a_bounded_number_of_times() {
    let mut h = Harness::new();
    let attempts = SUBAGENT_TRANSCRIPT_FINAL_READ_ATTEMPTS as usize;
    h.request("chat-1", "run-a", req("final:3", Some(3), true));
    for index in 0..attempts {
        assert_eq!(h.reads_len(), index + 1);
        h.resolve(index, Some(transcript("run-a", 2, true)));
        h.advance(60_000);
    }
    assert_eq!(h.reads_len(), attempts, "the last copy is accepted");
    assert!(h.settled.iter().all(|s| s.failed_reason.is_none()));

    h.request("chat-1", "run-a", req("run:completed:3", Some(3), true));
    h.advance(60_000);
    assert_eq!(h.reads_len(), attempts);
}

/// ts: a running helper's unfinished copy answers its read
#[test]
fn a_running_helper_s_unfinished_copy_answers_its_read() {
    let mut h = Harness::new();
    h.request("chat-1", "run-a", req("run:running:3", Some(3), false));
    h.resolve(0, Some(transcript("run-a", 2, true)));
    h.advance(60_000);
    assert_eq!(h.reads_len(), 1);
}
