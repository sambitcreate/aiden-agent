//! port-of: main/services/aiden-ui-tool.test.ts

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentTool, CancelSignal, ToolUpdates};
use aiden_extensions::generative_ui::{RenderUiToolOptions, create_render_ui_tool};
use aiden_genui_core::aiden_ui::{ChatUiVisualV1, parse_chat_ui_visual_v1};
use aiden_genui_core::generative_ui::RENDER_UI_TOOL_NAME;
use aiden_json::{Object, Value, json};
use aiden_tools::seam::ReplayPolicy;

fn fixture_markup(name: &str) -> String {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").join("renderer/shared/aiden-ui/fixtures/markup");
    std::fs::read_to_string(root.join(format!("{name}.aum"))).expect("read fixture markup")
}

struct ToolFixture {
    instance: Arc<dyn AgentTool>,
    presented: Arc<Mutex<Vec<(ChatUiVisualV1, String)>>>,
}

impl ToolFixture {
    fn new(existing_chat_ui_count: usize) -> Self {
        let presented: Arc<Mutex<Vec<(ChatUiVisualV1, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let p = presented.clone();
        let instance = create_render_ui_tool(RenderUiToolOptions {
            namespace: "gen-1".to_owned(),
            existing_chat_ui_count,
            on_ui_visual: Arc::new(move |visual, tool_call_id| {
                p.lock().unwrap().push((visual, tool_call_id));
                Ok(true)
            }),
        });
        Self { instance, presented }
    }

    async fn exec(&self, id: &str, args: Value) -> Result<String, String> {
        let obj = match args {
            Value::Object(o) => o,
            _ => Object::new(),
        };
        let res = self.instance.execute(id, obj, CancelSignal::new(), ToolUpdates::new()).await.map_err(|e| e.0)?;
        Ok(res.first_text().unwrap_or_default().to_owned())
    }
}

/// ts: render_ui compiles markup into a storable visual and never echoes it back
#[tokio::test]
async fn render_ui_compiles_markup_into_storable_visual_and_never_echoes() {
    let f = ToolFixture::new(0);
    assert_eq!(f.instance.name(), RENDER_UI_TOOL_NAME);
    assert_eq!(f.instance.replay(), Some(ReplayPolicy::Never));
    let text = f
        .exec("toolu_1", json!({ "title": "Q3 revenue", "layout": "wide", "markup": fixture_markup("dashboard") }))
        .await
        .unwrap();
    let guard = f.presented.lock().unwrap();
    assert_eq!(guard.len(), 1);
    let (ref visual, ref call_id) = guard[0];
    assert!(parse_chat_ui_visual_v1(&visual.to_aiden_value()).is_some());
    assert_eq!(visual.title, "Q3 revenue");
    assert_eq!(visual.layout.as_deref(), Some("wide"));
    assert_eq!(call_id, "toolu_1");
    assert!(text.contains(r#"Rendered visual "Q3 revenue""#));
    assert!(!text.contains("<Stat") && !text.contains("<Data"));
}

/// ts: repairs come back to the model as diagnostics it can act on
#[tokio::test]
async fn repairs_come_back_as_diagnostics() {
    let f = ToolFixture::new(0);
    let text = f.exec("toolu_1", json!({ "title": "Velocity", "markup": fixture_markup("broken") })).await.unwrap();
    assert_eq!(f.presented.lock().unwrap().len(), 1);
    assert!(text.contains("unknown_element: <div>"), "{text}");
    assert!(text.contains("unknown_prop: Stat.onClick"), "{text}");
}

/// ts: a visual whose data reads come back empty says so in the result
#[tokio::test]
async fn visual_whose_data_reads_come_back_empty_says_so() {
    let f = ToolFixture::new(0);
    let clean =
        f.exec("toolu_1", json!({ "title": "Q3 revenue", "markup": fixture_markup("dashboard") })).await.unwrap();
    assert!(!clean.contains("Visual check"), "{clean}");

    let typo = fixture_markup("dashboard")
        .replace("$data.totals[$metric]", "$data.totls[$metric]")
        .replace("len($data.byRegion)", "$byRegion");
    let text = f.exec("toolu_2", json!({ "title": "Q3 revenue typo", "markup": typo })).await.unwrap();
    assert_eq!(f.presented.lock().unwrap().len(), 2);
    assert!(text.contains("Visual check"), "{text}");
    assert!(
        text.contains(r#"$data.totls is always empty: the data has no "totls" field (it has "totals", "byRegion")"#),
        "{text}"
    );
    assert!(text.contains("$byRegion is not a <Data> value or a state key"), "{text}");
    assert!(text.contains("render_ui again with the same title"), "{text}");
}

/// ts: markup that yields nothing, bad layouts, and bad titles are rejected
#[tokio::test]
async fn empty_markup_bad_layouts_and_bad_titles_rejected() {
    let f = ToolFixture::new(0);
    assert!(f.exec("a", json!({ "title": "Empty", "markup": "  " })).await.unwrap_err().contains("no visual"));
    assert!(
        f.exec("b", json!({ "title": "X", "layout": "huge", "markup": "<Visual><Text>a</Text></Visual>" }))
            .await
            .unwrap_err()
            .contains("layout")
    );
    let err =
        f.exec("c", json!({ "title": " padded", "markup": "<Visual><Text>a</Text></Visual>" })).await.unwrap_err();
    assert!(err.starts_with("render_ui requires a 1–120 character title"), "{err}");
    assert!(f.exec("d", json!({ "title": "X" })).await.unwrap_err().contains("markup"));
    assert!(f.presented.lock().unwrap().is_empty());
}

/// ts: a revision with the same title keeps the first visual's id and position
#[tokio::test]
async fn revision_with_same_title_keeps_first_id_and_position() {
    let f = ToolFixture::new(0);
    let first =
        f.exec("first", json!({ "title": "Board", "markup": "<Visual><Text>one</Text></Visual>" })).await.unwrap();
    let second =
        f.exec("second", json!({ "title": "Board", "markup": "<Visual><Text>two</Text></Visual>" })).await.unwrap();
    f.exec("third", json!({ "title": "Other", "markup": "<Visual><Text>three</Text></Visual>" })).await.unwrap();
    assert!(!first.contains("Replaced"));
    assert!(second.contains(r#"Replaced the visual "Board" in place"#));
    let guard = f.presented.lock().unwrap();
    assert_eq!(guard[0].0.id, guard[1].0.id);
    assert_ne!(guard[0].0.id, guard[2].0.id);
    let call_ids: Vec<&str> = guard.iter().map(|(_, cid)| cid.as_str()).collect();
    assert_eq!(call_ids, vec!["first", "first", "third"]);
    assert!(guard[1].0.fallback_text.contains("two"));
}

/// ts: edits redraw a visual drawn earlier in this reply from the markup it was last drawn from, all or nothing
#[tokio::test]
async fn edits_redraw_earlier_visual_all_or_nothing() {
    let f = ToolFixture::new(0);
    f.exec("first", json!({ "title": "Board", "markup": "<Visual><Text>one</Text><Text>two</Text></Visual>" }))
        .await
        .unwrap();
    let edited =
        f.exec("second", json!({ "title": "Board", "edits": [{ "old": "one", "new": "uno" }] })).await.unwrap();
    assert!(edited.contains(r#"Replaced the visual "Board" in place"#));
    {
        let g = f.presented.lock().unwrap();
        assert!(g[1].0.fallback_text.contains("uno"));
        assert_eq!(g[1].0.id, g[0].0.id);
    }
    f.exec(
        "third",
        json!({ "title": "Board", "edits": [{ "old": "uno", "new": "eins" }, { "old": "two", "new": "zwei" }] }),
    )
    .await
    .unwrap();
    {
        let g = f.presented.lock().unwrap();
        assert!(g[2].0.fallback_text.contains("eins") && g[2].0.fallback_text.contains("zwei"));
    }
    let e_miss = f
        .exec(
            "miss",
            json!({ "title": "Board", "edits": [{ "old": "eins", "new": "1" }, { "old": "three", "new": "3" }] }),
        )
        .await
        .unwrap_err();
    assert!(
        e_miss.contains(r#"edits[1] old "three" was not found"#) && e_miss.contains("Nothing was changed"),
        "{e_miss}"
    );
    assert!(
        f.exec("twice", json!({ "title": "Board", "edits": [{ "old": "<Text>", "new": r#"<Text tone="muted">"# }] }))
            .await
            .unwrap_err()
            .contains(r#"edits[0] old "<Text>" was found 2 times"#)
    );
    assert!(
        f.exec("none", json!({ "title": "Other", "edits": [{ "old": "a", "new": "b" }] }))
            .await
            .unwrap_err()
            .contains(r#"none is titled "Other""#)
    );
    assert!(f.exec("both", json!({ "title": "Board", "markup": "<Visual><Text>x</Text></Visual>", "edits": [{ "old": "a", "new": "b" }] })).await.unwrap_err().contains("either markup or edits"));
    assert_eq!(f.presented.lock().unwrap().len(), 3);
    f.exec("fourth", json!({ "title": "Board", "edits": [{ "old": "zwei", "new": "deux" }] })).await.unwrap();
    let g = f.presented.lock().unwrap();
    assert!(g[3].0.fallback_text.contains("eins") && g[3].0.fallback_text.contains("deux"));
}

/// ts: an edits redraw keeps the visual's wide layout unless it sets one, and says when the edits made the markup too long
#[tokio::test]
async fn edits_keep_wide_layout_unless_set_and_enforce_max_length() {
    let f = ToolFixture::new(0);
    f.exec("first", json!({ "title": "Board", "layout": "wide", "markup": "<Visual><Text>one</Text></Visual>" }))
        .await
        .unwrap();
    f.exec("second", json!({ "title": "Board", "edits": [{ "old": "one", "new": "uno" }] })).await.unwrap();
    assert_eq!(f.presented.lock().unwrap()[1].0.layout.as_deref(), Some("wide"));
    f.exec("third", json!({ "title": "Board", "layout": "column", "edits": [{ "old": "uno", "new": "eins" }] }))
        .await
        .unwrap();
    assert_eq!(f.presented.lock().unwrap()[2].0.layout, None);
    f.exec("fourth", json!({ "title": "Board", "edits": [{ "old": "eins", "new": "un" }] })).await.unwrap();
    assert_eq!(f.presented.lock().unwrap()[3].0.layout, None);

    let err = f
        .exec("long", json!({ "title": "Board", "edits": [{ "old": "un", "new": "x".repeat(400_000) }] }))
        .await
        .unwrap_err();
    assert!(
        err.contains("render_ui edits made the markup too long: 400,0")
            && err.contains(" characters, over the 400,000 a visual can be. Nothing was drawn; send edits that remove more than they add"),
        "{err}"
    );
    assert_eq!(f.presented.lock().unwrap().len(), 4);
}

/// ts: a same-title redraw the host does not show is not reported as drawn, and later edits read the shown markup
#[tokio::test]
async fn refused_redraw_not_reported_as_drawn_and_keeps_shown_markup() {
    let show = Arc::new(AtomicBool::new(true));
    let show_c = show.clone();
    let presented: Arc<Mutex<Vec<ChatUiVisualV1>>> = Arc::new(Mutex::new(Vec::new()));
    let p_c = presented.clone();
    let instance = create_render_ui_tool(RenderUiToolOptions {
        namespace: "gen-1".to_owned(),
        existing_chat_ui_count: 0,
        on_ui_visual: Arc::new(move |visual, _| {
            let s = show_c.load(Ordering::SeqCst);
            if s {
                p_c.lock().unwrap().push(visual);
            }
            Ok(s)
        }),
    });
    let exec = |id: &str, args: Value| {
        let inst = instance.clone();
        let id = id.to_owned();
        async move {
            let obj = match args {
                Value::Object(o) => o,
                _ => Object::new(),
            };
            let res = inst.execute(&id, obj, CancelSignal::new(), ToolUpdates::new()).await.unwrap();
            res.first_text().unwrap_or_default().to_owned()
        }
    };
    exec("first", json!({ "title": "Board", "markup": "<Visual><Text>one</Text></Visual>" })).await;
    show.store(false, Ordering::SeqCst);
    let hidden = exec("second", json!({ "title": "Board", "edits": [{ "old": "one", "new": "two" }] })).await;
    assert!(!hidden.contains("Rendered") && !hidden.contains("Replaced"), "{hidden}");
    assert!(
        hidden.contains(r#"could not show this redraw of the visual "Board""#)
            && hidden.contains("still sees the version drawn earlier"),
        "{hidden}"
    );
    show.store(true, Ordering::SeqCst);
    exec("third", json!({ "title": "Board", "edits": [{ "old": "one", "new": "three" }] })).await;
    assert!(presented.lock().unwrap()[1].fallback_text.contains("three"));
}

/// ts: a first draw the host does not show is not reported as drawn, and is not kept for edits
#[tokio::test]
async fn refused_first_draw_not_reported_and_not_kept_for_edits() {
    let instance = create_render_ui_tool(RenderUiToolOptions {
        namespace: "gen-1".to_owned(),
        existing_chat_ui_count: 0,
        on_ui_visual: Arc::new(|_, _| Ok(false)),
    });
    let obj1 = match json!({ "title": "Board", "markup": "<Visual><Text>one</Text></Visual>" }) {
        Value::Object(o) => o,
        _ => unreachable!(),
    };
    let hidden = instance
        .execute("first", obj1, CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap()
        .first_text()
        .unwrap()
        .to_owned();
    assert!(!hidden.contains("Rendered") && !hidden.contains("Replaced"));
    assert!(hidden.contains(r#"could not show the visual "Board""#) && hidden.contains("does not see it"));
    let obj2 = match json!({ "title": "Board", "edits": [{ "old": "one", "new": "two" }] }) {
        Value::Object(o) => o,
        _ => unreachable!(),
    };
    assert!(instance.execute("second", obj2, CancelSignal::new(), ToolUpdates::new()).await.is_err());
}

/// ts: render_ui edits refuse an old that matches twice once line breaks read alike, that ends inside a CRLF, or that cuts an emoji in two
#[tokio::test]
async fn edits_refuse_ambiguous_eol_or_crlf_split() {
    let f = ToolFixture::new(0);
    f.exec(
        "first",
        json!({
            "title": "Mixed",
            "markup": "<Visual><Text>a</Text>\r\n<Text>b</Text>\n<Text>a</Text>\n<Text>b</Text>\n<Text>x😀y</Text></Visual>"
        }),
    )
    .await
    .unwrap();
    let e_twice = f.exec("twice", json!({ "title": "Mixed", "edits": [{ "old": "<Text>a</Text>\n<Text>b</Text>", "new": "<Text>c</Text>" }] })).await.unwrap_err();
    assert!(e_twice.contains(r#"edits[0] old "<Text>a</Text>\n<Text>b</Text>" was found 2 times with its line breaks and the markup's read alike; add surrounding text"#), "{e_twice}");
    let e_crlf = f
        .exec("crlf", json!({ "title": "Mixed", "edits": [{ "old": "<Text>a</Text>\r", "new": "" }] }))
        .await
        .unwrap_err();
    assert!(e_crlf.contains(r#"edits[0] old "<Text>a</Text>\r" ends between the \r and \n of a line break in the markup; include the whole line break"#), "{e_crlf}");
    assert_eq!(f.presented.lock().unwrap().len(), 1);
    f.exec(
        "ok",
        json!({
            "title": "Mixed",
            "edits": [
                { "old": "😀y", "new": "!" },
                { "old": "</Text>\n<Text>a</Text>\n", "new": "</Text>\n<Text>c</Text>\n" },
            ]
        }),
    )
    .await
    .unwrap();
    let fb = &f.presented.lock().unwrap()[1].0.fallback_text;
    assert!(fb.contains("a") && fb.contains("b") && fb.contains("c") && fb.contains("x!"), "{fb}");
}

/// ts: a render_ui edit whose old starts with LF takes a CRLF line break whole, to change or remove the line after it
#[tokio::test]
async fn edit_starting_with_lf_takes_crlf_whole() {
    let f = ToolFixture::new(0);
    f.exec(
        "first",
        json!({
            "title": "Windows",
            "markup": "<Visual>\r\n  <Text>alpha</Text>\r\n  <Text>beta</Text>\r\n  <Text>gamma</Text>\r\n</Visual>"
        }),
    )
    .await
    .unwrap();
    f.exec(
        "change",
        json!({ "title": "Windows", "edits": [{ "old": "\n  <Text>beta</Text>", "new": "\n  <Text>b2</Text>" }] }),
    )
    .await
    .unwrap();
    {
        let fb = &f.presented.lock().unwrap()[1].0.fallback_text;
        assert!(fb.contains("alpha") && fb.contains("b2") && fb.contains("gamma"), "{fb}");
    }
    f.exec("remove", json!({ "title": "Windows", "edits": [{ "old": "\n  <Text>b2</Text>", "new": "" }] }))
        .await
        .unwrap();
    let fb = &f.presented.lock().unwrap()[2].0.fallback_text;
    assert!(fb.contains("alpha") && fb.contains("gamma") && !fb.contains("b2") && !fb.contains("beta"), "{fb}");
}

/// ts: per-response and per-chat caps hold
#[tokio::test]
async fn per_response_and_per_chat_caps_hold() {
    let f = ToolFixture::new(0);
    for i in 0..8 {
        f.exec(&format!("call-{i}"), json!({ "title": format!("V{i}"), "markup": "<Visual><Text>a</Text></Visual>" }))
            .await
            .unwrap();
    }
    assert!(
        f.exec("call-9", json!({ "title": "V9", "markup": "<Visual><Text>a</Text></Visual>" }))
            .await
            .unwrap_err()
            .contains("8 visuals")
    );
    let full = ToolFixture::new(59);
    full.exec("x", json!({ "title": "Last", "markup": "<Visual><Text>a</Text></Visual>" })).await.unwrap();
    assert!(
        full.exec("y", json!({ "title": "Over", "markup": "<Visual><Text>a</Text></Visual>" }))
            .await
            .unwrap_err()
            .contains("60")
    );
}
