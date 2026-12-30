//! Rust-only: verifies the onboarding overlay copy matches the canonical `origin/main` `#1047`
//! React onboarding sources (`onboarding-gate.tsx`, `onboarding-flow.tsx`,
//! `onboarding-get-started.tsx`, snapshotted verbatim into
//! `tests/fixtures/onboarding_main_source.txt` until `origin/main` merges) and the repo's
//! `renderer/components/usage-data.tsx` and
//! `renderer/components/settings/gemini-voice-setup-dialog.tsx`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing sources")]

use std::path::PathBuf;

use aiden_feature_onboarding::StarterWorkspaceSafetyChoice;
use aiden_feature_onboarding::machine::{Step, copy as machine_copy};
use aiden_feature_onboarding::view::copy::*;

fn read_normalized(path: &std::path::Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.split_whitespace().collect::<Vec<_>>().join(" ").replace("&amp;", "&")
}

fn repo_source(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").join(rel);
    read_normalized(&path)
}

fn main_onboarding_source() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/onboarding_main_source.txt");
    read_normalized(&path)
}

fn assert_all_in_text(label: &str, src: &str, strings: &[&str]) {
    let missing: Vec<&&str> = strings.iter().filter(|s| !src.contains(**s)).collect();
    assert!(missing.is_empty(), "{label} lacks {missing:#?}");
}

#[test]
fn onboarding_copy_matches_the_react_flow() {
    // v0.75.0 names the whole path (`settingsPathLabel`, `949c8031c2:renderer/shared/settings-section.ts`;
    // `renderer/components/onboarding-flow.tsx:3127`, :3276 and the lines of the other places).
    let mut src = main_onboarding_source();
    for (page, tab) in [
        ("Providers", "Models & Providers → Providers"),
        ("Agent Slider", "Models & Providers → Agent Slider"),
        ("Context & Limits", "Models & Providers → Context & Limits"),
        ("Image Generation", "Web & Media → Image Generation"),
        ("Skills", "Skills & Connectors → Skills"),
        ("Approvals", "Approvals & Automation → Approvals"),
        ("About", "Storage & About → About"),
    ] {
        src = src.replace(&format!("Settings → {page}"), &format!("Settings → {tab}"));
    }

    // Exact step ids from `#1047` `onboarding-flow.tsx`.
    assert_eq!(Step::Profile.id(), "profile");
    assert_eq!(Step::Provider.id(), "provider");
    assert_eq!(Step::Tour.id(), "workspace");

    // Every onboarding screen copy constant must exist verbatim in `#1047` React sources.
    assert_all_in_text(
        "tests/fixtures/onboarding_main_source.txt",
        &src,
        &[
            Step::Profile.label(),
            Step::Provider.label(),
            Step::Tour.label(),
            TITLE,
            SR_DESCRIPTION,
            PROGRESS,
            SET_UP_LATER,
            CHECKING,
            TRY_AGAIN,
            PROFILE_TITLE,
            PROFILE_BODY,
            NAME,
            NAME_PLACEHOLDER,
            APPEARANCE_MODE_LABEL,
            THEMES_LABEL,
            PROVIDER_TITLE,
            PROVIDER_BODY,
            SAVED_CONNECTIONS,
            SIGN_IN_GROUP,
            API_KEYS_GROUP,
            LOCAL_GROUP,
            MORE_PROVIDERS,
            MORE_PROVIDERS_DESC,
            SEARCH_PROVIDERS,
            SEARCH_PROVIDERS_PLACEHOLDER,
            PROVIDERS_LOAD_FAILED,
            API_KEY_LABEL,
            API_KEY_PLACEHOLDER,
            VALIDATE_KEY,
            VALIDATING,
            SERVER_URL_LABEL,
            TAILSCALE_URL_LABEL,
            CHECK_SERVER,
            CHECKING_SERVER,
            OPEN_SIGN_IN_PAGE,
            SUBMIT,
            SUBMITTING,
            NEXT_BLOCKED_CHOOSE_PROVIDER,
            NEXT_BLOCKED_REVIEW_GOOGLE,
            NEXT_BLOCKED_CHATGPT,
            NEXT_BLOCKED_API_KEY,
            NEXT_BLOCKED_TAILSCALE,
            NEXT_BLOCKED_CUSTOM,
            CONNECTING,
            VALIDATING_KEY,
            DISCOVERING_MODELS,
            SKIPPED_BODY,
            TOUR_TITLE,
            TOUR_BODY,
            FOLDER_SECTION,
            FOLDER_NONE,
            FOLDER_CHOOSE,
            FOLDER_CHANGE,
            FOLDER_CLEAR,
            SAFETY_SECTION,
            CHAT_ONLY_DESCRIPTION,
            EXPLORE,
            OTHER,
            PROMPT_CACHE,
            IMAGE_KEYS,
            BOT_FULL_ACCESS_DISCLOSURE,
            BOT_UNKNOWN_ACCESS_DISCLOSURE,
            BACK,
            NEXT,
            CONTINUE,
            START,
            machine_copy::GOOGLE_ACCESS_FAILED,
            machine_copy::NO_CHAT_MODEL,
            machine_copy::PROFILE_FAILED,
            machine_copy::FINISH_FAILED,
            machine_copy::BOT_REVIEW_FIRST_KEPT,
            machine_copy::BOT_ACCESS_SAVE_FAILED,
        ],
    );

    // Dynamic copy templates match the React source phrases (`renderer/shared/approval-mode.ts` and
    // `#1047` `onboarding-flow.tsx` template literals).
    let approval_mode_src = repo_source("renderer/shared/approval-mode.ts");
    let auto_help = starter_approval_help(StarterWorkspaceSafetyChoice::Auto, "Mac");
    let ask_help = starter_approval_help(StarterWorkspaceSafetyChoice::Ask, "Mac");
    assert_all_in_text("renderer/shared/approval-mode.ts", &approval_mode_src, &[&auto_help, &ask_help]);

    let never_warn = never_ask_warning("Mac");
    assert_eq!(
        never_warn,
        "In this starter workspace Aiden won’t ask first, even before a purchase or the first use of your Mac. Your other workspaces and your Bots follow Settings → Approvals & Automation → Approvals."
    );
    assert_all_in_text(
        "tests/fixtures/onboarding_main_source.txt",
        &src,
        &[
            "In this starter workspace Aiden won’t ask first, even before a purchase or the first use of your",
            "Your other workspaces and your Bots follow Settings → Approvals & Automation → Approvals.",
        ],
    );

    let tts = tts_privacy("Mac");
    assert_eq!(
        tts,
        "Read aloud is separate and off by default. Configure it later in Settings → Voice & Speech → Text to Speech. Pressing the speaker sends the latest response text to Google, even for local-model replies; Google charges may apply. Paired phones and tablets use this Mac’s setup; they cannot enable or configure Read aloud themselves. This setup screen does not send speech requests."
    );
    assert_all_in_text(
        "tests/fixtures/onboarding_main_source.txt",
        &src,
        &[
            "Read aloud is separate and off by default. Configure it later in Settings → Voice & Speech → Text to Speech. Pressing the speaker sends the latest response text to Google, even for local-model replies; Google charges may apply. Paired phones and tablets use this",
            "setup; they cannot enable or configure Read aloud themselves. This setup screen does not send speech requests.",
        ],
    );
    assert!(
        !BOT_UNKNOWN_ACCESS_DISCLOSURE.contains("Full access"),
        "B-43: unknown Bot access disclosure must never claim Full access"
    );
    assert!(
        !machine_copy::BOT_REVIEW_FIRST_KEPT.contains("Full access"),
        "B-43: review-first disclosure must never claim Full access"
    );
}

#[test]
fn gemini_access_dialog_copy_matches_the_react_dialog() {
    let src = repo_source("renderer/components/settings/gemini-voice-setup-dialog.tsx");
    assert_all_in_text(
        "renderer/components/settings/gemini-voice-setup-dialog.tsx",
        &src,
        &[
            GOOGLE_ACCESS_BODY,
            GOOGLE_TRANSCRIPTION_BODY,
            GOOGLE_MODELS_BODY,
            GOOGLE_PRIVACY,
            GOOGLE_CLOUD_AUDIO,
            GOOGLE_API_KEY,
            GOOGLE_PASTE_MAC,
            GOOGLE_PASTE_LINUX,
            GOOGLE_PASTE_OTHER,
        ],
    );
}

#[test]
fn usage_row_copy_matches_the_react_row() {
    let src = repo_source("renderer/components/usage-data.tsx");
    assert_all_in_text(
        "renderer/components/usage-data.tsx",
        &src,
        &[USAGE_DATA_LABEL, USAGE_DATA_SUMMARY, USAGE_DATA_ENV_DISABLED, machine_copy::USAGE_SAVE_FAILED],
    );
}
