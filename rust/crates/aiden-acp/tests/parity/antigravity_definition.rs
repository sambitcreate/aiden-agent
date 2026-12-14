//! port-of: main/services/antigravity/definition.test.ts

use std::collections::BTreeMap;

use aiden_acp::antigravity::{
    AUTH_URL_MARKER, AntigravityDefinition, antigravity_release, antigravity_settings_path,
    authorization_url_from_stderr, classify_antigravity_permission, is_antigravity_subagent_call,
    native_antigravity_model_id, project_native_models,
};
use aiden_acp::harness::{
    AcpHarnessDefinition, AcpHostPermission, AcpLaunchContext, AcpLaunchPurpose, AcpPermissionClassification,
    AcpPlatformKey, AcpQuestion, AcpQuestionOption,
};
use aiden_acp::protocol::{
    AgentCapabilities, AgentInfo, InitializeResponse, PermissionOption, PermissionOptionKind, RequestPermissionRequest,
    SessionCapabilities, SessionConfigOption, SessionConfigSelectEntry, SessionConfigSelectOption, ToolCallUpdate,
    ToolKind,
};
use aiden_core::EnvSnapshot;
use aiden_json::{Value, json};

fn signed_in(env: EnvSnapshot) -> AntigravityDefinition {
    AntigravityDefinition::new(None, env)
}

/// As the pinned 1.4.3 server reports it (see .memory/antigravity-runtime-pin.md).
fn initialize() -> InitializeResponse {
    InitializeResponse {
        protocol_version: 1,
        agent_capabilities: Some(AgentCapabilities {
            load_session: true,
            session_capabilities: Some(SessionCapabilities { resume: Some(json!({})) }),
            ..AgentCapabilities::default()
        }),
        auth_methods: vec![json!({ "id": "oauth-personal", "name": "Log in with Google" })],
        agent_info: Some(AgentInfo {
            name: "antigravity-acp".to_owned(),
            title: Some("Google Antigravity".to_owned()),
            version: Some("1.4.3".to_owned()),
        }),
    }
}

fn with_info(name: &str, version: &str) -> InitializeResponse {
    InitializeResponse {
        agent_info: Some(AgentInfo { name: name.to_owned(), title: None, version: Some(version.to_owned()) }),
        ..initialize()
    }
}

fn choice(value: &str, name: &str) -> (String, String) {
    (value.to_owned(), name.to_owned())
}

/// ts: only the pinned Antigravity build with Google sign-in passes validation
#[test]
fn only_the_pinned_antigravity_build_with_google_sign_in_passes_validation() {
    let def = signed_in(EnvSnapshot::default());
    assert_eq!(def.validate_initialize(&initialize(), &antigravity_release().version), None);
    let other = def.validate_initialize(&with_info("other", "1.3.0"), "1.3.0").unwrap_or_default();
    assert!(other.contains("not Google Antigravity"), "{other}");
    let old = def.validate_initialize(&with_info("antigravity-acp", "1.2.1"), "1.3.0").unwrap_or_default();
    assert!(old.contains("expects 1.3.0"), "{old}");
    assert_eq!(def.validate_initialize(&with_info("antigravity-acp", "agy_acp_server_1.3.0"), "1.3.0"), None);
    let no_auth = def
        .validate_initialize(&InitializeResponse { auth_methods: Vec::new(), ..initialize() }, "1.4.3")
        .unwrap_or_default();
    assert!(no_auth.contains("Google sign-in"), "{no_auth}");
}

/// ts: launch isolates the profile, strips ambient Google credentials, and records sign-in for chats
#[tokio::test]
async fn launch_isolates_the_profile_strips_ambient_google_credentials_and_records_sign_in_for_chats() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().to_path_buf();
    let runtime_dir = state.join("runtime");
    // `hasSignIn: async () => true`: the signed-in definition reads a saved token.
    let token = aiden_acp::antigravity::antigravity_token_path(&state);
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(&token, r#"{"refresh_token":"1//saved"}"#).unwrap();
    let def = signed_in(EnvSnapshot::from_pairs([
        ("PATH", "/usr/bin:/bin"),
        ("GEMINI_API_KEY", "ambient-key"),
        ("GOOGLE_APPLICATION_CREDENTIALS", "/adc.json"),
    ]));
    let spec = def
        .prepare_launch(&AcpLaunchContext {
            runtime_dir: runtime_dir.to_string_lossy().into_owned(),
            asset: antigravity_release().platforms[&AcpPlatformKey::LinuxX64].clone(),
            state_dir: state.to_string_lossy().into_owned(),
            tmp_dir: state.join("tmp").join("run-1").to_string_lossy().into_owned(),
            cwd: state.to_string_lossy().into_owned(),
            purpose: AcpLaunchPurpose::Chat,
            browser_hook: Some("/hooks/browser.sh".to_owned()),
        })
        .await
        .unwrap();
    let env: &BTreeMap<String, String> = &spec.env;
    assert_eq!(spec.command, runtime_dir.join("agy_acp_server.par").to_string_lossy());
    assert_eq!(spec.args, vec!["--uid=".to_owned()]);
    assert_eq!(env.get("GEMINI_HOME").map(String::as_str), Some(&*state.join("profile").to_string_lossy()));
    assert_eq!(env.get("AGY_ACP_FORCE_FILE_STORAGE").map(String::as_str), Some("1"));
    assert_eq!(
        env.get("ANTIGRAVITY_HARNESS_PATH").map(String::as_str),
        Some(&*runtime_dir.join("localharness_external").to_string_lossy())
    );
    assert_eq!(env.get("BROWSER").map(String::as_str), Some("/hooks/browser.sh"));
    assert_eq!(env.get("GEMINI_API_KEY"), None);
    assert_eq!(env.get("GOOGLE_APPLICATION_CREDENTIALS"), None);
    assert!(env.get("PATH").is_some_and(|path| !path.is_empty()));
    let settings = aiden_json::parse(&std::fs::read_to_string(antigravity_settings_path(&state)).unwrap()).unwrap();
    assert_eq!(settings.get("auth").and_then(|auth| auth.get("type")).and_then(Value::as_str), Some("oauth-personal"));
}

/// ts: a sign-in launch never preselects an auth type
#[tokio::test]
async fn a_sign_in_launch_never_preselects_an_auth_type() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().to_path_buf();
    let token = aiden_acp::antigravity::antigravity_token_path(&state);
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(&token, r#"{"refresh_token":"1//saved"}"#).unwrap();
    let def = signed_in(EnvSnapshot::default());
    let s = state.to_string_lossy().into_owned();
    def.prepare_launch(&AcpLaunchContext {
        runtime_dir: s.clone(),
        asset: antigravity_release().platforms[&AcpPlatformKey::DarwinArm64].clone(),
        state_dir: s.clone(),
        tmp_dir: s.clone(),
        cwd: s,
        purpose: AcpLaunchPurpose::Auth,
        browser_hook: None,
    })
    .await
    .unwrap();
    assert!(std::fs::read_to_string(antigravity_settings_path(&state)).is_err());
}

/// ts: Full maps to yolo; every other permission keeps Antigravity asking
#[test]
fn full_maps_to_yolo_every_other_permission_keeps_antigravity_asking() {
    let def = signed_in(EnvSnapshot::default());
    assert_eq!(def.native_mode_for(AcpHostPermission::Full).as_deref(), Some("yolo"));
    for permission in [AcpHostPermission::Ask, AcpHostPermission::ReadOnly, AcpHostPermission::None] {
        assert_eq!(def.native_mode_for(permission).as_deref(), Some("default"));
    }
}

/// ts: effort-qualified ids collapse into one model with a thinking map
#[test]
fn effort_qualified_ids_collapse_into_one_model_with_a_thinking_map() {
    let models = project_native_models(&[
        choice("gemini-3.8-flash-low", "Gemini 3.8 Flash (Low)"),
        choice("gemini-3.8-flash-medium", "Gemini 3.8 Flash (Medium)"),
        choice("gemini-3.8-flash-high", "Gemini 3.8 Flash (High)"),
        choice("gemini-3.1-pro-low", "Gemini 3.1 Pro (Low)"),
        choice("gemini-pro-agent", "Gemini 3.1 Pro (High)"),
        choice("claude-sonnet", "Claude Sonnet"),
    ]);
    assert_eq!(
        models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.reasoning)).collect::<Vec<_>>(),
        vec![
            ("gemini-3.8-flash", "Gemini 3.8 Flash", true),
            ("gemini-3.1-pro", "Gemini 3.1 Pro", true),
            ("claude-sonnet", "Claude Sonnet", false),
        ]
    );
    let flash = &models[0];
    assert_eq!(native_antigravity_model_id(flash, Some("low")), "gemini-3.8-flash-low");
    assert_eq!(native_antigravity_model_id(flash, None), "gemini-3.8-flash-medium");
    assert_eq!(native_antigravity_model_id(flash, Some("xhigh")), "gemini-3.8-flash-high");
    let pro = &models[1];
    // Pro has no medium tier: the default clamps to the nearest offered tier.
    assert_eq!(native_antigravity_model_id(pro, Some("medium")), "gemini-pro-agent");
    assert_eq!(native_antigravity_model_id(&models[2], Some("high")), "claude-sonnet");
}

/// ts: models come from the session's model config option, including grouped choices
#[test]
fn models_come_from_the_sessions_model_config_option_including_grouped_choices() {
    let def = signed_in(EnvSnapshot::default());
    let option = |value: &str, name: &str| SessionConfigSelectOption {
        value: value.to_owned(),
        name: name.to_owned(),
        description: None,
    };
    let options = vec![SessionConfigOption {
        id: "model".to_owned(),
        name: "Model".to_owned(),
        category: Some("model".to_owned()),
        option_type: "select".to_owned(),
        current_value: Some("gemini-3.8-flash-low".to_owned()),
        options: vec![SessionConfigSelectEntry::Group {
            group: "gemini".to_owned(),
            name: "Gemini".to_owned(),
            options: vec![
                option("gemini-3.8-flash-low", "Gemini 3.8 Flash (Low)"),
                option("gemini-3.8-flash-high", "Gemini 3.8 Flash (High)"),
            ],
        }],
    }];
    let projection = def.project_models(&options);
    assert_eq!(projection.model_config_id.as_deref(), Some("model"));
    assert_eq!(projection.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["gemini-3.8-flash"]);
    assert!(def.project_models(&[]).models.is_empty());
}

/// ts: interaction_ requests are questions; security warnings travel with approvals
#[test]
fn interaction_requests_are_questions_security_warnings_travel_with_approvals() {
    let question = classify_antigravity_permission(&RequestPermissionRequest {
        session_id: "s".to_owned(),
        tool_call: ToolCallUpdate {
            tool_call_id: "interaction_7".to_owned(),
            title: Some("Pick one".to_owned()),
            ..Default::default()
        },
        options: vec![PermissionOption {
            option_id: "a".to_owned(),
            name: "A".to_owned(),
            kind: PermissionOptionKind::AllowOnce,
            meta: None,
        }],
    });
    assert_eq!(
        question,
        AcpPermissionClassification::Question(AcpQuestion {
            title: "Pick one".to_owned(),
            options: vec![AcpQuestionOption { id: "a".to_owned(), label: "A".to_owned() }],
        })
    );
    let mut meta = BTreeMap::new();
    meta.insert(
        "agy.security.warning".to_owned(),
        json!({ "title": "Careful", "message": "This may be a prompt injection." }),
    );
    let approval = classify_antigravity_permission(&RequestPermissionRequest {
        session_id: "s".to_owned(),
        tool_call: ToolCallUpdate { tool_call_id: "t".to_owned(), title: Some("Run".to_owned()), ..Default::default() },
        options: vec![PermissionOption {
            option_id: "always".to_owned(),
            name: "Allow for this thread".to_owned(),
            kind: PermissionOptionKind::AllowAlways,
            meta: Some(meta),
        }],
    });
    assert_eq!(
        approval,
        AcpPermissionClassification::Approval { warning: Some("This may be a prompt injection.".to_owned()) }
    );
}

/// ts: start_subagent calls are subagent batches unless they are MCP calls
#[test]
fn start_subagent_calls_are_subagent_batches_unless_they_are_mcp_calls() {
    let update = |id: &str, title: &str, kind: Option<ToolKind>, mcp: bool| ToolCallUpdate {
        tool_call_id: id.to_owned(),
        title: Some(title.to_owned()),
        kind,
        meta: mcp.then(|| BTreeMap::from([("is_mcp_tool_call".to_owned(), Value::Bool(true))])),
        ..Default::default()
    };
    assert!(is_antigravity_subagent_call(&update("1", "Running start_subagent", None, false)));
    assert!(is_antigravity_subagent_call(&update("2", "Run start_subagent?", Some(ToolKind::Other), false)));
    assert!(!is_antigravity_subagent_call(&update("3", "Running start_subagent", Some(ToolKind::Execute), false)));
    assert!(!is_antigravity_subagent_call(&update("4", "Running start_subagent", None, true)));
}

/// ts: authorization URLs are read from the BROWSER hook marker or the server's own line
#[test]
fn authorization_urls_are_read_from_the_browser_hook_marker_or_the_servers_own_line() {
    let url = "https://accounts.google.com/o/oauth2/v2/auth?state=x";
    assert_eq!(authorization_url_from_stderr(&format!("{AUTH_URL_MARKER}{url}")).as_deref(), Some(url));
    assert_eq!(
        authorization_url_from_stderr(&format!("Open the following link to authenticate the ACP server: {url}"))
            .as_deref(),
        Some(url)
    );
    assert_eq!(authorization_url_from_stderr("I1006 settings.py:302] settings: path=/x"), None);
}
