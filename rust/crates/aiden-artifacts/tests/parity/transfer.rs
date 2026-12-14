//! port-of: main/services/workspace-artifacts/transfer.test.ts

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_agent_core::{CancelSignal, ToolUpdates};
use aiden_artifacts::file_policy::{RegularFileError, read_regular_file};
use aiden_artifacts::store::{WorkspaceArtifactStore, WorkspaceArtifactStoreOptions, WorkspaceArtifactWriteOptions};
use aiden_artifacts::tool::{WorkspaceArtifactToolOptions, create_workspace_artifact_tool};
use aiden_artifacts::transfer::{
    WorkspaceArtifactImports, parse_workspace_artifact_page_file, parse_workspace_artifact_page_file_text,
    workspace_artifact_page_file, workspace_artifact_page_file_name,
};
use aiden_artifacts::types::{
    WORKSPACE_ARTIFACT_LIMITS, WorkspaceArtifactActionV1, WorkspaceArtifactParamType, WorkspaceArtifactParamV1,
    WorkspaceArtifactPermission, WorkspaceArtifactRefreshV1, WorkspaceArtifactV1, resolve_workspace_artifact_command,
    workspace_artifact_action_problem, workspace_artifact_command_list,
};
use aiden_genui_core::aiden_ui::{AIDEN_UI_CATALOG_VERSION, ChatUiVisualV1, CompileAumOptions, compile_aum};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use tempfile::TempDir;

fn page_file(overrides: Value, visual_overrides: Value) -> Value {
    let compiled = compile_aum(
        r#"<Visual title="Open PRs"><Each in={$pulls} as="pr"><Button action={run("merge", $pr.number)}>Merge</Button></Each></Visual>"#,
        CompileAumOptions { artifact_actions: true, ..Default::default() },
    );
    let mut vis = json!({
        "catalogVersion": AIDEN_UI_CATALOG_VERSION,
        "tree": compiled.tree,
        "fallbackText": compiled.fallback_text,
    });
    if let (Some(vobj), Some(ov)) = (vis.as_object_mut(), visual_overrides.as_object()) {
        for (k, v) in ov {
            vobj.insert(k.clone(), v.clone());
        }
    }
    let mut doc = json!({
        "format": "aiden-artifact-page",
        "version": 1,
        "title": "Open PRs",
        "visual": vis,
        "sources": [{ "name": "pulls", "kind": "shell", "command": "gh pr list --json number", "parse": "json" }],
        "actions": [{
            "name": "merge",
            "label": "Merge pull request",
            "command": "gh pr merge {{number}} --squash",
            "params": [{ "name": "number", "type": "number" }]
        }],
        "refresh": { "onOpen": true }
    });
    if let (Some(dobj), Some(ov)) = (doc.as_object_mut(), overrides.as_object()) {
        for (k, v) in ov {
            dobj.insert(k.clone(), v.clone());
        }
    }
    doc
}

async fn round_trip(
    args: Value,
    saved_state: Option<IndexMap<String, Value>>,
) -> (WorkspaceArtifactV1, Value, WorkspaceArtifactV1) {
    let dir = TempDir::new().expect("tempdir");
    let mut opts1 = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
    opts1.new_id = Arc::new(|| "art1".to_owned());
    let made = WorkspaceArtifactStore::new(opts1);
    let tool = create_workspace_artifact_tool(WorkspaceArtifactToolOptions::new(
        "ws1",
        "chat-1",
        WorkspaceArtifactPermission::Full,
        true,
        made.clone(),
        Arc::new(|_| {}),
    ));
    let mut params_map = args.as_object().cloned().unwrap_or_default();
    params_map.insert("operation".to_owned(), Value::from("create"));
    let aiden_val = aiden_json::Value::from(Value::Object(params_map));
    let aiden_obj = aiden_val.as_object().cloned().unwrap_or_default();
    tool.execute("call-1", aiden_obj, CancelSignal::new(), ToolUpdates::new()).await.expect("create");
    if let Some(st) = saved_state {
        made.save_state("ws1", "art1", 1, st).await.expect("save state");
    }
    let original = made.get("ws1", "art1").await.expect("get").expect("exists").artifact;
    let file_val = serde_json::to_value(workspace_artifact_page_file(&original)).expect("to_value");
    let text = format!("{}\n", serde_json::to_string_pretty(&file_val).expect("pretty"));
    let imported = parse_workspace_artifact_page_file_text(&text).expect("import");
    let mut opts2 = WorkspaceArtifactStoreOptions::new(dir.path().join("other"));
    opts2.new_id = Arc::new(|| "art9".to_owned());
    let into = WorkspaceArtifactStore::new(opts2);
    let saved = into
        .create("ws2", imported, WorkspaceArtifactWriteOptions { unique_title: true, ..Default::default() })
        .await
        .expect("save imported");
    (original, file_val, saved)
}

/// ts: a page file reads back as the page it describes
#[test]
fn a_page_file_reads_back_as_the_page_it_describes() {
    let content = parse_workspace_artifact_page_file(&page_file(
        json!({ "description": "Pull requests waiting on review" }),
        json!({}),
    ))
    .expect("parse");
    assert_eq!(content.title, "Open PRs");
    assert_eq!(content.description.as_deref(), Some("Pull requests waiting on review"));
    assert_eq!(content.visual.tree.t, "Visual");
    assert_eq!(content.actions.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["merge"]);
    assert_eq!(content.refresh, WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: None });
    let stateful = parse_workspace_artifact_page_file(&page_file(json!({}), json!({ "state": { "tab": "all" } })))
        .expect("stateful");
    let expected: IndexMap<String, Value> = [("tab".to_owned(), json!("all"))].into_iter().collect();
    assert_eq!(stateful.visual.state, Some(expected.clone()));
    assert_eq!(stateful.initial_state, Some(expected));
}

/// ts: a stateful page exports the state its markup declared, not what the person saved
#[tokio::test]
async fn a_stateful_page_exports_the_state_its_markup_declared_not_what_the_person_saved() {
    let markup = r#"<Visual title="Plan" state={{plan: "team", note: ""}}>
  <Tabs bind="plan" label="Plan" options={[{value:"solo",label:"Solo"},{value:"team",label:"Team"}]} />
  <TextInput bind="note" label="Note" />
  <Button action={setState("plan", "solo")}>Solo</Button>
</Visual>"#;
    let saved_state: IndexMap<String, Value> =
        [("plan".to_owned(), json!("solo")), ("note".to_owned(), json!("private"))].into_iter().collect();
    let (original, file, saved) =
        round_trip(json!({ "title": "Plan", "markup": markup }), Some(saved_state.clone())).await;
    assert_eq!(original.visual.state, Some(saved_state));
    assert_eq!(file["visual"]["state"], json!({ "plan": "team", "note": "" }));
    assert!(!serde_json::to_string(&file).unwrap_or_default().contains("private"));
    let expected: IndexMap<String, Value> =
        [("plan".to_owned(), json!("team")), ("note".to_owned(), json!(""))].into_iter().collect();
    assert_eq!(saved.visual.state, Some(expected.clone()));
    assert_eq!(saved.initial_state, Some(expected));
    assert_eq!(saved.visual.tree, original.visual.tree);
    assert_eq!(saved.visual.fallback_text, original.visual.fallback_text);
}

/// ts: a wide page with inline data comes back wide with the same data
#[tokio::test]
async fn a_wide_page_with_inline_data_comes_back_wide_with_the_same_data() {
    let markup = r#"<Visual title="Weekly users">
  <Data name="weeks">[{"week": "W1", "users": 1180}, {"week": "W2", "users": 1240}]</Data>
  <Chart kind="bar" data={$weeks} x="week" y="users" />
</Visual>"#;
    let (original, file, saved) =
        round_trip(json!({ "title": "Weekly users", "markup": markup, "layout": "wide" }), None).await;
    assert_eq!(original.visual.layout.as_deref(), Some("wide"));
    assert!(file["visual"].get("state").is_none());
    assert_eq!(saved.visual.layout.as_deref(), Some("wide"));
    let orig_data: Value = serde_json::from_str(original.visual.data_json.as_deref().unwrap()).unwrap();
    let saved_data: Value = serde_json::from_str(saved.visual.data_json.as_deref().unwrap()).unwrap();
    assert_eq!(saved_data, orig_data);
    assert_eq!(saved_data["weeks"][1], json!({ "week": "W2", "users": 1240 }));
    assert_eq!(saved.initial_state, None);
}

/// ts: a page saved before its declared state was kept apart exports no state
#[test]
fn a_page_saved_before_its_declared_state_was_kept_apart_exports_no_state() {
    let compiled = compile_aum(r#"<Visual title="Old"><Text>Hi</Text></Visual>"#, CompileAumOptions::default());
    let state: IndexMap<String, Value> = [("typed".to_owned(), json!("by the person"))].into_iter().collect();
    let file = workspace_artifact_page_file(&WorkspaceArtifactV1 {
        version: 1,
        id: "art1".to_owned(),
        workspace_id: "ws1".to_owned(),
        description: None,
        visual: ChatUiVisualV1 {
            version: 1,
            kind: "ui".to_owned(),
            id: "art1".to_owned(),
            tool_call_id: None,
            title: "Old".to_owned(),
            catalog_version: AIDEN_UI_CATALOG_VERSION,
            tree: compiled.tree.unwrap(),
            data_json: None,
            state: Some(state),
            fallback_text: compiled.fallback_text,
            layout: None,
        },
        markup: None,
        markup_dropped: None,
        initial_state: None,
        sources: vec![],
        actions: vec![],
        refresh: WorkspaceArtifactRefreshV1 { on_open: true, interval_seconds: None },
        approved_digest: None,
        created_by_chat_id: None,
        revision: 1,
        created_at: 1,
        updated_at: 1,
    });
    assert!(file.visual.state.is_none());
}

/// ts: an imported page is held to what the compiler enforces and keeps only known keys
#[test]
fn an_imported_page_is_held_to_what_the_compiler_enforces_and_keeps_only_known_keys() {
    let button = |action: Value| json!({ "t": "Button", "k": "0.0", "p": { "action": action }, "c": [{ "t": "#text", "k": "0.0.0", "s": "Go" }] });
    let tree = |child: Value| json!({ "t": "Visual", "k": "0", "c": [child] });
    let err1 = parse_workspace_artifact_page_file(&page_file(
        json!({}),
        json!({ "tree": tree(button(json!({ "act": "open", "url": { "op": "lit", "v": "javascript:alert(1)" } }))) }),
    ))
    .unwrap_err();
    assert!(err1.contains("can’t be imported: openUrl only accepts https"));
    let err2 = parse_workspace_artifact_page_file(&page_file(
        json!({}),
        json!({ "tree": tree(button(json!({ "act": "set", "key": "missing", "value": { "op": "lit", "v": 1 } }))) }),
    ))
    .unwrap_err();
    assert!(err2.contains("doesn’t declare"));
    let err3 = parse_workspace_artifact_page_file(&page_file(json!({}), json!({ "dataJson": "{nope" }))).unwrap_err();
    assert!(err3.contains("isn’t valid JSON"));

    let mut sneaky_tree = tree(button(json!({ "act": "copy", "text": { "op": "lit", "v": "x" }, "extra": 1 })));
    sneaky_tree.as_object_mut().unwrap().insert("sneaky".to_owned(), json!("<script>"));
    let kept = parse_workspace_artifact_page_file(&page_file(json!({}), json!({ "tree": sneaky_tree }))).expect("kept");
    assert_eq!(
        serde_json::to_value(&kept.visual.tree).unwrap(),
        json!({
            "t": "Visual",
            "k": "0",
            "c": [{ "t": "Button", "k": "0.0", "p": { "action": { "act": "copy", "text": { "op": "lit", "v": "x" } } }, "c": [{ "t": "#text", "k": "0.0.0", "s": "Go" }] }]
        })
    );
}

/// ts: a file of another format, version or kind is refused with the reason
#[test]
fn a_file_of_another_format_version_or_kind_is_refused_with_the_reason() {
    assert!(parse_workspace_artifact_page_file_text("not json").unwrap_err().contains("isn’t an Aiden page"));
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "format": "aiden-chat" }), json!({})))
            .unwrap_err()
            .contains("isn’t an Aiden page")
    );
    assert!(
        parse_workspace_artifact_page_file(&json!([page_file(json!({}), json!({}))]))
            .unwrap_err()
            .contains("isn’t an Aiden page")
    );
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "version": 2 }), json!({})))
            .unwrap_err()
            .contains("newer Aiden")
    );
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "version": "1" }), json!({})))
            .unwrap_err()
            .contains("version isn’t one Aiden can read")
    );
    assert!(
        parse_workspace_artifact_page_file(&page_file(
            json!({}),
            json!({ "catalogVersion": AIDEN_UI_CATALOG_VERSION + 1 })
        ))
        .unwrap_err()
        .contains("components this Aiden doesn’t have")
    );
}

/// ts: commands are held to the same rules as a page Aiden saves: a refused placeholder imports turned off
#[test]
fn commands_are_held_to_the_same_rules_as_a_page_aiden_saves_a_refused_placeholder_imports_turned_off() {
    let as_cmd =
        json!({ "name": "go", "label": "Go", "command": "{{tool}} --version", "params": [{ "name": "tool" }] });
    let quoted =
        json!({ "name": "say", "label": "Say", "command": "echo \"{{text}}\"", "params": [{ "name": "text" }] });
    let content = parse_workspace_artifact_page_file(&page_file(json!({ "actions": [as_cmd, quoted] }), json!({})))
        .expect("parse");
    assert_eq!(content.actions.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["go", "say"]);
    assert!(workspace_artifact_action_problem(&content.actions[0]).unwrap_or_default().contains("the command itself"));
    assert!(
        workspace_artifact_action_problem(&content.actions[1]).unwrap_or_default().contains("inside double quotes")
    );
    assert!(
        resolve_workspace_artifact_command(&content.actions[0], &[json!("rm")])
            .unwrap_err()
            .contains("Go is turned off")
    );
    assert!(
        resolve_workspace_artifact_command(&content.actions[1], &[json!("hi")])
            .unwrap_err()
            .contains("Say is turned off")
    );
    let labels: Vec<String> =
        workspace_artifact_command_list(&content.sources, &content.actions).into_iter().map(|e| e.label).collect();
    assert_eq!(
        labels,
        vec!["Source pulls", "Button “Go” (turned off: it won’t run)", "Button “Say” (turned off: it won’t run)"]
    );

    let unknown_param = json!([{ "name": "go", "label": "Go", "command": "gh pr view {{number}}", "params": [] }]);
    let err =
        parse_workspace_artifact_page_file(&page_file(json!({ "actions": unknown_param }), json!({}))).unwrap_err();
    assert!(err.contains("can’t be imported: actions[0]") && err.contains("not one of its params"));

    let hidden_label =
        json!([{ "name": "merge", "label": "Merge\u{202e}gnp.exe", "command": "gh pr merge", "params": [] }]);
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "actions": hidden_label }), json!({})))
            .unwrap_err()
            .contains("label")
    );

    let outside = json!([{ "name": "keys", "kind": "file", "file": "../.ssh/id_ed25519", "parse": "text" }]);
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "sources": outside }), json!({})))
            .unwrap_err()
            .contains("may not leave the workspace folder")
    );

    let secrets = json!([{ "name": "env", "kind": "file", "file": ".env", "parse": "text" }]);
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "sources": secrets }), json!({})))
            .unwrap_err()
            .contains("can’t be imported: Credential files")
    );
}

/// ts: a stored page with a turned-off action exports, and imports back with that action still turned off
#[tokio::test]
async fn a_stored_page_with_a_turned_off_action_exports_and_imports_back_with_that_action_still_turned_off() {
    let dir = TempDir::new().expect("tempdir");
    let mut opts = WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf());
    opts.new_id = Arc::new(|| "art1".to_owned());
    let made = WorkspaceArtifactStore::new(opts);
    let fetch = WorkspaceArtifactActionV1 {
        name: "fetch".to_owned(),
        label: "Fetch".to_owned(),
        command: "git fetch origin {{ref}}".to_owned(),
        params: vec![WorkspaceArtifactParamV1 {
            name: "ref".to_owned(),
            param_type: WorkspaceArtifactParamType::String,
        }],
    };
    let content =
        parse_workspace_artifact_page_file(&page_file(json!({ "sources": [], "actions": [fetch] }), json!({})))
            .expect("parse");
    made.create("ws1", content, Default::default()).await.expect("create");

    let file = dir.path().join("ws1.json");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    doc["artifacts"][0]["actions"].as_array_mut().unwrap().push(json!({
        "name": "probe",
        "label": "Probe",
        "command": "git fetch --upload-p {{ref}} .",
        "params": [{ "name": "ref", "type": "string" }]
    }));
    std::fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();

    let stored = WorkspaceArtifactStore::new(WorkspaceArtifactStoreOptions::new(dir.path().to_path_buf()))
        .get("ws1", "art1")
        .await
        .unwrap()
        .unwrap()
        .artifact;
    assert_eq!(stored.actions.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["fetch", "probe"]);

    let exported = format!("{}\n", serde_json::to_string_pretty(&workspace_artifact_page_file(&stored)).unwrap());
    let imported = parse_workspace_artifact_page_file_text(&exported).expect("import");
    let mut opts2 = WorkspaceArtifactStoreOptions::new(dir.path().join("other"));
    opts2.new_id = Arc::new(|| "art9".to_owned());
    let into = WorkspaceArtifactStore::new(opts2);
    let saved = into
        .create("ws2", imported, WorkspaceArtifactWriteOptions { unique_title: true, ..Default::default() })
        .await
        .expect("save");
    assert_eq!(saved.actions.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["fetch", "probe"]);
    assert_eq!(
        resolve_workspace_artifact_command(&saved.actions[0], &[json!("main")]).unwrap().preview(),
        "GIT_LITERAL_PATHSPECS=1 git fetch origin 'main'"
    );
    assert!(
        resolve_workspace_artifact_command(&saved.actions[1], &[json!("./x.sh")])
            .unwrap_err()
            .contains("Probe is turned off")
    );
    assert!(saved.approved_digest.is_none());
}

/// ts: more sources or actions than a page may have are refused
#[test]
fn more_sources_or_actions_than_a_page_may_have_are_refused() {
    let sources: Vec<Value> = (0..=WORKSPACE_ARTIFACT_LIMITS.sources)
        .map(|i| json!({ "name": format!("s{i}"), "kind": "shell", "command": "date", "parse": "text" }))
        .collect();
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "sources": sources }), json!({})))
            .unwrap_err()
            .contains("at most 8 sources")
    );
    let actions: Vec<Value> = (0..=WORKSPACE_ARTIFACT_LIMITS.actions)
        .map(|i| json!({ "name": format!("a{i}"), "label": "Go", "command": "date", "params": [] }))
        .collect();
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "actions": actions }), json!({})))
            .unwrap_err()
            .contains("at most 16 actions")
    );
}

/// ts: the page may use only Aiden's components and their own settings
#[test]
fn the_page_may_use_only_aiden_s_components_and_their_own_settings() {
    let base_tree = page_file(json!({}), json!({}))["visual"]["tree"].clone();
    let with_child = |extra: Value| {
        let mut obj: Map<String, Value> = base_tree.as_object().cloned().unwrap();
        obj.insert("c".to_owned(), Value::Array(vec![extra]));
        Value::Object(obj)
    };
    assert!(
        parse_workspace_artifact_page_file(&page_file(
            json!({}),
            json!({ "tree": with_child(json!({ "t": "Script", "k": "0.0" })) })
        ))
        .unwrap_err()
        .contains("uses <Script>, which isn’t one of Aiden’s components")
    );
    assert!(
        parse_workspace_artifact_page_file(&page_file(
            json!({}),
            json!({ "tree": with_child(json!({ "t": "Visual", "k": "0.0" })) })
        ))
        .unwrap_err()
        .contains("uses <Visual>, which isn’t one of Aiden’s components")
    );
    assert!(parse_workspace_artifact_page_file(&page_file(json!({}), json!({ "tree": with_child(json!({ "t": "Text", "k": "0.0", "p": { "onClick": { "op": "lit", "v": "x" } } })) }))).unwrap_err().contains("<Text> has a setting Aiden doesn’t know"));
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({}), json!({ "tree": { "t": "Stack", "k": "0" } })))
            .unwrap_err()
            .contains("must start with <Visual>")
    );
    let bad = parse_workspace_artifact_page_file(&page_file(
        json!({}),
        json!({ "tree": with_child(json!({ "t": "<img src=x>", "k": "0.0" })) }),
    ))
    .unwrap_err();
    assert!(bad.contains("uses a component") && !bad.contains("<img"));
}

/// ts: a title that breaks the title rules, or hides characters, is refused
#[test]
fn a_title_that_breaks_the_title_rules_or_hides_characters_is_refused() {
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "title": "" }), json!({})))
            .unwrap_err()
            .contains("title must be")
    );
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "title": "x".repeat(81) }), json!({})))
            .unwrap_err()
            .contains("title must be")
    );
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "title": "Open\nPRs" }), json!({})))
            .unwrap_err()
            .contains("title must be")
    );
    assert!(
        parse_workspace_artifact_page_file(&page_file(json!({ "title": "Open PRs\u{202e}" }), json!({})))
            .unwrap_err()
            .contains("title must be")
    );
    assert_eq!(
        parse_workspace_artifact_page_file(&page_file(json!({ "title": "  Open PRs  " }), json!({}))).unwrap().title,
        "Open PRs"
    );
}

/// ts: the suggested file name can't be hidden or reach another folder
#[test]
fn the_suggested_file_name_can_t_be_hidden_or_reach_another_folder() {
    assert_eq!(workspace_artifact_page_file_name("Open PRs"), "Open PRs.aiden-page.json");
    assert_eq!(workspace_artifact_page_file_name("../.ssh/config: a"), "ssh config a.aiden-page.json");
    assert_eq!(workspace_artifact_page_file_name("..."), "Aiden page.aiden-page.json");
}

/// ts: a title of 80 CJK characters suggests a name a file system can save
#[test]
fn a_title_of_80_cjk_characters_suggests_a_name_a_file_system_can_save() {
    let title = "进".repeat(WORKSPACE_ARTIFACT_LIMITS.title_chars);
    let name = workspace_artifact_page_file_name(&title);
    assert!(name.ends_with(".aiden-page.json"));
    assert!(name.starts_with('进'));
    assert!(name.len() <= 200, "{} bytes", name.len());
    let dir = TempDir::new().expect("tempdir");
    let target = dir.path().join(name.replace(".aiden-page.json", " 2.aiden-page.json"));
    std::fs::write(&target, "{}").expect("save");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// ts: an imported file is read through links, never from a FIFO, and only up to the cap
#[test]
fn an_imported_file_is_read_through_links_never_from_a_fifo_and_only_up_to_the_cap() {
    let dir = TempDir::new().expect("tempdir");
    let real = dir.path().join("page.aiden-page.json");
    std::fs::write(&real, r#"{"format":"aiden-artifact-page"}"#).unwrap();
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let bytes = read_regular_file(&link, 1024).expect("read through symlink");
    assert_eq!(String::from_utf8(bytes).unwrap(), r#"{"format":"aiden-artifact-page"}"#);

    assert_eq!(read_regular_file(&real, 8), Err(RegularFileError::TooLarge));

    let fifo = dir.path().join("pipe.json");
    let status = Command::new("mkfifo").arg(&fifo).status().expect("mkfifo");
    assert!(status.success());
    assert_eq!(read_regular_file(&fifo, 1024), Err(RegularFileError::Unreadable));
    assert_eq!(read_regular_file(dir.path(), 1024), Err(RegularFileError::Unreadable));
}

/// ts: only a few previews wait at once; the oldest goes first
#[test]
fn only_a_few_previews_wait_at_once_the_oldest_goes_first() {
    let next = Arc::new(AtomicUsize::new(0));
    let n_clone = Arc::clone(&next);
    let mut imports = WorkspaceArtifactImports::new(
        None,
        Some(Arc::new(move || format!("token-{:012}", n_clone.fetch_add(1, Ordering::SeqCst) + 1))),
        None,
    );
    let content = parse_workspace_artifact_page_file(&page_file(json!({}), json!({}))).expect("parse");
    let tokens: Vec<String> = (0..9).map(|_| imports.hold("ws1", "window-1", content.clone())).collect();
    assert!(imports.take("ws1", "window-1", &tokens[0]).unwrap_err().contains("no longer available"));
    assert_eq!(imports.take("ws1", "window-1", &tokens[8]).expect("take latest").title, "Open PRs");
}
