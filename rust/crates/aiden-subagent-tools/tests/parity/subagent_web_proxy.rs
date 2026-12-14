//! port-of: main/services/subagents/subagent-web-proxy.test.ts

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::json;
use aiden_subagent_tools::web_proxy::{
    SubagentWebProxyHost, SubagentWebProxyHostDependencies, WEB_BUDGET_EXHAUSTED, WEB_CANCELLED, WEB_DISABLED,
    WEB_REQUEST_TOO_LARGE, WEB_TIMED_OUT, WebProxySearchOptions, WebSearchAvailabilitySnapshot, WebSearchRouteEntry,
};
use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
use aiden_web::search::core::{WebSearchRequest, WebSearchResult, WebSearchResultSet};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

fn web_authority(web: bool, execution: SubagentExecutionModeV2) -> SubagentAuthorityV2 {
    SubagentAuthorityV2 {
        version: 2,
        grant_id: "g-1".to_owned(),
        tree_root_id: "root-1".to_owned(),
        run_id: "run-1".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-1".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "medium".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 120_000,
            max_turns: 8,
            max_tool_calls: 16,
            max_output_chars: 16_000,
            max_tokens: 100_000,
            max_launches: 4,
            max_depth: 1,
            max_active: 2,
            max_queued: 4,
            max_network_operations: 5,
        },
        expires_at: 100_000,
    }
}

fn sample_result_set() -> WebSearchResultSet {
    WebSearchResultSet {
        provider_id: "exa".to_owned(),
        results: vec![WebSearchResult {
            title: "Example".to_owned(),
            url: "https://example.com".to_owned(),
            text: "Hello world".to_owned(),
        }],
    }
}

struct MockWebDeps {
    clock: Arc<AtomicI64>,
    availability: Arc<Mutex<WebSearchAvailabilitySnapshot>>,
    providers: Vec<String>,
    fail_first_provider: bool,
    delay_ms: u64,
    timeout_ms: u64,
    search_calls: Arc<AtomicUsize>,
    on_before_revalidate: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl MockWebDeps {
    fn new() -> Self {
        Self {
            clock: Arc::new(AtomicI64::new(10_000)),
            availability: Arc::new(Mutex::new(WebSearchAvailabilitySnapshot {
                ready: true,
                route: vec![
                    WebSearchRouteEntry { provider_id: "exa".to_owned(), ready: true },
                    WebSearchRouteEntry { provider_id: "brave".to_owned(), ready: true },
                ],
            })),
            providers: vec!["exa".to_owned()],
            fail_first_provider: false,
            delay_ms: 0,
            timeout_ms: 5_000,
            search_calls: Arc::new(AtomicUsize::new(0)),
            on_before_revalidate: None,
        }
    }
}

#[async_trait]
impl SubagentWebProxyHostDependencies for MockWebDeps {
    async fn search(
        &self,
        _request: WebSearchRequest,
        options: WebProxySearchOptions,
    ) -> Result<WebSearchResultSet, String> {
        self.search_calls.fetch_add(1, Ordering::SeqCst);
        if self.delay_ms > 0 {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(self.delay_ms)) => {}
                () = options.signal.cancelled() => return Err("cancelled".to_owned()),
            }
        }
        for (idx, provider) in self.providers.iter().enumerate() {
            (options.before_provider_attempt)(provider.clone()).await.map_err(|e| e.message)?;
            if self.fail_first_provider && idx == 0 {
                continue;
            }
            if let Some(ref cb) = self.on_before_revalidate {
                cb();
            }
            if !(options.revalidate_after_attempt)(provider.clone()).await {
                return Err("revalidation failed".to_owned());
            }
            return Ok(sample_result_set());
        }
        Err("all providers failed".to_owned())
    }
    async fn web_search_availability(&self) -> Result<WebSearchAvailabilitySnapshot, String> {
        Ok(self.availability.lock().unwrap().clone())
    }
    fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }
}

/// ts: web tools require exact live foreground V2 authority with a positive web grant
#[test]
fn web_tools_require_exact_live_foreground_v2_authority_with_a_positive_web_grant() {
    let deps = Arc::new(MockWebDeps::new());
    let host = SubagentWebProxyHost::new(deps);
    let ok = web_authority(true, SubagentExecutionModeV2::Foreground);
    let no_web = web_authority(false, SubagentExecutionModeV2::Foreground);
    let bg = web_authority(true, SubagentExecutionModeV2::Background);
    let mut expired = web_authority(true, SubagentExecutionModeV2::Foreground);
    expired.expires_at = 5_000;

    assert!(host.tool_for_authority(Some(&ok), Arc::new(|| None), Arc::new(|_| true)).is_some());
    assert!(host.tool_for_authority(Some(&no_web), Arc::new(|| None), Arc::new(|_| true)).is_none());
    assert!(host.tool_for_authority(Some(&bg), Arc::new(|| None), Arc::new(|_| true)).is_none());
    assert!(host.tool_for_authority(Some(&expired), Arc::new(|| None), Arc::new(|_| true)).is_none());
    assert!(host.tool_for_authority(None, Arc::new(|| None), Arc::new(|_| true)).is_none());
}

/// ts: delegates only a bounded normalized request and marks results as untrusted
#[tokio::test]
async fn delegates_only_a_bounded_normalized_request_and_marks_results_as_untrusted() {
    let deps = Arc::new(MockWebDeps::new());
    let host = SubagentWebProxyHost::new(Arc::clone(&deps) as Arc<dyn SubagentWebProxyHostDependencies>);
    let auth = web_authority(true, SubagentExecutionModeV2::Foreground);
    let auth_c = auth.clone();
    let tool =
        host.tool_for_authority(Some(&auth), Arc::new(move || Some(auth_c.clone())), Arc::new(|_| true)).unwrap();

    let text = tool.execute(&json!({ "query": "  rust lang  ", "numResults": 3 }), None).await.unwrap();
    assert!(text.starts_with("SECURITY BOUNDARY:"));
    assert!(text.contains("https://example.com"));
}

/// ts: malformed model input fails before the shared service or network budget
#[tokio::test]
async fn malformed_model_input_fails_before_the_shared_service_or_network_budget() {
    let deps = Arc::new(MockWebDeps::new());
    let host = SubagentWebProxyHost::new(Arc::clone(&deps) as Arc<dyn SubagentWebProxyHostDependencies>);
    let auth = web_authority(true, SubagentExecutionModeV2::Foreground);
    let auth_c = auth.clone();
    let charges = Arc::new(AtomicUsize::new(0));
    let charges_c = Arc::clone(&charges);
    let tool = host
        .tool_for_authority(
            Some(&auth),
            Arc::new(move || Some(auth_c.clone())),
            Arc::new(move |_| {
                charges_c.fetch_add(1, Ordering::SeqCst);
                true
            }),
        )
        .unwrap();

    let err = tool.execute(&json!({ "query": "   " }), None).await.unwrap_err();
    assert_eq!(err, WEB_REQUEST_TOO_LARGE);
    assert_eq!(deps.search_calls.load(Ordering::SeqCst), 0);
    assert_eq!(charges.load(Ordering::SeqCst), 0);
}

/// ts: readiness and live authority fences block child execution before charging
#[tokio::test]
async fn readiness_and_live_authority_fences_block_child_execution_before_charging() {
    let deps = Arc::new(MockWebDeps::new());
    deps.availability.lock().unwrap().ready = false;
    let host = SubagentWebProxyHost::new(Arc::clone(&deps) as Arc<dyn SubagentWebProxyHostDependencies>);
    let auth = web_authority(true, SubagentExecutionModeV2::Foreground);
    let auth_c = auth.clone();
    let charges = Arc::new(AtomicUsize::new(0));
    let charges_c = Arc::clone(&charges);
    let tool = host
        .tool_for_authority(
            Some(&auth),
            Arc::new(move || Some(auth_c.clone())),
            Arc::new(move |_| {
                charges_c.fetch_add(1, Ordering::SeqCst);
                true
            }),
        )
        .unwrap();

    let err = tool.execute(&json!({ "query": "test" }), None).await.unwrap_err();
    assert_eq!(err, WEB_DISABLED);
    assert_eq!(charges.load(Ordering::SeqCst), 0);
}

/// ts: automatic provider attempts each consume one shared network-budget unit
#[tokio::test]
async fn automatic_provider_attempts_each_consume_one_shared_network_budget_unit() {
    let mut deps = MockWebDeps::new();
    deps.providers = vec!["exa".to_owned(), "brave".to_owned()];
    deps.fail_first_provider = true;
    let deps = Arc::new(deps);
    let host = SubagentWebProxyHost::new(deps);
    let auth = web_authority(true, SubagentExecutionModeV2::Foreground);
    let auth_c = auth.clone();
    let charges = Arc::new(AtomicUsize::new(0));
    let charges_c = Arc::clone(&charges);
    let tool = host
        .tool_for_authority(
            Some(&auth),
            Arc::new(move || Some(auth_c.clone())),
            Arc::new(move |_| {
                charges_c.fetch_add(1, Ordering::SeqCst);
                true
            }),
        )
        .unwrap();

    let _ = tool.execute(&json!({ "query": "fallback" }), None).await.unwrap();
    assert_eq!(charges.load(Ordering::SeqCst), 2);
}

/// ts: a later automatic attempt reports budget exhaustion after charging each attempt
#[tokio::test]
async fn a_later_automatic_attempt_reports_budget_exhaustion_after_charging_each_attempt() {
    let mut deps = MockWebDeps::new();
    deps.providers = vec!["exa".to_owned(), "brave".to_owned()];
    deps.fail_first_provider = true;
    let deps = Arc::new(deps);
    let host = SubagentWebProxyHost::new(deps);
    let auth = web_authority(true, SubagentExecutionModeV2::Foreground);
    let auth_c = auth.clone();
    let charges = Arc::new(AtomicUsize::new(0));
    let charges_c = Arc::clone(&charges);
    let tool = host
        .tool_for_authority(
            Some(&auth),
            Arc::new(move || Some(auth_c.clone())),
            Arc::new(move |_| charges_c.fetch_add(1, Ordering::SeqCst) == 0),
        )
        .unwrap();

    let err = tool.execute(&json!({ "query": "budget" }), None).await.unwrap_err();
    assert_eq!(err, WEB_BUDGET_EXHAUSTED);
    assert_eq!(charges.load(Ordering::SeqCst), 2);
}

/// ts: post-attempt route, authority, and readiness revalidation prevents result publication
#[tokio::test]
async fn post_attempt_route_authority_and_readiness_revalidation_prevents_result_publication() {
    let auth_cell = Arc::new(Mutex::new(Some(web_authority(true, SubagentExecutionModeV2::Foreground))));
    let auth_revoke = Arc::clone(&auth_cell);
    let mut deps = MockWebDeps::new();
    deps.on_before_revalidate = Some(Arc::new(move || {
        *auth_revoke.lock().unwrap() = None;
    }));
    let deps = Arc::new(deps);
    let host = SubagentWebProxyHost::new(deps);
    let init_auth = auth_cell.lock().unwrap().clone().unwrap();
    let auth_read = Arc::clone(&auth_cell);
    let tool = host
        .tool_for_authority(Some(&init_auth), Arc::new(move || auth_read.lock().unwrap().clone()), Arc::new(|_| true))
        .unwrap();

    let err = tool.execute(&json!({ "query": "revoked" }), None).await.unwrap_err();
    assert_eq!(err, WEB_DISABLED);
}

/// ts: caller cancellation and fixed timeout abort the shared service signal
#[tokio::test]
async fn caller_cancellation_and_fixed_timeout_abort_the_shared_service_signal() {
    // Fixed timeout
    let mut deps_to = MockWebDeps::new();
    deps_to.delay_ms = 500;
    deps_to.timeout_ms = 40;
    let host_to = SubagentWebProxyHost::new(Arc::new(deps_to));
    let auth = web_authority(true, SubagentExecutionModeV2::Foreground);
    let auth_c = auth.clone();
    let tool_to =
        host_to.tool_for_authority(Some(&auth), Arc::new(move || Some(auth_c.clone())), Arc::new(|_| true)).unwrap();
    assert_eq!(tool_to.execute(&json!({ "query": "slow" }), None).await.unwrap_err(), WEB_TIMED_OUT);

    // Caller cancellation
    let mut deps_cancel = MockWebDeps::new();
    deps_cancel.delay_ms = 500;
    let host_cancel = SubagentWebProxyHost::new(Arc::new(deps_cancel));
    let auth_c2 = auth.clone();
    let tool_cancel = host_cancel
        .tool_for_authority(Some(&auth), Arc::new(move || Some(auth_c2.clone())), Arc::new(|_| true))
        .unwrap();
    let sig = CancellationToken::new();
    let sig_c = sig.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        sig_c.cancel();
    });
    assert_eq!(tool_cancel.execute(&json!({ "query": "cancel" }), Some(&sig)).await.unwrap_err(), WEB_CANCELLED);
}
