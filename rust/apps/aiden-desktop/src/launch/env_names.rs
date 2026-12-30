//! Every environment variable the app reads. The launch captures these and nothing else, so a name
//! that is missing here is never set for the app, whatever a test that builds its own snapshot says.

use std::collections::BTreeSet;

use aiden_image_generation::runtime::image_generation_env_var;
use aiden_image_generation::types::ImageGenerationProviderId;

/// What the app's modules look up in the snapshot, from their own lists where they have one.
pub const MODULE_ENV_NAMES: &[&[&str]] = &[
    aiden_subagents::feature_flag::SUBAGENT_FEATURE_FLAGS,
    // A stdio connector's login identity and terminal (`mcp-stdio-transport.ts`).
    &aiden_mcp::transport::DEFAULT_INHERITED_ENV_VARS,
    // The proxy of the ChatGPT / Codex connection.
    &aiden_providers::codex_transport::CODEX_PROXY_ENV,
    // Provider keys; Pi's own are in `aiden_pi_ai::env_api_keys`.
    &[
        aiden_providers::concentrate_provider::CONCENTRATE_API_KEY_ENV,
        image_generation_env_var(ImageGenerationProviderId::Openrouter),
        image_generation_env_var(ImageGenerationProviderId::Replicate),
        image_generation_env_var(ImageGenerationProviderId::Fal),
    ],
    // Usage data: the two ways to turn it off, and the development log.
    &["DO_NOT_TRACK", "AIDEN_ANALYTICS", "AIDEN_ANALYTICS_DEBUG"],
    // Features that can be turned off, or on, for one launch.
    &[
        "AIDEN_HOOKS",
        "AIDEN_DISABLE_ANTIGRAVITY",
        "AIDEN_DEV_GLOBAL_SHORTCUTS",
        aiden_design_core::feature_flags::DESIGN_MODE_KILL_SWITCH,
        aiden_design_core::feature_flags::DESIGN_LIVE_KILL_SWITCH,
        aiden_design_core::feature_flags::CREATE_IMAGES_FEATURE_FLAG,
        aiden_devices::feature_flag::DEVICES_FEATURE_FLAG,
        aiden_live::gemini_live::feature_flag::GEMINI_LIVE_FEATURE_FLAG,
        aiden_live::gemini_live::feature_flag::GEMINI_LIVE_SCREEN_FLAG,
        aiden_live::gemini_live::live_chat_tools_main::GEMINI_LIVE_CHAT_FLAG,
        aiden_web::search::rollout::WEB_SEARCH_PROVIDER_ZOO_ENABLED_ENV,
    ],
    // Where the Android tools and Java are (`local-device-host.ts`).
    &["ANDROID_HOME", "ANDROID_SDK_ROOT", "JAVA_HOME"],
    // Which Git runs, and the configuration files it reads (`git-executable.ts`, `git.ts`).
    &["DEVELOPER_DIR", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM", "GIT_CONFIG_NOSYSTEM"],
    // The 12 or 24 hour clock.
    &["LC_TIME"],
];

/// [`super::ENV_NAMES`] and [`MODULE_ENV_NAMES`] with Pi's provider keys and settings, each name once.
pub fn all() -> BTreeSet<&'static str> {
    super::ENV_NAMES
        .into_iter()
        .chain(MODULE_ENV_NAMES.iter().copied().flatten().copied())
        .chain(aiden_pi_ai::env_api_keys::api_key_env_names())
        .chain(aiden_pi_ai::provider_env::provider_env_names())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use aiden_core::EnvSnapshot;
    use aiden_subagent_tools::workflow::resume_service::is_interactive_attended_desktop_launch;
    use aiden_subagents::feature_flag::{
        SUBAGENT_FEATURE_FLAGS, subagent_child_write_enabled, subagent_workflow_resume_enabled,
    };

    use crate::launch::{DesktopArgs, attended_or_headless};

    /// What `main` captures when the process has `pairs`, and marks for its arguments.
    fn launched(pairs: &[(&str, &str)], args: &DesktopArgs) -> EnvSnapshot {
        let names = super::all();
        let captured = pairs.iter().copied().filter(|(name, _)| names.contains(name));
        attended_or_headless(EnvSnapshot::from_pairs(captured), args)
    }

    fn map(env: &EnvSnapshot) -> HashMap<String, String> {
        env.iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect()
    }

    /// rust-only: a person's `AIDEN_SUBAGENT_…=0` reaches the shipped app, for every helper switch
    #[test]
    fn a_helper_switch_set_to_0_is_off_in_the_launched_app() {
        let env = |pairs: &[(&str, &str)]| map(&launched(pairs, &DesktopArgs::default()));
        assert!(subagent_workflow_resume_enabled(&env(&[])));
        assert!(subagent_child_write_enabled(&env(&[])));
        assert!(!subagent_workflow_resume_enabled(&env(&[("AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED", "0")])));
        assert!(!subagent_child_write_enabled(&env(&[("AIDEN_SUBAGENT_CHILD_WRITE_ENABLED", "0")])));
        for parent in ["AIDEN_SUBAGENTS_ENABLED", "AIDEN_SUBAGENTS_V2_ENABLED"] {
            assert!(!subagent_child_write_enabled(&env(&[(parent, "0")])), "{parent}");
        }
        for name in SUBAGENT_FEATURE_FLAGS {
            assert_eq!(env(&[(name, "0")]).get(*name).map(String::as_str), Some("0"), "{name} is lost at launch");
        }
    }

    /// rust-only: a start with nobody at the window never looks attended, so no interrupted
    /// workflow goes on by itself there (`isInteractiveAttendedDesktopLaunch`)
    #[test]
    fn an_unattended_start_is_never_taken_for_a_persons_own() {
        let attended = |pairs: &[(&str, &str)], args: &DesktopArgs| {
            is_interactive_attended_desktop_launch(&map(&launched(pairs, args)), false, false)
        };
        let plain = DesktopArgs::default();
        assert!(attended(&[("HOME", "/home/pat"), ("NODE_ENV", "production")], &plain));
        for marker in [
            ("CI", "true"),
            ("NODE_ENV", "test"),
            ("AIDEN_E2E", "1"),
            ("AIDEN_SMOKE", "1"),
            ("AIDEN_PACKAGED_SOAK", "1"),
            ("AIDEN_HEADLESS", "1"),
        ] {
            assert!(!attended(&[marker], &plain), "{}={} is lost at launch", marker.0, marker.1);
        }
        let scratch = DesktopArgs { profile_dir: Some(PathBuf::from("/tmp/profile")), ..DesktopArgs::default() };
        assert!(!attended(&[], &scratch), "--profile-dir");
    }

    /// rust-only: the choices documented for one launch reach the module that asks for them
    #[test]
    fn the_documented_switches_and_keys_reach_their_modules() {
        let env = |pairs: &[(&str, &str)]| launched(pairs, &DesktopArgs::default());
        for off in [("DO_NOT_TRACK", "1"), ("AIDEN_ANALYTICS", "0")] {
            assert!(aiden_analytics::consent::env_disables_analytics(&env(&[off])), "{}", off.0);
        }
        let studio = |pairs: &[(&str, &str)]| aiden_design_core::feature_flags::studio_capabilities(&env(pairs));
        assert!(!studio(&[("AIDEN_DESIGN_MODE", "off")]).design_mode);
        assert!(!studio(&[("AIDEN_DESIGN_LIVE", "0")]).design_live);
        assert!(studio(&[("AIDEN_EXPERIMENTAL_CREATE_IMAGES", "true")]).create_images);
        let live = map(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "0")]));
        assert!(!aiden_live::gemini_live::feature_flag::gemini_live_enabled(&live));
        let key = env(&[("OPENROUTER_API_KEY", "key")]);
        let lookup = |name: &str| key.get(name).map(str::to_owned);
        assert_eq!(aiden_pi_ai::env_api_keys::env_api_key("openrouter", &lookup).as_deref(), Some("key"));
        let aws = env(&[("AWS_ACCESS_KEY_ID", "id"), ("AWS_SECRET_ACCESS_KEY", "secret")]);
        let lookup = |name: &str| aws.get(name).map(str::to_owned);
        assert!(aiden_pi_ai::env_api_keys::ambient_sign_in("amazon-bedrock", &lookup, &|_| false).is_some());
    }
}
