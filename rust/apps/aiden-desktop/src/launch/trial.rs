//! A trial copy of the app (`xtask package macos --trial`), for trying it beside the Aiden a person
//! already uses. Whatever way it is opened, it has a profile of its own: it never opens the
//! installed app's chats, settings or saved keys, and it leaves global shortcuts and `aiden://`
//! links to that app. `rust/TRY-IT.md` is its page.

use std::path::{Path, PathBuf};

use aiden_core::EnvSnapshot;

/// The file in `Contents/Resources` that makes a copy of the app a trial copy.
pub const TRIAL_MARKER: &str = "trial-copy";
/// The trial copy's folder in `~/Library/Application Support`, and the first words of its Keychain
/// item.
pub const TRIAL_APP_NAME: &str = "Aiden Agent Trial";
/// The trial copy's `~/.aiden`.
pub const TRIAL_CONFIG_DIR: &str = ".aiden-trial";

/// Whether `executable` runs from a trial copy.
#[must_use]
pub fn is_trial_copy(executable: Option<&Path>) -> bool {
    executable
        .and_then(Path::parent)
        .filter(|folder| folder.ends_with("Contents/MacOS"))
        .and_then(Path::parent)
        .is_some_and(|contents| contents.join("Resources").join(TRIAL_MARKER).is_file())
}

/// The launch environment of `executable`: a trial copy's is that of a development profile, which
/// keeps off the installed app's shortcuts, network port and updates, in a folder of its own.
#[must_use]
pub fn launch_environment(env: EnvSnapshot, executable: Option<&Path>) -> EnvSnapshot {
    if !is_trial_copy(executable) {
        return env;
    }
    let env = env.with(aiden_profile::AIDEN_RUNTIME_PROFILE_ENV, "development");
    match aiden_profile::home_dir(&env) {
        Some(home) => {
            let config = home.join(TRIAL_CONFIG_DIR).to_string_lossy().into_owned();
            env.with(aiden_profile::AIDEN_CONFIG_DIR_ENV, config)
        }
        None => env,
    }
}

/// The trial copy's own userData folder in `app_data`; `None` for every other copy.
pub(super) fn user_data(app_data: &Path, executable: Option<&Path>) -> Option<PathBuf> {
    is_trial_copy(executable).then(|| app_data.join(TRIAL_APP_NAME))
}

#[cfg(test)]
mod tests {
    use aiden_core::{EnvSnapshot, Platform};

    use super::{TRIAL_MARKER, launch_environment};
    use crate::launch::resolve_paths_of;
    use crate::providers::services::safe_storage_app_name;
    use crate::singleton::deep_link::takes_over_links;

    /// Opened by a double click, with nothing in the environment that names a profile.
    #[test]
    fn a_trial_copy_never_opens_the_installed_apps_profile_or_takes_its_links() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let bundle = dir.path().join("Aiden Agent.app/Contents");
        let exe = bundle.join("MacOS/aiden-desktop");
        std::fs::create_dir_all(bundle.join("Resources")).unwrap();
        let started = EnvSnapshot::from_pairs([("HOME", home.to_string_lossy().into_owned())]);

        let open = || {
            let env = launch_environment(started.clone(), Some(&exe));
            let paths = resolve_paths_of(&env, Platform::MacOs, Some(&exe), false).unwrap();
            (takes_over_links(&env, Platform::MacOs, Some(&exe), false), paths)
        };
        let (links, installed) = open();
        assert!(links);
        assert_eq!(installed.user_data, home.join("Library/Application Support/Aiden Agent"));
        assert_eq!(installed.config_dir, home.join(".aiden"));

        std::fs::write(bundle.join("Resources").join(TRIAL_MARKER), "").unwrap();
        let (links, trial) = open();
        assert!(!links);
        assert_eq!(trial.user_data, home.join("Library/Application Support/Aiden Agent Trial"));
        assert_eq!(trial.config_dir, home.join(".aiden-trial"));
        // The installed app on a scratch profile (`--profile-dir`) leaves the links alone too.
        let scratch = started.clone().with(crate::launch::HEADLESS_ENV, "1");
        let elsewhere = dir.path().join("Aiden.app/Contents/MacOS/aiden-desktop");
        assert!(takes_over_links(&started, Platform::MacOs, Some(&elsewhere), false));
        assert!(!takes_over_links(&scratch, Platform::MacOs, Some(&elsewhere), false));
        // The Keychain item is its own as well.
        assert_eq!(safe_storage_app_name(&trial.user_data), "Aiden Agent Trial");
        assert_eq!(safe_storage_app_name(&installed.user_data), "Aiden Agent");
    }
}
