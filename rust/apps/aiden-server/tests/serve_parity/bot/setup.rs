//! Makes Bots the way the person does on a server: `aiden bots acknowledge`, `create` and `access`
//! (`packages/cli/src/bots.ts:929-960`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bots::capability::shared::BOT_FULL_ACCESS_NOTICE_VERSION;
use aiden_server::serve_startup::{CLI_BOT_OWNER_AUDIENCE_ID, CliBots};
use serde_json::{Value, json};

/// The person accepts full access for Bots.
pub fn accept_notice(bots: &CliBots) {
    let accepted = json!({
        "version": BOT_FULL_ACCESS_NOTICE_VERSION, "decision": "continue_full", "confirmedForeground": true,
    });
    let _ = bots.acknowledge_notice(&accepted).unwrap();
}

/// The person takes the acceptance back.
pub fn withdraw_notice(bots: &CliBots) {
    assert!(bots.revoke_bot_notice_audience(CLI_BOT_OWNER_AUDIENCE_ID).unwrap());
}

/// What the person ticks for a Bot with custom access, by the labels the catalog shows.
#[derive(Clone, Copy)]
pub struct Ticked<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub shell: bool,
    pub folders: &'a [&'a str],
    pub connections: &'a [&'a str],
    pub skills: &'a [&'a str],
    pub others: &'a [&'a str],
}

impl Default for Ticked<'_> {
    fn default() -> Self {
        Self {
            provider: "cli-test",
            model: "Test",
            shell: false,
            folders: &[],
            connections: &[],
            skills: &[],
            others: &[],
        }
    }
}

fn chosen(offered: &Value, labels: &[&str]) -> Vec<Value> {
    let rows = offered.as_array().unwrap();
    let id = |label: &&str| {
        let row = rows.iter().find(|row| row["label"] == **label && row["available"] != false);
        row.unwrap_or_else(|| panic!("{label} is not offered: {offered}"))["id"].clone()
    };
    labels.iter().map(id).collect()
}

pub async fn catalog(bots: &Arc<CliBots>) -> Value {
    bots.command(&["catalog".into()]).await.unwrap()
}

fn model(catalog: &Value, provider: &str, model: &str) -> (Value, Value) {
    let providers = catalog["providers"].as_array().unwrap();
    let provider = providers.iter().find(|row| row["label"] == provider);
    let provider = provider.unwrap_or_else(|| panic!("no such provider: {catalog}"));
    (provider["id"].clone(), chosen(&provider["models"], &[model]).remove(0))
}

/// Custom access to what is ticked, and always the Bot's own folder.
pub async fn custom_access(bots: &Arc<CliBots>, ticked: &Ticked<'_>) -> Value {
    let catalog = catalog(bots).await;
    let (provider_id, model_id) = model(&catalog, ticked.provider, ticked.model);
    let scopes = &catalog["fileScopes"];
    let home = scopes.as_array().unwrap().iter().find(|scope| scope["kind"] == "bot_home").unwrap()["id"].clone();
    let mut folders = chosen(scopes, ticked.folders);
    folders.insert(0, home);
    json!({
        "accessMode": "custom",
        "catalogRevision": catalog["revision"],
        "custom": {
            "providerId": provider_id,
            "modelId": model_id,
            "fileScopeIds": folders,
            "shellEnabled": ticked.shell,
            "connectionIds": chosen(&catalog["connections"], ticked.connections),
            "skillIds": chosen(&catalog["skills"], ticked.skills),
            "otherCapabilityIds": chosen(&catalog["otherCapabilities"], ticked.others),
        },
    })
}

/// Everything this server offers, on one model.
pub async fn full_access(bots: &Arc<CliBots>, provider: &str, model_name: &str) -> Value {
    let catalog = catalog(bots).await;
    let (provider_id, model_id) = model(&catalog, provider, model_name);
    json!({
        "accessMode": "full",
        "catalogRevision": catalog["revision"],
        "confirmedForeground": true,
        "providerId": provider_id,
        "modelId": model_id,
    })
}

pub async fn with_file(bots: &Arc<CliBots>, before: &[&str], file: &Value) -> Result<Value, String> {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("request.json");
    std::fs::write(&path, file.to_string()).unwrap();
    let mut args: Vec<String> = before.iter().map(|&arg| arg.to_owned()).collect();
    args.push(path.to_string_lossy().into_owned());
    bots.command(&args).await
}

/// Makes a Bot with `access`, and returns its id.
pub async fn create_bot(bots: &Arc<CliBots>, name: &str, instructions: &str, access: Value) -> String {
    let avatar = json!({ "version": 1, "shape": "wisp", "color": "lilac" });
    let bot = json!({ "name": name, "instructions": instructions, "avatar": avatar });
    let created = with_file(bots, &["create"], &json!({ "bot": bot, "access": access })).await.unwrap();
    created["id"].as_str().unwrap().to_owned()
}

/// Makes a Bot that may use everything this server offers, on `cli-test`.
pub async fn create_full_bot(bots: &Arc<CliBots>, name: &str, instructions: &str) -> String {
    create_bot(bots, name, instructions, full_access(bots, "cli-test", "Test").await).await
}

/// Makes a Bot with custom access to what is ticked.
pub async fn create_custom_bot(bots: &Arc<CliBots>, name: &str, instructions: &str, ticked: &Ticked<'_>) -> String {
    create_bot(bots, name, instructions, custom_access(bots, ticked).await).await
}

/// Starts a chat with the Bot, as `aiden bots chat` does, and returns its id.
pub async fn create_bot_chat(bots: &Arc<CliBots>, bot_id: &str, model: &str) -> String {
    let chosen = json!({ "providerId": "cli-test", "model": model });
    let chat = with_file(bots, &["chat", bot_id], &chosen).await.unwrap();
    chat["id"].as_str().unwrap().to_owned()
}

/// Saves `access` as what the Bot may do from now on.
pub async fn save_access(bots: &Arc<CliBots>, bot_id: &str, access: Value) -> Result<Value, String> {
    let current = bots.command(&["access".into(), bot_id.to_owned()]).await.unwrap();
    let change = json!({ "expectedRevision": current["revision"], "access": access });
    with_file(bots, &["access", bot_id], &change).await
}

/// The folder of the Bot's own, where its tools work (`main/services/bot-managed-workspace-core.ts`).
pub fn managed_home(agent_dir: &Path, bot_id: &str) -> PathBuf {
    let service = agent_dir.join("bot-service").canonicalize().unwrap();
    let kept = std::fs::read_to_string(service.join("bot-managed-workspaces.json")).unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    let home = kept["bindings"].as_array().unwrap().iter().find(|home| home["botId"] == bot_id);
    service.join("homes").join(home.unwrap()["directoryName"].as_str().unwrap())
}

/// Where the Bot's conversation and memory are (`botDirectoryName`, main/services/bot-harness-host.ts).
pub fn bot_folder(agent_dir: &Path, bot_id: &str) -> PathBuf {
    agent_dir.join("bots").join(aiden_bot_runtime::harness_host::bot_directory_name(bot_id).unwrap())
}

/// Ticks other things for a Bot.
pub async fn tick(bots: &Arc<CliBots>, bot_id: &str, ticked: &Ticked<'_>) {
    let _ = save_access(bots, bot_id, custom_access(bots, ticked).await).await.unwrap();
}
