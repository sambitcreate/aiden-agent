//! Rust-only: every fixed string the ported Settings pages and onboarding draw appears verbatim
//! in the React source it was taken from, so the copy cannot drift from the Electron app
//! (whitespace in JSX text is collapsed as the browser does).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing sources")]

use std::path::PathBuf;

use aiden_feature_settings::{about, appearance, approvals, shortcuts};

/// A React source under the repository root, its whitespace collapsed.
fn source(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").join(rel);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn assert_all_in(rel: &str, strings: &[&str]) {
    let src = source(rel);
    let missing: Vec<&&str> = strings.iter().filter(|s| !src.contains(**s)).collect();
    assert!(missing.is_empty(), "{rel} lacks {missing:#?}");
}

#[test]
fn appearance_copy_matches_the_react_page() {
    use appearance::copy::*;
    assert_all_in(
        "renderer/components/settings/appearance-settings.tsx",
        &[
            TITLE,
            NOT_SAVED,
            RETRY,
            SAVE_FAILED,
            MODE_FAILED,
            THEME,
            THEME_MODE,
            THEMES,
            CHAT,
            WORK_DETAILS,
            COLLAPSE,
            TOOL_ACTIVITY,
            TOOL_ACTIVITY_DESCRIPTION,
            BUSY_SEND,
            CONTEXT_USAGE,
            CONTEXT_USAGE_DESCRIPTION,
            CHAT_WIDTH,
            CHAT_WIDTH_DESCRIPTION,
            SIDEBAR,
            SIDEBAR_DESCRIPTION,
        ],
    );
    assert_all_in("renderer/components/settings/sidebar-view-picker.tsx", &[BY_WORKSPACE, RECENT_ONLY]);
    // v0.75 moved the second half of three descriptions behind a hint
    // (`949c8031c2:renderer/components/settings/appearance-settings.tsx:659-685`, :713-721); the
    // checkout is older.
    assert_eq!(WORK_DETAILS_DESCRIPTION, "Choose how much tool activity to show.");
    assert_eq!(
        WORK_DETAILS_HINT,
        "Verbose keeps tool activity open in history. Thinking stays one line until you open it."
    );
    assert_eq!(BUSY_SEND_DESCRIPTION, "Enter and the Send button use this default while a response runs.");
    assert_eq!(BUSY_SEND_HINT, "Cmd/Ctrl+Enter uses the other action. Steer accepts text only.");
    assert_eq!(COLLAPSE_DESCRIPTION, "Choose when to automatically collapse work previews.");
    assert_eq!(COLLAPSE_HINT, "Verbose keeps previews open; manual choices always take priority.");
}

#[test]
fn approvals_copy_matches_the_react_page() {
    use approvals::copy::*;
    let rel = "renderer/components/settings/approval-mode-settings.tsx";
    assert_all_in(
        rel,
        &[WHAT_CHANGED, GOT_IT, CHANGE_FAILED, WHEN_AIDEN_ASKS, HINT_TOPIC, HINT, MODE_GROUP, AUTO_NEEDS_MODEL],
    );
    // Main names the setting when the save fails (v0.74 `approval-mode-settings.tsx:143`); the
    // checkout is v0.72, which did not.
    assert_eq!(GOT_IT_FAILED, "Couldn’t dismiss the approval changes note.");
    let src = source(rel);
    for line in changes("{computer}", "{APPROVAL_MODE_LABELS[mode]}") {
        assert!(src.contains(&line), "{rel} lacks {line}");
    }
}

#[test]
fn shortcuts_copy_matches_the_react_page() {
    use shortcuts::copy::*;
    assert_all_in(
        "renderer/components/settings/shortcut-settings.tsx",
        &[
            TITLE,
            DESCRIPTION,
            SEARCH_NOUN,
            SEARCH_PLACEHOLDER,
            GLOBAL,
            IN_APP,
            IN_APP_BADGE,
            GLOBAL_ACTIVE,
            GLOBAL_UNAVAILABLE,
            GLOBAL_OFF,
            DISABLED,
            DEFAULT,
            CUSTOM,
            BUILT_IN_KEYS,
            BUILT_IN_INTRO,
            &built_in_sheet_note("${prettyAccelerator(sheetBinding)}"),
        ],
    );
    assert_all_in("renderer/components/keyboard-shortcuts-dialog.tsx", &[BUILT_IN_OR]);
}

#[test]
fn about_copy_matches_the_react_page() {
    use about::copy::*;
    assert_all_in(
        "renderer/components/settings/about-settings.tsx",
        &[
            APPLICATION,
            DEFAULT_NAME,
            BUILD_UNAVAILABLE,
            BUILD_LOADING,
            GITHUB,
            GITHUB_LABEL,
            ONBOARDING,
            ONBOARDING_DESCRIPTION,
            SHOW_ONBOARDING,
            OPENING,
            ONBOARDING_FAILED,
            SOFTWARE_UPDATE,
            OPEN_RELEASES,
            CHECK,
            CHECKING,
            DOWNLOADING,
            TRY_AGAIN,
            UPDATE_AND_RESTART,
            UP_TO_DATE,
            UNAVAILABLE_LINUX,
            UNAVAILABLE,
            CHECK_FAILED,
            RESTART_FAILED,
        ],
    );
    assert_all_in(
        "renderer/components/usage-data.tsx",
        &[
            USAGE_DATA,
            USAGE_DATA_LABEL,
            USAGE_DATA_DESCRIPTION,
            USAGE_DATA_ENV_DISABLED,
            USAGE_DATA_NO_KEY,
            USAGE_DATA_SAVE_FAILED,
        ],
    );
}
