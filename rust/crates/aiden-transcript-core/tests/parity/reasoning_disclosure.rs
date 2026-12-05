//! port-of: renderer/lib/reasoning-disclosure.test.ts

use aiden_transcript_core::reasoning::{
    ReasoningDisclosureEvent as Event, ReasoningDisclosurePhase as Phase, latest_reasoning_line,
    reduce_reasoning_disclosure as reduce,
};

/// ts: a disclosure opens and closes only when the reader toggles it
#[test]
fn a_disclosure_opens_and_closes_only_when_the_reader_toggles_it() {
    assert_eq!(reduce(Phase::Closed, Event::Toggle { animate: true }), Phase::Open);
    assert_eq!(reduce(Phase::Open, Event::Toggle { animate: true }), Phase::Closing);
    assert_eq!(reduce(Phase::Open, Event::Toggle { animate: false }), Phase::Closed);
    assert_eq!(reduce(Phase::Closing, Event::Closed), Phase::Closed);
}

/// ts: pressing a folding header reopens it, and the stale fold end is ignored
#[test]
fn pressing_a_folding_header_reopens_it_and_the_stale_fold_end_is_ignored() {
    let reopened = reduce(Phase::Closing, Event::Toggle { animate: true });
    assert_eq!(reopened, Phase::Open);
    assert_eq!(reduce(reopened, Event::Closed), Phase::Open);
    assert_eq!(reduce(Phase::Closed, Event::Closed), Phase::Closed);
}

/// ts: the live line is the latest finished sentence, never the unfinished tail
#[test]
fn the_live_line_is_the_latest_finished_sentence_never_the_unfinished_tail() {
    assert_eq!(latest_reasoning_line(""), "");
    assert_eq!(latest_reasoning_line("Still forming the first thought"), "");
    assert_eq!(latest_reasoning_line("Read the diff. Then group the"), "Read the diff.");
    assert_eq!(latest_reasoning_line("Read the diff. Group the hunks by story! Check the style? "), "Check the style?");
    assert_eq!(latest_reasoning_line("Read the diff. Group by story."), "Read the diff.");
    assert_eq!(latest_reasoning_line("He said \"stage it first.\" Then "), "He said \"stage it first.\"");
}

/// ts: decimals and versions do not end a sentence
#[test]
fn decimals_and_versions_do_not_end_a_sentence() {
    assert_eq!(latest_reasoning_line("Pin v4.1 before 2.5 ships. And"), "Pin v4.1 before 2.5 ships.");
}

/// ts: a finished line counts even without punctuation, and Markdown markers drop
#[test]
fn a_finished_line_counts_even_without_punctuation_and_markdown_markers_drop() {
    assert_eq!(latest_reasoning_line("**Mapping hunk boundaries**\n\nREADME has"), "Mapping hunk boundaries");
    assert_eq!(latest_reasoning_line("## Plan the split\nStart"), "Plan the split");
    assert_eq!(latest_reasoning_line("- Stage `hunk 1` with the fix\n"), "Stage hunk 1 with the fix");
    assert_eq!(latest_reasoning_line("1. Check   the build\n\n\n"), "Check the build");
    assert_eq!(latest_reasoning_line("Read the diff.\n\n**\n\n"), "Read the diff.");
}
