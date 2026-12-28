//! The harness builds the app's environment itself, so a test could set a variable that the shipped
//! app never sees. Each name has to be one the launch captures, or one of these.

use std::collections::BTreeSet;

/// Variables only tests set: the shipped app must never take them.
pub const TEST_ENV_NAMES: &[&str] = &[
    // The host: no power assertions, no Apple Foundation Models helper, no browser engine, no
    // Keychain, and a Remote server on loopback only.
    "AIDEN_E2E_KEEP_AWAKE_LOG",
    "AIDEN_E2E_KEEP_AWAKE_IDLE_SECONDS",
    "AIDEN_E2E_KEEP_AWAKE_ON_BATTERY",
    aiden_desktop::foundation_models::FOUNDATION_MODELS_HELPER_ENV,
    "AIDEN_BROWSER_ENGINE_DISCOVERY",
    "AIDEN_BOT_CAPABILITY_TEST_HELPER",
    "AIDEN_BOT_CAPABILITY_IN_MEMORY_ANCHOR",
    "AIDEN_REMOTE_LOOPBACK_ONLY",
    // Fewer model calls, a clone from a folder, a stand-in for openrouter.ai, and design mode
    // without live apps.
    aiden_desktop::turns::titles::DISABLE_CHAT_TITLES_ENV,
    "AIDEN_TEST_ALLOW_FILE_CLONE",
    "AIDEN_E2E_OPENROUTER_REDIRECT_ORIGIN",
    "AIDEN_E2E_DESIGN_LIVE_OFF_ALL",
];

/// Variables design mode takes from the whole process environment, not from the launch's list
/// (`design::launch_env`): its own test switches, and the credentials it keeps from the app it starts.
const DESIGN_PROCESS_ENV_NAMES: &[&str] = &[
    "AIDEN_E2E_DESIGN_APP_GRACE_MS",
    "AIDEN_E2E_DESIGN_APP_NODE_MODULES",
    "AIDEN_E2E_DESIGN_BOARD_NODE_MODULES",
    "AIDEN_E2E_DESIGN_NODE_MISSING",
    "AWS_BEARER_TOKEN_BEDROCK",
    "GH_TOKEN",
];

/// A flag of a removed feature; the test shows that it does nothing.
const REMOVED_ENV_NAMES: &[&str] = &["AIDEN_EXPERIMENTAL_DESIGN_STUDIO"];

/// Fails for a variable that would never reach the shipped app.
pub(crate) fn assert_known<'a>(names: impl IntoIterator<Item = &'a str>) {
    let launch = aiden_desktop::launch::env_names::all();
    let tests: BTreeSet<&str> =
        [TEST_ENV_NAMES, DESIGN_PROCESS_ENV_NAMES, REMOVED_ENV_NAMES].into_iter().flatten().copied().collect();
    for name in names {
        assert!(
            launch.contains(name) || tests.contains(name),
            "the shipped app never reads {name}: add it to aiden_desktop::launch::env_names, or to \
             aiden_e2e::env_names if only tests may set it"
        );
    }
}
