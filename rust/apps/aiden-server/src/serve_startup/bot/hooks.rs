//! The person's hooks in a durable Bot's turns: the global ones and the Bot's own, run in the Bot's
//! folder (`hooks` in `packages/cli/src/bot-durable.ts:661-672`).

use aiden_bot_runtime::bot_extension::BotHookDeps;
use aiden_bots::ingress::bot_turn_attended;
use aiden_hooks::{
    HookDispatchContext, HookDispatcher, HookEvent, HookLinesReporter, HookOutcome, HookPayload, HookScope,
    HookService, SubagentStop, bot_surface_hooks, claude_tool_name, observe_subagent_stop,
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
                let folder = bots.bot_working_dir(bot_id)?;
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

impl CliBots {
    /// Tells the SubagentStop hooks about each helper of one turn that ended. Nobody waits for them.
    pub(super) fn helper_hooks(
        &self,
        bot_id: &str,
        folder: PathBuf,
    ) -> impl Fn(&SubagentTaskResult) + Send + Sync + 'static {
        let (daemon, bot_id) = (Arc::clone(&self.daemon_chats), bot_id.to_owned());
        let turn = uuid::Uuid::new_v4().to_string();
        move |ended| {
            let service = daemon.hook_service();
            let dispatcher = Arc::new(move || Arc::new(ServerHooks(service.clone())) as Arc<dyn HookDispatcher>);
            let reported = bot_id.clone();
            let report: HookLinesReporter = Arc::new(move |lines| log_hook_lines(&reported, &lines));
            let hooks = bot_surface_hooks(&bot_id, &folder.to_string_lossy(), dispatcher, Some(report));
            let status = serde_json::to_value(ended.status).unwrap_or_default();
            observe_subagent_stop(
                &hooks,
                &SubagentStop {
                    generation_id: &turn,
                    run_id: &uuid::Uuid::new_v4().to_string(),
                    role: ended.role.as_str(),
                    label: &ended.label,
                    status: status.as_str().unwrap_or_default(),
                    summary: &ended.summary,
                },
            );
        }
    }
}
