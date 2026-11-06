//! Content-free identities for requests whose acknowledgement may be lost.
//! A stable host/request guard retains the issuing device: another device must
//! never reuse its key or create a new key against a different server ledger.
use crate::remote::{Connection, RemoteError};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    version: u8,
    key: String,
    created: u64,
    device_id: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyReceipt {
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
fn digest(value: impl Serialize) -> String {
    Sha256::digest(serde_json::to_vec(&value).expect("request identity serializes"))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn identity(c: &Connection, kind: &str, body: &serde_json::Value) -> String {
    digest((c.instance_id.as_str(), kind, body))
}
fn legacy_identity(c: &Connection, kind: &str, body: &serde_json::Value) -> String {
    digest((c.instance_id.as_str(), c.device_id.as_str(), kind, body))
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
// A permanent descriptor lock makes compare/remove and guard creation one
// transaction across workers and app instances. Never unlink this lock file.
struct RecoveryLock(fs::File);
impl Drop for RecoveryLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // A concurrent fork can inherit the descriptor until exec closes it.
            // Closing our copy alone would let that unrelated child prolong the
            // transaction. Explicitly release the shared lock before closing.
            loop {
                if unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) } == 0
                    || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR)
                {
                    break;
                }
            }
        }
    }
}
fn lock_directory(dir: &Path, wait: bool) -> Result<RecoveryLock, RemoteError> {
    private_directory(dir)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(dir.join(".recovery-lock"))
        .map_err(|_| error("Could not lock request recovery."))?;
    let metadata = file
        .metadata()
        .map_err(|_| error("Could not inspect the recovery lock."))?;
    if !metadata.is_file() {
        return Err(error("The request recovery lock is unsafe."));
    }
    #[cfg(unix)]
    {
        use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
        if metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(error("The request recovery lock is unsafe."));
        }
        // Admission may fail before sending. Completion has already received a
        // host acknowledgement, so give an overlapping short transaction time
        // to finish and surface any failure rather than silently retaining it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                break;
            }
            let code = std::io::Error::last_os_error().raw_os_error();
            if !wait
                || !(code == Some(libc::EWOULDBLOCK) || code == Some(libc::EAGAIN))
                || std::time::Instant::now() >= deadline
            {
                return Err(error(if wait {
                    "The host acknowledged this request, but recovery could not be finalized. Refresh and review saved history before retrying."
                } else {
                    "Another Rune request is updating recovery. Wait briefly, then try again; nothing was sent."
                }));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    Ok(RecoveryLock(file))
}
fn read_record<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, RemoteError> {
    match fs::symlink_metadata(path) {
        Ok(m) if !m.is_file() || m.file_type().is_symlink() => {
            return Err(error("The request recovery file is unsafe."));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(error("Could not inspect request recovery.")),
        _ => {}
    }
    let file = fs::File::open(path).map_err(|_| error("Could not read request recovery."))?;
    let mut bytes = Vec::new();
    file.take(1025)
        .read_to_end(&mut bytes)
        .map_err(|_| error("Could not read request recovery."))?;
    if bytes.len() > 1024 {
        return Err(error(
            "Request recovery is damaged. Refresh and review saved history before explicitly starting a new chat.",
        ));
    }
    serde_json::from_slice(&bytes).map(Some).map_err(|_|error("Request recovery is damaged. Refresh and review saved history before explicitly starting a new chat."))
}
fn valid_key(key: &str) -> bool {
    uuid::Uuid::parse_str(key).is_ok()
}
fn valid_owner(r: &Receipt) -> bool {
    r.version == 2 && valid_key(&r.key) && !r.device_id.is_empty() && r.device_id.len() <= 128
}
fn age(created: u64, time: u64) -> Result<(), RemoteError> {
    if time.saturating_sub(created) > 23 * 60 * 60 || created > time.saturating_add(60) {
        return Err(error(
            "This uncertain request is too old to retry safely. Refresh and review saved history before explicitly starting a new chat.",
        ));
    }
    Ok(())
}
fn retain_at(
    dir: &Path,
    stable: &str,
    legacy: &str,
    device: &str,
    time: u64,
) -> Result<String, RemoteError> {
    private_directory(dir)?;
    let path = dir.join(format!("v2-{stable}.json"));
    if let Some(r) = read_record::<Receipt>(&path)? {
        if !valid_owner(&r) {
            return Err(error("Invalid saved request ownership."));
        }
        if r.device_id != device {
            return Err(error(
                "This request is uncertain under an earlier connection. Refresh and review saved history before explicitly starting a new chat; it cannot be resent safely from this connection.",
            ));
        }
        age(r.created, time)?;
        return Ok(r.key);
    }
    let legacy_path = dir.join(format!("{legacy}.json"));
    let previous = read_record::<LegacyReceipt>(&legacy_path)?;
    let (key, created) = if let Some(r) = previous {
        if !valid_key(&r.key) {
            return Err(error("Invalid saved request identity."));
        }
        age(r.created, time)?;
        (r.key, r.created)
    } else {
        // Old filenames include the device but expose neither its identity nor the
        // host/request digest. An unmatched legacy receipt cannot be safely ignored.
        let entries =
            fs::read_dir(dir).map_err(|_| error("Could not inspect request recovery."))?;
        let mut count = 0;
        for entry in entries {
            let entry = entry.map_err(|_| error("Could not inspect request recovery."))?;
            if entry.path().extension().is_some_and(|x| x == "json") {
                count += 1;
            }
            if entry.path().extension().is_some_and(|x| x == "json")
                && !entry.file_name().to_string_lossy().starts_with("v2-")
            {
                return Err(error(
                    "Older uncertain requests have unknown connection ownership. Refresh and review saved history, then resolve legacy recovery records before explicitly starting a new chat.",
                ));
            }
            if count >= 100 {
                return Err(error(
                    "Too many unresolved requests. Refresh and review saved history, then follow the request recovery guide before continuing.",
                ));
            }
        }
        (uuid::Uuid::new_v4().to_string(), time)
    };
    let record = Receipt {
        version: 2,
        key: key.clone(),
        created,
        device_id: device.into(),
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
                .map_err(|_| error("Could not persist the request identity. Nothing was sent."))?;
            // Publish the stable guard before retiring the matching legacy record.
            if let Some(old) = read_record::<LegacyReceipt>(&legacy_path)? {
                if old.key == key {
                    let _ = fs::remove_file(&legacy_path);
                }
            }
            Ok(key)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            retain_at(dir, stable, legacy, device, time)
        }
        Err(_) => Err(error(
            "Could not persist the request identity. Nothing was sent.",
        )),
    }
}
pub fn retain(c: &Connection, kind: &str, body: &serde_json::Value) -> Result<String, RemoteError> {
    retain_in(c, kind, body, None)
}
pub(crate) fn retain_in(
    c: &Connection,
    kind: &str,
    body: &serde_json::Value,
    override_dir: Option<&Path>,
) -> Result<String, RemoteError> {
    let dir = override_dir
        .map(Path::to_path_buf)
        .map(Ok)
        .unwrap_or_else(directory)?;
    let _lock = lock_directory(&dir, false)?;
    retain_at(
        &dir,
        &identity(c, kind, body),
        &legacy_identity(c, kind, body),
        &c.device_id,
        now(),
    )
}
pub fn complete(
    c: &Connection,
    kind: &str,
    body: &serde_json::Value,
    key: &str,
) -> Result<(), RemoteError> {
    complete_in(c, kind, body, key, None)
}
pub(crate) fn complete_in(
    c: &Connection,
    kind: &str,
    body: &serde_json::Value,
    key: &str,
    override_dir: Option<&Path>,
) -> Result<(), RemoteError> {
    let dir = override_dir
        .map(Path::to_path_buf)
        .map(Ok)
        .unwrap_or_else(directory)?;
    let _lock = lock_directory(&dir, true)?;
    let path = dir.join(format!("v2-{}.json", identity(c, kind, body)));
    if let Some(r) = read_record::<Receipt>(&path)? {
        if !valid_owner(&r) || r.device_id != c.device_id || r.key != key {
            return Err(error(
                "A different request owns this recovery record. Refresh and review saved history before retrying.",
            ));
        }
        fs::remove_file(path).map_err(|_|error("The host acknowledged this request, but its recovery record could not be retired. Refresh and review saved history before retrying."))?;
    }
    let legacy = dir.join(format!("{}.json", legacy_identity(c, kind, body)));
    if let Some(r) = read_record::<LegacyReceipt>(&legacy)? {
        if r.key == key && valid_key(&r.key) {
            fs::remove_file(legacy).map_err(|_|error("Could not retire the acknowledged legacy recovery record. Refresh and review saved history before retrying."))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn connection(device: &str) -> Connection {
        Connection {
            endpoint: "https://localhost:7443/api/aiden/v1".into(),
            instance_id: "host_fixture".into(),
            device_id: device.into(),
            display_name: "Fixture".into(),
            server_spki_sha256: "sha256/fixture".into(),
            trust: crate::remote::Trust {
                mode: "system".into(),
                ca_certificate_der_base64: None,
            },
            capabilities: vec![],
        }
    }
    fn temp() -> PathBuf {
        std::env::temp_dir().join(format!("aiden-rune-ledger-{}", uuid::Uuid::new_v4()))
    }
    #[test]
    fn same_authority_retries_survive_recreation_and_completion_requires_exact_attempt() {
        let dir = temp();
        let c = connection("device_a");
        let body = serde_json::json!({"chat":"chat_a","text":"private fixture text"});
        let first = retain_in(&c, "send", &body, Some(&dir)).unwrap();
        assert_eq!(
            retain_in(&connection("device_a"), "send", &body, Some(&dir)).unwrap(),
            first
        );
        let _ = complete_in(
            &c,
            "send",
            &body,
            &uuid::Uuid::new_v4().to_string(),
            Some(&dir),
        );
        assert_eq!(retain_in(&c, "send", &body, Some(&dir)).unwrap(), first);
        let _ = complete_in(&c, "send", &body, &first, Some(&dir));
        let next = retain_in(&c, "send", &body, Some(&dir)).unwrap();
        assert_ne!(next, first);
        let _ = complete_in(&c, "send", &body, &first, Some(&dir));
        assert_eq!(retain_in(&c, "send", &body, Some(&dir)).unwrap(), next);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn rotated_device_cannot_issue_a_second_request_or_clear_original_uncertainty() {
        let dir = temp();
        let a = connection("device_a");
        let b = connection("device_b");
        let body = serde_json::json!({"chat":"chat_a","text":"private fixture text"});
        let key = retain_in(&a, "send", &body, Some(&dir)).unwrap();
        let mut calls = 0;
        let attempted = (|| -> Result<(), RemoteError> {
            let _ = retain_in(&b, "send", &body, Some(&dir))?;
            calls += 1;
            Ok(())
        })();
        assert!(attempted.is_err());
        assert_eq!(calls, 0);
        let _ = complete_in(&b, "send", &body, &key, Some(&dir));
        assert_eq!(retain_in(&a, "send", &body, Some(&dir)).unwrap(), key);
        assert!(retain_in(&b, "send", &body, Some(&dir)).is_err());
        let new_chat = serde_json::json!({"chat":"chat_new_intent","text":"private fixture text"});
        assert!(retain_in(&b, "send", &new_chat, Some(&dir)).is_ok());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn receipts_persist_only_authority_key_and_age_not_prompt_or_credentials() {
        let dir = temp();
        let c = connection("device_a");
        let body = serde_json::json!({"text":"never store this prompt","credential":"never store credentials"});
        retain_in(&c, "send", &body, Some(&dir)).unwrap();
        let entry = fs::read_dir(&dir)
            .unwrap()
            .find_map(|e| {
                e.ok()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            })
            .unwrap();
        let stored = fs::read_to_string(entry.path()).unwrap();
        assert!(!stored.contains("never store"));
        let value: serde_json::Value = serde_json::from_str(&stored).unwrap();
        let keys = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert_eq!(keys, vec!["created", "deviceId", "key", "version"]);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn expired_request_is_not_reissued_with_a_new_identity() {
        let dir = temp();
        let first = retain_at(&dir, "stable", "legacy", "device_a", 1000).unwrap();
        assert!(retain_at(&dir, "stable", "legacy", "device_a", 1000 + 24 * 3600).is_err());
        let stored = fs::read_to_string(dir.join("v2-stable.json")).unwrap();
        assert!(stored.contains(&first));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn matching_legacy_authority_migrates_key_but_unknown_legacy_blocks_fresh_authority() {
        let dir = temp();
        private_directory(&dir).unwrap();
        let a = connection("device_a");
        let b = connection("device_b");
        let body = serde_json::json!({"chat":"chat_a","text":"old uncertain message"});
        let key = uuid::Uuid::new_v4().to_string();
        let legacy = dir.join(format!("{}.json", legacy_identity(&a, "send", &body)));
        fs::write(
            &legacy,
            serde_json::to_vec(&LegacyReceipt {
                key: key.clone(),
                created: now(),
            })
            .unwrap(),
        )
        .unwrap();
        assert!(retain_in(&b, "send", &body, Some(&dir)).is_err());
        let _ = complete_in(&b, "send", &body, &key, Some(&dir));
        assert!(legacy.exists());
        assert_eq!(retain_in(&a, "send", &body, Some(&dir)).unwrap(), key);
        assert!(!legacy.exists());
        assert!(retain_in(&b, "send", &body, Some(&dir)).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[cfg(unix)]
    fn finishing_recovery_releases_the_lock_even_during_an_unrelated_child_fork() {
        use std::os::{fd::AsRawFd, unix::net::UnixStream};
        use std::time::Duration;

        let dir = temp();
        let connection = connection("device_a");
        let body = serde_json::json!({"chat":"chat_a","text":"uncertain"});
        let key = retain_in(&connection, "send", &body, Some(&dir)).unwrap();
        let transaction = lock_directory(&dir, false).unwrap();
        let (mut parent, child) = UnixStream::pair().unwrap();
        parent
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        child
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "could not create the owned fork fixture");
        if pid == 0 {
            // Only async-signal-safe calls after fork in this multithreaded test
            // process. Hold the inherited lock descriptor until parent releases us.
            unsafe {
                libc::close(parent.as_raw_fd());
                let byte = [1u8];
                if libc::write(child.as_raw_fd(), byte.as_ptr().cast(), 1) != 1 {
                    libc::_exit(2);
                }
                let mut release = [0u8];
                if libc::read(child.as_raw_fd(), release.as_mut_ptr().cast(), 1) != 1
                    || release != [1]
                {
                    libc::_exit(3);
                }
                libc::_exit(0);
            }
        }
        drop(child);
        let mut ready = [0u8];
        let synchronized = parent.read_exact(&mut ready);
        drop(transaction);
        let recovered = retain_in(&connection, "send", &body, Some(&dir));
        let _ = parent.write_all(&[1]);
        let mut status = 0;
        let reaped = loop {
            let result = unsafe { libc::waitpid(pid, &mut status, 0) };
            if result != -1 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break result;
            }
        };
        fs::remove_dir_all(dir).unwrap();
        synchronized.unwrap();
        assert_eq!(ready, [1]);
        assert_eq!(reaped, pid);
        assert_eq!(status, 0);
        assert_eq!(
            recovered.unwrap(),
            key,
            "an unrelated fork must not prolong a finished recovery transaction"
        );
    }
    #[test]
    fn recovery_transaction_lock_prevents_overlapping_completion_or_replacement() {
        let dir = temp();
        let a = connection("device_a");
        let b = connection("device_b");
        let body = serde_json::json!({"chat":"chat_a","text":"uncertain"});
        let first = retain_in(&a, "send", &body, Some(&dir)).unwrap();
        let transaction = lock_directory(&dir, false).unwrap();
        assert!(complete_in(&a, "send", &body, &first, Some(&dir)).is_err());
        assert!(retain_in(&b, "send", &body, Some(&dir)).is_err());
        drop(transaction);
        assert_eq!(retain_in(&a, "send", &body, Some(&dir)).unwrap(), first);
        let _ = complete_in(&a, "send", &body, &first, Some(&dir));
        let replacement = retain_in(&b, "send", &body, Some(&dir)).unwrap();
        let _ = complete_in(&a, "send", &body, &first, Some(&dir));
        assert_eq!(
            retain_in(&b, "send", &body, Some(&dir)).unwrap(),
            replacement
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn rotation_blocks_a_second_http_admission_after_a_lost_acknowledgement() {
        use std::{
            net::TcpListener,
            sync::{
                Arc,
                atomic::{AtomicBool, AtomicUsize, Ordering},
            },
            thread,
            time::Duration,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicBool::new(false));
        let count = requests.clone();
        let stop = finished.clone();
        let server = thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket
                            .set_read_timeout(Some(Duration::from_secs(1)))
                            .unwrap();
                        let mut request = Vec::new();
                        let mut byte = [0];
                        while !request.ends_with(b"\r\n\r\n") {
                            if socket.read(&mut byte).unwrap_or(0) == 0 {
                                break;
                            }
                            request.push(byte[0]);
                        }
                        count.fetch_add(1, Ordering::AcqRel);
                        socket.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => panic!("fixture accept failed: {e}"),
                }
            }
        });
        let dir = temp();
        let body = serde_json::json!({"chat":"chat_fixture","text":"one admitted message"});
        let attempt = |c: &Connection| -> Result<(), RemoteError> {
            let key = retain_in(c, "send", &body, Some(&dir))?;
            reqwest::blocking::Client::new()
                .post(&url)
                .header("Idempotency-Key", key)
                .send()
                .map_err(|_| error("fixture request failed"))?;
            Ok(())
        };
        attempt(&connection("first_launch")).unwrap(); // Host accepted; deliberately retain the lost receipt.
        let second = attempt(&connection("second_launch"));
        finished.store(true, Ordering::Release);
        server.join().unwrap();
        assert!(second.is_err());
        assert_eq!(
            requests.load(Ordering::Acquire),
            1,
            "rotated authority must not reach HTTP turn admission"
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn acknowledged_completion_waits_for_an_overlapping_transaction_then_retires_receipt() {
        let dir = temp();
        let c = connection("device_a");
        let body = serde_json::json!({"chat":"chat_a","text":"acknowledged"});
        let first = retain_in(&c, "send", &body, Some(&dir)).unwrap();
        let lock = lock_directory(&dir, false).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(lock);
        });
        complete_in(&c, "send", &body, &first, Some(&dir)).unwrap();
        release.join().unwrap();
        let next = retain_in(&c, "send", &body, Some(&dir)).unwrap();
        assert_ne!(
            next, first,
            "an acknowledged send must not silently replay as the next intentional identical send"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
