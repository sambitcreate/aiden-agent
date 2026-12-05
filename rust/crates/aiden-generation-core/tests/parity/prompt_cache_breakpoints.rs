//! port-of: main/services/prompt-cache-breakpoints.test.ts
//!
//! The TS tests capture the request body the real Pi Anthropic and Bedrock adapters build. The
//! Rust port has no Pi adapter yet (the provider crate owns it), so these tests build the same
//! payload shapes by hand: Pi's three Anthropic markers (one system block, the last tool, the
//! last user message), its OAuth Claude Code identity block, and its Bedrock system and
//! last-message `cachePoint`s, which it sets only for a caching Claude model or a forced cache.
//! The stable-head registry and its session cleanup replace Pi's module-global map.

use aiden_generation_core::prompt_cache::{
    CacheModel, MAX_ANTHROPIC_CACHE_BREAKPOINTS, MAX_BEDROCK_CACHE_POINTS, PayloadHook, PayloadModel,
    StableHeadRegistry, anthropic_cache_breakpoints, bedrock_cache_points, is_bedrock_claude_model,
    prompt_cache_payload_hook, stable_head_of, with_bedrock_tools_cache_point, with_stable_head_breakpoint,
};
use aiden_json::{Value, json};

const STABLE_HEAD: &str = "You are the fixture agent.\n\nFollow the fixture rules.";
const FROZEN_TAIL: &str = "<volatile_memory>fixture memory</volatile_memory>";
const TOOL_NAMES: [&str; 2] = ["read_fixture", "write_fixture"];
const BEDROCK_MODEL_ID: &str = "anthropic.claude-fixture-4-0-v1:0";
const OAUTH_IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

fn system_prompt() -> String {
    format!("{STABLE_HEAD}\n\n{FROZEN_TAIL}")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Retention {
    None,
    Short,
    Long,
}

/// The Anthropic Messages body Pi builds for the fixture context.
fn anthropic_body(system: &str, retention: Retention, oauth: bool) -> Value {
    let marker = match retention {
        Retention::None => None,
        Retention::Short => Some(json!({ "type": "ephemeral" })),
        Retention::Long => Some(json!({ "type": "ephemeral", "ttl": "1h" })),
    };
    let block = |text: &str| {
        let mut block = json!({ "type": "text", "text": text });
        if let (Some(marker), Some(object)) = (&marker, block.as_object_mut()) {
            object.insert("cache_control", marker.clone());
        }
        block
    };
    let mut system_blocks = Vec::new();
    if oauth {
        system_blocks.push(block(OAUTH_IDENTITY));
    }
    system_blocks.push(block(system));
    let mut tools: Vec<Value> = TOOL_NAMES
        .iter()
        .map(|name| json!({ "name": *name, "description": "A fixture tool.", "input_schema": { "type": "object", "properties": {} } }))
        .collect();
    if let (Some(marker), Some(last)) = (&marker, tools.last_mut().and_then(Value::as_object_mut)) {
        last.insert("cache_control", marker.clone());
    }
    json!({
        "model": "fixture-model",
        "messages": [{ "role": "user", "content": [block("Synthetic breakpoint check")] }],
        "system": system_blocks,
        "max_tokens": 8192,
        "stream": true,
        "tools": tools
    })
}

/// The body sent once the cache hook (and any caller hook) ran.
fn send(payload: Value, api: &str, model_id: &str, head: Option<&str>, host: Option<PayloadHook>) -> Value {
    let hook = prompt_cache_payload_hook(api, head.map(str::to_owned), host).unwrap();
    let model = PayloadModel { api: api.into(), id: model_id.into(), name: Some("Fixture".into()) };
    hook(&payload, &model).unwrap_or(payload)
}

fn sent_anthropic(
    registry: &StableHeadRegistry,
    chat_id: &str,
    system: &str,
    retention: Retention,
    oauth: bool,
) -> Value {
    send(
        anthropic_body(system, retention, oauth),
        "anthropic-messages",
        "fixture-model",
        registry.head_for(Some(chat_id)),
        None,
    )
}

fn system_blocks(body: &Value) -> &Vec<Value> {
    body.get("system").and_then(Value::as_array).unwrap()
}

fn text(block: &Value) -> &str {
    block.get("text").and_then(Value::as_str).unwrap()
}

/// The Bedrock Converse payload Pi builds: cachePoints only when the model caches.
fn bedrock_payload(retention: Retention, model_caches: bool) -> Value {
    let point = match retention {
        Retention::None => None,
        _ if !model_caches => None,
        Retention::Short => Some(json!({ "type": "default" })),
        Retention::Long => Some(json!({ "type": "default", "ttl": "ONE_HOUR" })),
    };
    let mut system = vec![json!({ "text": system_prompt() })];
    let mut content = vec![json!({ "text": "Synthetic breakpoint check" })];
    if let Some(point) = &point {
        system.push(json!({ "cachePoint": point.clone() }));
        content.push(json!({ "cachePoint": point.clone() }));
    }
    let tools: Vec<Value> = TOOL_NAMES
        .iter()
        .map(|name| json!({ "toolSpec": { "name": *name, "description": "A fixture tool.", "inputSchema": { "json": { "type": "object", "properties": {} } } } }))
        .collect();
    json!({
        "modelId": BEDROCK_MODEL_ID,
        "messages": [{ "role": "user", "content": content }],
        "system": system,
        "inferenceConfig": {},
        "toolConfig": { "tools": tools }
    })
}

fn sent_bedrock(retention: Retention, forced: bool, model_id: &str) -> Value {
    let claude = is_bedrock_claude_model(CacheModel { id: Some(model_id), name: Some("Fixture") });
    send(bedrock_payload(retention, claude || forced), "bedrock-converse-stream", model_id, None, None)
}

fn tools_of(payload: &Value) -> &Vec<Value> {
    payload.get("toolConfig").and_then(|config| config.get("tools")).and_then(Value::as_array).unwrap()
}

/// ts: stableHeadOf splits only a prompt that ends with its frozen-state tail
#[test]
fn stableheadof_splits_only_a_prompt_that_ends_with_its_frozen_state_tail() {
    assert_eq!(stable_head_of(&system_prompt(), FROZEN_TAIL).as_deref(), Some(STABLE_HEAD));
    assert_eq!(stable_head_of(STABLE_HEAD, ""), None, "no tail, no split");
    assert_eq!(
        stable_head_of(&format!("{}\n\nlater text", system_prompt()), FROZEN_TAIL),
        None,
        "the tail must be last"
    );
    assert_eq!(stable_head_of(&format!("\n\n{FROZEN_TAIL}"), FROZEN_TAIL), None, "a blank head is not a head");
}

/// ts: Anthropic: the stable head gets the fourth breakpoint and a tail change keeps it byte-identical
#[test]
fn anthropic_the_stable_head_gets_the_fourth_breakpoint_and_a_tail_change_keeps_it_byte_identical() {
    let mut registry = StableHeadRegistry::new();
    registry.remember("chat-head", Some(STABLE_HEAD));
    let body = sent_anthropic(&registry, "chat-head", &system_prompt(), Retention::Short, false);
    assert_eq!(anthropic_cache_breakpoints(&body), MAX_ANTHROPIC_CACHE_BREAKPOINTS);
    let [head, tail] = system_blocks(&body).as_slice() else { panic!("two system blocks") };
    assert_eq!(text(head), format!("{STABLE_HEAD}\n\n"), "the head keeps the blank line before the tail");
    assert!(head.get("cache_control").is_some(), "the stable head is a cache breakpoint");
    assert!(text(tail).starts_with(FROZEN_TAIL), "the frozen-state tail follows in its own block");
    assert!(tail.get("cache_control").is_some(), "the system prompt as a whole stays a breakpoint");
    let unsplit = sent_anthropic(&registry, "chat-head-unregistered", &system_prompt(), Retention::Short, false);
    assert_eq!(
        system_blocks(&body).iter().map(text).collect::<String>(),
        text(&system_blocks(&unsplit)[0]),
        "the model reads the same system text, byte for byte"
    );
    let tools = body.get("tools").and_then(Value::as_array).unwrap();
    assert!(tools.last().unwrap().get("cache_control").is_some(), "Pi's tool breakpoint is kept");

    let changed_prompt = format!("{STABLE_HEAD}\n\n<volatile_memory>new memory</volatile_memory>");
    let changed = sent_anthropic(&registry, "chat-head", &changed_prompt, Retention::Short, false);
    assert_eq!(changed.get("tools"), body.get("tools"));
    assert_eq!(&system_blocks(&changed)[0], head, "the cached prefix through the stable head is unchanged");
    assert_ne!(&system_blocks(&changed)[1], tail);
}

/// ts: Anthropic: nothing is added without a matching head, with caching off, or when four markers are already set
#[test]
fn anthropic_nothing_is_added_without_a_matching_head_with_caching_off_or_when_four_markers_are_already_set() {
    let mut registry = StableHeadRegistry::new();
    registry.remember("chat-mismatch", Some("A head the system prompt does not start with."));
    for chat_id in ["chat-unregistered", "chat-mismatch"] {
        let body = sent_anthropic(&registry, chat_id, &system_prompt(), Retention::Short, false);
        assert_eq!(system_blocks(&body).len(), 1, "{chat_id}");
        assert_eq!(anthropic_cache_breakpoints(&body), 3, "{chat_id}");
    }

    registry.remember("chat-off", Some(STABLE_HEAD));
    let off = sent_anthropic(&registry, "chat-off", &system_prompt(), Retention::None, false);
    assert_eq!(anthropic_cache_breakpoints(&off), 0);

    registry.remember("chat-oauth", Some(STABLE_HEAD));
    let oauth = sent_anthropic(&registry, "chat-oauth", &system_prompt(), Retention::Short, true);
    assert!(anthropic_cache_breakpoints(&oauth) <= MAX_ANTHROPIC_CACHE_BREAKPOINTS);
    assert!(!system_blocks(&oauth).iter().any(|block| text(block) == format!("{STABLE_HEAD}\n\n")));
}

/// ts: Anthropic: a payload that already holds four markers is left alone
#[test]
fn anthropic_a_payload_that_already_holds_four_markers_is_left_alone() {
    let marker = json!({ "type": "ephemeral" });
    let message = |text: &str| json!({ "role": "user", "content": [{ "type": "text", "text": text, "cache_control": marker.clone() }] });
    let full = json!({
        "system": [{ "type": "text", "text": system_prompt(), "cache_control": marker.clone() }],
        "tools": [{ "name": "read_fixture", "cache_control": marker.clone() }],
        "messages": [message("one"), message("two")]
    });
    assert_eq!(anthropic_cache_breakpoints(&full), MAX_ANTHROPIC_CACHE_BREAKPOINTS);
    assert_eq!(with_stable_head_breakpoint(&full, Some(STABLE_HEAD)), None);
    let mut three = full.clone();
    three.as_object_mut().unwrap().insert("messages", json!([message("two")]));
    let split = with_stable_head_breakpoint(&three, Some(STABLE_HEAD)).unwrap();
    assert_eq!(anthropic_cache_breakpoints(&split), MAX_ANTHROPIC_CACHE_BREAKPOINTS);
}

/// ts: a deleted chat's stable head is forgotten
#[test]
fn a_deleted_chat_s_stable_head_is_forgotten() {
    let mut registry = StableHeadRegistry::new();
    registry.remember("chat-deleted", Some(STABLE_HEAD));
    let before = sent_anthropic(&registry, "chat-deleted", &system_prompt(), Retention::Short, false);
    assert_eq!(anthropic_cache_breakpoints(&before), MAX_ANTHROPIC_CACHE_BREAKPOINTS);
    registry.cleanup(Some("chat-deleted"));
    let after = sent_anthropic(&registry, "chat-deleted", &system_prompt(), Retention::Short, false);
    assert_eq!(system_blocks(&after).len(), 1);
    assert_eq!(anthropic_cache_breakpoints(&after), 3);
}

/// ts: Anthropic: a caller's payload hook sees the final payload and its replacement wins
#[test]
fn anthropic_a_caller_s_payload_hook_sees_the_final_payload_and_its_replacement_wins() {
    let mut registry = StableHeadRegistry::new();
    registry.remember("chat-hook", Some(STABLE_HEAD));
    let seen = std::sync::Arc::new(std::sync::Mutex::new(None::<Value>));
    let sink = seen.clone();
    let host: PayloadHook = Box::new(move |payload, _model| {
        *sink.lock().unwrap() = Some(payload.clone());
        let mut replaced = payload.clone();
        replaced.as_object_mut()?.insert("metadata", json!({ "user_id": "fixture-hook" }));
        Some(replaced)
    });
    let body = send(
        anthropic_body(&system_prompt(), Retention::Short, false),
        "anthropic-messages",
        "fixture-model",
        registry.head_for(Some("chat-hook")),
        Some(host),
    );
    assert_eq!(anthropic_cache_breakpoints(seen.lock().unwrap().as_ref().unwrap()), MAX_ANTHROPIC_CACHE_BREAKPOINTS);
    assert_eq!(body.get("metadata"), Some(&json!({ "user_id": "fixture-hook" })));
    assert_eq!(text(&system_blocks(&body)[0]), format!("{STABLE_HEAD}\n\n"));
}

/// ts: Bedrock: a cachePoint follows the tools, with the system cachePoint's shape, and tools stay declared
#[test]
fn bedrock_a_cachepoint_follows_the_tools_with_the_system_cachepoint_s_shape_and_tools_stay_declared() {
    for retention in [Retention::Short, Retention::Long] {
        let payload = sent_bedrock(retention, false, BEDROCK_MODEL_ID);
        let tools = tools_of(&payload);
        let names: Vec<&str> = tools[..tools.len() - 1]
            .iter()
            .map(|tool| tool.get("toolSpec").and_then(|spec| spec.get("name")).and_then(Value::as_str).unwrap())
            .collect();
        assert_eq!(names, TOOL_NAMES);
        let system_point = system_blocks(&payload).iter().find_map(|block| block.get("cachePoint")).unwrap();
        assert_eq!(tools.last().unwrap(), &json!({ "cachePoint": system_point.clone() }));
        assert!(bedrock_cache_points(&payload) <= MAX_BEDROCK_CACHE_POINTS);
        assert_eq!(bedrock_cache_points(&payload), 3, "system, tools and the last user message");
    }
}

/// ts: Bedrock: no tools cachePoint when caching is off, the model does not cache, or it is not Claude
#[test]
fn bedrock_no_tools_cachepoint_when_caching_is_off_the_model_does_not_cache_or_it_is_not_claude() {
    let off = sent_bedrock(Retention::None, false, BEDROCK_MODEL_ID);
    assert_eq!(bedrock_cache_points(&off), 0);
    let nova = "amazon.nova-fixture-v1:0";
    let uncached = sent_bedrock(Retention::Short, false, nova);
    assert_eq!(bedrock_cache_points(&uncached), 0);
    assert_eq!(tools_of(&uncached).len(), TOOL_NAMES.len());

    let forced = sent_bedrock(Retention::Short, true, nova);
    assert_eq!(bedrock_cache_points(&forced), 2, "Pi's system and message cachePoints only");
    assert_eq!(tools_of(&forced).len(), TOOL_NAMES.len());
}

/// ts: Bedrock: a payload that already holds four cachePoints is left alone
#[test]
fn bedrock_a_payload_that_already_holds_four_cachepoints_is_left_alone() {
    let point = json!({ "type": "default" });
    let turn = |n: u32| json!({ "role": "user", "content": [{ "text": format!("turn {n}") }, { "cachePoint": point.clone() }] });
    let full = json!({
        "system": [{ "text": system_prompt() }, { "cachePoint": point.clone() }],
        "toolConfig": { "tools": [{ "toolSpec": { "name": "read_fixture" } }] },
        "messages": [turn(1), turn(2), turn(3)]
    });
    let model = CacheModel { id: Some(BEDROCK_MODEL_ID), name: Some("Fixture") };
    assert_eq!(bedrock_cache_points(&full), MAX_BEDROCK_CACHE_POINTS);
    assert_eq!(with_bedrock_tools_cache_point(&full, model), None);
    let mut three = full.clone();
    three.as_object_mut().unwrap().insert("messages", json!([turn(2), turn(3)]));
    let added = with_bedrock_tools_cache_point(&three, model).unwrap();
    assert_eq!(bedrock_cache_points(&added), MAX_BEDROCK_CACHE_POINTS);
}

/// ts: other APIs pass through without a payload hook
#[test]
fn other_apis_pass_through_without_a_payload_hook() {
    let host: PayloadHook = Box::new(|_payload, _model| None);
    assert!(prompt_cache_payload_hook("openai-completions", Some(STABLE_HEAD.into()), Some(host)).is_none());
}
