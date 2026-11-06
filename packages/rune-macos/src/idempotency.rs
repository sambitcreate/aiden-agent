//! Durable, content-free identities for requests whose acknowledgement may be lost.
//! Prompt text and credentials are never stored here; the filename is a SHA-256 digest.
use crate::remote::{Connection, RemoteError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
#[derive(Serialize, Deserialize)]
struct Receipt {
    key: String,
    created: u64,
}
fn error(message: &str) -> RemoteError {
    RemoteError {
        status: None,
        code: "local_recovery".into(),
        message: message.into(),
    }
}
fn directory() -> Result<PathBuf, RemoteError> {
    let home =
        std::env::var_os("HOME").ok_or_else(|| error("The home directory is unavailable."))?;
    Ok(PathBuf::from(home).join("Library/Application Support/Aiden Rune/pending"))
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn identity(connection: &Connection, kind: &str, body: &serde_json::Value) -> String {
    let bytes = serde_json::to_vec(&(
        connection.instance_id.as_str(),
        connection.device_id.as_str(),
        kind,
        body,
    ))
    .expect("JSON values serialize");
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn private_directory(dir: &Path) -> Result<(), RemoteError> {
    if let Ok(m) = fs::symlink_metadata(dir) {
        if m.file_type().is_symlink() || !m.is_dir() {
            return Err(error("The request recovery directory is unsafe."));
        }
    }
    fs::create_dir_all(dir).map_err(|_| error("Could not create request recovery storage."))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|_| error("Could not protect request recovery storage."))?;
    }
    Ok(())
}
fn retain_at(dir: &Path, digest: &str, time: u64) -> Result<String, RemoteError> {
    private_directory(dir)?;
    let path = dir.join(format!("{digest}.json"));
    if let Ok(m) = fs::symlink_metadata(&path) {
        if !m.is_file() || m.file_type().is_symlink() {
            return Err(error("The request recovery file is unsafe."));
        }
    }
    match fs::File::open(&path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(1025)
                .read_to_end(&mut bytes)
                .map_err(|_| error("Could not read request recovery."))?;
            let record:Receipt=serde_json::from_slice(&bytes).map_err(|_|error("Request recovery is damaged. Review this conversation on the host before starting a new chat."))?;
            if time.saturating_sub(record.created) > 23 * 60 * 60 || record.created > time + 60 {
                return Err(error(
                    "This uncertain request is too old to retry safely. Review it on the host and start a new chat.",
                ));
            }
            uuid::Uuid::parse_str(&record.key)
                .map_err(|_| error("Invalid saved request identity."))?;
            Ok(record.key)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if fs::read_dir(dir)
                .map_err(|_| error("Could not inspect request recovery."))?
                .take(101)
                .count()
                >= 100
            {
                return Err(error(
                    "Too many unresolved requests. Review them on the host before continuing.",
                ));
            }
            let record = Receipt {
                key: uuid::Uuid::new_v4().to_string(),
                created: time,
            };
            let bytes = serde_json::to_vec(&record).expect("receipt serializes");
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&path) {
                Ok(mut file) => {
                    file.write_all(&bytes)
                        .and_then(|_| file.sync_all())
                        .map_err(|_| {
                            error("Could not persist the request identity. Nothing was sent.")
                        })?;
                    Ok(record.key)
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    retain_at(dir, digest, time)
                }
                Err(_) => Err(error(
                    "Could not persist the request identity. Nothing was sent.",
                )),
            }
        }
        Err(_) => Err(error("Could not read request recovery.")),
    }
}
pub fn retain(
    connection: &Connection,
    kind: &str,
    body: &serde_json::Value,
) -> Result<String, RemoteError> {
    retain_in(connection, kind, body, None)
}
pub(crate) fn retain_in(
    connection: &Connection,
    kind: &str,
    body: &serde_json::Value,
    directory_override: Option<&Path>,
) -> Result<String, RemoteError> {
    let dir = directory_override
        .map(Path::to_path_buf)
        .map(Ok)
        .unwrap_or_else(directory)?;
    retain_at(&dir, &identity(connection, kind, body), now())
}
pub fn complete(connection: &Connection, kind: &str, body: &serde_json::Value) {
    complete_in(connection, kind, body, None)
}
pub(crate) fn complete_in(
    connection: &Connection,
    kind: &str,
    body: &serde_json::Value,
    directory_override: Option<&Path>,
) {
    if let Ok(dir) = directory_override
        .map(Path::to_path_buf)
        .map(Ok)
        .unwrap_or_else(directory)
    {
        let _ = fs::remove_file(dir.join(format!("{}.json", identity(connection, kind, body))));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lost_acknowledgement_and_restart_keep_exact_identity_without_prompt_content() {
        let dir = std::env::temp_dir().join(format!("aiden-rune-ledger-{}", uuid::Uuid::new_v4()));
        let first = retain_at(&dir, "digest", 1000).unwrap();
        let second = retain_at(&dir, "digest", 1001).unwrap();
        assert_eq!(first, second);
        let stored = fs::read_to_string(dir.join("digest.json")).unwrap();
        assert!(stored.contains(&first));
        let value: serde_json::Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn expired_request_is_not_reissued_with_a_new_identity() {
        let dir = std::env::temp_dir().join(format!("aiden-rune-expired-{}", uuid::Uuid::new_v4()));
        let first = retain_at(&dir, "digest", 1000).unwrap();
        assert!(retain_at(&dir, "digest", 1000 + 24 * 3600).is_err());
        assert!(
            fs::read_to_string(dir.join("digest.json"))
                .unwrap()
                .contains(&first)
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
