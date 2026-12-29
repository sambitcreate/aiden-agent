//! port-of: main/services/generative-ui-extension.test.ts
//!
//! Not ported (they need a JavaScript engine to compile guest scripts, `node:vm` `Script` in
//! `generative-ui-script-check.ts`, which the Rust port does not have):
//! - render_artifact shows a visual whose script will not compile and says which line stops it
//! - a script in another language is not compiled as JavaScript, and one named JavaScript is
//! - a JavaScript type with parameters is reported as a script that will not run, while padding and case still run
//! - a script error after a line or paragraph separator names the line an editor shows
//! - a script error inside an SVG is reported, and nothing the script says runs while it is checked
//! - a long script error is cut short without splitting a character

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolUpdates};
use aiden_chats::generative_ui_store::{
    ChatHtmlArtifact, GenerativeUiArtifactStore, GenerativeUiArtifactStoreOptions, RecoveryChat, RecoveryMessage,
    StageHtmlInput, StoreAvailability,
};
use aiden_extensions::generative_ui::{
    GENERATIVE_UI_EXTENSION_ID, GENERATIVE_UI_TOOL_NAME, GenerativeUiExtensionOptions, GenerativeUiExtensionRuntime,
    GenerativeUiExtensionScope, GenerativeUiInlineVisuals, GenerativeUiTurnStore, PreparedTurnStore,
    create_generative_ui_extension_runtime, create_visualize_guide_tool, generative_ui_unavailable_reason,
    prepare_generative_ui_turn_store, should_enable_generative_ui_extension,
};
use aiden_genui_core::aiden_ui::catalog::AIDEN_UI_CATALOG_NAMES;
use aiden_genui_core::aiden_ui::{CompileAumOptions, compile_aum};
use aiden_genui_core::guide::AIDEN_UI_GUIDE_EXAMPLE;
use aiden_genui_core::placements::HtmlArtifactLayout;
use aiden_genui_core::visual_routing::DesignCanvasState;
use aiden_json::Value;
use aiden_tools::seam::ReplayPolicy;

/// `Object.keys(AIDEN_UI_CATALOG)`: the rendered components plus the disclosure and control-flow ones.
fn catalog_names() -> Vec<&'static str> {
    AIDEN_UI_CATALOG_NAMES.iter().copied().chain(["Disclosure", "Tooltip", "Each", "If", "Data"]).collect()
}

async fn exec_with(
    tool: &dyn AgentTool,
    call_id: &str,
    args: serde_json::Value,
    cancel: CancelSignal,
) -> Result<AgentToolResult, String> {
    let val: Value = aiden_json::parse(&args.to_string()).expect("json");
    let obj = val.as_object().cloned().expect("object");
    tool.execute(call_id, obj, cancel, ToolUpdates::default()).await.map_err(|e| e.0)
}

fn text_of(result: &AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|b| match b {
            aiden_pi_ai::Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

async fn run_tool(tool: &dyn AgentTool, call_id: &str, args: serde_json::Value) -> Result<String, String> {
    exec_with(tool, call_id, args, CancelSignal::default()).await.map(|r| text_of(&r))
}

fn default_opts() -> GenerativeUiExtensionOptions {
    GenerativeUiExtensionOptions {
        workspace_root: None,
        artifact_namespace: "ns-1".to_owned(),
        existing_chat_html_bytes: 0,
        existing_chat_html_count: 0,
        existing_chat_ui_count: 0,
        on_request: false,
        prefer_artifact_this_turn: false,
        remote_audience: false,
        workspace_artifacts: false,
        design_canvas: DesignCanvasState::default(),
        images: false,
        on_artifact: Arc::new(|_, _, _, _| Ok(true)),
        on_ui_visual: None,
    }
}

fn tool_named(rt: &GenerativeUiExtensionRuntime, name: &str) -> Arc<dyn AgentTool> {
    rt.extension.tools().into_iter().find(|t| t.name() == name).expect("tool")
}

fn first_tool(rt: &GenerativeUiExtensionRuntime) -> Arc<dyn AgentTool> {
    rt.extension.tools().into_iter().next().expect("tool")
}

fn system_prompt(rt: &GenerativeUiExtensionRuntime) -> String {
    rt.extension.system_prompt().unwrap_or_default()
}

fn workspace() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("aiden-genui-").tempdir().expect("tempdir")
}

fn layout_name(layout: HtmlArtifactLayout) -> &'static str {
    match layout {
        HtmlArtifactLayout::Column => "column",
        HtmlArtifactLayout::Wide => "wide",
    }
}

/// True when `parts` occur in order inside one stretch of `text` free of `stops`
/// (the regex `a[^stops]*b[^stops]*c`).
fn in_one_clause(text: &str, parts: &[&str], stops: &[char]) -> bool {
    text.split(|c| stops.contains(&c)).any(|segment| {
        let mut rest = segment;
        parts.iter().all(|part| match rest.find(part) {
            Some(at) => {
                rest = &rest[at + part.len()..];
                true
            }
            None => false,
        })
    })
}

/// `text.replace(/[^.]*needle[^.]*\./giu, "")`: drops every sentence naming `needle`.
fn without_sentences_naming(text: &str, needle: &str) -> String {
    let needle = needle.to_lowercase();
    let mut out = String::new();
    let mut rest = text;
    while let Some(dot) = rest.find('.') {
        let sentence = &rest[..=dot];
        if !sentence.to_lowercase().contains(&needle) {
            out.push_str(sentence);
        }
        rest = &rest[dot + 1..];
    }
    out.push_str(rest);
    out
}

/// `text.replace(/[^;.]*needle[^;.]*/giu, "")`: empties every clause naming `needle`.
fn without_clauses_naming(text: &str, needle: &str) -> String {
    let needle = needle.to_lowercase();
    let mut out = String::new();
    let mut clause = String::new();
    for c in text.chars() {
        if c == ';' || c == '.' {
            if !clause.to_lowercase().contains(&needle) {
                out.push_str(&clause);
            }
            clause.clear();
            out.push(c);
        } else {
            clause.push(c);
        }
    }
    if !clause.to_lowercase().contains(&needle) {
        out.push_str(&clause);
    }
    out
}

fn contains_any_ci(text: &str, needles: &[&str]) -> bool {
    let lower = text.to_lowercase();
    needles.iter().any(|n| lower.contains(n))
}

fn staged_chart() -> ChatHtmlArtifact {
    ChatHtmlArtifact {
        id: "media-1".to_owned(),
        title: "Chart".to_owned(),
        mime_type: "text/html".to_owned(),
        size: 12,
        media_id: "media-1".to_owned(),
    }
}

fn stage_chart(store: &GenerativeUiArtifactStore) {
    store
        .stage(StageHtmlInput {
            chat_id: "chat-1",
            generation_id: "gen-1",
            model: None,
            artifact: staged_chart(),
            html: "<p>hello</p>",
        })
        .expect("stage");
}

fn persisted_chat() -> RecoveryChat {
    RecoveryChat {
        id: "chat-1".to_owned(),
        messages: vec![RecoveryMessage { role: "assistant".to_owned(), html_artifacts: vec![staged_chart()] }],
    }
}

/// ts: render_ui is offered only when the host can present native visuals
#[tokio::test]
async fn render_ui_is_offered_only_when_the_host_can_present_native_visuals() {
    let presented: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let presented_cb = Arc::clone(&presented);

    let with_ui = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        on_ui_visual: Some(Arc::new(move |visual, _| {
            presented_cb.lock().unwrap().push(visual.title);
            Ok(true)
        })),
        ..default_opts()
    });
    let tools = with_ui.extension.tools();
    let names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
    assert_eq!(names, vec![GENERATIVE_UI_TOOL_NAME, "render_ui", "preview_visual", "visualize_guide"]);

    let render_ui = tools.iter().find(|t| t.name() == "render_ui").unwrap();
    run_tool(
        render_ui.as_ref(),
        "call-1",
        serde_json::json!({ "title": "Board", "markup": "<Visual><Text>Hi</Text></Visual>" }),
    )
    .await
    .expect("render_ui");
    assert_eq!(*presented.lock().unwrap(), vec!["Board".to_owned()]);

    let html_only = create_generative_ui_extension_runtime(default_opts());
    let html_tools = html_only.extension.tools();
    let html_names: Vec<&str> = html_tools.iter().map(|t| t.name()).collect();
    assert_eq!(html_names, vec![GENERATIVE_UI_TOOL_NAME, "preview_visual", "visualize_guide"]);
}

/// ts: the catalog guide documents every component and its example compiles cleanly
#[tokio::test]
async fn the_catalog_guide_documents_every_component_and_its_example_compiles_cleanly() {
    let rt = create_generative_ui_extension_runtime(default_opts());
    let guide = tool_named(&rt, "visualize_guide");
    let text = run_tool(guide.as_ref(), "g", serde_json::json!({ "modules": ["catalog"] })).await.expect("guide");
    for name in catalog_names() {
        assert!(text.contains(&format!("`{name}`")), "catalog guide missing {name}");
    }
    // List props say what one item looks like, not "any".
    let line = |name: &str| -> String {
        text.split('\n').find(|entry| entry.starts_with(&format!("- `{name}`"))).unwrap_or_default().to_owned()
    };
    assert!(line("Checklist").contains("items: list of {label, done}"), "{}", line("Checklist"));
    assert!(line("Timeline").contains("items: list of {title, time?, description?}"), "{}", line("Timeline"));
    assert!(line("Sparkline").contains("values: list of number"), "{}", line("Sparkline"));
    assert!(!line("Table").contains("rows: any") && !line("Table").contains("columns: any"), "{}", line("Table"));
    let compiled = compile_aum(AIDEN_UI_GUIDE_EXAMPLE, CompileAumOptions::default());
    assert!(compiled.diagnostics.is_empty(), "{:?}", compiled.diagnostics);
    assert!(text.contains(AIDEN_UI_GUIDE_EXAMPLE));
}

/// ts: visuals are available without a workspace and follow the inline-visuals mode
#[test]
fn visuals_are_available_without_a_workspace_and_follow_the_inline_visuals_mode() {
    let base = GenerativeUiExtensionScope {
        usage_source: Some("chat".to_owned()),
        assistant_mode: false,
        permission: "none".to_owned(),
        excluded: false,
        ..Default::default()
    };
    assert!(should_enable_generative_ui_extension(&base));
    assert!(should_enable_generative_ui_extension(&GenerativeUiExtensionScope {
        inline_visuals: Some(GenerativeUiInlineVisuals::Automatic),
        ..base.clone()
    }));
    assert!(!should_enable_generative_ui_extension(&GenerativeUiExtensionScope {
        inline_visuals: Some(GenerativeUiInlineVisuals::Off),
        ..base.clone()
    }));
    // On request keeps the tools declared on every turn; a turn without
    // /visualize refuses the call instead of dropping the declaration.
    assert!(should_enable_generative_ui_extension(&GenerativeUiExtensionScope {
        inline_visuals: Some(GenerativeUiInlineVisuals::OnRequest),
        ..base.clone()
    }));
    assert!(!should_enable_generative_ui_extension(&GenerativeUiExtensionScope {
        usage_source: Some("scheduled".to_owned()),
        ..base.clone()
    }));
    assert!(!should_enable_generative_ui_extension(&GenerativeUiExtensionScope { excluded: true, ..base }));
}

/// ts: turns sent from a paired device follow the desktop's inline visuals setting
#[test]
fn turns_sent_from_a_paired_device_follow_the_desktops_inline_visuals_setting() {
    // `remoteGenerationSurface` (not ported to Rust) gives a paired-device turn
    // `usageSource: "chat"` and passes the desktop's `inlineVisuals` through.
    let enabled_for = |inline_visuals: Option<GenerativeUiInlineVisuals>| {
        should_enable_generative_ui_extension(&GenerativeUiExtensionScope {
            usage_source: Some("chat".to_owned()),
            assistant_mode: false,
            workspace_root: Some("/tmp/ws".into()),
            permission: "ask".to_owned(),
            excluded: false,
            inline_visuals,
            ..Default::default()
        })
    };
    // Phones see each visual as its snapshot, so they follow Appearance.
    assert!(enabled_for(Some(GenerativeUiInlineVisuals::Automatic)));
    assert!(enabled_for(None));
    assert!(enabled_for(Some(GenerativeUiInlineVisuals::OnRequest)));
    assert!(!enabled_for(Some(GenerativeUiInlineVisuals::Off)));
}

/// ts: On request declares the same drawing tools with or without /visualize and refuses them without it
#[tokio::test]
async fn on_request_declares_the_same_drawing_tools_with_or_without_visualize_and_refuses_them_without_it() {
    let build = |prefer_artifact_this_turn: bool| {
        create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
            on_ui_visual: Some(Arc::new(|_, _| Ok(true))),
            on_request: true,
            prefer_artifact_this_turn,
            ..default_opts()
        })
    };
    let plain = build(false);
    let visualize = build(true);
    let decl = |rt: &GenerativeUiExtensionRuntime| -> Vec<(String, String, String)> {
        rt.extension
            .tools()
            .iter()
            .map(|t| (t.name().to_owned(), t.description().to_owned(), aiden_json::to_string(t.parameters())))
            .collect()
    };
    assert_eq!(decl(&plain), decl(&visualize));
    assert!(system_prompt(&plain).contains("On request"));

    let render_artifact = tool_named(&plain, GENERATIVE_UI_TOOL_NAME);
    let err = run_tool(render_artifact.as_ref(), "c1", serde_json::json!({ "title": "T", "html": "<p>x</p>" }))
        .await
        .unwrap_err();
    assert!(in_one_clause(&err, &["not available in this turn", "/visualize"], &[]), "{err}");

    let render_ui = tool_named(&plain, "render_ui");
    let err2 = run_tool(
        render_ui.as_ref(),
        "c2",
        serde_json::json!({ "title": "B", "markup": "<Visual><Text>Hi</Text></Visual>" }),
    )
    .await
    .unwrap_err();
    assert!(err2.contains("not available in this turn"));

    // The design guide is reading, not drawing, so it still answers.
    let guide = tool_named(&plain, "visualize_guide");
    run_tool(guide.as_ref(), "g", serde_json::json!({ "modules": ["catalog"] })).await.expect("guide");

    let drawn: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let drawn_cb = Arc::clone(&drawn);
    let allowed = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        on_artifact: Arc::new(move |artifact, _, _, _| {
            drawn_cb.lock().unwrap().push(artifact.title);
            Ok(true)
        }),
        on_request: true,
        prefer_artifact_this_turn: true,
        ..default_opts()
    });
    let tool = tool_named(&allowed, GENERATIVE_UI_TOOL_NAME);
    run_tool(tool.as_ref(), "c3", serde_json::json!({ "title": "Shown", "html": "<p>x</p>" })).await.expect("allowed");
    assert_eq!(*drawn.lock().unwrap(), vec!["Shown".to_owned()]);
}

/// ts: an On request chat with broken staging still answers a plain turn and refuses to draw
#[tokio::test]
async fn an_on_request_chat_with_broken_staging_still_answers_a_plain_turn_and_refuses_to_draw() {
    let dir = workspace();
    let file = dir.path().join("generative-ui-artifacts.json");
    std::fs::write(&file, "{").expect("write corrupt");
    let store = GenerativeUiArtifactStore::new(GenerativeUiArtifactStoreOptions::at(dir.path()));
    store.initialize().expect("init");
    let chat = RecoveryChat { id: "chat-1".to_owned(), messages: Vec::new() };

    let plain = prepare_generative_ui_turn_store(&store, &chat, true, false).expect("plain");
    assert!(in_one_clause(&plain.unavailable_reason.unwrap_or_default(), &["unreadable", "needs repair"], &[]));
    let extension = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        on_request: true,
        prefer_artifact_this_turn: false,
        ..default_opts()
    });
    let err = run_tool(
        tool_named(&extension, GENERATIVE_UI_TOOL_NAME).as_ref(),
        "c1",
        serde_json::json!({ "title": "T", "html": "<p>x</p>" }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("not available in this turn"));

    // A turn that may draw still fails before drawing over a broken store.
    assert!(prepare_generative_ui_turn_store(&store, &chat, true, true).unwrap_err().contains("needs repair"));
    assert!(prepare_generative_ui_turn_store(&store, &chat, false, false).unwrap_err().contains("needs repair"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{");
}

/// ts: an On request chat with an unrecovered visual still answers a plain turn
#[test]
fn an_on_request_chat_with_an_unrecovered_visual_still_answers_a_plain_turn() {
    let dir = workspace();
    let store = GenerativeUiArtifactStore::new(GenerativeUiArtifactStoreOptions::at(dir.path()));
    store.initialize().expect("init");
    stage_chart(&store);
    let orphaned = RecoveryChat { id: "chat-1".to_owned(), messages: Vec::new() };

    let plain = prepare_generative_ui_turn_store(&store, &orphaned, true, false).expect("plain");
    assert_eq!(plain.pending_count, 1);
    assert!(plain.unavailable_reason.unwrap_or_default().contains("could not be recovered"));
    assert!(
        prepare_generative_ui_turn_store(&store, &orphaned, true, true).unwrap_err().contains("could not be recovered")
    );

    // Once the chat holds the visual, reconcile commits it and drawing is allowed.
    let visualize = prepare_generative_ui_turn_store(&store, &persisted_chat(), true, true).expect("visualize");
    assert_eq!(visualize, PreparedTurnStore::default());
}

/// ts: a reconcile failure on a plain On request turn comes back for the log, and fails a turn that may draw
#[test]
fn a_reconcile_failure_on_a_plain_on_request_turn_comes_back_for_the_log_and_fails_a_turn_that_may_draw() {
    struct FailingReconcile(GenerativeUiArtifactStore);
    const FAILURE: &str = "Generative UI artifact staging is at capacity.";
    impl GenerativeUiTurnStore for FailingReconcile {
        fn availability(&self) -> Result<StoreAvailability, String> {
            GenerativeUiTurnStore::availability(&self.0)
        }
        fn usage_by_chat(&self, chat_id: &str) -> Result<(u64, usize), String> {
            GenerativeUiTurnStore::usage_by_chat(&self.0, chat_id)
        }
        fn reconcile_persisted(&self, _chat: &RecoveryChat) -> Result<(), String> {
            Err(FAILURE.to_owned())
        }
    }
    let dir = workspace();
    let real = GenerativeUiArtifactStore::new(GenerativeUiArtifactStoreOptions::at(dir.path()));
    real.initialize().expect("init");
    stage_chart(&real);
    let store = FailingReconcile(real);
    let persisted = persisted_chat();

    let plain = prepare_generative_ui_turn_store(&store, &persisted, true, false).expect("plain");
    assert!(plain.unavailable_reason.unwrap_or_default().contains("could not be recovered"));
    assert_eq!(plain.reconcile_error.as_deref(), Some(FAILURE));
    assert_eq!(prepare_generative_ui_turn_store(&store, &persisted, true, true).unwrap_err(), FAILURE);
}

/// ts: the turn refusal names the On request condition only for the drawing tools
#[test]
fn the_turn_refusal_names_the_on_request_condition_only_for_the_drawing_tools() {
    assert!(generative_ui_unavailable_reason(GENERATIVE_UI_TOOL_NAME, true, false).unwrap().contains("On request"));
    assert!(generative_ui_unavailable_reason("render_ui", true, false).unwrap().contains("/visualize"));
    assert!(generative_ui_unavailable_reason("visualize_guide", true, false).is_none());
    assert!(generative_ui_unavailable_reason(GENERATIVE_UI_TOOL_NAME, true, true).is_none());
    assert!(generative_ui_unavailable_reason(GENERATIVE_UI_TOOL_NAME, false, false).is_none());
}

/// ts: a remote turn tells the model its visuals arrive as still images
#[test]
fn a_remote_turn_tells_the_model_its_visuals_arrive_as_still_images() {
    // `remoteGenerationSurface(...).options.visualAudience` is "remote".
    let remote = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        remote_audience: true,
        ..default_opts()
    });
    assert!(remote.turn_note.clone().unwrap_or_default().to_lowercase().contains("still image"));
    let desktop = create_generative_ui_extension_runtime(default_opts());
    assert_eq!(desktop.turn_note, None);
    // The audience is told after the message, so system is the same on both.
    assert_eq!(remote.extension.system_prompt(), desktop.extension.system_prompt());
}

/// ts: path rendering is refused without a workspace while inline html works
#[tokio::test]
async fn path_rendering_is_refused_without_a_workspace_while_inline_html_works() {
    let artifacts: Arc<Mutex<Vec<ChatHtmlArtifact>>> = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&artifacts);
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: None,
        on_artifact: Arc::new(move |artifact, _, _, _| {
            cb.lock().unwrap().push(artifact);
            Ok(true)
        }),
        ..default_opts()
    });
    let tool = tool_named(&rt, GENERATIVE_UI_TOOL_NAME);
    let err = run_tool(tool.as_ref(), "c1", serde_json::json!({ "title": "T", "path": "a.html" })).await.unwrap_err();
    assert!(err.to_lowercase().contains("workspace"));
    run_tool(tool.as_ref(), "c2", serde_json::json!({ "title": "T", "html": "<p>x</p>" })).await.expect("inline html");
    assert_eq!(artifacts.lock().unwrap().len(), 1);
}

/// ts: visualize_guide returns only the requested design modules
#[tokio::test]
async fn visualize_guide_returns_only_the_requested_design_modules() {
    let root = workspace();
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: Some(root.path().to_path_buf()),
        ..default_opts()
    });
    let guide = tool_named(&rt, "visualize_guide");
    assert_eq!(guide.replay(), Some(ReplayPolicy::Never));
    let charts = run_tool(guide.as_ref(), "g1", serde_json::json!({ "modules": ["charts"] })).await.unwrap();
    assert!(charts.contains("aiden.series()"));
    assert!(!charts.contains("## HTML structure"));
    let html = run_tool(guide.as_ref(), "g1", serde_json::json!({ "modules": ["html", "design"] })).await.unwrap();
    assert!(html.contains("## HTML structure"));
    assert!(html.contains("aiden-card"));
    assert!(contains_any_ci(&html, &["do not declare `aiden`", "do not redeclare `aiden`"]));
    let err = run_tool(guide.as_ref(), "g2", serde_json::json!({ "modules": ["nope"] })).await.unwrap_err();
    assert!(err.to_lowercase().contains("module"));
}

/// ts: with inline visuals off, the guide still teaches artifact markup and never mentions chat visual tools
#[tokio::test]
async fn with_inline_visuals_off_the_guide_still_teaches_artifact_markup_and_never_mentions_chat_visual_tools() {
    let guide = create_visualize_guide_tool(false);
    assert_eq!(guide.name(), "visualize_guide");
    assert_eq!(guide.replay(), Some(ReplayPolicy::Never));
    assert!(guide.description().contains("workspace_artifact"));
    let text = run_tool(guide.as_ref(), "g", serde_json::json!({ "modules": ["catalog"] })).await.unwrap();
    for name in catalog_names() {
        assert!(text.contains(&format!("`{name}`")), "{name}");
    }
    assert!(text.contains("setState"));
    assert!(text.contains("64 KiB"));
    assert!(!contains_any_ci(
        &format!("{}\n{text}", guide.description()),
        &["render_ui", "render_artifact", "inline visual"]
    ));
    // The HTML-only modules teach render_artifact, which is not offered then.
    let err = run_tool(guide.as_ref(), "g2", serde_json::json!({ "modules": ["html"] })).await.unwrap_err();
    assert!(err.contains("must be one or more of: catalog."), "{err}");
}

/// ts: the system prompt points the model at the guide and keeps replies complete without visuals
#[test]
fn the_system_prompt_points_the_model_at_the_guide_and_keeps_replies_complete_without_visuals() {
    let extension = create_generative_ui_extension_runtime(default_opts());
    assert!(system_prompt(&extension).contains("visualize_guide"));
    assert!(system_prompt(&extension).to_lowercase().contains("takeaway"));
    let preferred = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        prefer_artifact_this_turn: true,
        ..default_opts()
    });
    assert!(preferred.turn_note.clone().unwrap_or_default().contains("/visualize"));
    assert_eq!(preferred.extension.system_prompt(), extension.extension.system_prompt());
}

/// ts: with the design canvas offered, mockups and pages go to design files rather than inline visuals
#[test]
fn with_the_design_canvas_offered_mockups_and_pages_go_to_design_files_rather_than_inline_visuals() {
    let steering = |rt: &GenerativeUiExtensionRuntime| -> (String, String) {
        (system_prompt(rt), tool_named(rt, "render_artifact").description().to_owned())
    };
    let (chat_prompt, chat_description) = steering(&create_generative_ui_extension_runtime(default_opts()));
    assert!(chat_prompt.contains("UI mockup"));
    assert!(chat_description.contains("UI mockups"));
    assert!(!contains_any_ci(&chat_prompt, &["design canvas"]));

    for prefer_artifact_this_turn in [false, true] {
        let runtime = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
            design_canvas: DesignCanvasState::On,
            prefer_artifact_this_turn,
            ..default_opts()
        });
        let (prompt, description) = steering(&runtime);
        // The /visualize note rides after the message; it counts as steering too.
        let prompt = format!("{prompt} {}", runtime.turn_note.clone().unwrap_or_default());
        for text in [&prompt, &description] {
            assert!(text.contains("live app routes or component cards"), "{text}");
            assert!(!text.contains("design/*.html"));
            assert!(contains_any_ci(text, &["design canvas"]));
        }
        // Mockups, screens and dashboards are only ever named as what does not belong inline.
        let inline_uses = without_sentences_naming(&prompt, "design canvas");
        assert!(!contains_any_ci(&inline_uses, &["mockup", "dashboard", "screen"]), "{inline_uses}");
        let described = without_clauses_naming(&description, "design canvas");
        assert!(!contains_any_ci(&described, &["mockup", "dashboard", "screen"]), "{described}");
    }
    assert!(!format!("{chat_prompt}{chat_description}").contains("design_mode"));
}

/// ts: while design mode can be asked for, whole pages and several directions go to design_mode
#[test]
fn while_design_mode_can_be_asked_for_whole_pages_and_several_directions_go_to_design_mode() {
    let steering = |design_canvas: DesignCanvasState| -> (String, String) {
        let rt =
            create_generative_ui_extension_runtime(GenerativeUiExtensionOptions { design_canvas, ..default_opts() });
        (system_prompt(&rt), tool_named(&rt, "render_artifact").description().to_owned())
    };
    // `designModeOffered: true` without the canvas.
    let (prompt, description) = steering(DesignCanvasState::Offered);
    for text in [&prompt, &description] {
        assert!(text.contains("design_mode"));
    }
    assert!(description.contains("app screens"));
    assert!(description.contains("several design directions"));
    assert!(in_one_clause(&prompt, &["screens, pages and directions", "design_mode"], &['.', ';']));
    assert!(!description.contains("UI mockups"));
    // Once the canvas is open, the visuals point to live app routes/component cards, not design/*.html or asking again.
    let (open_prompt, open_description) = steering(DesignCanvasState::On);
    assert!(!format!("{open_prompt}{open_description}").contains("design_mode"));
    assert!(open_prompt.contains("live app routes or component cards"));
    assert!(!format!("{open_prompt}{open_description}").contains("design/*.html"));
}

/// ts: one rule says where a visual goes, naming only the destinations this turn has tools for
#[test]
fn one_rule_says_where_a_visual_goes_naming_only_the_destinations_this_turn_has_tools_for() {
    let prompt = |opts: GenerativeUiExtensionOptions| system_prompt(&create_generative_ui_extension_runtime(opts));
    let rule = |text: &str| -> String {
        text.find("Where a visual goes:")
            .map(|at| text[at..].split('\n').next().unwrap_or("").to_owned())
            .unwrap_or_default()
    };

    // Inline visuals alone leave nothing to choose between.
    assert_eq!(rule(&prompt(default_opts())), "");

    // In design mode, a dashboard the person will check daily still goes to Artifacts, screens go on the canvas and
    // pictures come from the image tools.
    let design_mode = rule(&prompt(GenerativeUiExtensionOptions {
        design_canvas: DesignCanvasState::On,
        workspace_artifacts: true,
        images: true,
        ..default_opts()
    }));
    assert!(in_one_clause(
        &design_mode,
        &["dashboard they check daily", "workspace_artifact", "even in design mode"],
        &[';']
    ));
    assert!(in_one_clause(&design_mode, &["screens", "design canvas as live app routes or component cards"], &[';']));
    assert!(!design_mode.contains("design/*.html"));
    assert!(design_mode.contains("generate_image"));
    assert!(!design_mode.contains("design_mode"));

    // A destination without its tool is never named.
    let chat_with_artifacts =
        rule(&prompt(GenerativeUiExtensionOptions { workspace_artifacts: true, ..default_opts() }));
    assert!(chat_with_artifacts.contains("workspace_artifact"));
    for absent in ["design canvas", "design_mode", "generate_image"] {
        assert!(!chat_with_artifacts.contains(absent), "{absent}");
    }
    // A turn that cannot use design mode is not told about it at all.
    assert!(!chat_with_artifacts.contains("design mode"));
    assert!(
        rule(&prompt(GenerativeUiExtensionOptions {
            workspace_artifacts: true,
            design_canvas: DesignCanvasState::Offered,
            ..default_opts()
        }))
        .contains("workspace_artifact), even in design mode")
    );
    // A paired-device turn keeps the same system prompt so the chat's cached
    // prefix holds; workspace_artifact calls are refused at call time.
    assert_eq!(
        prompt(GenerativeUiExtensionOptions { workspace_artifacts: true, remote_audience: true, ..default_opts() }),
        prompt(GenerativeUiExtensionOptions { workspace_artifacts: true, ..default_opts() })
    );
}

/// ts: render_artifact takes a column or wide layout and hands it to the host
#[tokio::test]
async fn render_artifact_takes_a_column_or_wide_layout_and_hands_it_to_the_host() {
    let seen: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&seen);
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        artifact_namespace: "gen-layout".to_owned(),
        on_artifact: Arc::new(move |_, _, _, layout| {
            cb.lock().unwrap().push(layout_name(layout));
            Ok(true)
        }),
        ..default_opts()
    });
    let tool = first_tool(&rt);
    run_tool(tool.as_ref(), "call-1", serde_json::json!({ "title": "Board", "html": "<p>a</p>", "layout": "wide" }))
        .await
        .unwrap();
    run_tool(tool.as_ref(), "call-2", serde_json::json!({ "title": "Card", "html": "<p>b</p>" })).await.unwrap();
    run_tool(tool.as_ref(), "call-3", serde_json::json!({ "title": "Card", "html": "<p>c</p>", "layout": "column" }))
        .await
        .unwrap();
    let err =
        run_tool(tool.as_ref(), "call-4", serde_json::json!({ "title": "X", "html": "<p>d</p>", "layout": "huge" }))
            .await
            .unwrap_err();
    assert!(err.to_lowercase().contains("layout"));
    assert_eq!(*seen.lock().unwrap(), vec!["wide", "column", "column"]);
}

/// ts: generative UI enablement matches the display_image chat gate
#[test]
fn generative_ui_enablement_matches_the_display_image_chat_gate() {
    let base = GenerativeUiExtensionScope {
        usage_source: Some("chat".to_owned()),
        assistant_mode: false,
        workspace_root: Some("/tmp/ws".into()),
        permission: "ask".to_owned(),
        excluded: false,
        ..Default::default()
    };
    assert!(should_enable_generative_ui_extension(&base));
    assert!(!should_enable_generative_ui_extension(&GenerativeUiExtensionScope {
        interaction_surface: Some("telegram".to_owned()),
        ..base.clone()
    }));
    assert!(!should_enable_generative_ui_extension(&GenerativeUiExtensionScope { assistant_mode: true, ..base }));
}

/// ts: render_artifact emits metadata only and never returns HTML to the model
#[tokio::test]
async fn render_artifact_emits_metadata_only_and_never_returns_html_to_the_model() {
    let root = workspace();
    let artifacts: Arc<Mutex<Vec<(ChatHtmlArtifact, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&artifacts);
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: Some(root.path().to_path_buf()),
        on_artifact: Arc::new(move |artifact, html, _, _| {
            cb.lock().unwrap().push((artifact, html));
            Ok(true)
        }),
        ..default_opts()
    });
    let tool = first_tool(&rt);
    assert_eq!(rt.extension.id(), GENERATIVE_UI_EXTENSION_ID);
    assert_eq!(tool.name(), GENERATIVE_UI_TOOL_NAME);
    assert_eq!(tool.replay(), Some(ReplayPolicy::Never));
    let html = "<h1>Chart</h1><canvas id=\"c\"></canvas>";
    let result = exec_with(
        tool.as_ref(),
        "call-1",
        serde_json::json!({ "title": "Chart", "html": html }),
        CancelSignal::default(),
    )
    .await
    .unwrap();
    assert!(matches!(result.content.first(), Some(aiden_pi_ai::Content::Text(_))));
    assert!(!text_of(&result).contains("<canvas"));
    let artifacts = artifacts.lock().unwrap();
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].0.title, "Chart");
    assert_eq!(artifacts[0].1, html);
}

/// ts: render_artifact rejects path escapes, oversize HTML, and cancelled work
#[tokio::test]
async fn render_artifact_rejects_path_escapes_oversize_html_and_cancelled_work() {
    let root = workspace();
    let emitted = Arc::new(Mutex::new(0usize));
    let cb = Arc::clone(&emitted);
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: Some(root.path().to_path_buf()),
        on_artifact: Arc::new(move |_, _, _, _| {
            *cb.lock().unwrap() += 1;
            Ok(true)
        }),
        ..default_opts()
    });
    let tool = first_tool(&rt);
    let rejects = |call: &'static str, args: serde_json::Value, cancel: CancelSignal| {
        let tool = Arc::clone(&tool);
        async move { exec_with(tool.as_ref(), call, args, cancel).await.map(|r| text_of(&r)).unwrap_err().to_lowercase() }
    };
    assert!(
        rejects("abs", serde_json::json!({ "title": "X", "path": "/tmp/x.html" }), CancelSignal::default())
            .await
            .contains("relative")
    );
    assert!(
        rejects("esc", serde_json::json!({ "title": "X", "path": "../x.html" }), CancelSignal::default())
            .await
            .contains("outside")
    );
    assert!(
        rejects(
            "both",
            serde_json::json!({ "title": "X", "html": "<p>a</p>", "path": "a.html" }),
            CancelSignal::default()
        )
        .await
        .contains("exactly one")
    );
    let huge = format!("<p>{}</p>", "n".repeat(512 * 1024));
    assert!(
        rejects("huge", serde_json::json!({ "title": "X", "html": huge }), CancelSignal::default())
            .await
            .contains("exceeds")
    );
    // The body the preview would cut out of this document links to javascript:, though a <textarea> hides it as written.
    let hidden = r#"<textarea><body><a href="javascript:alert(1)">x</a></body></textarea>"#;
    assert!(
        rejects("hidden", serde_json::json!({ "title": "X", "html": hidden }), CancelSignal::default())
            .await
            .contains("javascript:")
    );
    let abort = CancelSignal::new();
    abort.cancel();
    assert!(
        rejects("cancel", serde_json::json!({ "title": "X", "html": "<p>ok</p>" }), abort).await.contains("cancelled")
    );
    assert_eq!(*emitted.lock().unwrap(), 0);
}

/// ts: same-generation title replaces the previous staged artifact
#[tokio::test]
async fn same_generation_title_replaces_the_previous_staged_artifact() {
    let root = workspace();
    let artifacts: Arc<Mutex<Vec<ChatHtmlArtifact>>> = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&artifacts);
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: Some(root.path().to_path_buf()),
        artifact_namespace: "gen-1".to_owned(),
        on_artifact: Arc::new(move |artifact, _, _, _| {
            cb.lock().unwrap().push(artifact);
            Ok(true)
        }),
        ..default_opts()
    });
    let tool = first_tool(&rt);
    let first =
        run_tool(tool.as_ref(), "call-a", serde_json::json!({ "title": "Chart", "html": "<p>aaa</p>" })).await.unwrap();
    let second =
        run_tool(tool.as_ref(), "call-b", serde_json::json!({ "title": "Chart", "html": "<p>bbb</p>" })).await.unwrap();
    assert!(first.starts_with("Rendered artifact \"Chart\""), "{first}");
    assert!(
        second.contains("Replaced the artifact \"Chart\" in place"),
        "Aiden hears that the redraw replaced the first"
    );
    let artifacts = artifacts.lock().unwrap();
    assert_eq!(artifacts.len(), 2);
    assert_eq!(artifacts[0].media_id, artifacts[1].media_id);
    assert_eq!(artifacts[0].size, artifacts[1].size);
    assert_ne!(artifacts[0].id, artifacts[1].id);
}

/// ts: a same-title replace the host does not show is not reported as rendered, and the shown version still counts
#[tokio::test]
async fn a_same_title_replace_the_host_does_not_show_is_not_reported_as_rendered_and_the_shown_version_still_counts() {
    let root = workspace();
    let show = Arc::new(AtomicBool::new(true));
    let flag = Arc::clone(&show);
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: Some(root.path().to_path_buf()),
        artifact_namespace: "gen-1".to_owned(),
        on_artifact: Arc::new(move |_, _, _, _| Ok(flag.load(Ordering::SeqCst))),
        ..default_opts()
    });
    let tool = first_tool(&rt);
    run_tool(tool.as_ref(), "call-a", serde_json::json!({ "title": "Chart", "html": "<p>aaa</p>" })).await.unwrap();
    show.store(false, Ordering::SeqCst);
    let hidden =
        run_tool(tool.as_ref(), "call-b", serde_json::json!({ "title": "Chart", "html": "<p>bbb</p>" })).await.unwrap();
    assert!(!hidden.contains("Rendered") && !hidden.contains("Replaced"), "{hidden}");
    assert!(
        in_one_clause(
            &hidden,
            &["could not show this version of the artifact \"Chart\"", "still sees the version rendered earlier"],
            &[]
        ),
        "{hidden}"
    );
    show.store(true, Ordering::SeqCst);
    let shown =
        run_tool(tool.as_ref(), "call-c", serde_json::json!({ "title": "Chart", "html": "<p>ccc</p>" })).await.unwrap();
    assert!(shown.contains("Replaced the artifact \"Chart\" in place"), "{shown}");
}

/// ts: onArtifact receives the producing toolCallId and replaces keep the first call
#[tokio::test]
async fn on_artifact_receives_the_producing_tool_call_id_and_replaces_keep_the_first_call() {
    let root = workspace();
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&seen);
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: Some(root.path().to_path_buf()),
        artifact_namespace: "gen-call".to_owned(),
        on_artifact: Arc::new(move |_, _, tool_call_id, _| {
            cb.lock().unwrap().push(tool_call_id);
            Ok(true)
        }),
        ..default_opts()
    });
    let tool = first_tool(&rt);
    run_tool(tool.as_ref(), "call-first", serde_json::json!({ "title": "Chart", "html": "<p>a</p>" })).await.unwrap();
    run_tool(tool.as_ref(), "call-second", serde_json::json!({ "title": "Chart", "html": "<p>b</p>" })).await.unwrap();
    run_tool(tool.as_ref(), "call-other", serde_json::json!({ "title": "Other", "html": "<p>c</p>" })).await.unwrap();
    assert_eq!(*seen.lock().unwrap(), vec!["call-first", "call-first", "call-other"]);
}

/// ts: render_artifact refuses intermediate directory symlinks
#[cfg(unix)]
#[tokio::test]
async fn render_artifact_refuses_intermediate_directory_symlinks() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let root = workspace();
    let outside = workspace();
    std::fs::write(outside.path().join("secret.html"), "<p>secret</p>").unwrap();
    std::fs::create_dir(root.path().join("plots")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("plots").join("leak")).unwrap();
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: Some(root.path().to_path_buf()),
        ..default_opts()
    });
    let tool = first_tool(&rt);
    let path = Path::new("plots").join("leak").join("secret.html");
    let err =
        run_tool(tool.as_ref(), "symlink", serde_json::json!({ "title": "Leak", "path": path.to_str().unwrap() }))
            .await
            .unwrap_err();
    assert!(err.to_lowercase().contains("could not be read safely"), "{err}");
}

/// ts: render_artifact reads nested HTML through a canonicalized root alias
#[cfg(unix)]
#[tokio::test]
async fn render_artifact_reads_nested_html_through_a_canonicalized_root_alias() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let root = workspace();
    let alias_parent = workspace();
    let alias = alias_parent.path().join("workspace-link");
    std::fs::create_dir(root.path().join("plots")).unwrap();
    std::fs::write(root.path().join("plots").join("chart.html"), "<p>workspace chart</p>").unwrap();
    std::os::unix::fs::symlink(root.path(), &alias).unwrap();
    let bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&bodies);
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        workspace_root: Some(alias),
        on_artifact: Arc::new(move |_, html, _, _| {
            cb.lock().unwrap().push(html);
            Ok(true)
        }),
        ..default_opts()
    });
    let tool = first_tool(&rt);
    let path = Path::new("plots").join("chart.html");
    run_tool(tool.as_ref(), "root-alias", serde_json::json!({ "title": "Chart", "path": path.to_str().unwrap() }))
        .await
        .unwrap();
    assert_eq!(*bodies.lock().unwrap(), vec!["<p>workspace chart</p>".to_owned()]);
}

// --- Script check (TS: generative-ui-script-check.ts, compiled with node:vm; here oxc parses) ---

/// The text between `start` and the next `end` after it, as the TS tests capture with a regex.
fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = text.find(start)? + start.len();
    let to = text[from..].find(end)? + from;
    Some(&text[from..to])
}

fn script_check_runtime(namespace: &str) -> (GenerativeUiExtensionRuntime, Arc<Mutex<Vec<String>>>) {
    let shown = Arc::new(Mutex::new(Vec::new()));
    let cb = Arc::clone(&shown);
    let rt = create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
        artifact_namespace: namespace.to_owned(),
        on_artifact: Arc::new(move |_, html, _, _| {
            cb.lock().unwrap().push(html);
            Ok(true)
        }),
        ..default_opts()
    });
    (rt, shown)
}

/// ts: render_artifact shows a visual whose script will not compile and says which line stops it
#[tokio::test]
async fn render_artifact_shows_a_visual_whose_script_will_not_compile_and_says_which_line_stops_it() {
    let (rt, shown) = script_check_runtime("gen-scripts");
    let tool = first_tool(&rt);
    let broken = [
        "<h1>Growth</h1>",
        "<canvas id=\"c\"></canvas>",
        "<script>",
        "const data = [1, 2, 3];",
        "draw(data;",
        "</script>",
        "<script type=\"application/json\">{not js</script>",
        "<template><script>also not run (</script></template>",
        "<script>window.ok = true;</script>",
    ]
    .join("\n");
    let result =
        run_tool(tool.as_ref(), "call-1", serde_json::json!({ "title": "Growth", "html": broken })).await.unwrap();
    // The visual is still shown; the model learns what stops and where.
    assert_eq!(*shown.lock().unwrap(), vec![broken.clone()]);
    assert!(result.contains("Script check: 1 problem found. The visual is shown as written."), "{result}");
    let finding = between(
        &result,
        "The script starting on line 3 will not run: ",
        ". The reader sees the visual without anything that script draws",
    )
    .unwrap_or_else(|| panic!("{result}"));
    assert!(finding.ends_with(" (line 5)") && finding.len() > " (line 5)".len(), "{finding}");
    assert!(result.contains("call render_artifact again with the same title"), "{result}");

    let clean = run_tool(
        tool.as_ref(),
        "call-2",
        serde_json::json!({ "title": "Fixed", "html": broken.replace("draw(data;", "draw(data);") }),
    )
    .await
    .unwrap();
    assert!(clean.contains("Script check: no problems found; all 2 inline scripts compile."), "{clean}");

    let plain =
        run_tool(tool.as_ref(), "call-3", serde_json::json!({ "title": "Plain", "html": "<p>No scripts here</p>" }))
            .await
            .unwrap();
    assert!(!plain.contains("Script check"), "{plain}");

    let module = run_tool(
        tool.as_ref(),
        "call-4",
        serde_json::json!({ "title": "Module", "html": "<script type=\"module\">import x from './x.js'</script>" }),
    )
    .await
    .unwrap();
    assert!(module.contains("Not checked: 1 module script (type=\"module\")."), "{module}");
    // Nothing was compiled, so the report does not claim that every script compiles.
    assert!(module.contains("Script check: no problems found; no inline script could be compiled here."), "{module}");
    assert!(!module.contains("compiles"), "{module}");
}

/// ts: a script in another language is not compiled as JavaScript, and one named JavaScript is
#[tokio::test]
async fn a_script_in_another_language_is_not_compiled_as_javascript_and_one_named_javascript_is() {
    let (rt, _) = script_check_runtime("gen-language");
    let tool = first_tool(&rt);
    let run = |html: &'static str| {
        let tool = Arc::clone(&tool);
        async move { run_tool(tool.as_ref(), "call", serde_json::json!({ "title": "Lang", "html": html })).await.unwrap() }
    };
    let vbscript = run(r#"<script language="vbscript">MsgBox "hi"</script>"#).await;
    assert!(!vbscript.contains("Script check"), "{vbscript}");
    let javascript = run(r#"<script language="JavaScript">draw(;</script>"#).await;
    assert!(javascript.contains("Script check: 1 problem found"), "{javascript}");
    // A type, even an empty one, wins over the language.
    let typed = run(r#"<script type="" language="vbscript">draw(;</script>"#).await;
    assert!(typed.contains("Script check: 1 problem found"), "{typed}");
}

/// ts: a JavaScript type with parameters is reported as a script that will not run, while padding and case still run
#[tokio::test]
async fn a_javascript_type_with_parameters_is_reported_as_a_script_that_will_not_run_while_padding_and_case_still_run()
{
    let (rt, _) = script_check_runtime("gen-type-params");
    let tool = first_tool(&rt);
    let run = |html: &'static str| {
        let tool = Arc::clone(&tool);
        async move { run_tool(tool.as_ref(), "call", serde_json::json!({ "title": "Types", "html": html })).await.unwrap() }
    };
    // Chromium runs neither of these, so the reader sees nothing they draw.
    let charset = run("<p>Chart</p>\n<script type=\"text/javascript; charset=utf-8\">draw();</script>").await;
    assert!(charset.contains("Script check: 1 problem found"), "{charset}");
    assert!(
        charset
            .contains(r#"The script on line 2 will not run: its type "text/javascript; charset=utf-8" has parameters"#),
        "{charset}"
    );
    let version = run(r#"<script type="application/javascript;version=1">draw();</script>"#).await;
    assert!(version.contains("Script check: 1 problem found"), "{version}");
    // A browser trims and lowercases the type before matching, so these run and are compiled.
    let padded = run(r#"<script type=" TEXT/JavaScript ">draw();</script>"#).await;
    assert!(padded.contains("Script check: no problems found; its inline script compiles."), "{padded}");
    // A data block whose type has parameters is still a data block.
    let data = run(r#"<script type="application/json; charset=utf-8">{"a": 1}</script>"#).await;
    assert!(!data.contains("Script check"), "{data}");
}

/// ts: a script error after a line or paragraph separator names the line an editor shows
#[tokio::test]
async fn a_script_error_after_a_line_or_paragraph_separator_names_the_line_an_editor_shows() {
    let (rt, _) = script_check_runtime("gen-separator");
    let tool = first_tool(&rt);
    // HTML counts only the newlines, so the error is on the visual's line 3; JavaScript also breaks at U+2028 and U+2029.
    let html = ["<p>Chart</p>", "<script>const label = 'a\u{2028}b\u{2029}c';", "draw(;</script>"].join("\n");
    let text = run_tool(tool.as_ref(), "call-1", serde_json::json!({ "title": "Sep", "html": html })).await.unwrap();
    let after = &text[text.find("The script starting on line 2 will not run: ").expect("finding")..];
    assert!(after.contains(" (line 3)."), "{text}");
}

/// ts: a script error inside an SVG is reported, and nothing the script says runs while it is checked
#[tokio::test]
async fn a_script_error_inside_an_svg_is_reported_and_nothing_the_script_says_runs_while_it_is_checked() {
    let (rt, _) = script_check_runtime("gen-svg");
    let tool = first_tool(&rt);
    // The Rust check only parses (oxc); there is no engine a script could run in.
    let html = r#"<svg viewBox="0 0 10 10"><script>globalThis.marker = 1;</script><script>let = = 2</script></svg>"#;
    let text = run_tool(tool.as_ref(), "call-1", serde_json::json!({ "title": "Dial", "html": html })).await.unwrap();
    assert!(text.contains("Script check: 1 problem found"), "{text}");
}

/// ts: a long script error is cut short without splitting a character
#[tokio::test]
async fn a_long_script_error_is_cut_short_without_splitting_a_character() {
    let (rt, _) = script_check_runtime("gen-long-error");
    let tool = first_tool(&rt);
    // V8 quotes the identifier, so the message is long and made of characters two code units wide.
    let html = format!("<script>let a = 1 a{}</script>", "𝑥".repeat(150));
    let text = run_tool(tool.as_ref(), "call-1", serde_json::json!({ "title": "Long", "html": html })).await.unwrap();
    let message = between(&text, "will not run: ", " (line 1)").unwrap_or_default();
    let body = message.strip_prefix("Unexpected identifier 'a").unwrap_or_else(|| panic!("{message}"));
    let body = body.strip_suffix('…').unwrap_or_else(|| panic!("{message}"));
    assert!(!body.is_empty() && body.chars().all(|c| c == '𝑥'), "{message}");
    assert!(message.encode_utf16().count() <= 200, "{message}");
}
