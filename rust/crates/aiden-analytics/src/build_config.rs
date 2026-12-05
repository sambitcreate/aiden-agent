//! The PostHog project key and release channel baked into a build (`analytics-build-config.ts`,
//! `scripts/analytics-build-config.mjs`).
//!
//! Development, test and every v0.1 build carry no key, so nothing can ever be sent. Only a build
//! with the `distribution` cargo feature reads `AIDEN_POSTHOG_PROJECT_KEY` from the build
//! environment (`option_env!`, so the key never touches the repository or the disk), and a
//! malformed key fails that build at compile time without echoing the key.

/// A build's release channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// A production release.
    Release,
    /// A pre-release (`-` in the version).
    Beta,
    /// Development, test and every non-distribution build.
    Dev,
}

impl Channel {
    /// The super-property value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Beta => "beta",
            Self::Dev => "dev",
        }
    }
}

/// `AnalyticsBuildConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalyticsBuildConfig<'a> {
    /// The PostHog project key (distribution builds that set one).
    pub project_key: Option<&'a str>,
    /// The release channel.
    pub channel: Channel,
}

/// What `resolve_analytics_build_config` decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBuildConfig<'a> {
    /// The configuration to compile in.
    pub config: AnalyticsBuildConfig<'a>,
    /// A warning for the build log (a distribution build without a key).
    pub warning: Option<&'static str>,
}

/// A distribution build's key is not a PostHog project key. The message never echoes the value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("AIDEN_POSTHOG_PROJECT_KEY is not a PostHog project key (phc_\u{2026}).")]
pub struct MalformedProjectKey;

const fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// `^phc_[A-Za-z0-9_-]{20,100}$`.
pub const fn is_project_key(key: &str) -> bool {
    let b = key.as_bytes();
    if b.len() < 24 || b.len() > 104 || b[0] != b'p' || b[1] != b'h' || b[2] != b'c' || b[3] != b'_' {
        return false;
    }
    let mut i = 4;
    while i < b.len() {
        if !is_key_byte(b[i]) {
            return false;
        }
        i += 1;
    }
    true
}

const fn is_trim_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// The key with surrounding ASCII whitespace removed (`.trim()` on what a CI secret carries).
pub const fn trim_key(key: &str) -> &str {
    let mut bytes = key.as_bytes();
    while let [first, rest @ ..] = bytes {
        if !is_trim_byte(*first) {
            break;
        }
        bytes = rest;
    }
    while let [rest @ .., last] = bytes {
        if !is_trim_byte(*last) {
            break;
        }
        bytes = rest;
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => "",
    }
}

/// `resolveAnalyticsBuildConfig`: `None` for a non-distribution build, which keeps the keyless
/// configuration. A distribution build is `beta` when its version has a pre-release tag.
pub fn resolve_analytics_build_config<'a>(
    distribution: bool,
    project_key: Option<&'a str>,
    version: &str,
) -> Result<Option<ResolvedBuildConfig<'a>>, MalformedProjectKey> {
    if !distribution {
        return Ok(None);
    }
    let channel = if version.contains('-') { Channel::Beta } else { Channel::Release };
    let key = project_key.map(trim_key).unwrap_or("");
    if key.is_empty() {
        return Ok(Some(ResolvedBuildConfig {
            config: AnalyticsBuildConfig { project_key: None, channel },
            warning: Some(
                "AIDEN_POSTHOG_PROJECT_KEY is not set: this distribution build cannot send usage data. Release builds must set it.",
            ),
        }));
    }
    if !is_project_key(key) {
        return Err(MalformedProjectKey);
    }
    Ok(Some(ResolvedBuildConfig { config: AnalyticsBuildConfig { project_key: Some(key), channel }, warning: None }))
}

/// The keyless configuration every non-distribution build compiles in.
pub const KEYLESS_BUILD_CONFIG: AnalyticsBuildConfig<'static> =
    AnalyticsBuildConfig { project_key: None, channel: Channel::Dev };

#[cfg(feature = "distribution")]
const BUILD_KEY: Option<&str> = match option_env!("AIDEN_POSTHOG_PROJECT_KEY") {
    Some(raw) => {
        let key = trim_key(raw);
        if key.is_empty() {
            None
        } else {
            assert!(is_project_key(key), "AIDEN_POSTHOG_PROJECT_KEY is not a PostHog project key (phc_...).");
            Some(key)
        }
    }
    None => None,
};

/// `ANALYTICS_BUILD_CONFIG`: what this build carries.
#[cfg(feature = "distribution")]
pub const ANALYTICS_BUILD_CONFIG: AnalyticsBuildConfig<'static> = AnalyticsBuildConfig {
    project_key: BUILD_KEY,
    channel: if has_prerelease(env!("CARGO_PKG_VERSION")) { Channel::Beta } else { Channel::Release },
};

/// `ANALYTICS_BUILD_CONFIG`: what this build carries (keyless).
#[cfg(not(feature = "distribution"))]
pub const ANALYTICS_BUILD_CONFIG: AnalyticsBuildConfig<'static> = KEYLESS_BUILD_CONFIG;

#[cfg(feature = "distribution")]
const fn has_prerelease(version: &str) -> bool {
    let b = version.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'-' {
            return true;
        }
        i += 1;
    }
    false
}
