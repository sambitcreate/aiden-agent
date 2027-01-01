//! The person's Aiden hooks on desktop turns (`hook-service-main.ts` `initializeHookService`,
//! `llm-client.ts` `chatHooks`): the shared generation service runs them through
//! [`aiden_chat_orchestration::service::workspace_chat_hooks_factory`]; this module answers the
//! chat's folder and loads the hook store at launch.

use std::sync::Arc;

use aiden_json::Value;

use crate::app::App;

/// The chat hooks factory over [`App::hooks`]: a chat's folder is its workspace's, except a
/// No-workspace chat's hidden folder, which runs only global and chat hooks. A turn that runs hooks
/// also tells them about its helpers.
pub fn factory(app: &App) -> aiden_chat_orchestration::service::ChatHooksFactory {
    let chat_workspaces = Arc::clone(&app.services.chat_workspaces);
    let stores = Arc::clone(&app.services.stores);
    let folder_of = Arc::new(move |chat_id: &str| {
        let (workspace_id, folder) =
            chat_workspaces.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(chat_id).cloned()?;
        let no_workspace = stores
            .get_workspace(&workspace_id)
            .ok()
            .flatten()
            .is_some_and(|workspace| workspace.get("noWorkspace").and_then(Value::as_bool) == Some(true));
        Some((folder.to_string_lossy().into_owned(), no_workspace))
    });
    let root_of = {
        let folder_of = Arc::clone(&folder_of);
        move |chat_id: &str| folder_of(chat_id).and_then(|(folder, no_workspace)| (!no_workspace).then_some(folder))
    };
    let turn_hooks = aiden_chat_orchestration::service::workspace_chat_hooks_factory(
        app.hooks.clone(),
        app.paths.home.to_string_lossy().into_owned(),
        Arc::new(root_of),
    );
    let (hooks, subagents) = (app.hooks.clone(), Arc::clone(&app.services.subagents));
    Arc::new(move |request| {
        let turn = turn_hooks(request);
        let folder = turn.as_ref().and_then(|_| folder_of(request.chat_id));
        let helpers = folder.map(|(folder, no_workspace)| {
            let service = hooks.clone();
            aiden_hooks::chat_surface_hooks(
                request.chat_id,
                &folder,
                (!no_workspace).then_some(folder.as_str()),
                Arc::new(move || {
                    Arc::new(aiden_chat_orchestration::service::ServiceDispatcher(service.clone()))
                        as Arc<dyn aiden_hooks::HookDispatcher>
                }),
                Some(request.on_messages.clone()),
            )
        });
        subagents.stop_hooks.set(request.chat_id, helpers);
        turn
    })
}

/// The profile's hook service (`<userData>/hooks/`), loaded by [`load`].
pub fn open(
    user_data: &std::path::Path,
    home: &std::path::Path,
    env: &crate::app::LaunchEnv,
) -> aiden_hooks::HookService {
    let hooks_root = user_data.join("hooks");
    aiden_tools::coding::add_protected_agent_config_roots(std::slice::from_ref(&hooks_root));
    // `process.env`: hook commands inherit it, and `AIDEN_HOOKS=0` turns hooks off.
    let mut deps = aiden_hooks::HookServiceDeps::new(hooks_root, home.to_path_buf());
    deps.env = env.hook_env();
    aiden_hooks::HookService::new(deps)
}

/// Loads `<userData>/hooks/` once at launch. A store that can't be read leaves the dispatcher in
/// place: tool calls are then denied and each event tries loading again.
pub fn load(app: &App, runtime: &tokio::runtime::Runtime) {
    if let Err(error) = runtime.block_on(app.hooks.load()) {
        eprintln!("aiden: hooks could not be loaded: {error}");
    }
    // `hooks:changed`: the page reads the store again after any change, including a hook the
    // agent proposed in a chat. The subscription lives as long as the service.
    let unsubscribe = app.hooks.on_change(Arc::new(|_change| invalidate_overview()));
    std::mem::forget(unsubscribe);
}

/// Settings → Hooks reads one overview (`hooks:list`, cached like the renderer's query) instead of
/// scanning every workspace's hook file on each render; a change to the store, an action on the
/// page or a few seconds passing reads it again.
type CachedOverview = (std::time::Instant, Option<aiden_hooks::HooksOverview>);

/// One entry per profile (`userData`), so two apps in one process never share a list.
static OVERVIEW: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, CachedOverview>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

const OVERVIEW_FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(3);

pub fn cached_overview(
    user_data: &std::path::Path,
    read: impl FnOnce() -> Option<aiden_hooks::HooksOverview>,
) -> Option<aiden_hooks::HooksOverview> {
    if let Some((at, overview)) = OVERVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(user_data)
        && at.elapsed() < OVERVIEW_FRESH_FOR
    {
        return overview.clone();
    }
    // Read outside the lock: another profile's page never waits on this one's file scan.
    let overview = read();
    #[allow(clippy::disallowed_methods, reason = "the renderer query's staleness is real time, not a seam")]
    let read_at = std::time::Instant::now();
    OVERVIEW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(user_data.to_path_buf(), (read_at, overview.clone()));
    overview
}

/// Drops every cached overview (a change in one profile's store re-reads only on its next render).
pub fn invalidate_overview() {
    OVERVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
}

/// `endChatWorkspaceSession`: SessionEnd for a deleted chat whose hooks ran in this process;
/// never awaited, and what its hooks print goes to the log.
pub fn end_chat_session(app: &App, chat_id: &str) {
    let Some(background) = &app.services.background else {
        return;
    };
    end_workspace_session(&app.hooks, &app.paths.home, background.runtime.handle(), chat_id, "deleted chat");
}

/// `endChatWorkspaceSession(chatId, label)` over the app's hook service.
pub fn end_workspace_session(
    hooks: &aiden_hooks::HookService,
    home: &std::path::Path,
    runtime: &tokio::runtime::Handle,
    chat_id: &str,
    label: &'static str,
) {
    let _runtime = runtime.enter();
    let service = hooks.clone();
    aiden_hooks::end_workspace_chat_session(
        chat_id,
        &home.to_string_lossy(),
        Arc::new(move || {
            Arc::new(aiden_chat_orchestration::service::ServiceDispatcher(service.clone()))
                as Arc<dyn aiden_hooks::HookDispatcher>
        }),
        aiden_hooks::WorkspaceChatHookOptions {
            on_messages: Some(Arc::new(move |lines: Vec<String>| {
                eprintln!(
                    "aiden: SessionEnd hooks for a {label}: {}",
                    aiden_hooks::hook_lines_for_log(&lines).join("\n")
                );
            })),
        },
    );
}
