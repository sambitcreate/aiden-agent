//! What a Bot's app policy reads on this desktop: the Bot's admission, its PreToolUse hooks run in
//! its folder, Settings → Approvals, and its own rules.

use std::sync::Arc;

use aiden_approvals::approval_rules::ApprovalRule;
use aiden_bot_runtime::bot_tool_assembly::BotAdmission;
use aiden_bot_runtime::mcp_apps::{McpAppBotPorts, McpAppHookCall};
use aiden_bots::application_service::BotApplicationService;
use aiden_bots::rules::store::BotRuleStore;
use aiden_bots::rules::types::BotRule;
use aiden_bots::runtime_authority::BotRuntimeAuthorityResolver;
use aiden_chat_orchestration::mcp_apps::McpAppHookVerdict;
use aiden_chat_orchestration::service::ServiceDispatcher;
use aiden_config::PortableConfigStores;
use aiden_core::{IdSource, RandomIds};
use aiden_hooks::config::tool_call_idempotency_key;
use aiden_hooks::surface::{SurfaceHooks, bot_surface_hooks, hook_block_text, hook_tool_payload};
use aiden_hooks::{HookDispatcher, HookEvent, HookPermissionDecision};

use crate::bots::execution_port::{DesktopBotAdmission, canonical_chat_id};
use crate::bots::runtime::DESKTOP_AUDIENCE_ID;

/// The Bot stores and hooks an app's requests are checked against.
pub struct BotAppPorts {
    pub app_service: BotApplicationService,
    pub authority: Arc<BotRuntimeAuthorityResolver>,
    pub rules: Arc<BotRuleStore>,
    pub stores: Arc<PortableConfigStores>,
    pub hooks: aiden_hooks::HookService,
}

/// The Bot's own PreToolUse hooks, asked about one app tool call. A hook's allow changes nothing.
async fn bot_hook_verdict(hooks: &SurfaceHooks, call: &McpAppHookCall<'_>) -> McpAppHookVerdict {
    if !hooks.has(HookEvent::PreToolUse, Some(call.tool_name)) {
        return McpAppHookVerdict::None;
    }
    let id = format!("mcp-app-{}", IdSource::uuid(&RandomIds));
    let key = tool_call_idempotency_key(&format!("PreToolUse:bot:{}", call.bot_id), &id, Some(call.args));
    let payload = hook_tool_payload(HookEvent::PreToolUse, call.tool_name, call.args, Some(&id));
    let Some(outcome) = hooks.dispatch(HookEvent::PreToolUse, payload, Some(key), None, None).await else {
        return McpAppHookVerdict::None;
    };
    match outcome.decision {
        Some(HookPermissionDecision::Deny) => McpAppHookVerdict::Block { reason: hook_block_text(&outcome) },
        Some(HookPermissionDecision::Ask) => McpAppHookVerdict::Ask,
        Some(HookPermissionDecision::Allow) | None => McpAppHookVerdict::None,
    }
}

#[async_trait::async_trait]
impl McpAppBotPorts for BotAppPorts {
    async fn admit(&self, bot_id: &str) -> Result<Arc<dyn BotAdmission>, String> {
        let chat_id = canonical_chat_id(&self.app_service, bot_id)?;
        let admitted = self.authority.admit(DESKTOP_AUDIENCE_ID, bot_id, &chat_id).map_err(|error| error.message)?;
        Ok(Arc::new(DesktopBotAdmission::new(admitted)))
    }

    async fn pre_tool_use(&self, call: McpAppHookCall<'_>) -> McpAppHookVerdict {
        let service = self.hooks.clone();
        let dispatcher = Arc::new(move || Arc::new(ServiceDispatcher(service.clone())) as Arc<dyn HookDispatcher>);
        bot_hook_verdict(&bot_surface_hooks(call.bot_id, call.folder, dispatcher, None), &call).await
    }

    fn approval_rules(&self) -> Result<Vec<ApprovalRule>, String> {
        crate::turns::page_rule::approval_rules(&self.stores)
    }

    fn bot_rules(&self, bot_id: &str) -> Result<Vec<BotRule>, String> {
        self.rules.rules(bot_id).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use aiden_hooks::{HookDispatchContext, HookOutcome, HookPayload, HookScope};

    use super::*;

    #[derive(Default)]
    struct Hooks {
        decision: Option<HookPermissionDecision>,
        seen: Mutex<Vec<(HookPayload, HookDispatchContext)>>,
    }

    struct Shared(Arc<Hooks>);

    #[async_trait::async_trait]
    impl HookDispatcher for Shared {
        async fn dispatch(
            &self,
            _event: HookEvent,
            payload: HookPayload,
            context: HookDispatchContext,
        ) -> Result<HookOutcome, String> {
            self.0.seen.lock().unwrap().push((payload, context));
            Ok(HookOutcome {
                decision: self.0.decision,
                reason_for_model: Some("not here".to_owned()),
                ..HookOutcome::default()
            })
        }

        fn has_hooks(&self, _event: HookEvent, _scopes: &[HookScope], tool_name: Option<&str>) -> bool {
            tool_name == Some("shop__buy")
        }
    }

    async fn ask(tool_name: &str, decision: Option<HookPermissionDecision>) -> (McpAppHookVerdict, Arc<Hooks>) {
        let hooks = Arc::new(Hooks { decision, seen: Mutex::default() });
        let shared = Arc::clone(&hooks);
        let dispatcher = Arc::new(move || Arc::new(Shared(Arc::clone(&shared))) as Arc<dyn HookDispatcher>);
        let surface = bot_surface_hooks("bot-1", "/bots/bot-1", dispatcher, None);
        let args = serde_json::json!({ "item": "tea" });
        let call = McpAppHookCall { bot_id: "bot-1", folder: "/bots/bot-1", tool_name, args: &args };
        (bot_hook_verdict(&surface, &call).await, hooks)
    }

    /// rust-only: the desktop's own Bot hooks (main covers them with a fake dispatcher in
    /// `mcp-apps-bot.test.ts`).
    #[tokio::test]
    async fn a_bots_hooks_run_in_its_folder_with_its_own_scopes() {
        let (verdict, hooks) = ask("shop__buy", Some(HookPermissionDecision::Deny)).await;
        assert!(matches!(&verdict, McpAppHookVerdict::Block { reason } if reason.contains("not here")), "{verdict:?}");
        let seen = hooks.seen.lock().unwrap();
        let (payload, context) = &seen[0];
        assert_eq!(payload.aiden_tool_name.as_deref(), Some("shop__buy"));
        assert_eq!((context.cwd.as_str(), context.session_id.as_str()), ("/bots/bot-1", "bot-1"));
        assert_eq!(context.scopes, aiden_hooks::config::hook_scopes_for(None, Some("bot-1"), None));
        assert!(context.idempotency_key.as_deref().unwrap().starts_with("PreToolUse:bot:bot-1:mcp-app-"));

        assert_eq!(ask("shop__buy", Some(HookPermissionDecision::Ask)).await.0, McpAppHookVerdict::Ask);
        assert_eq!(ask("shop__buy", Some(HookPermissionDecision::Allow)).await.0, McpAppHookVerdict::None);
        let (verdict, hooks) = ask("shop__browse", Some(HookPermissionDecision::Deny)).await;
        assert_eq!(verdict, McpAppHookVerdict::None);
        assert!(hooks.seen.lock().unwrap().is_empty(), "no hook could match");
    }
}
