//! port-of: renderer/lib/streaming-reveal.test.ts

use aiden_transcript_core::reveal::{
    RevealBlockKind, RevealBoundaryScan, RevealFence, RevealGate, RevealGateInput, RevealUnit,
    STREAMING_REVEAL_FALLBACK_MS, STREAMING_REVEAL_HANDOFF_MS, STREAMING_REVEAL_MAX_WAIT_MS,
    STREAMING_REVEAL_RELEASE_MS, StreamingRevealParser, advance_streaming_reveal_gate, last_streaming_reveal_boundary,
    parse_streaming_reveal, scan_streaming_reveal_boundary, split_streaming_reveal_unit,
    streaming_reveal_handoff_delay,
};

fn units(text: &str, complete: bool) -> Vec<(RevealBlockKind, RevealUnit)> {
    parse_streaming_reveal(text, complete)
        .into_iter()
        .flat_map(|block| block.units.into_iter().map(move |unit| (block.kind, unit)))
        .collect()
}

fn texts(units: &[(RevealBlockKind, RevealUnit)]) -> String {
    units.iter().map(|(_, unit)| unit.text.as_str()).collect()
}

fn fence(code: &str, lang: Option<&str>) -> Option<RevealFence> {
    Some(RevealFence { code: code.to_owned(), lang: lang.map(str::to_owned) })
}

fn input(content: &str) -> RevealGateInput<'_> {
    RevealGateInput { content, complete: false, closed: false, reduced_motion: false }
}

/// ts: keeps previously emitted prose units prefix-stable as text grows
#[test]
fn keeps_previously_emitted_prose_units_prefix_stable_as_text_grows() {
    let first =
        units("This is a sufficiently long opening sentence that can settle naturally. A second thought", false);
    let next = units(
        "This is a sufficiently long opening sentence that can settle naturally. A second thought keeps growing.",
        false,
    );
    assert!(!first.is_empty());
    assert_eq!(next[..first.len()], first[..]);
}

/// ts: holds a short local-model fragment until completion, then reveals it exactly
#[test]
fn holds_a_short_local_model_fragment_until_completion_then_reveals_it_exactly() {
    assert!(units("9.9 is larger than ", false).is_empty());
    assert_eq!(texts(&units("9.9 is larger than 9.11.", true)), "9.9 is larger than 9.11.");
}

/// ts: preserves spaces and newlines outside independently parsed Markdown chunks
#[test]
fn preserves_spaces_and_newlines_outside_independently_parsed_markdown_chunks() {
    // The view renders `leading + markdown(parts.markdown) + trailing` per chunk; the whitespace
    // that Markdown would trim must ride outside it.
    let chunks = ["Rain falls softly ", "on thirsty earth.\n", "It taps gently against ", "windowpanes."];
    let parts: Vec<_> = chunks.iter().map(|chunk| split_streaming_reveal_unit(chunk)).collect();
    assert_eq!((parts[0].markdown, parts[0].trailing_whitespace), ("Rain falls softly", " "));
    assert_eq!((parts[1].markdown, parts[1].trailing_whitespace), ("on thirsty earth.", "\n"));
    assert_eq!((parts[2].markdown, parts[2].trailing_whitespace), ("It taps gently against", " "));
    assert_eq!((parts[3].markdown, parts[3].trailing_whitespace), ("windowpanes.", ""));
    for (chunk, part) in chunks.iter().zip(&parts) {
        assert_eq!(format!("{}{}{}", part.leading_whitespace, part.markdown, part.trailing_whitespace), *chunk);
    }
}

/// ts: withholds ambiguous starters while previewing open code with a stable block
#[test]
fn withholds_ambiguous_starters_while_previewing_open_code_with_a_stable_block() {
    assert!(units("#", false).is_empty());
    assert!(units("1.", false).is_empty());
    let before_closing = units("```ts\nconst answer = 1;\n", false);
    let open_closing = units("```ts\nconst answer = 1;\n```", false);
    let closed_closing = units("```ts\nconst answer = 1;\n```\n", false);
    assert_eq!(open_closing, before_closing);
    assert_eq!(closed_closing[0].1.id, before_closing[0].1.id);
    assert_eq!(closed_closing[0].1.text, before_closing[0].1.text);
    assert_eq!(before_closing[0].1.text, "```ts\nconst answer = 1;\n```\n");
    assert_eq!(before_closing[0].1.open_code, fence("const answer = 1;\n", Some("ts")));
    assert_eq!(closed_closing[0].1.open_code, None);
    assert_eq!(closed_closing[0].1.fence, before_closing[0].1.open_code);
    assert_eq!(units("~~~\nplain\n", false)[0].1.open_code, fence("plain\n", None));

    let longer = units("````md\n```not a closing fence\n````", false);
    assert_eq!(longer[0].1.text, "````md\n```not a closing fence\n````\n");

    let completed = units("```ts\nconst answer = 1;\n```", true);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].0, RevealBlockKind::Markdown);
    assert_eq!(completed[0].1.text, "```ts\nconst answer = 1;\n```");
}

/// ts: reveals lists and tables atomically with their canonical Markdown source
#[test]
fn reveals_lists_and_tables_atomically_with_their_canonical_markdown_source() {
    let growing = units("- Read files\n  - Note details", false);
    let extended = units("- Read files\n  - Note details\n- Run tests", false);
    assert_eq!(growing.len(), 1);
    assert_eq!(growing[0].1.id, extended[0].1.id);
    assert_eq!(growing[0].1.text, "- Read files\n  - Note details");
    assert_eq!(extended[0].1.text, "- Read files\n  - Note details\n- Run tests");

    let list_source = "- Read files\n  - Note details\n- Run tests\n\n";
    let list = units(list_source, false);
    let shape: Vec<_> = list.iter().map(|(kind, unit)| (*kind, unit.text.as_str())).collect();
    assert_eq!(shape, vec![(RevealBlockKind::Markdown, &list_source[..list_source.len() - 1])]);

    let table_source = "| Name | State |\n| --- | --- |\n| Build | Done |\n";
    let table = units(table_source, true);
    assert_eq!(table.len(), 1);
    assert_eq!(table[0].0, RevealBlockKind::Markdown);
    assert_eq!(table[0].1.text, table_source);
}

/// ts: holds potential table headers through separator and row arrival
#[test]
fn holds_potential_table_headers_through_separator_and_row_arrival() {
    assert!(units("| Name | State |\n", false).is_empty());
    assert!(units("| Name | State |\n| ---", false).is_empty());
    let separator = units("| Name | State |\n| --- | --- |\n", false);
    let row = units("| Name | State |\n| --- | --- |\n| Build | Done |\n", false);
    assert_eq!(separator.len(), 1);
    assert_eq!(row.len(), 1);
    assert_eq!(separator[0].1.id, row[0].1.id);
    assert_eq!(separator[0].1.text, "| Name | State |\n| --- | --- |\n");
    assert_eq!(row[0].1.text, "| Name | State |\n| --- | --- |\n| Build | Done |\n");
    let complete = units("| Name | State |\n| --- | --- |\n| Build | Done |\n", true);
    assert_eq!(complete.len(), 1);
    assert_eq!(complete[0].0, RevealBlockKind::Markdown);
}

/// ts: never retracts prose when a later pipe makes the open line ambiguous
#[test]
fn never_retracts_prose_when_a_later_pipe_makes_the_open_line_ambiguous() {
    let text = "A complete sentence. | maybe a table later\nSecond line";
    let mut previous = Vec::new();
    for end in 1..=text.len() {
        let next = units(&text[..end], false);
        assert_eq!(next[..previous.len()], previous[..], "{}", &text[..end]);
        previous = next;
    }
}

/// ts: does not emit an inline Markdown group with an unmatched delimiter
#[test]
fn does_not_emit_an_inline_markdown_group_with_an_unmatched_delimiter() {
    let partial = units(
        "This sentence is long enough to reveal but ends with an unfinished **bold phrase that continues ",
        false,
    );
    assert!(!partial.iter().any(|(_, unit)| unit.text.contains("unfinished **")));
    let settled =
        units("This sentence is long enough to reveal and ends with a finished **bold phrase** naturally. ", false);
    assert!(!settled.is_empty());
}

/// ts: holds italic, strike, link, and multiline markup until it balances
#[test]
fn holds_italic_strike_link_and_multiline_markup_until_it_balances() {
    let prefixes = [
        "A sufficiently long sentence ending in *unfinished italic formatting ",
        "A sufficiently long sentence ending in ~~unfinished strike formatting ",
        "A sufficiently long sentence ending in [unfinished link text",
        "A sufficiently long sentence ending in [link text](https://example.com",
        "A sufficiently long first line with *emphasis that\ncontinues on the next line ",
    ];
    for prefix in prefixes {
        assert!(
            !units(prefix, false)
                .iter()
                .any(|(_, unit)| unit.text.contains("unfinished") || unit.text.contains("emphasis that")),
            "{prefix}"
        );
    }
    let multiline = "A sufficiently long first line with *emphasis that\ncontinues on the next line* and settles. ";
    assert!(!units(multiline, false).is_empty());
}

/// ts: completion flushes the prose remainder
#[test]
fn completion_flushes_the_prose_remainder() {
    assert!(units("Short remainder", false).is_empty());
    let long_open = "This intentionally unpunctuated local model response keeps producing enough words to reveal a stable group before completion ";
    assert!(!units(long_open, false).is_empty());
    assert_eq!(units("Short remainder", true).len(), 1);
}

/// ts: completion never drops valid inline code, math, links, or intraword underscores
#[test]
fn completion_never_drops_valid_inline_code_math_links_or_intraword_underscores() {
    for sample in [
        "Use `a*b` now.",
        "Visit [docs](https://example.com/a_b) now.",
        "Price is `$5` today.",
        "Use file_name now.",
        "Math $x_1$ is useful.",
        "Display $$ E = mc ",
    ] {
        assert_eq!(texts(&units(sample, true)), sample);
    }
}

/// Drives the gate the way the renderer does: on each delta and at `nextAt`.
fn releases_for(deltas: &[(u64, String)], end: u64) -> Vec<(u64, String)> {
    let mut gate = RevealGate::default();
    let mut content = String::new();
    let mut next_at: Option<f64> = None;
    let mut releases = Vec::new();
    let mut index = 0;
    for now in 0..=end {
        let mut changed = false;
        while index < deltas.len() && deltas[index].0 == now {
            content.push_str(&deltas[index].1);
            index += 1;
            changed = true;
        }
        if changed || next_at.is_some_and(|at| now as f64 >= at) {
            let (next, at) = advance_streaming_reveal_gate(&gate, input(&content), now as f64);
            if next.text != gate.text {
                releases.push((now, next.text.clone()));
            }
            gate = next;
            next_at = at;
        }
    }
    releases
}

/// ts: new text joins at block boundaries, no more than once per release interval
#[test]
fn new_text_joins_at_block_boundaries_no_more_than_once_per_release_interval() {
    let response = [
        "Here is the plan. It has a few steps.\n\n",
        "## Steps\n\n",
        "- Read files\n- Note details\n- Run tests\n\n",
        "| a | b |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\n",
        "```ts\nconst a = 1;\n\nconst b = 2;\n```\n\n",
        "Final words with `code` and **bold**. Done!\n\n",
    ]
    .concat();
    let deltas: Vec<(u64, String)> = (0..response.len())
        .step_by(4)
        .map(|offset| ((offset / 4) as u64 * 16, response[offset..(offset + 4).min(response.len())].to_owned()))
        .collect();
    let last = deltas.last().map_or(0, |delta| delta.0);
    let releases = releases_for(&deltas, last + 2_000);
    assert!(releases.len() > 3, "the reply arrives in several steps");
    assert_eq!(releases.last().map(|r| r.1.as_str()), Some(response.as_str()), "and all of it arrives");
    for pair in releases.windows(2) {
        assert!((pair[1].0 - pair[0].0) as f64 >= STREAMING_REVEAL_RELEASE_MS, "release waits for the interval");
    }
    for pair in releases.windows(2) {
        let before: Vec<RevealUnit> =
            parse_streaming_reveal(&pair[0].1, false).into_iter().flat_map(|b| b.units).collect();
        let after: Vec<RevealUnit> =
            parse_streaming_reveal(&pair[1].1, false).into_iter().flat_map(|b| b.units).collect();
        for (position, unit) in before.iter().enumerate() {
            assert_eq!(after[position].id, unit.id);
            assert!(after[position].text.starts_with(&unit.text), "\"{}\" is never retracted", unit.text);
        }
    }
}

/// ts: boundaries are whole paragraphs, list items, table rows, and code lines
#[test]
fn boundaries_are_whole_paragraphs_list_items_table_rows_and_code_lines() {
    let cases = [
        ("Para one.\n\nPara two is still", "Para one.\n\n"),
        ("## Title\n\nBody starts", ""),
        ("## Title\n\nBody.\n\n", "## Title\n\nBody.\n\n"),
        ("- a\n- b\n- c", "- a\n- b\n"),
        ("## Steps\n- a\n- b", "## Steps\n- a\n"),
        ("| h | k |\n| --- | --- |\n", ""),
        ("| h | k |\n| --- | --- |\n| 1 | 2 |\n| 3 |", "| h | k |\n| --- | --- |\n| 1 | 2 |\n"),
        ("```ts\n", ""),
        ("```ts\nconst a = 1;\n\nconst b", "```ts\nconst a = 1;\n\n"),
        ("```ts\na\n```\n", "```ts\na\n```\n"),
        ("No line has ended yet", ""),
    ];
    for (text, released) in cases {
        assert_eq!(&text[..last_streaming_reveal_boundary(text)], released, "{text:?}");
    }
}

/// ts: a scan resumed chunk by chunk finds the same boundary as a full scan
#[test]
fn a_scan_resumed_chunk_by_chunk_finds_the_same_boundary_as_a_full_scan() {
    let response = [
        "Intro line.\n\n## Steps\n\n- one\n- two\n  continued\n- three\n\n",
        "| h | k |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\nAfter the table.\n\n",
        "````md\n```ts\ninner\n```\n\nstill code\n````\n\n1. first\n2) second\n\nEnd.",
    ]
    .concat();
    for size in [1, 2, 3, 5, 8, 13, 40] {
        let mut scan = RevealBoundaryScan::default();
        let mut end = size;
        while end < response.len() + size {
            let prefix = &response[..end.min(response.len())];
            let (next, boundary) = scan_streaming_reveal_boundary(&scan, prefix);
            assert_eq!(boundary, last_streaming_reveal_boundary(prefix), "{size}: {prefix:?}");
            scan = next;
            end += size;
        }
    }
    let (scanned, _) = scan_streaming_reveal_boundary(&RevealBoundaryScan::default(), "```ts\na\n");
    assert_eq!(scan_streaming_reveal_boundary(&scanned, "Plain.\n\nMore").1, "Plain.\n\n".len());
}

/// ts: text a tool step closed joins whole at the next release, not at once
#[test]
fn text_a_tool_step_closed_joins_whole_at_the_next_release_not_at_once() {
    let content = "Checked the config.\n\nNow reading the file that defines";
    let (shown, _) = advance_streaming_reveal_gate(&RevealGate::default(), input(content), 0.0);
    assert_eq!(shown.text, "Checked the config.\n\n");
    let closed = RevealGateInput { closed: true, ..input(content) };
    let (waiting, next_at) = advance_streaming_reveal_gate(&shown, closed, 100.0);
    assert_eq!(waiting.text, "Checked the config.\n\n", "the release interval still holds");
    assert_eq!(next_at, Some(STREAMING_REVEAL_RELEASE_MS));
    let (joined, next_at) = advance_streaming_reveal_gate(&waiting, closed, STREAMING_REVEAL_RELEASE_MS);
    assert_eq!(joined.text, content, "then the unfinished sentence joins without the longest wait");
    assert_eq!(next_at, None);
}

/// ts: a tail with no boundary waits, then joins after the longest wait
#[test]
fn a_tail_with_no_boundary_waits_then_joins_after_the_longest_wait() {
    let content = "Intro.\n\n## Next section";
    let (gate, _) = advance_streaming_reveal_gate(&RevealGate::default(), input(content), 0.0);
    assert_eq!(gate.text, "Intro.\n\n");
    let (gate, next_at) = advance_streaming_reveal_gate(&gate, input(content), 500.0);
    assert_eq!(gate.text, "Intro.\n\n", "an unfinished heading waits");
    assert_eq!(next_at, Some(STREAMING_REVEAL_MAX_WAIT_MS));
    let (gate, next_at) = advance_streaming_reveal_gate(&gate, input(content), STREAMING_REVEAL_MAX_WAIT_MS);
    assert_eq!(gate.text, content);
    assert_eq!(next_at, None);
}

/// ts: the end of the text releases everything at once
#[test]
fn the_end_of_the_text_releases_everything_at_once() {
    let (first, _) = advance_streaming_reveal_gate(&RevealGate::default(), input("One.\n\nTwo"), 0.0);
    let content = "One.\n\nTwo.\n\n```ts\nopen";
    let (gate, next_at) =
        advance_streaming_reveal_gate(&first, RevealGateInput { complete: true, ..input(content) }, 1.0);
    assert_eq!(gate.text, content);
    assert_eq!(next_at, None);
}

/// ts: reduced motion releases unfinished text whole, but no more often than the reveal
#[test]
fn reduced_motion_releases_unfinished_text_whole_but_no_more_often_than_the_reveal() {
    let reduced = |content| RevealGateInput { reduced_motion: true, ..input(content) };
    let (gate, next_at) = advance_streaming_reveal_gate(&RevealGate::default(), reduced("One.\n\nTwo"), 0.0);
    assert_eq!(gate.text, "One.\n\nTwo", "the first text shows at once, unfinished tail included");
    assert_eq!(next_at, None);
    let grown = "One.\n\nTwo.\n\n```ts\nopen";
    let (gate, next_at) = advance_streaming_reveal_gate(&gate, reduced(grown), 50.0);
    assert_eq!(gate.text, "One.\n\nTwo", "a token right after a release waits for the cadence");
    assert_eq!(next_at, Some(STREAMING_REVEAL_RELEASE_MS));
    let (gate, next_at) = advance_streaming_reveal_gate(&gate, reduced(grown), STREAMING_REVEAL_RELEASE_MS);
    assert_eq!(gate.text, grown, "the wait ends with all the text, unclosed code fence included");
    assert_eq!(next_at, None);
    let finished = format!("{grown}\n```");
    let (gate, next_at) = advance_streaming_reveal_gate(
        &gate,
        RevealGateInput { complete: true, ..reduced(&finished) },
        STREAMING_REVEAL_RELEASE_MS + 1.0,
    );
    assert_eq!(gate.text, finished, "the end of the turn never waits");
    assert_eq!(next_at, None);
}

/// ts: a reply that is replaced rather than extended starts the gate over
#[test]
fn a_reply_that_is_replaced_rather_than_extended_starts_the_gate_over() {
    let (shown, _) = advance_streaming_reveal_gate(&RevealGate::default(), input("First answer.\n\nMore"), 0.0);
    let (gate, _) = advance_streaming_reveal_gate(&shown, input("Retry.\n\nThen"), 10.0);
    assert_eq!(gate.text, "Retry.\n\n");
}

/// ts: reduced motion removes the final handoff wait
#[test]
fn reduced_motion_removes_the_final_handoff_wait() {
    assert_eq!(streaming_reveal_handoff_delay(true), 0.0);
    assert_eq!(streaming_reveal_handoff_delay(false), STREAMING_REVEAL_HANDOFF_MS);
    const { assert!(STREAMING_REVEAL_FALLBACK_MS > STREAMING_REVEAL_HANDOFF_MS * 5.0) };
}

/// ts: incremental parsing matches a full parse at every streamed prefix
#[test]
fn incremental_parsing_matches_a_full_parse_at_every_streamed_prefix() {
    let response = [
        "Here is the plan. It has a few steps.\n\n",
        "## Steps\n\n",
        "- Read files\n  - Note details\n- Run tests\n\n",
        "1. First\n\n2. Second after a gap\n\n",
        "| a | b |\n| - | - |\n| 1 | 2 |\n\n",
        "```ts\nconst a = 1;\n\nconst b = 2;\n```\n\n",
        "> quoted line\n\n",
        "$$\nx^2\n$$\n\n",
        "Final words with `code` and **bold**. Done!",
    ]
    .concat();
    let mut parser = StreamingRevealParser::new();
    for end in 1..=response.len() {
        let prefix = &response[..end];
        assert_eq!(parser.parse(prefix, false), parse_streaming_reveal(prefix, false), "prefix {end}");
    }
    assert_eq!(parser.parse(&response, true), parse_streaming_reveal(&response, true));
}

/// ts: incremental parsing starts over when the text is not an append
#[test]
fn incremental_parsing_starts_over_when_the_text_is_not_an_append() {
    let mut parser = StreamingRevealParser::new();
    parser.parse("First paragraph.\n\nSecond paragraph.\n\nThird", false);
    let replaced = "Different start.\n\nThen more.";
    assert_eq!(parser.parse(replaced, false), parse_streaming_reveal(replaced, false));
    assert!(parser.parse("", false).is_empty());
}
