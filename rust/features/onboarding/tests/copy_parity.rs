//! Rust-only: every fixed string the onboarding overlay draws appears verbatim in the React
//! source it was taken from (JSX whitespace collapsed as the browser does).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing sources")]

use std::path::PathBuf;

use aiden_feature_onboarding::machine::{Step, copy as machine_copy};
use aiden_feature_onboarding::view::copy::*;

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
fn onboarding_copy_matches_the_react_flow() {
    let rel = "renderer/components/onboarding-flow.tsx";
    assert_all_in(
        rel,
        &[
            TITLE,
            SR_DESCRIPTION,
            BLURB,
            PROGRESS,
            SET_UP_LATER,
            CHECKING,
            TRY_AGAIN,
            PROFILE_TITLE,
            PROFILE_BODY,
            NAME,
            NAME_PLACEHOLDER,
            STORED_PRIVATELY,
            PROVIDER_TITLE,
            PROVIDER_BODY,
            CHOOSE_ANOTHER,
            LOADING_PROVIDERS,
            PROVIDERS_FAILED,
            SKIPPED,
            SKIPPED_BODY,
            TOUR_TITLE,
            EXPLORE,
            OTHER,
            DEVICES,
            PROMPT_CACHE,
            IMAGE_KEYS,
            BACK,
            NEXT,
            CONTINUE,
            START,
            machine_copy::NO_CHAT_MODEL,
            machine_copy::PROFILE_FAILED,
            machine_copy::CONNECTION_SAVE_FAILED,
            machine_copy::FINISH_FAILED,
        ],
    );
    let src = source(rel);
    assert!(src.contains(&tts_privacy("{localComputerNoun(capabilities.platform)}")));
    for step in [Step::Profile, Step::Provider, Step::Tour] {
        assert!(src.contains(&format!("{}: \"{}\"", step.id(), step.label())), "{:?}", step);
    }
}

#[test]
fn usage_row_copy_matches_the_react_row() {
    assert_all_in(
        "renderer/components/usage-data.tsx",
        &[USAGE_DATA_LABEL, USAGE_DATA_SUMMARY, USAGE_DATA_ENV_DISABLED, machine_copy::USAGE_SAVE_FAILED],
    );
}
