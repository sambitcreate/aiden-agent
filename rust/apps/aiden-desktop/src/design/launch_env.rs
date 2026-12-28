//! The environment design mode's processes start from: the workspace's own app and the board.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aiden_design_canvas::app_server_a::app_launch_core::provider_key_names;

/// The variables of `env` that hold a model provider's key: neither the person's app nor the board
/// gets them (D7, `providerKeyNames(env, getProviders(), findEnvKeys)`).
pub(super) fn provider_keys(env: &BTreeMap<String, String>) -> Vec<String> {
    use aiden_pi_ai::env_api_keys::{api_key_env_providers, find_env_keys};
    let found = provider_key_names(env, &api_key_env_providers(), |provider, env| {
        let names = find_env_keys(provider, &|name| env.get(name).cloned())?;
        Some(names.into_iter().map(str::to_owned).collect())
    });
    found.into_iter().collect()
}

pub(super) fn base_process_env() -> BTreeMap<String, String> {
    aiden_core::EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

pub(super) fn home_dir_fallback(data_dir: &Path) -> PathBuf {
    let env = aiden_core::EnvSnapshot::capture_all();
    env.non_empty("HOME")
        .or_else(|| env.non_empty("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.to_path_buf())
}
