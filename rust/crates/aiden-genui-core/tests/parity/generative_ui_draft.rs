//! port-of: main/services/generative-ui-draft.test.ts

use std::sync::{Arc, Mutex};

use aiden_genui_core::draft::{
    DraftAction, DraftSessionEvent, DraftStreamSink, GenerativeUiDraftSession, GenerativeUiDraftTracker,
    is_draft_html_acceptable,
};
use aiden_json::{Value, json};

#[derive(Debug, Default)]
struct FakeStreamState {
    src: String,
    chunks: Vec<String>,
    closed: bool,
}

struct FakeSink {
    state: Arc<Mutex<FakeStreamState>>,
    src: String,
}

impl DraftStreamSink for FakeSink {
    fn src(&self) -> &str {
        &self.src
    }
    fn append(&mut self, chunk: &str) {
        if let Ok(mut s) = self.state.lock() {
            s.chunks.push(chunk.to_owned());
        }
    }
    fn close(&mut self) {
        if let Ok(mut s) = self.state.lock() {
            s.closed = true;
        }
    }
}

fn make_session() -> (
    GenerativeUiDraftSession<impl Fn(&str) -> Option<String>, impl FnMut(&str) -> Box<dyn DraftStreamSink>>,
    Arc<Mutex<Vec<Arc<Mutex<FakeStreamState>>>>>,
) {
    let streams: Arc<Mutex<Vec<Arc<Mutex<FakeStreamState>>>>> = Arc::new(Mutex::new(Vec::new()));
    let streams_clone = Arc::clone(&streams);
    let session = GenerativeUiDraftSession::new(
        true,
        |raw| match raw {
            "raw1" => Some("call-1".to_owned()),
            "raw2" => Some("call-2".to_owned()),
            _ => None,
        },
        move |_title| {
            let mut list = streams_clone.lock().expect("lock");
            let src = format!("aiden-genui://preview/{:064}", list.len());
            let state = Arc::new(Mutex::new(FakeStreamState { src: src.clone(), chunks: Vec::new(), closed: false }));
            list.push(Arc::clone(&state));
            Box::new(FakeSink { state, src })
        },
    );
    (session, streams)
}

/// ts: tracker opens once, appends only new suffixes, and restarts on non-prefix edits
#[test]
fn tracker_opens_once_appends_only_new_suffixes_and_restarts_on_non_prefix_edits() {
    let mut t = GenerativeUiDraftTracker::new();
    assert_eq!(t.update("c1", &json!({ "title": "T" })), None);
    assert_eq!(
        t.update("c1", &json!({ "title": "T", "html": "<div>" })),
        Some(DraftAction::Open { tool_call_id: "c1".to_owned(), title: Some("T".to_owned()) })
    );
    assert_eq!(
        t.update("c1", &json!({ "title": "T", "html": "<div>" })),
        Some(DraftAction::Append { tool_call_id: "c1".to_owned(), chunk: "<div>".to_owned() })
    );
    assert_eq!(t.update("c1", &json!({ "title": "T", "html": "<div>" })), None);
    assert_eq!(
        t.update("c1", &json!({ "title": "T", "html": "<div><p>hi" })),
        Some(DraftAction::Append { tool_call_id: "c1".to_owned(), chunk: "<p>hi".to_owned() })
    );
    assert_eq!(
        t.update("c1", &json!({ "title": "T", "html": "<section>" })),
        Some(DraftAction::Restart { tool_call_id: "c1".to_owned(), title: Some("T".to_owned()) })
    );
    assert_eq!(
        t.update("c1", &json!({ "title": "T", "html": "<section>" })),
        Some(DraftAction::Append { tool_call_id: "c1".to_owned(), chunk: "<section>".to_owned() })
    );
}

/// ts: path-based, empty, and non-object args never open a draft
#[test]
fn path_based_empty_and_non_object_args_never_open_a_draft() {
    let mut t = GenerativeUiDraftTracker::new();
    assert_eq!(t.update("c2", &json!({ "title": "T", "path": "a.html", "html": "<p>" })), None);
    assert_eq!(t.update("c3", &Value::from("not json yet")), None);
    assert_eq!(t.update("c4", &json!({ "title": "T", "html": "" })), None);
    assert_eq!(t.update("c5", &Value::Null), None);
}

/// ts: ending a call forgets it so a later call id starts fresh
#[test]
fn ending_a_call_forgets_it_so_a_later_call_id_starts_fresh() {
    let mut t = GenerativeUiDraftTracker::new();
    t.update("c1", &json!({ "html": "<p>" }));
    t.update("c1", &json!({ "html": "<p>" }));
    t.end("c1");
    assert!(matches!(t.update("c1", &json!({ "html": "<p>" })), Some(DraftAction::Open { .. })));
}

/// ts: a disabled draft session never opens streams or emits events
#[test]
fn a_disabled_draft_session_never_opens_streams_or_emits_events() {
    let opened = Arc::new(Mutex::new(0usize));
    let opened_clone = Arc::clone(&opened);
    let mut session = GenerativeUiDraftSession::new(
        false,
        |_| Some("call-1".to_owned()),
        move |_| {
            *opened_clone.lock().expect("lock") += 1;
            let state = Arc::new(Mutex::new(FakeStreamState::default()));
            Box::new(FakeSink { state, src: "x".to_owned() })
        },
    );
    session.delta("raw1", "render_artifact", json!({ "title": "T", "html": "<p>a" }));
    session.end("raw1");
    session.cancel("raw1");
    session.dispose();
    assert_eq!(*opened.lock().expect("lock"), 0);
    assert!(session.events().is_empty());
}

/// ts: a draft session throttles deltas, then opens one stream and appends suffixes
#[test]
fn a_draft_session_throttles_deltas_then_opens_one_stream_and_appends_suffixes() {
    let (mut session, streams) = make_session();
    session.delta("raw1", "render_artifact", json!({ "title": "Revenue", "html": "<div>" }));
    session.delta("raw1", "render_artifact", json!({ "title": "Revenue", "html": "<div><p>1" }));
    assert_eq!(streams.lock().expect("lock").len(), 0);
    session.flush();
    assert_eq!(streams.lock().expect("lock").len(), 1);
    let src0 = streams.lock().expect("lock")[0].lock().expect("lock").src.clone();
    assert_eq!(streams.lock().expect("lock")[0].lock().expect("lock").chunks, vec!["<div><p>1"]);
    assert_eq!(
        session.events(),
        &[DraftSessionEvent::Draft {
            tool_call_id: "call-1".to_owned(),
            title: Some("Revenue".to_owned()),
            src: src0,
            layout: None,
        }]
    );
    session.delta("raw1", "render_artifact", json!({ "title": "Revenue", "html": "<div><p>12" }));
    session.flush();
    assert_eq!(streams.lock().expect("lock")[0].lock().expect("lock").chunks, vec!["<div><p>1", "2"]);
    assert_eq!(session.events().len(), 1);
}

/// ts: a draft follows the wide layout whenever the streamed arguments name it
#[test]
fn a_draft_follows_the_wide_layout_whenever_the_streamed_arguments_name_it() {
    let (mut session, streams) = make_session();
    session.delta("raw1", "render_artifact", json!({ "title": "Board", "html": "<div>" }));
    session.flush();
    session.delta("raw1", "render_artifact", json!({ "title": "Board", "html": "<div><p>", "layout": "wide" }));
    session.flush();
    assert_eq!(streams.lock().expect("lock").len(), 1);
    let src0 = streams.lock().expect("lock")[0].lock().expect("lock").src.clone();
    assert_eq!(
        session.events(),
        &[
            DraftSessionEvent::Draft {
                tool_call_id: "call-1".to_owned(),
                title: Some("Board".to_owned()),
                src: src0.clone(),
                layout: None,
            },
            DraftSessionEvent::Draft {
                tool_call_id: "call-1".to_owned(),
                title: Some("Board".to_owned()),
                src: src0,
                layout: Some("wide".to_owned()),
            },
        ]
    );
    session.delta("raw1", "render_artifact", json!({ "title": "Board", "html": "<div><p>1", "layout": "wide" }));
    session.flush();
    assert_eq!(session.events().len(), 2);
    session.delta("raw2", "render_artifact", json!({ "layout": "wide", "title": "Grid", "html": "<p>" }));
    session.flush();
    let src1 = streams.lock().expect("lock")[1].lock().expect("lock").src.clone();
    assert_eq!(
        session.events()[2],
        DraftSessionEvent::Draft {
            tool_call_id: "call-2".to_owned(),
            title: Some("Grid".to_owned()),
            src: src1,
            layout: Some("wide".to_owned()),
        }
    );
}

/// ts: other tools, unknown calls, and bad titles never leak into draft events
#[test]
fn other_tools_unknown_calls_and_bad_titles_never_leak_into_draft_events() {
    let (mut session, _) = make_session();
    session.delta("raw1", "read_file", json!({ "html": "<p>" }));
    session.delta("raw-unknown", "render_artifact", json!({ "html": "<p>" }));
    session.delta("raw2", "render_artifact", json!({ "title": " padded ", "html": "<p>" }));
    session.flush();
    assert_eq!(session.events().len(), 1);
    assert!(matches!(
        &session.events()[0],
        DraftSessionEvent::Draft { tool_call_id, title: None, .. } if tool_call_id == "call-2"
    ));
}

/// ts: ending a call flushes and closes its stream but leaves the draft for present to replace
#[test]
fn ending_a_call_flushes_and_closes_its_stream_but_leaves_the_draft_for_present_to_replace() {
    let (mut session, streams) = make_session();
    session.delta("raw1", "render_artifact", json!({ "html": "<p>a" }));
    session.end("raw1");
    let list = streams.lock().expect("lock");
    let st = list[0].lock().expect("lock");
    assert!(st.closed);
    assert_eq!(st.chunks, vec!["<p>a"]);
    assert!(!session.events().iter().any(|e| matches!(e, DraftSessionEvent::DraftEnd { .. })));
}

/// ts: cancel and dispose close streams and retract drafts
#[test]
fn cancel_and_dispose_close_streams_and_retract_drafts() {
    let (mut session, streams) = make_session();
    session.delta("raw1", "render_artifact", json!({ "html": "<p>a" }));
    session.delta("raw2", "render_artifact", json!({ "html": "<p>b" }));
    session.flush();
    session.cancel("raw1");
    session.dispose();
    assert!(streams.lock().expect("lock").iter().all(|s| s.lock().expect("lock").closed));
    let ends: Vec<&DraftSessionEvent> =
        session.events().iter().filter(|e| matches!(e, DraftSessionEvent::DraftEnd { .. })).collect();
    assert_eq!(
        ends,
        vec![
            &DraftSessionEvent::DraftEnd { tool_call_id: "call-1".to_owned() },
            &DraftSessionEvent::DraftEnd { tool_call_id: "call-2".to_owned() },
        ]
    );
}

/// ts: an inadmissible prefix stops the draft without opening more streams
#[test]
fn an_inadmissible_prefix_stops_the_draft_without_opening_more_streams() {
    let (mut session, streams) = make_session();
    session.delta("raw1", "render_artifact", json!({ "html": "<p>ok" }));
    session.flush();
    session.delta("raw1", "render_artifact", json!({ "html": "<p>ok<iframe src=x>" }));
    session.flush();
    session.delta("raw1", "render_artifact", json!({ "html": "<p>ok<iframe src=x><p>more" }));
    session.flush();
    let list = streams.lock().expect("lock");
    assert_eq!(list.len(), 1);
    let st = list[0].lock().expect("lock");
    assert!(st.closed);
    assert_eq!(st.chunks, vec!["<p>ok"]);
    assert_eq!(session.events().iter().filter(|e| matches!(e, DraftSessionEvent::DraftEnd { .. })).count(), 1);
}

/// ts: a draft reads its chunks as one document, so a tag split across chunks or held in svg <style> still stops it
#[test]
fn a_draft_reads_its_chunks_as_one_document_so_a_tag_split_across_chunks_or_held_in_svg_style_still_stops_it() {
    let (mut session, streams) = make_session();
    for html in [
        "<svg><style>.a{fill:red}",
        "<svg><style>.a{fill:red}<emb",
        r#"<svg><style>.a{fill:red}<embed src="https://evil.test/x">"#,
        r#"<svg><style>.a{fill:red}<embed src="https://evil.test/x"></style></svg>"#,
    ] {
        session.delta("raw1", "render_artifact", json!({ "html": html }));
        session.flush();
    }
    {
        let list = streams.lock().expect("lock");
        let st = list[0].lock().expect("lock");
        assert_eq!(st.chunks, vec!["<svg><style>.a{fill:red}"]);
        assert!(st.closed);
    }

    let (mut second, streams2) = make_session();
    second.delta("raw1", "render_artifact", json!({ "html": "<p>a</p><!-- note" }));
    second.flush();
    second.delta("raw1", "render_artifact", json!({ "html": "<iframe src=x>" }));
    second.flush();
    let list2 = streams2.lock().expect("lock");
    assert_eq!(list2.len(), 2);
    let st2 = list2[1].lock().expect("lock");
    assert!(st2.chunks.is_empty());
    assert!(st2.closed);
}

/// ts: a draft shows only text its check has read, and the rest when the call ends
#[test]
fn a_draft_shows_only_text_its_check_has_read_and_the_rest_when_the_call_ends() {
    let run_stream = |html: &str, step: usize| -> (String, bool) {
        let (mut session, streams) = make_session();
        let mut end = step;
        while end < html.len() {
            session.delta("raw1", "render_artifact", json!({ "html": &html[..end] }));
            session.flush();
            end += step;
        }
        session.delta("raw1", "render_artifact", json!({ "html": html }));
        session.end("raw1");
        let shown = streams.lock().expect("lock")[0].lock().expect("lock").chunks.join("");
        let retracted = session.events().iter().any(|e| matches!(e, DraftSessionEvent::DraftEnd { .. }));
        (shown, retracted)
    };

    let html = format!(r#"<p title="{}">done</p><p>after</p>"#, "a".repeat(3000));
    assert_eq!(run_stream(&html, 20), (html.clone(), false));

    let refused = format!(r#"<a title="{}" href="javascript:alert(1)">x</a>"#, "a".repeat(3000));
    let (shown, retracted) = run_stream(&refused, 20);
    assert!(retracted);
    assert!(refused.starts_with(&shown));
    assert!(!shown.contains("javascript:"));
}

/// ts: draft admission stops at remote loads and forbidden elements but tolerates partial tags
#[test]
fn draft_admission_stops_at_remote_loads_and_forbidden_elements_but_tolerates_partial_tags() {
    assert!(is_draft_html_acceptable(r#"<div class="aiden-card"><p>Revenue"#));
    assert!(is_draft_html_acceptable("<div><scr"));
    assert!(!is_draft_html_acceptable("<iframe src=x>"));
    assert!(!is_draft_html_acceptable(r#"<img src="https://tracker.example/x.png">"#));
    assert!(!is_draft_html_acceptable(r#"<a href="javascript:alert(1)">"#));
    assert!(!is_draft_html_acceptable("x\0y"));
    assert!(is_draft_html_acceptable("<li>JavaScript: 41%</li><script>for (let i = 0; i < object.length; i++) {"));
    assert!(!is_draft_html_acceptable(r#"<p>Chart</p><iframe src="https://evil.test"#));
}
