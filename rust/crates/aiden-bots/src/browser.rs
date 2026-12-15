//! A Bot's own browser profile and workspace admission:
//! `main/services/browser/bot-profile.ts`, `bot-workspaces.ts` and `core.ts`'s
//! `browserPartition`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use sha2::{Digest, Sha256};

/// `BOT_BROWSER_PROFILE_PREFIX`.
pub const BOT_BROWSER_PROFILE_PREFIX: &str = "bot:";

const MAX_BOT_ID_LENGTH: usize = 200;

/// `assertBotId` from `bot-runtime/harness-host.ts`.
pub fn assert_bot_id(bot_id: &str) -> Result<(), String> {
    let chars: Vec<char> = bot_id.chars().collect();
    let unsafe_char = chars.iter().any(|c| (*c as u32) < 0x20 || (*c as u32) == 0x7f || *c == '/' || *c == '\\');
    if chars.is_empty() || chars.len() > MAX_BOT_ID_LENGTH || unsafe_char {
        return Err(format!("Invalid Bot id: {}", aiden_json::to_string(&aiden_json::Value::from(bot_id))));
    }
    Ok(())
}

/// `botDirectoryName`: a single safe path segment for a Bot id.
pub fn bot_directory_name(bot_id: &str) -> Result<String, String> {
    assert_bot_id(bot_id)?;
    let mut name = String::new();
    for character in bot_id.chars() {
        if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
            name.push(character);
            continue;
        }
        let mut buffer = [0u8; 4];
        for byte in character.encode_utf8(&mut buffer).as_bytes() {
            name.push_str(&format!("~{byte:02x}"));
        }
    }
    Ok(name)
}

/// Inverse of [`bot_directory_name`].
pub fn bot_id_from_directory_name(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'~' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            if !hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else if bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_' || bytes[index] == b'-' {
            out.push(bytes[index]);
            index += 1;
        } else {
            return None;
        }
    }
    let bot_id = String::from_utf8(out).ok()?;
    (bot_directory_name(&bot_id).ok()? == name).then_some(bot_id)
}

/// `botBrowserProfileId`: `bot:<botId>`.
pub fn bot_browser_profile_id(bot_id: &str) -> Result<String, String> {
    bot_directory_name(bot_id)?;
    Ok(format!("{BOT_BROWSER_PROFILE_PREFIX}{bot_id}"))
}

/// `isBotBrowserProfileId`.
pub fn is_bot_browser_profile_id(id: &str) -> bool {
    id.starts_with(BOT_BROWSER_PROFILE_PREFIX) && id.len() > BOT_BROWSER_PROFILE_PREFIX.len()
}

/// `botIdOfBrowserProfile`.
pub fn bot_id_of_browser_profile(id: &str) -> Option<&str> {
    is_bot_browser_profile_id(id).then(|| &id[BOT_BROWSER_PROFILE_PREFIX.len()..])
}

/// `botBrowserPartition`: `persist:aiden-bot-<directoryName>`.
pub fn bot_browser_partition(bot_id: &str) -> Result<String, String> {
    Ok(format!("persist:aiden-bot-{}", bot_directory_name(bot_id)?))
}

/// `browserPartition`: `persist:aiden-browser-profile-<sha256(JSON.stringify(profileId)).slice(0,32)>`.
pub fn browser_partition(profile_id: &str, incognito: bool) -> String {
    let json = aiden_json::to_string(&aiden_json::Value::from(profile_id));
    let digest = Sha256::digest(json.as_bytes());
    let hex = digest.iter().map(|b| format!("{b:02x}")).collect::<String>();
    format!(
        "{}aiden-browser-{}{}",
        if incognito { "" } else { "persist:" },
        if incognito { "private-" } else { "profile-" },
        &hex[..32]
    )
}

fn browser_workspaces() -> &'static Mutex<HashMap<String, String>> {
    static MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `registerBotBrowserWorkspace`.
pub fn register_bot_browser_workspace(workspace_id: &str, bot_id: &str) -> Result<(), String> {
    if workspace_id.is_empty() || bot_id.is_empty() {
        return Err("A Bot browser needs its Bot and workspace.".to_owned());
    }
    let mut map = browser_workspaces().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(current) = map.get(workspace_id)
        && current != bot_id
    {
        return Err("This browser workspace belongs to another Bot.".to_owned());
    }
    map.insert(workspace_id.to_owned(), bot_id.to_owned());
    Ok(())
}

/// `botIdForBrowserWorkspace`.
pub fn bot_id_for_browser_workspace(workspace_id: &str) -> Option<String> {
    browser_workspaces().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(workspace_id).cloned()
}

/// `browserWorkspacesOfBot`.
pub fn browser_workspaces_of_bot(bot_id: &str) -> Vec<String> {
    browser_workspaces()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|(_, owner)| owner.as_str() == bot_id)
        .map(|(workspace_id, _)| workspace_id.clone())
        .collect()
}

/// `forgetBotBrowserWorkspace`.
pub fn forget_bot_browser_workspace(bot_id: &str) {
    browser_workspaces().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|_, owner| owner != bot_id);
}
