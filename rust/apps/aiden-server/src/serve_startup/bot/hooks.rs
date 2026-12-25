//! The person's hooks in a durable Bot's turns: the global ones and the Bot's own, run in the Bot's
//! folder (`hooks` in `packages/cli/src/bot-durable.ts:661-672`). Its helpers run theirs in `helper.rs`.

use aiden_bot_runtime::bot_extension::BotHookDeps;
use aiden_bots::ingress::bot_turn_attended;
use aiden_hooks::{
    HookDispatchContext, HookDispatcher, HookEvent, HookOutcome, HookPayload, HookScope, HookService, claude_tool_name,
};
use async_trait::async_trait;

use super::super::*;
use super::host::STOPPING;
use crate::bot::hooks::{hook_name, log_hook_lines};

/// The hooks this server has now, if any.
struct ServerHooks(Option<Arc<HookService>>);

#[async_trait]
impl HookDispatcher for ServerHooks {
    async fn dispatch(
        &self,
        event: HookEvent,
        mut payload: HookPayload,
        context: HookDispatchContext,
    ) -> Result<HookOutcome, String> {
        let Some(service) = &self.0 else { return Ok(HookOutcome::default()) };
        if let Some(name) = payload.aiden_tool_name.as_deref().map(|name| hook_name(name).to_owned()) {
            payload.tool_name = Some(claude_tool_name(&name));
            payload.aiden_tool_name = Some(name);
        }
        service.dispatcher().dispatch(event, payload, context).await
    }

    fn has_hooks(&self, event: HookEvent, scopes: &[HookScope], tool_name: Option<&str>) -> bool {
        let hooks = self.0.as_ref().map(|service| service.dispatcher());
        hooks.is_some_and(|hooks| hooks.has_hooks(event, scopes, tool_name.map(hook_name)))
    }
}

/// How the turns of the Bots run the person's hooks. A call a hook could match does not run while the
/// Bot's folder can't be read.
pub(super) fn person_hooks(bots: &Arc<CliBots>) -> BotHookDeps {
    let (owner, daemon) = (Arc::downgrade(bots), Arc::clone(&bots.daemon_chats));
    BotHookDeps {
        cwd: Arc::new(move |bot_id| {
            let folder = owner.upgrade().ok_or_else(|| STOPPING.to_owned()).and_then(|bots| {
                let folder = PathBuf::from(&bots.authority.admit(bot_id)?.authority().working_directory);
                let _readable = fs::read_dir(&folder).map_err(|error| error.to_string())?;
                Ok(folder.to_string_lossy().into_owned())
            });
            Box::pin(std::future::ready(folder))
        }),
        attended: Arc::new(bot_turn_attended),
        dispatcher: Arc::new(move || Arc::new(ServerHooks(daemon.hook_service()))),
        report: Some(Arc::new(log_hook_lines)),
    }
}
