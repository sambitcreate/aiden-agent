//! `~/.aws/config` and `~/.aws/credentials` (`@smithy/core/config`, `shared-ini-file-loader`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::provider_env::ProviderEnv;

/// The settings of one section.
pub type Section = BTreeMap<String, String>;

/// What a section's name can begin with: `[profile work]`, `[sso-session company]`.
const SECTION_KINDS: [&str; 3] = ["profile", "sso-session", "services"];
const DEFAULT_PROFILE: &str = "default";

/// `parseIni`, with `profile work` for `[profile "work"]`. A setting of an indented block is
/// `block.name`.
fn parse_ini(text: &str) -> BTreeMap<String, Section> {
    let mut sections: BTreeMap<String, Section> = BTreeMap::new();
    let mut section: Option<String> = None;
    let mut block: Option<String> = None;
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = without_comment(line).trim();
        if let Some(name) = trimmed.strip_prefix('[').and_then(|name| name.strip_suffix(']')) {
            block = None;
            section = section_name(name);
            continue;
        }
        let Some(current) = &section else { continue };
        let Some((name, value)) = trimmed.split_once('=').filter(|(name, _)| !name.is_empty()) else { continue };
        let (name, value) = (name.trim(), value.trim());
        if value.is_empty() {
            block = Some(name.to_owned());
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            block = None;
        }
        let key = block.as_ref().map_or_else(|| name.to_owned(), |block| format!("{block}.{name}"));
        sections.entry(current.clone()).or_default().insert(key, value.to_owned());
    }
    sections
}

/// A `#` or `;` begins a comment at the start of a line or after a space.
fn without_comment(line: &str) -> &str {
    let mut before = ' ';
    for (at, char) in line.char_indices() {
        if matches!(char, ';' | '#') && before.is_whitespace() {
            return &line[..at];
        }
        before = char;
    }
    line
}

fn section_name(name: &str) -> Option<String> {
    let Some((kind, rest)) = name.split_once(char::is_whitespace) else { return Some(name.to_owned()) };
    let quoted = |quote: char| rest.strip_prefix(quote).and_then(|rest| rest.strip_suffix(quote));
    let rest = quoted('"').or_else(|| quoted('\'')).unwrap_or(rest);
    let plain = |char: char| char.is_ascii_alphanumeric() || "_-@+.%:/".contains(char);
    if rest.is_empty() || !rest.chars().all(plain) {
        return Some(name.to_owned());
    }
    SECTION_KINDS.contains(&kind).then(|| format!("{kind} {rest}"))
}

/// The folder of the person's files.
pub(super) fn home(env: &ProviderEnv) -> PathBuf {
    PathBuf::from(env.from_environment("HOME").or_else(|| env.from_environment("USERPROFILE")).unwrap_or("/"))
}

fn read(env: &ProviderEnv, variable: &str, name: &str) -> BTreeMap<String, Section> {
    let path = match env.from_environment(variable) {
        Some(path) => path.strip_prefix("~/").map_or_else(|| PathBuf::from(path), |rest| home(env).join(rest)),
        None => home(env).join(".aws").join(name),
    };
    // A missing file is an empty one.
    std::fs::read_to_string(path).map(|text| parse_ini(&text)).unwrap_or_default()
}

/// The profiles and single sign-ons of this person.
#[derive(Debug, Default)]
pub struct Profiles {
    profiles: BTreeMap<String, Section>,
    sso_sessions: BTreeMap<String, Section>,
}

impl Profiles {
    /// `parseKnownFiles` and `loadSsoSessionData`.
    pub fn load(env: &ProviderEnv) -> Self {
        let mut found = Self::default();
        for (name, section) in read(env, "AWS_CONFIG_FILE", "config") {
            match name.split_once(' ') {
                Some(("profile", name)) => found.profiles.entry(name.to_owned()).or_default().extend(section),
                Some(("sso-session", name)) => drop(found.sso_sessions.insert(name.to_owned(), section)),
                // Comes first, so that `[profile default]` wins.
                None if name == DEFAULT_PROFILE => found.profiles.entry(name).or_default().extend(section),
                _ => {}
            }
        }
        for (name, section) in read(env, "AWS_SHARED_CREDENTIALS_FILE", "credentials") {
            found.profiles.entry(name).or_default().extend(section);
        }
        found
    }

    pub fn get(&self, name: &str) -> Option<&Section> {
        self.profiles.get(name)
    }

    pub(super) fn sso_session(&self, name: &str) -> Option<&Section> {
        self.sso_sessions.get(name)
    }
}

/// The chosen profile (`getProfileName`).
pub fn profile_name(env: &ProviderEnv) -> &str {
    env.get("AWS_PROFILE").unwrap_or(DEFAULT_PROFILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_comments_and_blocks_are_read_as_the_sdk_does() {
        let text = "ignored = 1\r\n[default]\r\nregion = eu-west-1 ; here\n[profile \"my work\"]\nx = 1\n\
                    [profile work]\nregion=us-east-2 # there\ncredential_process = /bin/get --key=a#b\n\
                    s3 =\n  addressing_style = path\noutput = json\n[plugins x]\na = 1\n[sso-session me@corp]\nsso_region = a\n";
        let parsed = parse_ini(text);
        assert_eq!(parsed["default"]["region"], "eu-west-1");
        let work = &parsed["profile work"];
        assert_eq!(work["region"], "us-east-2");
        assert_eq!(work["credential_process"], "/bin/get --key=a#b");
        assert_eq!(work["s3.addressing_style"], "path");
        assert_eq!(work["output"], "json");
        assert_eq!(parsed["sso-session me@corp"]["sso_region"], "a");
        assert!(!parsed.contains_key("plugins x"));
    }
}
