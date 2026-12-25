//! What the person set for the whole Mac that also binds a Bot's turns: their hooks, their approval
//! mode and the rules on Settings, Approvals (`bot-session-main.ts:509-516`, `:1322-1331`).

use std::sync::Arc;

use aiden_approvals::approval_mode::{ApprovalMode, effective_approval_mode};
use aiden_approvals::approval_rules::ApprovalRuleOwner;
use aiden_approvals::rules_page::ApprovalRuleBook;
use aiden_bot_runtime::bot_extension::{BotExtensionRuntimeConfig, BotHookDeps};
use aiden_bot_runtime::bot_tool_assembly::BotToolAssemblyPorts;
use aiden_bots::ingress::bot_turn_attended;
use aiden_bots::managed_workspace::BotManagedWorkspaceCore;
use aiden_config::PortableConfigStores;
use aiden_hooks::{HookDispatcher, HookLinesReporter, HookService, SurfaceHooks, bot_surface_hooks};
use aiden_shared::bots::rules::bot_routines_go_ahead;

/// The app's hooks and approval rules, as Bots read them.
#[derive(Clone)]
pub(crate) struct BotPersonRules {
    hooks: HookService,
    page: Arc<ApprovalRuleBook>,
}

impl BotPersonRules {
    pub(crate) fn new(hooks: HookService, page: Arc<ApprovalRuleBook>) -> Self {
        Self { hooks, page }
    }

    /// The Bot's tools follow the person's approval mode and rules.
    ///
    /// Both come together: Never ask may only skip the cards the rules leave to it.
    pub(super) fn bind_approvals(&self, ports: &mut BotToolAssemblyPorts, stores: &Arc<PortableConfigStores>) {
        let (mode, go_ahead, page) = (Arc::clone(stores), Arc::clone(stores), Arc::clone(&self.page));
        ports.approval_mode = Some(Arc::new(move || approval_mode(&mode)));
        ports.routines_go_ahead = Some(Arc::new(move || {
            let document = go_ahead.settings.load().map_err(|error| error.to_string())?;
            Ok(bot_routines_go_ahead(document.get("settings")))
        }));
        ports.page_rules = Some(Arc::new(move |bot_id| {
            let mut rules = page.list().map_err(|error| error.to_string())?;
            rules.retain(|rule| match &rule.owner {
                ApprovalRuleOwner::Mac => true,
                ApprovalRuleOwner::Bot { bot_id: owner } => owner == bot_id,
                _ => false,
            });
            Ok(rules)
        }));
    }

    /// The Bot's turns run the person's hooks in its folder. A call a hook could match does not run
    /// while that folder can't be read.
    pub(super) fn bind_hooks(&self, config: &mut BotExtensionRuntimeConfig, folders: &Arc<BotManagedWorkspaceCore>) {
        let folders = Arc::clone(folders);
        config.hooks = Some(BotHookDeps {
            cwd: Arc::new(move |bot_id| {
                let folder = folders.resolve(bot_id).map(|folder| folder.home_path).map_err(|error| error.to_string());
                Box::pin(std::future::ready(folder))
            }),
            attended: Arc::new(bot_turn_attended),
            dispatcher: self.dispatcher(),
            report: Some(Arc::new(report)),
        });
    }

    /// The hooks that hear about a Bot's helpers.
    pub(super) fn for_helpers(&self, bot_id: &str, folder: &str) -> SurfaceHooks {
        let bot = bot_id.to_owned();
        let reporter: HookLinesReporter = Arc::new(move |lines| report(&bot, &lines));
        bot_surface_hooks(bot_id, folder, self.dispatcher(), Some(reporter))
    }

    fn dispatcher(&self) -> Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync> {
        let dispatcher: Arc<dyn HookDispatcher> = Arc::new(self.hooks.dispatcher().clone());
        Arc::new(move || Arc::clone(&dispatcher))
    }
}

/// The mode a Bot's calls are asked under. An error leaves it at Ask.
pub(super) fn approval_mode(stores: &PortableConfigStores) -> Result<ApprovalMode, String> {
    let document = stores.settings.load().map_err(|error| error.to_string())?;
    Ok(effective_approval_mode(document.get("settings"), true))
}

fn report(bot_id: &str, lines: &[String]) {
    eprintln!("aiden: Bot {bot_id} hook messages: {}", lines.join("\n"));
}

#[cfg(test)]
mod tests {
    use aiden_config::{ConfigRoots, StoreHooks};

    use super::*;

    fn stores(home: &std::path::Path, user_data: &std::path::Path) -> PortableConfigStores {
        let roots =
            ConfigRoots { portable: home.join("aiden"), user_data: user_data.to_path_buf(), home: home.to_path_buf() };
        PortableConfigStores::new(roots, StoreHooks::default())
    }

    /// rust-only: Never ask counts only when it was read; a broken file or folder never means it
    #[test]
    fn the_approval_mode_is_never_ask_only_when_it_was_read() {
        let dir = tempfile::tempdir().expect("a folder");
        let home = std::fs::canonicalize(dir.path()).expect("the folder");
        let data = home.join("data");
        std::fs::create_dir(&data).expect("the data folder");
        let settings = data.join("settings.json");
        std::fs::write(&settings, r#"{ "settings": { "approvalMode": "never" } }"#).expect("the settings");
        assert_eq!(approval_mode(&stores(&home, &data)), Ok(ApprovalMode::Never));
        std::fs::write(&settings, r#"{ "settings": { "approvalMode": "never" "#).expect("half a file");
        assert_eq!(approval_mode(&stores(&home, &data)), Ok(ApprovalMode::Ask));
        let no_folder = approval_mode(&stores(&home, &settings));
        assert_eq!(no_folder, Ok(ApprovalMode::Ask), "a data folder that is no folder");
    }
}
