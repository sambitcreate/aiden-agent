//! A Bot's own browser profile and persistent partition
//! (`main/services/browser/bot-profile.ts` and `bot-runtime/harness-host.ts`).
//!
//! A Bot's browser profile lives outside the person's profile list. Its id is `bot:<botId>`,
//! and its cookies, storage and cache sit in a persistent partition named after the Bot's
//! directory, so they never mix with the person's workspace browsing.

/// `BOT_BROWSER_PROFILE_PREFIX`.
pub const BOT_BROWSER_PROFILE_PREFIX: &str = "bot:";

const MAX_BOT_ID_LENGTH: usize = 200;

/// `assertBotId`: a Bot id has at most 200 characters and no control characters or path
/// separators (the Bot's directory and browser partition are named after it).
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

/// `botBrowserProfileId`: a Bot's browser profile id, `bot:<botId>`.
pub fn bot_browser_profile_id(bot_id: &str) -> Result<String, String> {
    // Validates the id the same way the Bot's home directory does.
    bot_directory_name(bot_id)?;
    Ok(format!("{BOT_BROWSER_PROFILE_PREFIX}{bot_id}"))
}

/// `isBotBrowserProfileId`: whether a profile id names a Bot's own profile, not a person's.
pub fn is_bot_browser_profile_id(id: &str) -> bool {
    id.starts_with(BOT_BROWSER_PROFILE_PREFIX) && id.len() > BOT_BROWSER_PROFILE_PREFIX.len()
}

/// `botIdOfBrowserProfile`: the Bot id behind a Bot profile id, or `None` for any other
/// profile.
pub fn bot_id_of_browser_profile(id: &str) -> Option<&str> {
    is_bot_browser_profile_id(id).then(|| &id[BOT_BROWSER_PROFILE_PREFIX.len()..])
}

/// `botBrowserPartition`: the persistent Electron partition that holds one Bot's browser data.
pub fn bot_browser_partition(bot_id: &str) -> Result<String, String> {
    Ok(format!("persist:aiden-bot-{}", bot_directory_name(bot_id)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_profile_id_round_trips_and_validates_its_bot_id() {
        let id = bot_browser_profile_id("bot:2f1c").expect("valid bot id");
        assert_eq!(id, "bot:bot:2f1c");
        assert!(is_bot_browser_profile_id(&id));
        assert_eq!(bot_id_of_browser_profile(&id), Some("bot:2f1c"));
        for personal in ["default", "private", "profile-0b6d0d2f-8e47-4d61-9f43-3d4f0b9a1e2c"] {
            assert!(!is_bot_browser_profile_id(personal), "{personal}");
            assert_eq!(bot_id_of_browser_profile(personal), None, "{personal}");
        }
        assert!(!is_bot_browser_profile_id("bot:"));
        assert!(bot_browser_profile_id("bot:../x/y").is_err());
        assert!(bot_browser_partition("").is_err());
        assert_eq!(bot_browser_partition("bot:2f1c").expect("partition"), "persist:aiden-bot-bot~3a2f1c");
        assert_ne!(bot_browser_partition("bot:2f1c"), bot_browser_partition("bot:9a77"));
    }
}
