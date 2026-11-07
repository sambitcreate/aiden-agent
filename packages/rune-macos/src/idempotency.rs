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

// Response guards deliberately exclude the body. An unresolved decision must
// block a changed decision, rather than letting it allocate a second key.
#[derive(Clone, Copy, Serialize)]
pub(crate) enum ResponseTargetId<'a> {
    Stream(&'a str),
    Run(&'a str),
}
#[derive(Clone, Copy, Serialize)]
pub(crate) enum ResponseInteraction<'a> {
    Question(&'a str),
    Approval(&'a str),
}
#[derive(Clone, Copy, Serialize)]
pub(crate) struct ResponseTarget<'a> {
    pub chat_id: &'a str,
    pub target: ResponseTargetId<'a>,
    pub interaction: ResponseInteraction<'a>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResponseReceipt {
    version: u8,
    key: String,
    created: u64,
    device_id: String,
    intent_digest: String,
}
const RESPONSE_RECORD_LIMIT: usize = 100;
const RESPONSE_INTENT_BYTES: usize = 128 * 1024;
fn response_identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !matches!(id, "." | "..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
}
fn response_identity(c: &Connection, target: &ResponseTarget<'_>) -> Result<String, RemoteError> {
    let (ResponseTargetId::Stream(target_id) | ResponseTargetId::Run(target_id)) = target.target;
    let (ResponseInteraction::Question(interaction_id)
    | ResponseInteraction::Approval(interaction_id)) = target.interaction;
    if ![
        c.instance_id.as_str(),
        c.device_id.as_str(),
        target.chat_id,
        target_id,
        interaction_id,
    ]
    .into_iter()
    .all(response_identifier)
        || c.server_spki_sha256.is_empty()
        || c.server_spki_sha256.len() > 256
        || !c.server_spki_sha256.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(error(
            "Invalid response recovery identity. Nothing was sent.",
        ));
    }
    Ok(digest((
        "response-v1",
        &c.instance_id,
        &c.server_spki_sha256,
        target,
    )))
}
fn response_intent_digest(intent: &serde_json::Value) -> Result<String, RemoteError> {
    // Bound both traversal and serialization before hashing. Object ordering is
    // canonical, even if a dependency enables serde_json's preserve_order feature.
    fn canonical(
        value: &serde_json::Value,
        depth: usize,
        nodes: &mut usize,
        text: &mut usize,
    ) -> Result<serde_json::Value, RemoteError> {
        *nodes += 1;
        if depth > 32 || *nodes > 4096 || *text > RESPONSE_INTENT_BYTES {
            return Err(error("The response intent is too large. Nothing was sent."));
        }
        let result = match value {
            serde_json::Value::Object(values) => {
                let sorted = values.iter().collect::<std::collections::BTreeMap<_, _>>();
                let mut result = serde_json::Map::new();
                for (key, value) in sorted {
                    *text = text.saturating_add(key.len());
                    result.insert(key.clone(), canonical(value, depth + 1, nodes, text)?);
                }
                serde_json::Value::Object(result)
            }
            serde_json::Value::Array(values) => serde_json::Value::Array(
                values
                    .iter()
                    .map(|value| canonical(value, depth + 1, nodes, text))
                    .collect::<Result<_, _>>()?,
            ),
            serde_json::Value::String(value) => {
                *text = text.saturating_add(value.len());
                if *text > RESPONSE_INTENT_BYTES {
                    return Err(error("The response intent is too large. Nothing was sent."));
                }
                value.clone().into()
            }
            value => value.clone(),
        };
        Ok(result)
    }
    let value = canonical(intent, 0, &mut 0, &mut 0)?;
    let bytes = serde_json::to_vec(&value)
        .map_err(|_| error("Invalid response intent. Nothing was sent."))?;
    if bytes.len() > RESPONSE_INTENT_BYTES {
        return Err(error("The response intent is too large. Nothing was sent."));
    }
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn response_record(path: &Path) -> Result<(ResponseReceipt, fs::File), RemoteError> {
    // Unlike legacy chat files, new response files require the private writer's
    // ownership and mode, and the opened descriptor must never follow a symlink.
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options
        .open(path)
        .map_err(|_| error("Could not read response recovery. Nothing was sent."))?;
    let metadata = file
        .metadata()
        .map_err(|_| error("Could not inspect response recovery."))?;
    if !metadata.is_file() || metadata.len() > 1024 {
        return Err(error(
            "Response recovery is damaged or unsafe. Nothing was sent.",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(error(
                "Response recovery is damaged or unsafe. Nothing was sent.",
            ));
        }
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(1025)
        .read_to_end(&mut bytes)
        .map_err(|_| error("Could not read response recovery."))?;
    if bytes.len() > 1024 {
        return Err(error("Response recovery is damaged. Nothing was sent."));
    }
    let record: ResponseReceipt = serde_json::from_slice(&bytes)
        .map_err(|_| error("Response recovery is damaged. Nothing was sent."))?;
    if record.version != 1
        || !valid_key(&record.key)
        || !response_identifier(&record.device_id)
        || !valid_digest(&record.intent_digest)
    {
        return Err(error("Invalid saved response ownership. Nothing was sent."));
    }
    Ok((record, file))
}
fn response_records(
    dir: &Path,
    stable: &str,
) -> Result<(usize, Option<(ResponseReceipt, fs::File)>), RemoteError> {
    let entries = fs::read_dir(dir).map_err(|_| error("Could not inspect response recovery."))?;
    let wanted = format!("response-v1-{stable}.json");
    let mut count = 0;
    let mut matching = None;
    for entry in entries {
        let entry = entry.map_err(|_| error("Could not inspect response recovery."))?;
        let name = entry.file_name();
        if name == ".recovery-lock" {
            continue;
        }
        count += 1;
        if count > RESPONSE_RECORD_LIMIT {
            return Err(error(
                "Too many unresolved responses. Resolve response recovery before continuing.",
            ));
        }
        let name = name
            .to_str()
            .ok_or_else(|| error("Response recovery has an invalid filename."))?;
        if !name
            .strip_prefix("response-v1-")
            .and_then(|name| name.strip_suffix(".json"))
            .is_some_and(valid_digest)
        {
            return Err(error(
                "Response recovery contains an unknown record. Nothing was sent.",
            ));
        }
        let metadata = fs::symlink_metadata(entry.path())
            .map_err(|_| error("Could not inspect response recovery."))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(error("Response recovery is unsafe. Nothing was sent."));
        }
        let record = response_record(&entry.path())?;
        if name == wanted {
            matching = Some(record);
        }
    }
    Ok((count, matching))
}
// HOME is the production trusted durable anchor. An injected pending directory
// is itself an explicit trusted durable anchor and must already exist. Never
// promote an arbitrary nearest-existing path after partially failed creation.
struct ResponseLocation {
    anchor: PathBuf,
    pending: PathBuf,
}
fn response_location(override_dir: Option<&Path>) -> Result<ResponseLocation, RemoteError> {
    if let Some(pending) = override_dir {
        return Ok(ResponseLocation {
            anchor: pending.to_path_buf(),
            pending: pending.to_path_buf(),
        });
    }
    let anchor = PathBuf::from(
        std::env::var_os("HOME").ok_or_else(|| error("The home directory is unavailable."))?,
    );
    let pending = anchor.join("Library/Application Support/Aiden Rune/pending");
    Ok(ResponseLocation { anchor, pending })
}
fn check_response_directory(path: &Path) -> Result<(), RemoteError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| error("The trusted response recovery directory is unavailable."))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(error("The response recovery directory is unsafe."));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(error(
                "The response recovery directory has a different owner.",
            ));
        }
    }
    Ok(())
}
fn response_directory(location: &ResponseLocation) -> Result<PathBuf, RemoteError> {
    if !location.anchor.is_absolute()
        || location.anchor.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(error(
            "The trusted response recovery anchor must be absolute.",
        ));
    }
    check_response_directory(&location.anchor)?;
    let relative = location
        .pending
        .strip_prefix(&location.anchor)
        .map_err(|_| error("Response recovery is outside its trusted anchor."))?;
    if relative
        .components()
        .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(error("Response recovery has an invalid directory path."));
    }
    let mut path = location.anchor.clone();
    for part in relative
        .components()
        .chain(std::iter::once(std::path::Component::Normal(
            std::ffi::OsStr::new("responses"),
        )))
    {
        path.push(part.as_os_str());
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(error("Could not create response recovery storage.")),
        }
        check_response_directory(&path)?;
    }
    // Existing HOME, Library and Application Support permissions belong to the
    // user. Enforce private mode only inside Aiden's owned namespace.
    if let Some(app) = location
        .pending
        .parent()
        .filter(|_| location.pending != location.anchor)
    {
        private_directory(app)?;
    }
    private_directory(&location.pending)?;
    private_directory(&path)?;
    Ok(path)
}
fn sync_response_directory(
    path: &Path,
    sync: &mut impl FnMut(&fs::File, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
    }
    sync(&options.open(path)?, path)
}
fn sync_response_admission(
    file: &fs::File,
    receipt_path: &Path,
    dir: &Path,
    location: &ResponseLocation,
    sync: &mut impl FnMut(&fs::File, &Path) -> std::io::Result<()>,
) -> Result<(), RemoteError> {
    let mut persist = || -> std::io::Result<()> {
        sync(file, receipt_path)?;
        // Retry every owned entry boundary even when it already exists. A prior
        // failed fsync can leave readable JSON and a complete directory chain.
        for boundary in dir.ancestors() {
            sync_response_directory(boundary, sync)?;
            if boundary == location.anchor {
                return Ok(());
            }
        }
        Err(std::io::Error::other("missing trusted response anchor"))
    };
    persist().map_err(|_| error("Could not persist the response identity. Nothing was sent."))
}
fn response_sync(file: &fs::File, _: &Path) -> std::io::Result<()> {
    file.sync_all()
}

/// Presence metadata only. UI state must not receive attempt keys or intent
/// digests from recovery lookup, and presence grants no response authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ResponseRecovery {
    pub original_device_matches: bool,
}
fn existing_response_directory(
    location: &ResponseLocation,
) -> Result<Option<PathBuf>, RemoteError> {
    if !location.anchor.is_absolute()
        || location.anchor.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(error(
            "The trusted response recovery anchor must be absolute.",
        ));
    }
    // An injected anchor has the same preexisting/trusted requirement as write
    // admission. Missing descendants are ordinary absence, never an invitation
    // to initialize recovery storage during a read.
    check_response_directory(&location.anchor)?;
    let relative = location
        .pending
        .strip_prefix(&location.anchor)
        .map_err(|_| error("Response recovery is outside its trusted anchor."))?;
    if relative
        .components()
        .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(error("Response recovery has an invalid directory path."));
    }
    let app = location
        .pending
        .parent()
        .filter(|_| location.pending != location.anchor);
    let responses = location.pending.join("responses");
    let mut path = location.anchor.clone();
    // Include the anchor itself so an injected app-owned pending directory also
    // receives private-mode validation, without repairing its permissions.
    for part in std::iter::once(None)
        .chain(relative.components().map(Some))
        .chain(std::iter::once(Some(std::path::Component::Normal(
            std::ffi::OsStr::new("responses"),
        ))))
    {
        if let Some(part) = part {
            path.push(part.as_os_str());
        }
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(error("Could not inspect response recovery.")),
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(error("The response recovery directory is unsafe."));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.uid() != unsafe { libc::geteuid() }
                || ((path == location.pending
                    || path == responses
                    || app.is_some_and(|app| app == path))
                    && metadata.mode() & 0o077 != 0)
            {
                return Err(error("The response recovery directory is unsafe."));
            }
        }
    }
    Ok(Some(responses))
}
fn existing_response_lock(dir: &Path) -> Result<Option<RecoveryLock>, RemoteError> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(dir.join(".recovery-lock")) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // With no lock, only a genuinely empty directory can represent
            // absence. Existing receipts cannot be read as an unlocked snapshot.
            let mut entries =
                fs::read_dir(dir).map_err(|_| error("Could not inspect response recovery."))?;
            return match entries.next() {
                None => Ok(None),
                Some(_) => Err(error(
                    "Response recovery has records without its original lock.",
                )),
            };
        }
        Err(_) => return Err(error("Could not open the existing response recovery lock.")),
    };
    let metadata = file
        .metadata()
        .map_err(|_| error("Could not inspect the response recovery lock."))?;
    if !metadata.is_file() {
        return Err(error("The response recovery lock is unsafe."));
    }
    #[cfg(unix)]
    {
        use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
        if metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(error("The response recovery lock is unsafe."));
        }
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } != 0 {
            return Err(error(
                "Response recovery is being updated or cannot be locked. Keep the response outcome unknown and refresh again later.",
            ));
        }
    }
    Ok(Some(RecoveryLock(file)))
}
/// Read unresolved presence under the existing recovery lock without creating,
/// chmodding, synchronizing, completing or retrying anything. The same trusted
/// preexisting anchor requirements as retention apply. An aged receipt is still
/// unresolved. Errors must preserve Unknown, never be interpreted as absence.
pub(crate) fn unresolved_response_in(
    c: &Connection,
    target: &ResponseTarget<'_>,
    override_dir: Option<&Path>,
) -> Result<Option<ResponseRecovery>, RemoteError> {
    let stable = response_identity(c, target)?;
    let Some(dir) = existing_response_directory(&response_location(override_dir)?)? else {
        return Ok(None);
    };
    let Some(_lock) = existing_response_lock(&dir)? else {
        return Ok(None);
    };
    let (_, saved) = response_records(&dir, &stable)?;
    Ok(saved.map(|(record, _file)| ResponseRecovery {
        original_device_matches: record.device_id == c.device_id,
    }))
}

/// Retain the original attempt key for this host/pin/target and immutable intent.
/// This grants no authority and validates no host payload. Callers must capture
/// their original Connection and validated target before dispatch. UI epochs and
/// navigation bindings are ephemeral and must not be included in this target.
/// Errors and unknown outcomes retain the receipt. This function never sends.
pub(crate) fn retain_response_in(
    c: &Connection,
    target: &ResponseTarget<'_>,
    intent: &serde_json::Value,
    override_dir: Option<&Path>,
) -> Result<String, RemoteError> {
    retain_response_at(
        c,
        target,
        intent,
        &response_location(override_dir)?,
        &mut response_sync,
    )
}
fn retain_response_at(
    c: &Connection,
    target: &ResponseTarget<'_>,
    intent: &serde_json::Value,
    location: &ResponseLocation,
    sync: &mut impl FnMut(&fs::File, &Path) -> std::io::Result<()>,
) -> Result<String, RemoteError> {
    let stable = response_identity(c, target)?;
    let intent_digest = response_intent_digest(intent)?;
    let dir = response_directory(location)?;
    let _lock = lock_directory(&dir, false)?;
    let time = now();
    let (count, saved) = response_records(&dir, &stable)?;
    if let Some((saved, file)) = saved {
        if saved.device_id != c.device_id || saved.intent_digest != intent_digest {
            return Err(error(
                "An unresolved response owns this interaction. Restore its original connection and intent, or refresh authoritative state before continuing.",
            ));
        }
        // Retry age belongs only to this attempt. Other valid aged receipts
        // still count toward capacity, and exact late acknowledgements may
        // retire them without admitting another network mutation.
        if time.saturating_sub(saved.created) > 23 * 60 * 60
            || saved.created > time.saturating_add(60)
        {
            return Err(error(
                "This uncertain response cannot be retried safely at the current time. Refresh authoritative state before continuing.",
            ));
        }
        let path = dir.join(format!("response-v1-{stable}.json"));
        sync_response_admission(&file, &path, &dir, location, sync)?;
        return Ok(saved.key);
    }
    if count >= RESPONSE_RECORD_LIMIT {
        return Err(error(
            "Too many unresolved responses. Resolve response recovery before continuing.",
        ));
    }
    let record = ResponseReceipt {
        version: 1,
        key: uuid::Uuid::new_v4().to_string(),
        created: time,
        device_id: c.device_id.clone(),
        intent_digest,
    };
    let bytes = serde_json::to_vec(&record).expect("response receipt serializes");
    let path = dir.join(format!("response-v1-{stable}.json"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options
        .open(&path)
        .map_err(|_| error("Could not persist the response identity. Nothing was sent."))?;
    file.write_all(&bytes)
        .map_err(|_| error("Could not persist the response identity. Nothing was sent."))?;
    sync_response_admission(&file, &path, &dir, location, sync)?;
    Ok(record.key)
}
/// Retire only a definite acknowledgement of this exact original attempt.
/// The controller owns the acknowledgement policy. A stale key, changed intent,
/// different device or different host/pin/target cannot retire another receipt.
pub(crate) fn complete_response_in(
    c: &Connection,
    target: &ResponseTarget<'_>,
    intent: &serde_json::Value,
    key: &str,
    override_dir: Option<&Path>,
) -> Result<(), RemoteError> {
    let stable = response_identity(c, target)?;
    let intent_digest = response_intent_digest(intent)?;
    if !valid_key(key) {
        return Err(error("Invalid response attempt key."));
    }
    let dir = response_directory(&response_location(override_dir)?)?;
    let _lock = lock_directory(&dir, true)?;
    let (_, saved) = response_records(&dir, &stable)?;
    let (saved, _file) =
        saved.ok_or_else(|| error("No matching original response attempt was retained."))?;
    if saved.device_id != c.device_id || saved.key != key || saved.intent_digest != intent_digest {
        return Err(error(
            "A different response attempt owns this recovery record.",
        ));
    }
    fs::remove_file(dir.join(format!("response-v1-{stable}.json")))
        .and_then(|_| fs::File::open(&dir)?.sync_all())
        .map_err(|_| error("The response acknowledgement could not be finalized. Refresh authoritative state before continuing."))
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

    fn response_temp() -> PathBuf {
        let path = temp();
        private_directory(&path).unwrap();
        fs::File::open(&path).unwrap().sync_all().unwrap();
        fs::File::open(path.parent().unwrap())
            .unwrap()
            .sync_all()
            .unwrap();
        path
    }
    fn response_target() -> ResponseTarget<'static> {
        ResponseTarget {
            chat_id: "chat_fixture",
            target: ResponseTargetId::Stream("stream_fixture"),
            interaction: ResponseInteraction::Approval("approval_fixture"),
        }
    }
    fn response_path(dir: &Path, c: &Connection, target: &ResponseTarget<'_>) -> PathBuf {
        dir.join("responses").join(format!(
            "response-v1-{}.json",
            response_identity(c, target).unwrap()
        ))
    }

    #[derive(Debug, Eq, PartialEq)]
    struct ResponseTreeEntry {
        path: PathBuf,
        mode: u32,
        modified: SystemTime,
        bytes: Option<Vec<u8>>,
        link: Option<PathBuf>,
    }
    fn response_tree(root: &Path) -> Vec<ResponseTreeEntry> {
        fn visit(root: &Path, path: &Path, entries: &mut Vec<ResponseTreeEntry>) {
            let metadata = fs::symlink_metadata(path).unwrap();
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode()
            };
            #[cfg(not(unix))]
            let mode = 0;
            entries.push(ResponseTreeEntry {
                path: path.strip_prefix(root).unwrap().to_path_buf(),
                mode,
                modified: metadata.modified().unwrap(),
                bytes: if metadata.is_file() {
                    Some(fs::read(path).unwrap())
                } else {
                    None
                },
                link: if metadata.file_type().is_symlink() {
                    Some(fs::read_link(path).unwrap())
                } else {
                    None
                },
            });
            if metadata.is_dir() {
                let mut paths = fs::read_dir(path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .collect::<Vec<_>>();
                paths.sort();
                for path in paths {
                    visit(root, &path, entries);
                }
            }
        }
        let mut entries = Vec::new();
        visit(root, root, &mut entries);
        entries
    }
    #[test]
    fn response_query_first_read_does_not_create_storage_or_repair_anchor() {
        let anchor = response_temp();
        let before = response_tree(&anchor);
        assert_eq!(
            unresolved_response_in(&connection("device_a"), &response_target(), Some(&anchor))
                .unwrap(),
            None
        );
        assert_eq!(response_tree(&anchor), before);
        assert!(!anchor.join("responses").exists());
        let home_shape = ResponseLocation {
            anchor: anchor.clone(),
            pending: anchor.join("Library/Application Support/Aiden Rune/pending"),
        };
        assert!(existing_response_directory(&home_shape).unwrap().is_none());
        assert!(!anchor.join("Library").exists());
        assert_eq!(response_tree(&anchor), before);
        let missing_anchor = anchor.join("missing_anchor");
        assert!(
            unresolved_response_in(
                &connection("device_a"),
                &response_target(),
                Some(&missing_anchor)
            )
            .is_err()
        );
        assert_eq!(response_tree(&anchor), before);
        fs::remove_dir_all(anchor).unwrap();
    }
    #[test]
    fn response_query_reopens_original_or_foreign_presence_even_after_age_window() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        let path = response_path(&dir, &c, &target);
        let mut receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for created in [now(), now() - 24 * 3600, now() + 120] {
            receipt["created"] = created.into();
            fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
            let before = response_tree(&dir);
            // Fresh caller values and disk reads model a new controller after
            // relaunch; recovery exposes presence without intent or key lookup.
            assert_eq!(
                unresolved_response_in(&connection("device_a"), &response_target(), Some(&dir))
                    .unwrap(),
                Some(ResponseRecovery {
                    original_device_matches: true
                })
            );
            assert_eq!(
                unresolved_response_in(&connection("device_b"), &response_target(), Some(&dir))
                    .unwrap(),
                Some(ResponseRecovery {
                    original_device_matches: false
                })
            );
            let other = ResponseTarget {
                interaction: ResponseInteraction::Question("other_prompt"),
                ..target
            };
            assert_eq!(
                unresolved_response_in(&c, &other, Some(&dir)).unwrap(),
                None
            );
            let mut other_host = c.clone();
            other_host.instance_id = "different_host".into();
            assert_eq!(
                unresolved_response_in(&other_host, &target, Some(&dir)).unwrap(),
                None
            );
            let mut other_pin = c.clone();
            other_pin.server_spki_sha256 = "sha256/different_pin".into();
            assert_eq!(
                unresolved_response_in(&other_pin, &target, Some(&dir)).unwrap(),
                None
            );
            assert_eq!(response_tree(&dir), before);
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_query_corruption_is_an_error_not_false_absence_and_never_mutates() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        retain_response_in(
            &c,
            &target,
            &serde_json::json!({"decision":"deny"}),
            Some(&dir),
        )
        .unwrap();
        let path = response_path(&dir, &c, &target);
        for corrupt in [b"{partial".to_vec(), vec![b'x'; 1025]] {
            fs::write(&path, corrupt).unwrap();
            let before = response_tree(&dir);
            assert!(unresolved_response_in(&c, &target, Some(&dir)).is_err());
            let other = ResponseTarget {
                chat_id: "other_chat",
                ..target
            };
            assert!(unresolved_response_in(&c, &other, Some(&dir)).is_err());
            assert_eq!(response_tree(&dir), before);
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_query_missing_lock_with_records_fails_closed_but_empty_directory_stays_empty() {
        let dir = response_temp();
        private_directory(&dir.join("responses")).unwrap();
        let before = response_tree(&dir);
        assert_eq!(
            unresolved_response_in(&connection("device_a"), &response_target(), Some(&dir))
                .unwrap(),
            None
        );
        assert_eq!(response_tree(&dir), before);
        retain_response_in(
            &connection("device_a"),
            &response_target(),
            &serde_json::json!({"decision":"deny"}),
            Some(&dir),
        )
        .unwrap();
        fs::remove_file(dir.join("responses/.recovery-lock")).unwrap();
        let before = response_tree(&dir);
        assert!(
            unresolved_response_in(&connection("device_a"), &response_target(), Some(&dir))
                .is_err()
        );
        assert_eq!(response_tree(&dir), before);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_query_lock_contention_cannot_report_absence_or_replace_storage() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        retain_response_in(
            &c,
            &target,
            &serde_json::json!({"decision":"deny"}),
            Some(&dir),
        )
        .unwrap();
        let held = lock_directory(&dir.join("responses"), false).unwrap();
        let before = response_tree(&dir);
        assert!(unresolved_response_in(&c, &target, Some(&dir)).is_err());
        assert_eq!(response_tree(&dir), before);
        drop(held);
        assert_eq!(
            unresolved_response_in(&c, &target, Some(&dir)).unwrap(),
            Some(ResponseRecovery {
                original_device_matches: true
            })
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[cfg(unix)]
    fn response_query_refuses_public_permissions_without_chmod_repair() {
        use std::os::unix::fs::PermissionsExt;
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        retain_response_in(
            &c,
            &target,
            &serde_json::json!({"decision":"deny"}),
            Some(&dir),
        )
        .unwrap();
        for (path, unsafe_mode, original_mode) in [
            (dir.clone(), 0o755, 0o700),
            (dir.join("responses"), 0o755, 0o700),
            (dir.join("responses/.recovery-lock"), 0o644, 0o600),
            (response_path(&dir, &c, &target), 0o644, 0o600),
        ] {
            fs::set_permissions(&path, fs::Permissions::from_mode(unsafe_mode)).unwrap();
            let before = response_tree(&dir);
            assert!(unresolved_response_in(&c, &target, Some(&dir)).is_err());
            assert_eq!(response_tree(&dir), before);
            fs::set_permissions(path, fs::Permissions::from_mode(original_mode)).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[cfg(unix)]
    fn response_query_refuses_symlinked_storage_or_lock_without_touching_target() {
        use std::os::unix::fs::symlink;
        let dir = response_temp();
        let external = response_temp();
        let c = connection("device_a");
        let target = response_target();
        symlink(&external, dir.join("responses")).unwrap();
        let before = response_tree(&dir);
        let outside = response_tree(&external);
        assert!(unresolved_response_in(&c, &target, Some(&dir)).is_err());
        assert_eq!(response_tree(&dir), before);
        assert_eq!(response_tree(&external), outside);
        fs::remove_file(dir.join("responses")).unwrap();
        retain_response_in(
            &c,
            &target,
            &serde_json::json!({"decision":"deny"}),
            Some(&dir),
        )
        .unwrap();
        let lock = dir.join("responses/.recovery-lock");
        fs::rename(&lock, external.join("lock")).unwrap();
        symlink(external.join("lock"), &lock).unwrap();
        let before = response_tree(&dir);
        let outside = response_tree(&external);
        assert!(unresolved_response_in(&c, &target, Some(&dir)).is_err());
        assert_eq!(response_tree(&dir), before);
        assert_eq!(response_tree(&external), outside);
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(external).unwrap();
    }
    #[test]
    fn response_query_count_overflow_is_error_without_pruning_or_admission() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        retain_response_in(
            &c,
            &target,
            &serde_json::json!({"decision":"deny"}),
            Some(&dir),
        )
        .unwrap();
        let original = response_path(&dir, &c, &target);
        for index in 0..99 {
            fs::copy(
                &original,
                dir.join("responses").join(format!(
                    "response-v1-{}.json",
                    digest(("query-count-fixture", index))
                )),
            )
            .unwrap();
        }
        assert!(
            unresolved_response_in(&c, &target, Some(&dir))
                .unwrap()
                .is_some()
        );
        fs::copy(
            &original,
            dir.join("responses")
                .join(format!("response-v1-{}.json", digest("one-over-limit"))),
        )
        .unwrap();
        let before = response_tree(&dir);
        assert!(unresolved_response_in(&c, &target, Some(&dir)).is_err());
        assert_eq!(response_tree(&dir), before);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_missing_injected_anchor_cannot_admit_or_create_storage() {
        let missing = temp();
        assert!(
            retain_response_in(
                &connection("device_a"),
                &response_target(),
                &serde_json::json!({"decision":"deny"}),
                Some(&missing)
            )
            .is_err()
        );
        assert!(!missing.exists());
    }
    #[test]
    fn response_failed_file_sync_keeps_original_key_but_never_admits_until_sync_succeeds() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        let location = response_location(Some(&dir)).unwrap();
        let path = response_path(&dir, &c, &target);
        let mut failed_sync = |file: &fs::File, boundary: &Path| {
            if boundary == path {
                Err(std::io::Error::other("injected receipt sync failure"))
            } else {
                file.sync_all()
            }
        };
        assert!(retain_response_at(&c, &target, &intent, &location, &mut failed_sync).is_err());
        // write_all succeeded, so the next process can read valid JSON. That is
        // not sufficient evidence that the attempt was durably admitted.
        let original_bytes = fs::read(&path).unwrap();
        let original: serde_json::Value = serde_json::from_slice(&original_bytes).unwrap();
        let key = original["key"].as_str().unwrap().to_owned();
        assert!(
            retain_response_at(
                &connection("device_a"),
                &response_target(),
                &intent,
                &response_location(Some(&dir)).unwrap(),
                &mut failed_sync
            )
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), original_bytes);
        assert_eq!(
            retain_response_in(&c, &target, &intent, Some(&dir)).unwrap(),
            key
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[cfg(unix)]
    fn response_missing_chain_and_readable_retry_require_every_directory_boundary() {
        use std::os::unix::fs::PermissionsExt;
        let anchor = response_temp();
        // Generic user directories keep their existing permissions. Only the
        // missing Aiden namespace and its children are created privately.
        fs::set_permissions(&anchor, fs::Permissions::from_mode(0o755)).unwrap();
        let library = anchor.join("Library");
        fs::create_dir(&library).unwrap();
        fs::set_permissions(&library, fs::Permissions::from_mode(0o750)).unwrap();
        let support = library.join("Application Support");
        fs::create_dir(&support).unwrap();
        fs::set_permissions(&support, fs::Permissions::from_mode(0o711)).unwrap();
        let location = ResponseLocation {
            pending: support.join("Aiden Rune/pending"),
            anchor: anchor.clone(),
        };
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        let path = response_path(&location.pending, &c, &target);
        let mut expected_key = None;
        for boundary in [
            location.pending.join("responses"),
            location.pending.clone(),
            support.join("Aiden Rune"),
            support.clone(),
            library.clone(),
            anchor.clone(),
        ] {
            let mut failed_sync = |file: &fs::File, current: &Path| {
                if current == boundary {
                    Err(std::io::Error::other("injected directory sync failure"))
                } else {
                    file.sync_all()
                }
            };
            assert!(
                retain_response_at(&c, &target, &intent, &location, &mut failed_sync).is_err(),
                "a missing directory durability boundary must block key admission"
            );
            let receipt: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let saved = receipt["key"].as_str().unwrap().to_owned();
            if let Some(key) = &expected_key {
                assert_eq!(&saved, key);
            } else {
                expected_key = Some(saved);
            }
            assert!(
                retain_response_at(&c, &target, &intent, &location, &mut failed_sync).is_err(),
                "readable existing chain must retry its failed durability boundary"
            );
        }
        assert_eq!(
            retain_response_at(&c, &target, &intent, &location, &mut response_sync).unwrap(),
            expected_key.unwrap()
        );
        for (dir, mode) in [(&anchor, 0o755), (&library, 0o750), (&support, 0o711)] {
            assert_eq!(
                fs::metadata(dir).unwrap().permissions().mode() & 0o777,
                mode
            );
        }
        for dir in [
            support.join("Aiden Rune"),
            location.pending.clone(),
            location.pending.join("responses"),
        ] {
            assert_eq!(
                fs::metadata(dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        fs::remove_dir_all(anchor).unwrap();
    }
    #[test]
    fn response_fresh_home_shape_syncs_new_directory_links_through_anchor() {
        let anchor = response_temp();
        let location = ResponseLocation {
            pending: anchor.join("Library/Application Support/Aiden Rune/pending"),
            anchor: anchor.clone(),
        };
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        let mut fail_anchor = |file: &fs::File, path: &Path| {
            if path == anchor {
                Err(std::io::Error::other("injected anchor sync failure"))
            } else {
                file.sync_all()
            }
        };
        assert!(retain_response_at(&c, &target, &intent, &location, &mut fail_anchor).is_err());
        assert!(location.pending.join("responses").is_dir());
        let stored: serde_json::Value = serde_json::from_slice(
            &fs::read(response_path(&location.pending, &c, &target)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            retain_response_at(&c, &target, &intent, &location, &mut response_sync).unwrap(),
            stored["key"].as_str().unwrap()
        );
        fs::remove_dir_all(anchor).unwrap();
    }
    #[test]
    fn response_same_intent_recovers_original_key_after_reopen() {
        let dir = response_temp();
        let target = response_target();
        let intent = serde_json::json!({"decision":"allow", "scope":"once"});
        let first =
            retain_response_in(&connection("device_a"), &target, &intent, Some(&dir)).unwrap();
        // Reconstruct every caller value as a relaunch would. No in-memory cache
        // or cloned attempt state is available to the second admission.
        let reopened = retain_response_in(
            &connection("device_a"),
            &response_target(),
            &serde_json::from_str(r#"{"scope":"once","decision":"allow"}"#).unwrap(),
            Some(&dir),
        )
        .unwrap();
        assert_eq!(reopened, first);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_changed_decision_scope_answers_or_cancellation_cannot_replace_uncertainty() {
        let dir = response_temp();
        let c = connection("device_a");
        let approval = response_target();
        let original = serde_json::json!({"decision":"allow", "scope":"once"});
        let first = retain_response_in(&c, &approval, &original, Some(&dir)).unwrap();
        for changed in [
            serde_json::json!({"decision":"deny", "scope":"once"}),
            serde_json::json!({"decision":"allow", "scope":"workspace"}),
        ] {
            assert!(retain_response_in(&c, &approval, &changed, Some(&dir)).is_err());
            assert!(complete_response_in(&c, &approval, &changed, &first, Some(&dir)).is_err());
            assert_eq!(
                retain_response_in(&c, &approval, &original, Some(&dir)).unwrap(),
                first
            );
        }
        let question = ResponseTarget {
            interaction: ResponseInteraction::Question("question_fixture"),
            ..approval
        };
        let answers = serde_json::json!({"cancelled":false,"answers":[{"index":0,"answer":"Private original answer"}]});
        let key = retain_response_in(&c, &question, &answers, Some(&dir)).unwrap();
        for changed in [
            serde_json::json!({"cancelled":false,"answers":[{"index":0,"answer":"Changed answer"}]}),
            serde_json::json!({"cancelled":true,"answers":[]}),
        ] {
            assert!(retain_response_in(&c, &question, &changed, Some(&dir)).is_err());
            assert_eq!(
                retain_response_in(&c, &question, &answers, Some(&dir)).unwrap(),
                key
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_foreign_device_cannot_admit_or_retire_original() {
        let dir = response_temp();
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        let c = connection("device_a");
        let key = retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        let b = connection("device_b");
        assert!(retain_response_in(&b, &target, &intent, Some(&dir)).is_err());
        assert!(complete_response_in(&b, &target, &intent, &key, Some(&dir)).is_err());
        assert_eq!(
            retain_response_in(&c, &target, &intent, Some(&dir)).unwrap(),
            key
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_host_pin_target_kind_chat_and_interaction_have_separate_guards() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        let original = retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        let mut other_host = c.clone();
        other_host.instance_id = "other_host".into();
        let mut other_pin = c.clone();
        other_pin.server_spki_sha256 = "sha256/other_pin".into();
        let mut keys = std::collections::HashSet::from([original.clone()]);
        for (owner, target) in [
            (&other_host, target),
            (&other_pin, target),
            (
                &c,
                ResponseTarget {
                    target: ResponseTargetId::Run("stream_fixture"),
                    ..target
                },
            ),
            (
                &c,
                ResponseTarget {
                    target: ResponseTargetId::Stream("other_stream"),
                    ..target
                },
            ),
            (
                &c,
                ResponseTarget {
                    chat_id: "other_chat",
                    ..target
                },
            ),
            (
                &c,
                ResponseTarget {
                    interaction: ResponseInteraction::Question("approval_fixture"),
                    ..target
                },
            ),
            (
                &c,
                ResponseTarget {
                    interaction: ResponseInteraction::Approval("other_approval"),
                    ..target
                },
            ),
        ] {
            assert!(complete_response_in(owner, &target, &intent, &original, Some(&dir)).is_err());
            assert!(keys.insert(retain_response_in(owner, &target, &intent, Some(&dir)).unwrap()));
        }
        assert_eq!(
            retain_response_in(&c, &target, &intent, Some(&dir)).unwrap(),
            original
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_stale_acknowledgement_cannot_retire_replacement_attempt() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        let first = retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        complete_response_in(&c, &target, &intent, &first, Some(&dir)).unwrap();
        let second = retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        assert_ne!(first, second);
        assert!(complete_response_in(&c, &target, &intent, &first, Some(&dir)).is_err());
        assert_eq!(
            retain_response_in(&c, &target, &intent, Some(&dir)).unwrap(),
            second
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn response_aged_target_stays_gated_while_other_target_and_late_completion_succeed() {
        for created in [now() - 24 * 3600, now() + 120] {
            let dir = response_temp();
            let c = connection("device_a");
            let a = response_target();
            let b = ResponseTarget {
                interaction: ResponseInteraction::Approval("independent_approval"),
                ..a
            };
            let intent = serde_json::json!({"decision":"deny"});
            let key_a = retain_response_in(&c, &a, &intent, Some(&dir)).unwrap();
            let path_a = response_path(&dir, &c, &a);
            let mut aged: serde_json::Value =
                serde_json::from_slice(&fs::read(&path_a).unwrap()).unwrap();
            aged["created"] = created.into();
            fs::write(&path_a, serde_json::to_vec(&aged).unwrap()).unwrap();
            let saved_a = fs::read(&path_a).unwrap();
            assert!(retain_response_in(&c, &a, &intent, Some(&dir)).is_err());
            assert!(
                retain_response_in(&c, &a, &serde_json::json!({"decision":"allow"}), Some(&dir))
                    .is_err()
            );
            assert_eq!(fs::read(&path_a).unwrap(), saved_a);

            let key_b = retain_response_in(&c, &b, &intent, Some(&dir))
                .expect("an unrelated valid aged receipt must not block an independent prompt");
            assert_ne!(key_a, key_b);
            let path_b = response_path(&dir, &c, &b);
            let saved_b = fs::read(&path_b).unwrap();
            assert_eq!(fs::read(&path_a).unwrap(), saved_a);
            assert!(
                complete_response_in(
                    &connection("foreign_device"),
                    &a,
                    &intent,
                    &key_a,
                    Some(&dir)
                )
                .is_err()
            );
            assert!(complete_response_in(&c, &a, &intent, &key_b, Some(&dir)).is_err());
            assert!(
                complete_response_in(
                    &c,
                    &a,
                    &serde_json::json!({"decision":"allow"}),
                    &key_a,
                    Some(&dir)
                )
                .is_err()
            );
            assert_eq!(fs::read(&path_a).unwrap(), saved_a);

            // A definite late acknowledgement still must not accept damaged
            // ownership, even though retry age no longer gates completion.
            aged["key"] = "damaged_key".into();
            fs::write(&path_a, serde_json::to_vec(&aged).unwrap()).unwrap();
            let damaged = fs::read(&path_a).unwrap();
            assert!(complete_response_in(&c, &a, &intent, &key_a, Some(&dir)).is_err());
            assert_eq!(fs::read(&path_a).unwrap(), damaged);
            assert_eq!(fs::read(&path_b).unwrap(), saved_b);
            fs::write(&path_a, &saved_a).unwrap();
            complete_response_in(&c, &a, &intent, &key_a, Some(&dir))
                .expect("an exact definite acknowledgement may retire its original aged receipt");
            assert!(!path_a.exists());
            assert_eq!(fs::read(&path_b).unwrap(), saved_b);
            assert_eq!(
                retain_response_in(&c, &b, &intent, Some(&dir)).unwrap(),
                key_b
            );
            fs::remove_dir_all(dir).unwrap();
        }
    }
    #[test]
    fn response_corrupt_storage_blocks_admission_and_completion_without_mutation() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        let key = retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        let path = response_path(&dir, &c, &target);
        let original = fs::read(&path).unwrap();
        let mut wrong_version: serde_json::Value = serde_json::from_slice(&original).unwrap();
        wrong_version["version"] = 99.into();
        for invalid in [
            b"{broken".to_vec(),
            vec![b'x'; 1025],
            serde_json::to_vec(&wrong_version).unwrap(),
        ] {
            fs::write(&path, &invalid).unwrap();
            let other = ResponseTarget {
                chat_id: "new_chat",
                ..target
            };
            assert!(retain_response_in(&c, &other, &intent, Some(&dir)).is_err());
            assert!(complete_response_in(&c, &target, &intent, &key, Some(&dir)).is_err());
            assert_eq!(fs::read(&path).unwrap(), invalid);
            assert!(!response_path(&dir, &c, &other).exists());
        }
        fs::write(&path, original).unwrap();
        assert_eq!(
            retain_response_in(&c, &target, &intent, Some(&dir)).unwrap(),
            key
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_receipt_is_content_free_and_isolated_from_legacy_chat_scan() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"answers":["Never persist this answer"],"prompt":"Never persist prompt","credential":"Never persist credential"});
        retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        let bytes = fs::read(response_path(&dir, &c, &target)).unwrap();
        let stored: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let keys = stored
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            vec!["created", "deviceId", "intentDigest", "key", "version"]
        );
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("Never persist"));
        assert!(!text.contains(target.chat_id));
        assert!(!text.contains("host_fixture"));
        // The legacy scanner must not mistake the responses directory for an
        // unmatched legacy JSON receipt and block an unrelated ordinary send.
        assert!(
            retain_in(
                &c,
                "send",
                &serde_json::json!({"text":"ordinary send"}),
                Some(&dir)
            )
            .is_ok()
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_invalid_ids_and_oversized_intent_fail_before_creating_storage() {
        let dir = temp();
        let c = connection("device_a");
        let target = response_target();
        for bad in ["", ".", "..", "bad/id", "nonascii_é", &"x".repeat(129)] {
            let invalid = ResponseTarget {
                chat_id: bad,
                ..target
            };
            assert!(retain_response_in(&c, &invalid, &serde_json::json!({}), Some(&dir)).is_err());
            assert!(!dir.exists());
        }
        let large = serde_json::json!({"answers":"x".repeat(RESPONSE_INTENT_BYTES + 1)});
        assert!(retain_response_in(&c, &target, &large, Some(&dir)).is_err());
        assert!(!dir.exists());
        fs::remove_dir_all(dir).ok();
    }
    #[test]
    fn response_record_limit_blocks_new_guards_without_replacing_original() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        let key = retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        // Populate genuine distinct interactions through the public helper.
        for index in 1..RESPONSE_RECORD_LIMIT {
            let chat = format!("chat_{index}");
            retain_response_in(
                &c,
                &ResponseTarget {
                    chat_id: &chat,
                    ..target
                },
                &intent,
                Some(&dir),
            )
            .unwrap();
        }
        let aged = ResponseTarget {
            chat_id: "chat_99",
            ..target
        };
        let aged_path = response_path(&dir, &c, &aged);
        let mut aged_receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(&aged_path).unwrap()).unwrap();
        aged_receipt["created"] = (now() - 24 * 3600).into();
        fs::write(&aged_path, serde_json::to_vec(&aged_receipt).unwrap()).unwrap();
        let saved_aged = fs::read(&aged_path).unwrap();
        let other = ResponseTarget {
            chat_id: "overflow_chat",
            ..target
        };
        assert!(retain_response_in(&c, &other, &intent, Some(&dir)).is_err());
        assert!(!response_path(&dir, &c, &other).exists());
        assert_eq!(
            retain_response_in(&c, &target, &intent, Some(&dir)).unwrap(),
            key
        );
        complete_response_in(&c, &target, &intent, &key, Some(&dir)).unwrap();
        assert!(retain_response_in(&c, &other, &intent, Some(&dir)).is_ok());
        assert_eq!(fs::read(&aged_path).unwrap(), saved_aged);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[cfg(unix)]
    fn response_symlinked_directory_record_and_hardlink_fail_closed() {
        use std::os::unix::fs::symlink;
        let dir = response_temp();
        let external = temp();
        private_directory(&dir).unwrap();
        private_directory(&external).unwrap();
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        symlink(&external, dir.join("responses")).unwrap();
        assert!(retain_response_in(&c, &target, &intent, Some(&dir)).is_err());
        assert_eq!(fs::read_dir(&external).unwrap().count(), 0);
        fs::remove_file(dir.join("responses")).unwrap();
        let key = retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        let path = response_path(&dir, &c, &target);
        let saved = external.join("saved.json");
        fs::rename(&path, &saved).unwrap();
        symlink(&saved, &path).unwrap();
        assert!(retain_response_in(&c, &target, &intent, Some(&dir)).is_err());
        assert!(complete_response_in(&c, &target, &intent, &key, Some(&dir)).is_err());
        fs::remove_file(&path).unwrap();
        fs::hard_link(&saved, &path).unwrap();
        assert!(retain_response_in(&c, &target, &intent, Some(&dir)).is_err());
        assert!(saved.exists());
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(external).unwrap();
    }
    #[test]
    #[cfg(unix)]
    fn response_storage_write_failure_prevents_admission() {
        const CHILD_DIR: &str = "AIDEN_RUNE_RESPONSE_WRITE_FAILURE_DIR";
        if let Some(dir) = std::env::var_os(CHILD_DIR) {
            let dir = PathBuf::from(dir);
            let c = connection("device_a");
            let target = response_target();
            let intent = serde_json::json!({"decision":"deny"});
            let mut admitted = 0;
            let result = (|| -> Result<(), RemoteError> {
                retain_response_in(&c, &target, &intent, Some(&dir))?;
                admitted += 1;
                Ok(())
            })();
            assert!(result.is_err());
            assert_eq!(admitted, 0);
            let path = response_path(&dir, &c, &target);
            assert_eq!(
                fs::metadata(&path).unwrap().len(),
                0,
                "actual receipt write failed after create_new"
            );
            assert!(retain_response_in(&c, &target, &intent, Some(&dir)).is_err());
            return;
        }
        use std::os::unix::process::CommandExt;
        let dir = response_temp();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "idempotency::tests::response_storage_write_failure_prevents_admission",
                "--nocapture",
            ])
            .env(CHILD_DIR, &dir);
        // The child has an independent file-size limit. No process-global fault
        // injection or permission assumptions can affect parallel test workers.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                let limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "write-failure child failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn response_overlapping_transaction_blocks_mutation_and_preserves_key() {
        let dir = response_temp();
        let c = connection("device_a");
        let target = response_target();
        let intent = serde_json::json!({"decision":"deny"});
        let key = retain_response_in(&c, &target, &intent, Some(&dir)).unwrap();
        let held = lock_directory(&dir.join("responses"), false).unwrap();
        assert!(retain_response_in(&c, &target, &intent, Some(&dir)).is_err());
        assert!(complete_response_in(&c, &target, &intent, &key, Some(&dir)).is_err());
        drop(held);
        assert_eq!(
            retain_response_in(&c, &target, &intent, Some(&dir)).unwrap(),
            key
        );
        fs::remove_dir_all(dir).unwrap();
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
