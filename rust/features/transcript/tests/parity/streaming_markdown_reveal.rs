//! port-of: renderer/components/streaming-markdown-reveal.test.tsx

use aiden_feature_transcript::reveal::reveal_source;
use aiden_transcript_core::reveal::{
    RevealGate, RevealGateInput, STREAMING_REVEAL_RELEASE_MS, advance_streaming_reveal_gate,
};

use crate::support::{H, change, host, mount, visible_text, wait};

const STREAMING: &str = "First paragraph.\n\nSecond paragraph still streaming";

fn render(content: &str, complete: bool, reduced: bool) -> H {
    let mut h = host(serde_json::json!([{ "id": "user-1", "role": "user", "content": "Go", "createdAt": 1 }]));
    h.reduced = reduced;
    h.snapshot.streaming_text = Some(content.to_owned());
    h.snapshot.stream_complete = complete;
    mount(h)
}

/// ts: reduced motion shows a streaming reply as written, unfinished prose included
#[test]
fn reduced_motion_shows_a_streaming_reply_as_written() {
    let text = visible_text(&render(STREAMING, false, true));
    assert!(text.contains("First paragraph."), "{text}");
    assert!(text.contains("Second paragraph still streaming"), "{text}");
}

/// ts: reduced motion shows new tokens at the reveal cadence rather than on every token
#[test]
fn reduced_motion_shows_new_tokens_at_the_reveal_cadence() {
    let mut h = render(STREAMING, false, true);
    assert!(visible_text(&h).contains("Second paragraph still streaming"));
    change(&mut h, |s| s.snapshot.streaming_text = Some(format!("{STREAMING} and more")));
    assert!(!visible_text(&h).contains("and more"), "a token right after a release waits");
    wait(&mut h, STREAMING_REVEAL_RELEASE_MS + 50.0);
    assert!(visible_text(&h).contains("still streaming and more"), "the waiting text shows once the cadence allows");
    change(&mut h, |s| {
        s.snapshot.streaming_text = Some(format!("{STREAMING} and more. Done"));
        s.snapshot.stream_complete = true;
    });
    assert!(visible_text(&h).contains("and more. Done"), "the end of the turn shows at once");
}

/// ts: without reduced motion a finished paragraph shows while the unfinished one waits
#[test]
fn without_reduced_motion_only_the_finished_paragraph_shows() {
    let text = visible_text(&render(STREAMING, false, false));
    assert!(text.contains("First paragraph."), "{text}");
    assert!(!text.contains("Second paragraph still streaming"), "{text}");
}

/// ts: a finished reply shows in full whatever the motion preference
#[test]
fn a_finished_reply_shows_in_full() {
    for reduced in [false, true] {
        let text = visible_text(&render(STREAMING, true, reduced));
        assert!(text.contains("First paragraph."));
        assert!(text.contains("Second paragraph still streaming"), "reduced={reduced}: {text}");
    }
}

/// ts: only a reply that is still streaming fades its blocks in
#[test]
fn only_a_streaming_reply_fades_its_blocks_in() {
    let input = RevealGateInput { content: STREAMING, complete: false, closed: false, reduced_motion: false };
    let (gate, _) = advance_streaming_reveal_gate(&RevealGate::default(), input, 0.0);
    assert!(reveal_source(STREAMING, Some(&gate), false, false, false, 0).fading);
    assert!(
        !reveal_source(STREAMING, Some(&gate), true, false, false, 0).fading,
        "a reply that mounts finished shows at once instead of fading in under the handoff"
    );
}
