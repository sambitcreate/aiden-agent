//! Device tokens are Keychain items, never JSON metadata or process arguments.
use crate::remote::Connection;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const SERVICE: &str = "com.aiden.rune.remote";
type Result<T> = std::result::Result<T, String>;
fn account(connection: &Connection) -> String {
    format!("{}:{}", connection.instance_id, connection.device_id)
}
fn path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or("The home directory is unavailable.")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Aiden Rune/connection.json"))
}
#[cfg(target_os = "macos")]
fn token_read(connection: &Connection) -> Result<String> {
    let value = security_framework::passwords::get_generic_password(SERVICE, &account(connection))
        .map_err(|_| "The pairing credential is unavailable in Keychain. Pair again.")?;
    String::from_utf8(value).map_err(|_| "The Keychain pairing credential is invalid.".into())
}
#[cfg(target_os = "macos")]
fn token_write(connection: &Connection, token: &str) -> Result<()> {
    security_framework::passwords::set_generic_password(
        SERVICE,
        &account(connection),
        token.as_bytes(),
    )
    .map_err(|_| "Could not save the pairing credential in Keychain.".into())
}
#[cfg(target_os = "macos")]
fn token_delete(connection: &Connection) -> Result<()> {
    match security_framework::passwords::delete_generic_password(SERVICE, &account(connection)) {
        Ok(()) => Ok(()),
        Err(e) if e.code() == -25300 => Ok(()),
        Err(_) => Err("Could not remove the pairing credential from Keychain.".into()),
    }
}
#[cfg(not(target_os = "macos"))]
fn token_read(_: &Connection) -> Result<String> {
    Err("Rune pairing credentials require macOS Keychain.".into())
}
#[cfg(not(target_os = "macos"))]
fn token_write(_: &Connection, _: &str) -> Result<()> {
    Err("Rune pairing credentials require macOS Keychain.".into())
}
#[cfg(not(target_os = "macos"))]
fn token_delete(_: &Connection) -> Result<()> {
    Err("Rune pairing credentials require macOS Keychain.".into())
}

fn read_connection() -> Result<Option<Connection>> {
    read_connection_at(&path()?)
}
fn read_connection_at(path: &Path) -> Result<Option<Connection>> {
    let connection = match fs::File::open(path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(32769)
                .read_to_end(&mut bytes)
                .map_err(|_| "Could not read saved pairing.")?;
            if bytes.len() > 32768 {
                return Err("Saved pairing is too large.".into());
            }
            serde_json::from_slice::<Connection>(&bytes)
                .map_err(|_| "Saved pairing is invalid. Pair this client again.")?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Could not read saved pairing.".into()),
    };
    Ok(Some(connection))
}
pub fn load() -> Result<Option<(Connection, String)>> {
    let Some(connection) = read_connection()? else {
        return Ok(None);
    };
    let token = token_read(&connection)?;
    Ok(Some((connection, token)))
}
pub fn save(connection: &Connection, token: &str) -> Result<()> {
    let path = path()?;
    let parent = path.parent().ok_or("Invalid pairing storage path.")?;
    fs::create_dir_all(parent).map_err(|_| "Could not create pairing storage.")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
            .map_err(|_| "Could not secure pairing storage.")?;
    }
    let old = read_connection()?;
    token_write(connection, token)?;
    let bytes =
        serde_json::to_vec_pretty(connection).map_err(|_| "Could not encode pairing metadata.")?;
    let temporary = parent.join(format!(".connection-{}.tmp", uuid::Uuid::new_v4()));
    let write_result = (|| -> Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|_| "Could not write private pairing metadata.")?;
        file.write_all(&bytes)
            .map_err(|_| "Could not write pairing metadata.")?;
        file.sync_all()
            .map_err(|_| "Could not save pairing metadata.")?;
        fs::rename(&temporary, &path).map_err(|_| "Could not publish pairing metadata.")?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
        if old
            .as_ref()
            .is_none_or(|c| account(c) != account(connection))
        {
            let _ = token_delete(connection);
        }
        return write_result;
    }
    if let Some(old) = old {
        if account(&old) != account(connection) {
            token_delete(&old)?;
        }
    }
    Ok(())
}
/// Forget locally. The host still lists this device until revoked there.
pub fn forget() -> Result<()> {
    forget_at(&path()?, token_delete)
}
fn forget_at(path: &Path, delete_token: impl FnOnce(&Connection) -> Result<()>) -> Result<()> {
    if let Some(connection) = read_connection_at(path)? {
        delete_token(&connection)?;
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("Could not remove saved pairing metadata.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (PathBuf, Connection) {
        let folder =
            std::env::temp_dir().join(format!("aiden-rune-credentials-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&folder).unwrap();
        let c = Connection {
            endpoint: "https://host.local:7443/api/aiden/v1".into(),
            instance_id: "instance_test".into(),
            device_id: "device_test".into(),
            display_name: "Test host".into(),
            server_spki_sha256: "sha256/fixture".into(),
            trust: crate::remote::Trust {
                mode: "system".into(),
                ca_certificate_der_base64: None,
            },
            capabilities: vec!["chat:read".into()],
        };
        (folder.join("connection.json"), c)
    }
    #[test]
    fn forget_uses_metadata_identity_and_works_with_an_absent_keychain_item() {
        let (path, c) = fixture();
        fs::write(&path, serde_json::to_vec(&c).unwrap()).unwrap();
        let mut account_seen = None;
        forget_at(&path, |c| {
            account_seen = Some(account(c));
            Ok(())
        })
        .unwrap();
        assert_eq!(account_seen.as_deref(), Some("instance_test:device_test"));
        assert!(!path.exists());
        forget_at(&path, |_| {
            panic!("missing metadata must not address an unrelated Keychain item")
        })
        .unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn failed_keychain_deletion_keeps_metadata_for_retry() {
        let (path, c) = fixture();
        fs::write(&path, serde_json::to_vec(&c).unwrap()).unwrap();
        assert!(forget_at(&path, |_| Err("Keychain locked".into())).is_err());
        assert!(path.exists());
        fs::remove_file(&path).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn metadata_reader_bounds_size_and_preserves_pair_identity() {
        let (path, c) = fixture();
        fs::write(&path, serde_json::to_vec(&c).unwrap()).unwrap();
        assert_eq!(
            read_connection_at(&path).unwrap().unwrap().device_id,
            "device_test"
        );
        fs::write(&path, vec![b'x'; 32769]).unwrap();
        assert!(read_connection_at(&path).is_err());
        fs::remove_file(&path).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }
}
