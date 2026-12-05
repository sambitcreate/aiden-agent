//! port-of: renderer/components/reasoning-block.test.tsx

use aiden_feature_transcript::TranscriptHost;
use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::reasoning::{self, ReasoningProps, THINKING, remember_line};
use aiden_rune_test::Harness;
use rune::{Cx, El};

#[derive(Default)]
struct Block {
    host: FakeHost,
    content: String,
    streaming: bool,
    active: bool,
    label: Option<String>,
    paused: bool,
}

aiden_feature_transcript::delegate_transcript_host!(Block, host);

const KEY: &str = "r";

impl Block {
    fn props(&self) -> ReasoningProps<'_> {
        ReasoningProps {
            key: KEY,
            content: &self.content,
            streaming: self.streaming,
            active: self.active,
            label: self.label.as_deref().unwrap_or(THINKING),
            paused: self.paused,
        }
    }
}

fn view(s: &Block, _: &mut Cx<Block>) -> El {
    rune::col().w(640.0).child(reasoning::view::<Block>(
        &s.props(),
        &s.host.ui.reasoning(KEY),
        &s.host.markdown_theme(),
    ))
}

fn mount(block: Block) -> Harness<Block> {
    let mut h = Harness::mount(block, view, (700.0, 500.0), false);
    rerender(&mut h, |_| {});
    h
}

/// Changes props the way a rerender does, keeping the live line as the TS effect does.
fn rerender(h: &mut Harness<Block>, f: impl FnOnce(&mut Block)) {
    h.update(|s, _| {
        f(s);
        let props = ReasoningProps {
            key: KEY,
            content: &s.content,
            streaming: s.streaming,
            active: s.active,
            label: "",
            paused: false,
        };
        let mut entry = s.host.ui.reasoning(KEY);
        remember_line(&mut entry, &props);
        s.host.ui.reasoning.insert(KEY.to_owned(), entry);
    });
    h.settle();
}

fn header(h: &Harness<Block>) -> aiden_rune_test::Node {
    h.by_key("r-header").expect("header")
}

fn expanded(h: &Harness<Block>) -> bool {
    h.tree()
        .as_array()
        .into_iter()
        .flatten()
        .any(|n| n["role"] == "button" && n["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "expanded")))
}

fn region(h: &Harness<Block>) -> Option<aiden_rune_test::Node> {
    h.all_by_role("region").into_iter().find(|n| !n.info.exiting)
}

fn live(content: &str) -> Block {
    Block { content: content.to_owned(), streaming: true, active: true, ..Block::default() }
}

/// ts: streaming reasoning stays one closed row as thoughts arrive
#[test]
fn streaming_reasoning_stays_one_closed_row() {
    let mut h = mount(live("Read the diff. Then"));
    assert!(!expanded(&h));
    assert!(region(&h).is_none(), "nothing opens on its own");
    rerender(&mut h, |s| s.content = "Read the diff. Then group the hunks by story.\n\nREADME has two".into());
    assert!(!expanded(&h));
    assert!(region(&h).is_none(), "more reasoning never opens it either");
}

/// ts: while thinking, the row shows the latest finished sentence and drops it once done
#[test]
fn while_thinking_the_row_shows_the_latest_finished_sentence() {
    let mut h = mount(live("Read the diff. Then group"));
    let line = h.by_key("r-line").expect("line");
    assert_eq!(line.info.text.as_deref(), Some("Read the diff."));
    assert!(line.info.opacity > 0.99);
    rerender(&mut h, |s| s.content = "Read the diff. Then group by story. Now".into());
    assert_eq!(
        h.by_key("r-line").expect("line").info.text.as_deref(),
        Some("Then group by story."),
        "the line rolls in place"
    );
    rerender(&mut h, |s| {
        s.streaming = false;
        s.active = false;
        s.label = Some("Thought briefly".into());
    });
    let line = h.by_key("r-line").expect("line");
    assert_eq!(line.info.text.as_deref(), Some("Then group by story."));
    assert!(line.info.opacity < 0.01, "the finished thought's line fades out");
    assert_eq!(header(&h).info.label.as_deref(), Some("Thought briefly"));
}

/// ts: stored reasoning shows no live line and keeps its text closed
#[test]
fn stored_reasoning_shows_no_live_line_and_stays_closed() {
    let h = mount(Block { content: "Stored model thought. More ".into(), ..Block::default() });
    assert!(!expanded(&h));
    let texts: Vec<String> = h.elements().into_iter().filter(|e| e.opacity > 0.01).filter_map(|e| e.text).collect();
    assert!(!texts.iter().any(|t| t.contains("Stored model thought")), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Thinking"));
}

/// ts: the reader opens it to full height and closes it at once under Reduce Motion
#[test]
fn opens_to_full_height_and_closes_at_once_under_reduce_motion() {
    let mut block = live("Readable model thought");
    block.host.reduced = true;
    let mut h = mount(block);
    h.click("r-header");
    assert!(expanded(&h));
    let region = region(&h).expect("region");
    assert_eq!(region.info.label.as_deref(), Some("Model reasoning"));
    let texts: Vec<String> = h.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t.contains("Readable model thought")));
    let controls = h.a11y().to_string();
    assert!(controls.contains("r-body"), "the header controls the body");
    h.click("r-header");
    assert!(!expanded(&h));
    h.settle();
    assert!(self::region(&h).is_none());
}

/// ts: with motion, a close folds the body before it leaves
#[test]
fn with_motion_a_close_folds_the_body_before_it_leaves() {
    let mut h = mount(Block { content: "Readable model thought".into(), ..Block::default() });
    h.click("r-header");
    h.click("r-header");
    assert!(!expanded(&h), "the header reports closed right away");
    assert!(h.by_key("r-body").is_some(), "the body stays mounted while it folds");
    h.update(|s, _| {
        s.host.now += aiden_feature_transcript::ui::REASONING_FOLD_MS;
        let now = s.host.now;
        s.host.ui.tick(now);
    });
    h.settle();
    assert!(h.by_key("r-body").is_none_or(|n| n.info.exiting));
}

/// ts: before any readable text the row is a status with nothing to open
#[test]
fn before_readable_text_the_row_is_a_status() {
    let mut h = mount(live(""));
    let section = h.by_key("r").expect("section");
    assert_eq!(section.info.role, "status");
    assert!(h.tree().as_array().into_iter().flatten().any(|n| n["role"] == "button" && n["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "disabled"))));
    rerender(&mut h, |s| s.content = "First thought. ".into());
    let after = h.by_key("r").expect("the same section takes the reasoning");
    assert_ne!(after.info.role, "status");
    assert!(
        !h.tree()
            .as_array()
            .into_iter()
            .flatten()
            .any(|n| n["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "disabled")))
    );
}

/// ts: a custom label carries the Visualizing shimmer state
#[test]
fn a_custom_label_carries_the_shimmer() {
    let h = mount(Block { active: true, label: Some("Visualizing".into()), ..Block::default() });
    let texts: Vec<String> = h.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "Visualizing"));
    assert!(!texts.iter().any(|t| t.contains("Visualizing…") || t.contains("Thinking")));
    assert!(h.by_key("r-label-shimmer").is_some());
    let settled = mount(Block { label: Some("Visualizing".into()), ..Block::default() });
    assert!(settled.elements().into_iter().filter_map(|e| e.text).any(|t| t == "Visualizing"));
    assert!(settled.by_key("r-label-shimmer").is_none());
}

/// ts: a live thinking shimmer pauses while scrolled away or while the window is hidden
#[test]
fn a_live_shimmer_pauses_while_scrolled_away_or_hidden() {
    let mut h = mount(Block { active: true, ..Block::default() });
    assert!(h.by_key("r-label-shimmer").is_some(), "a live block shimmers its label");
    assert!(h.by_key("r-label-sheen").is_some(), "and its band sweeps");
    rerender(&mut h, |s| s.paused = true);
    assert!(h.by_key("r-label-sheen").is_none_or(|n| n.info.exiting), "scrolled away or hidden, it pauses");
    rerender(&mut h, |s| s.paused = false);
    assert!(h.by_key("r-label-sheen").is_some(), "back in view, it runs again");
    rerender(&mut h, |s| s.active = false);
    assert!(h.by_key("r-label-shimmer").is_none_or(|n| n.info.exiting), "a settled label no longer shimmers");
}
