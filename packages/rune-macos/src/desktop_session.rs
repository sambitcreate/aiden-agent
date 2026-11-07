//! Local desktop navigation preference. This never stores credentials or a send intent.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Session {
    version: u8,
    workspace_id: String,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
}

fn private(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.mode() & 0o077 == 0 && metadata.uid() == unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn check_parent(path: &Path) -> Result<(), String> {
    let parent = path.parent().ok_or("Invalid desktop preference path.")?;
    let metadata = fs::symlink_metadata(parent).map_err(|_| "Desktop profile is unavailable.")?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() || !private(&metadata) {
        return Err("Desktop profile must be private to your account.".into());
    }
    Ok(())
}

pub fn load(path: &Path) -> Option<String> {
    check_parent(path).ok()?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || !private(&metadata) || metadata.len() > 4096 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let session: Session = serde_json::from_slice(&bytes).ok()?;
    (session.version == 1 && valid_id(&session.workspace_id)).then_some(session.workspace_id)
}

pub fn save(path: &Path, workspace_id: &str) -> Result<(), String> {
    if !valid_id(workspace_id) {
        return Err("Invalid desktop workspace identity.".into());
    }
    check_parent(path)?;
    match fs::symlink_metadata(path) {
        Ok(metadata)
            if !metadata.is_file() || metadata.file_type().is_symlink() || !private(&metadata) =>
        {
            return Err("Unsafe desktop preference file.".into());
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err("Desktop preference is unavailable.".into());
        }
        _ => {}
    }
    let temporary = path.with_file_name(format!(".desktop-session-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<(), String> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|_| "Could not write desktop preference.")?;
        let bytes = serde_json::to_vec(&Session {
            version: 1,
            workspace_id: workspace_id.into(),
        })
        .map_err(|_| "Could not encode desktop preference.")?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| "Could not save desktop preference.")?;
        fs::rename(&temporary, path).map_err(|_| "Could not publish desktop preference.")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Profile(std::path::PathBuf);
    impl Profile {
        fn new() -> Self {
            let p =
                std::env::temp_dir().join(format!("rune-desktop-session-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&p).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
            }
            Self(p)
        }
        fn path(&self) -> std::path::PathBuf {
            self.0.join("desktop-session.json")
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn selection_survives_reopen_and_replacement_without_a_chat_or_send_intent() {
        let profile = Profile::new();
        let path = profile.path();
        save(&path, "workspace_first").unwrap();
        assert_eq!(load(&path).as_deref(), Some("workspace_first"));
        save(&path, "workspace_selected").unwrap();
        assert_eq!(load(&path).as_deref(), Some("workspace_selected"));
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored,
            serde_json::json!({"version":1,"workspaceId":"workspace_selected"})
        );
        assert_eq!(fs::read_dir(&profile.0).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn corrupt_future_or_oversized_preferences_do_not_block_the_app_or_get_rewritten() {
        let profile = Profile::new();
        let path = profile.path();
        assert_eq!(load(&path), None);
        for bytes in [
            b"broken".to_vec(),
            br#"{"version":2,"workspaceId":"w"}"#.to_vec(),
            br#"{"version":1,"workspaceId":"w","send":"do not send"}"#.to_vec(),
            vec![b'x'; 4097],
        ] {
            fs::write(&path, &bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            }
            assert_eq!(load(&path), None);
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn invalid_id_does_not_replace_the_last_valid_selection() {
        let profile = Profile::new();
        let path = profile.path();
        save(&path, "valid").unwrap();
        for id in ["".to_string(), "bad\nidentity".into(), "x".repeat(513)] {
            assert!(save(&path, &id).is_err());
            assert_eq!(load(&path).as_deref(), Some("valid"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn unsafe_files_and_parent_directories_are_not_followed_or_changed() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let profile = Profile::new();
        let path = profile.path();
        let outside = Profile::new();
        let target = outside.path();
        save(&target, "outside").unwrap();
        symlink(&target, &path).unwrap();
        assert_eq!(load(&path), None);
        assert!(save(&path, "replacement").is_err());
        assert_eq!(load(&target).as_deref(), Some("outside"));
        fs::remove_file(&path).unwrap();
        fs::set_permissions(&profile.0, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(save(&path, "w").is_err());
        assert_eq!(load(&path), None);
        assert!(!path.exists());
    }
}
