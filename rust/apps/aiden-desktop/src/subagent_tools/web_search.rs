//! Web search for helpers and workflow stages. Main gives them the chat's own `webSearchService`
//! (`subagent-web-proxy-main.ts`), so a helper searches with the provider, key and on/off setting
//! the person chose for chats, and has no web search at all while that is off or not set up.
//!
//! The card for a search names the provider the query goes to, and the search goes nowhere else.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_config::PortableConfigStores;
use aiden_core::Clock;
use aiden_json::Value;
use aiden_subagent_tools::web_proxy::{
    SubagentWebProxyHost, SubagentWebProxyHostDependencies, WebProxySearchOptions, WebSearchAvailabilitySnapshot,
    WebSearchRouteEntry,
};
use aiden_web::search::core::{WebSearchRequest, WebSearchResultSet};
use aiden_web::search::registry::{ProviderReadiness, web_search_provider_definition};
use aiden_web::search::{ResolvedForegroundWebSearch, SearchHooks, WebSearchService};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::DesktopSubagentTools;
use super::child_grant::ChildGrant;
use crate::turns::tools::WorkspaceTools;

/// The chat's web search as it is set up now; `None` once the app is going away.
pub type WebSearchSource = Arc<dyn Fn() -> Option<(ResolvedForegroundWebSearch, Arc<WebSearchService>)> + Send + Sync>;

/// The chat's web search, for helpers.
#[derive(Clone)]
pub struct HelperWebSearch {
    source: Arc<OnceLock<WebSearchSource>>,
    clock: Arc<dyn Clock>,
}

impl HelperWebSearch {
    pub(super) fn new(clock: Arc<dyn Clock>) -> Self {
        Self { source: Arc::default(), clock }
    }

    /// The providers a search would go to now, in the order they are tried. Empty when web search
    /// is off or nothing is ready.
    fn ready_providers(&self) -> Vec<String> {
        let Some((resolved, service)) = self.source.get().and_then(|source| source()) else { return Vec::new() };
        let now = service.availability(&resolved.settings, &|_| ProviderReadiness::default());
        if !now.ready {
            return Vec::new();
        }
        let ready = now.route.into_iter().filter(|entry| entry.ready).map(|entry| entry.provider_id);
        // A fixed choice has one provider and never moves on to another.
        ready.take(if now.mode == "fixed" { 1 } else { usize::MAX }).collect()
    }

    /// [`Self::ready_providers`] off the async threads: it reads settings and saved keys.
    async fn ready_providers_async(&self) -> Vec<String> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.ready_providers()).await.unwrap_or_default()
    }
}

/// The providers each search's card named, by tool call.
#[derive(Clone, Default)]
struct NamedProviders(Arc<Mutex<HashMap<String, Vec<String>>>>);

/// One helper's `web_search`.
#[derive(Clone)]
pub struct ChildWebSearch {
    search: HelperWebSearch,
    grant: ChildGrant,
    named: NamedProviders,
}

impl ChildWebSearch {
    /// The card text for the search `tool_call_id`: `summary` and where the query goes. The search
    /// may then go only there. `None` when it has nowhere to go: the call then fails by itself and
    /// nothing is sent, so there is nothing to ask.
    pub(super) async fn name_providers(&self, tool_call_id: &str, summary: &str) -> Option<String> {
        let providers = self.search.ready_providers_async().await;
        let text = provider_line(&providers).map(|line| format!("{summary}\n{line}"));
        self.named.0.lock().unwrap_or_else(PoisonError::into_inner).insert(tool_call_id.to_owned(), providers);
        text
    }

    /// Runs an allowed search.
    pub async fn execute(
        &self,
        tool_call_id: &str,
        args: &Value,
        signal: &CancellationToken,
    ) -> Result<String, String> {
        let named = self.named.0.lock().unwrap_or_else(PoisonError::into_inner).remove(tool_call_id);
        let call = SearchCall { search: self.search.clone(), named: named.unwrap_or_default() };
        let (current, run_id) = (self.grant.current(), self.grant.authority().run_id.clone());
        let tool = SubagentWebProxyHost::new(Arc::new(call)).tool_for_authority(
            Some(self.grant.authority()),
            Arc::new(move || current(&run_id)),
            self.grant.consume(),
        );
        let Some(tool) = tool else { return Err(aiden_subagent_tools::web_proxy::WEB_DISABLED.to_owned()) };
        tool.execute(args, Some(signal)).await
    }
}

/// `Provider: Exa`, or every provider an automatic route may try.
fn provider_line(providers: &[String]) -> Option<String> {
    let label =
        |id: &String| web_search_provider_definition(id).map_or_else(|| id.clone(), |found| found.label.to_owned());
    let (first, others) = providers.split_first()?;
    let first = label(first);
    if others.is_empty() {
        return Some(format!("Provider: {first}"));
    }
    let others: Vec<String> = others.iter().map(label).collect();
    Some(format!("Provider: {first}. If it fails: {}", others.join(", ")))
}

/// One allowed search: the chat's web search, held to the providers its card named.
struct SearchCall {
    search: HelperWebSearch,
    named: Vec<String>,
}

#[async_trait]
impl SubagentWebProxyHostDependencies for SearchCall {
    async fn search(
        &self,
        request: WebSearchRequest,
        options: WebProxySearchOptions,
    ) -> Result<WebSearchResultSet, String> {
        let source = self.search.source.get().cloned().ok_or("Web search is not set up.")?;
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let (resolved, service) = source().ok_or("Web search is not set up.")?;
            let prepared = service.prepare_resolved(&resolved, &|_| ProviderReadiness::default())?;
            let signal = options.signal.clone();
            let cancel: aiden_web::transport::CancelProbe =
                Arc::new(move || signal.is_cancelled().then(|| "The operation was aborted.".to_owned()));
            let before = |provider: &str| runtime.block_on((options.before_provider_attempt)(provider.to_owned()));
            let after = |provider: &str, _: &WebSearchResultSet| {
                runtime.block_on((options.revalidate_after_attempt)(provider.to_owned()))
            };
            let hooks = SearchHooks { before_provider_attempt: Some(&before), revalidate_after_attempt: Some(&after) };
            service.execute_with(&prepared, &request, Some(&cancel), &hooks).map_err(|error| error.message.to_owned())
        })
        .await
        .map_err(|error| error.to_string())?
    }

    /// Asked before and after every provider: a provider the card did not name is not available.
    async fn web_search_availability(&self) -> Result<WebSearchAvailabilitySnapshot, String> {
        let mut ready = self.search.ready_providers_async().await;
        ready.retain(|provider| self.named.contains(provider));
        Ok(WebSearchAvailabilitySnapshot {
            ready: !ready.is_empty(),
            route: ready.into_iter().map(|provider_id| WebSearchRouteEntry { provider_id, ready: true }).collect(),
        })
    }

    fn now(&self) -> i64 {
        self.search.clock.now_ms()
    }
}

impl DesktopSubagentTools {
    /// Gives helpers the chat's web search, over the settings and keys as they are at the call (the
    /// app does this once its tools exist).
    pub fn search_the_web_as_chats_do(&self, tools: &Arc<WorkspaceTools>, stores: &Arc<PortableConfigStores>) {
        let (tools, stores) = (Arc::downgrade(tools), Arc::clone(stores));
        let source: WebSearchSource = Arc::new(move || {
            let tools = tools.upgrade()?;
            let (settings, local) = (stores.settings.load().ok(), stores.local.load().ok());
            Some(tools.web_search_service(settings.as_ref(), local.as_ref()))
        });
        drop(self.web_search.source.set(source));
    }

    /// Main's `subagentWebEnabled` (`llm-client.ts:2534`): helpers may have the web, and the
    /// chat's web search is on with a provider ready.
    pub fn child_web_enabled(&self) -> bool {
        aiden_subagents::feature_flag::subagent_child_web_enabled(&self.env_map)
            && !self.web_search.ready_providers().is_empty()
    }

    /// The `web_search` of a helper granted the web. Only a foreground helper searches
    /// (`subagent-web-proxy.ts:101`).
    pub fn child_web_search(&self, grant: &ChildGrant) -> Option<ChildWebSearch> {
        let authority = grant.authority();
        let may_search = authority.capabilities.web
            && authority.execution == aiden_subagents::wire::SubagentExecutionModeV2::Foreground;
        may_search.then(|| ChildWebSearch {
            search: self.web_search.clone(),
            grant: grant.clone(),
            named: NamedProviders::default(),
        })
    }
}
