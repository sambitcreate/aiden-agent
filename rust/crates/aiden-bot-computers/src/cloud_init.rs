//! The disk cloud-init reads on a Linux computer's first boot (`cloud-init-iso.ts`): an ISO 9660 +
//! Rock Ridge image written without outside tools, holding the account, Aiden's SSH key and the
//! pinned package mirrors. The guest password only ever goes in hashed.

use crate::release::{AptSnapshot, BOT_COMPUTER_LINUX_APT_SNAPSHOT};
use crate::ssh::{BOT_COMPUTER_GUEST_USER, parse_public_key};
use crate::types::{BotComputerError, BotComputerErrorCode};
use crate::vm_names::invalid;
use regex::Regex;
use sha2::{Digest as _, Sha512};
use std::path::Path;
use std::sync::LazyLock;

const SECTOR: usize = 2048;
const VOLUME_DESCRIPTOR: usize = 16;
const TERMINATOR: usize = 17;
const PATH_TABLE_LE: usize = 18;
const PATH_TABLE_BE: usize = 19;
const ROOT_FOLDER: usize = 20;
const FOLDER_MODE: u32 = 0o040_555;
const FILE_MODE: u32 = 0o100_444;
const ROOT_ID: &[u8] = &[0];
const PARENT_ID: &[u8] = &[1];
/// Every image carries this date, 2026-11-23T00:00:00Z, so the same input gives the same bytes.
const FOLDER_DATE: [u8; 7] = [126, 11, 23, 0, 0, 0, 0];
const VOLUME_DATE: &[u8; 17] = b"2026112300000000\0";
const NO_DATE: &[u8; 17] = b"0000000000000000\0";

/// The volume label cloud-init looks for.
pub const CLOUD_INIT_VOLUME_LABEL: &str = "CIDATA";

/// The desktop installed on the base (`LINUX_BASE_DEFAULT_PACKAGES`).
pub const LINUX_BASE_DEFAULT_PACKAGES: &[&str] = &[
    "openssh-server",
    "xfce4",
    "xfce4-terminal",
    "lightdm",
    "dbus-x11",
    "xserver-xorg",
    "at-spi2-core",
    "fonts-dejavu-core",
    "fonts-noto-core",
];

fn put(image: &mut [u8], offset: usize, bytes: &[u8]) {
    image[offset..offset + bytes.len()].copy_from_slice(bytes);
}

/// ISO 9660 stores most numbers twice, in both byte orders.
fn both_u16(value: u16) -> [u8; 4] {
    let ([a, b], [c, d]) = (value.to_le_bytes(), value.to_be_bytes());
    [a, b, c, d]
}

fn both_u32(value: u32) -> [u8; 8] {
    let mut out = [0; 8];
    out[..4].copy_from_slice(&value.to_le_bytes());
    out[4..].copy_from_slice(&value.to_be_bytes());
    out
}

/// A size or sector number. Only a payload over 4 GiB could overflow it.
fn number(value: usize) -> Result<u32, BotComputerError> {
    u32::try_from(value).map_err(|_| invalid("The ISO image is too large."))
}

/// Rock Ridge permissions (`PX`).
fn permissions(mode: u32, links: u32, inode: u32) -> Vec<u8> {
    let mut entry = vec![b'P', b'X', 44, 1];
    for value in [mode, links, 0, 0, inode] {
        entry.extend(both_u32(value));
    }
    entry
}

/// The root folder's own entry, marked (`SP`) as carrying Rock Ridge.
fn root_system_use() -> Vec<u8> {
    [vec![b'S', b'P', 7, 1, 0xbe, 0xef, 0], permissions(FOLDER_MODE, 2, 1)].concat()
}

fn folder_record(
    id: &[u8],
    sector: usize,
    length: usize,
    is_folder: bool,
    system_use: &[u8],
) -> Result<Vec<u8>, BotComputerError> {
    let mut record = vec![0, 0];
    record.extend(both_u32(number(sector)?));
    record.extend(both_u32(number(length)?));
    record.extend(FOLDER_DATE);
    record.extend([if is_folder { 2 } else { 0 }, 0, 0]);
    record.extend(both_u16(1));
    record.push(u8::try_from(id.len()).unwrap_or(u8::MAX));
    record.extend(id);
    if id.len().is_multiple_of(2) {
        record.push(0);
    }
    record.extend(system_use);
    if !record.len().is_multiple_of(2) {
        record.push(0);
    }
    if record.len() > 254 {
        return Err(invalid("ISO directory entry exceeds the 254-byte ISO 9660 limit."));
    }
    record[0] = record.len() as u8;
    Ok(record)
}

struct IsoFile<'a> {
    name: &'a str,
    id: String,
    data: &'a [u8],
}

/// The root folder's sectors when it is `folder_length` long and files start at `first_sector`. A
/// record never crosses a sector.
fn root_folder(files: &[IsoFile<'_>], folder_length: usize, first_sector: usize) -> Result<Vec<u8>, BotComputerError> {
    let mut records = vec![
        folder_record(ROOT_ID, ROOT_FOLDER, folder_length, true, &root_system_use())?,
        folder_record(PARENT_ID, ROOT_FOLDER, folder_length, true, &permissions(FOLDER_MODE, 2, 1))?,
    ];
    let mut sector = first_sector;
    for (index, file) in files.iter().enumerate() {
        let mut system_use = permissions(FILE_MODE, 1, number(index + 2)?);
        system_use.extend([b'N', b'M', 5 + file.name.len() as u8, 1, 0]);
        system_use.extend(file.name.bytes());
        records.push(folder_record(file.id.as_bytes(), sector, file.data.len(), false, &system_use)?);
        sector += file.data.len().div_ceil(SECTOR);
    }
    let mut folder = Vec::new();
    for record in records {
        let used = folder.len() % SECTOR;
        if used + record.len() > SECTOR {
            folder.resize(folder.len() + SECTOR - used, 0);
        }
        folder.extend(record);
    }
    folder.resize(folder.len().next_multiple_of(SECTOR), 0);
    Ok(folder)
}

/// An ISO 9660 + Rock Ridge image with these files at its root (`buildIso9660Image`).
pub fn build_iso9660_image(label: &str, files: &[(&str, &[u8])]) -> Result<Vec<u8>, BotComputerError> {
    let label_ok = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-');
    if label.is_empty() || label.len() > 32 || !label.bytes().all(label_ok) {
        return Err(invalid("ISO volume label must be 1–32 uppercase letters, digits, underscores, or hyphens."));
    }
    if files.is_empty() {
        return Err(invalid("An ISO image needs at least one file."));
    }
    let name_ok = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-');
    let mut sorted: Vec<IsoFile<'_>> = Vec::new();
    for &(name, data) in files {
        if name.is_empty() || name.len() > 64 || !name.bytes().all(name_ok) || matches!(name, "." | "..") {
            return Err(invalid(format!("Invalid ISO filename: {name}")));
        }
        let id = format!("{};1", name.to_ascii_uppercase());
        if sorted.iter().any(|file| file.id == id) {
            return Err(invalid(format!("Duplicate ISO filename: {name}")));
        }
        sorted.push(IsoFile { name, id, data });
    }
    sorted.sort_by(|left, right| left.id.cmp(&right.id));

    // The folder's size doesn't depend on the numbers in it, so a first pass measures it.
    let folder_length = root_folder(&sorted, SECTOR, ROOT_FOLDER + 1)?.len();
    let first_file = ROOT_FOLDER + folder_length / SECTOR;
    let mut image = vec![0; ROOT_FOLDER * SECTOR];
    image.extend(root_folder(&sorted, folder_length, first_file)?);
    for file in &sorted {
        image.extend(file.data);
        image.resize(image.len().next_multiple_of(SECTOR), 0);
    }

    let sectors = number(image.len() / SECTOR)?;
    let volume = &mut image[VOLUME_DESCRIPTOR * SECTOR..TERMINATOR * SECTOR];
    put(volume, 0, b"\x01CD001\x01");
    for (offset, length, text) in [
        (8, 32, "LINUX"),
        (40, 32, label),
        (190, 128, ""),
        (318, 128, "AIDEN"),
        (446, 128, "AIDEN"),
        (574, 128, "AIDEN CLOUD-INIT SEED"),
        (702, 37, ""),
        (739, 37, ""),
        (776, 37, ""),
    ] {
        volume[offset..offset + length].fill(b' ');
        put(volume, offset, text.as_bytes());
    }
    put(volume, 80, &both_u32(sectors));
    put(volume, 120, &both_u16(1));
    put(volume, 124, &both_u16(1));
    put(volume, 128, &both_u16(SECTOR as u16));
    put(volume, 132, &both_u32(10));
    put(volume, 140, &(PATH_TABLE_LE as u32).to_le_bytes());
    put(volume, 148, &(PATH_TABLE_BE as u32).to_be_bytes());
    put(volume, 156, &folder_record(ROOT_ID, ROOT_FOLDER, folder_length, true, &[])?);
    for (offset, date) in [(813, VOLUME_DATE), (830, VOLUME_DATE), (847, NO_DATE), (864, VOLUME_DATE)] {
        put(volume, offset, date);
    }
    volume[881] = 1;
    put(&mut image, TERMINATOR * SECTOR, b"\xffCD001\x01");
    let root = ROOT_FOLDER as u32;
    for (sector, position, volume_number) in [
        (PATH_TABLE_LE, root.to_le_bytes(), 1_u16.to_le_bytes()),
        (PATH_TABLE_BE, root.to_be_bytes(), 1_u16.to_be_bytes()),
    ] {
        put(&mut image, sector * SECTOR, &[1, 0]);
        put(&mut image, sector * SECTOR + 2, &position);
        put(&mut image, sector * SECTOR + 6, &volume_number);
    }
    Ok(image)
}

const CRYPT_ALPHABET: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// glibc's SHA-512 password hash, `$6$<salt>$<hash>` (`sha512Crypt`, Ulrich Drepper's
/// specification).
pub fn sha512_crypt(password: &str, salt: Option<&str>) -> Result<String, BotComputerError> {
    if password.is_empty() || password.contains('\0') {
        return Err(invalid("A guest password is required."));
    }
    let salt = match salt {
        Some(salt) => salt.to_owned(),
        None => {
            let mut random = [0_u8; 16];
            getrandom::fill(&mut random).map_err(|_| {
                BotComputerError::new(BotComputerErrorCode::StartFailed, "This Mac gave no random numbers.")
            })?;
            random.iter().map(|byte| char::from(CRYPT_ALPHABET[usize::from(byte % 64)])).collect()
        }
    };
    if salt.is_empty() || salt.len() > 16 || !salt.bytes().all(|byte| CRYPT_ALPHABET.contains(&byte)) {
        return Err(invalid("SHA-512 crypt salt must be 1–16 base64-crypt characters."));
    }
    let (key, salt_bytes) = (password.as_bytes(), salt.as_bytes());
    let repeated = |digest: &[u8], length: usize| -> Vec<u8> { digest.iter().copied().cycle().take(length).collect() };

    let alternate = Sha512::new().chain_update(key).chain_update(salt_bytes).chain_update(key).finalize();
    let mut first = Sha512::new().chain_update(key).chain_update(salt_bytes);
    first.update(repeated(&alternate, key.len()));
    let mut bits = key.len();
    while bits > 0 {
        first.update(if bits & 1 == 1 { alternate.as_slice() } else { key });
        bits >>= 1;
    }
    let mut digest = first.finalize();
    let key_block = repeated(&Sha512::digest(key.repeat(key.len())), key.len());
    let salt_block = repeated(&Sha512::digest(salt_bytes.repeat(16 + usize::from(digest[0]))), salt_bytes.len());
    for round in 0..5000 {
        let odd = round % 2 == 1;
        let mut next = Sha512::new();
        next.update(if odd { key_block.as_slice() } else { digest.as_slice() });
        if round % 3 != 0 {
            next.update(&salt_block);
        }
        if round % 7 != 0 {
            next.update(&key_block);
        }
        next.update(if odd { digest.as_slice() } else { key_block.as_slice() });
        digest = next.finalize();
    }

    let mut encoded = format!("$6${salt}$");
    let mut encode = |bytes: [u8; 3], characters: usize| {
        let mut value = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]);
        for _ in 0..characters {
            encoded.push(char::from(CRYPT_ALPHABET[(value & 63) as usize]));
            value >>= 6;
        }
    };
    // Three bytes a third of the digest apart, whose order turns by one place each step.
    for step in 0..21 {
        let mut bytes = [digest[step], digest[step + 21], digest[step + 42]];
        bytes.rotate_left(step % 3);
        encode(bytes, 4);
    }
    encode([0, 0, digest[63]], 2);
    Ok(encoded)
}

/// What a seed disk carries (`CloudInitSeedOptions`).
#[derive(Debug, Clone)]
pub struct CloudInitSeed<'a> {
    pub instance_id: &'a str,
    pub hostname: &'a str,
    pub username: &'a str,
    /// Aiden's `ssh-ed25519 …` public key.
    pub ssh_authorized_key: &'a str,
    /// From [`sha512_crypt`]. Without one the account can't sign in with a password.
    pub password_hash: Option<&'a str>,
    pub snapshot: AptSnapshot<'a>,
    pub packages: &'a [&'a str],
}

impl<'a> CloudInitSeed<'a> {
    /// The guest account, pinned mirrors and desktop Aiden uses.
    pub fn new(instance_id: &'a str, hostname: &'a str, ssh_authorized_key: &'a str) -> Self {
        Self {
            instance_id,
            hostname,
            username: BOT_COMPUTER_GUEST_USER,
            ssh_authorized_key,
            password_hash: None,
            snapshot: BOT_COMPUTER_LINUX_APT_SNAPSHOT,
            packages: LINUX_BASE_DEFAULT_PACKAGES,
        }
    }
}

/// Every value below lands inside YAML, so each must match its pattern whole (`\z`: `$` would let a
/// trailing newline through).
fn pattern(source: &str) -> Regex {
    #[allow(clippy::expect_used, reason = "the patterns are compiled in")]
    Regex::new(source).expect("cloud-init pattern")
}
static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| pattern(r"\A[A-Za-z0-9][A-Za-z0-9._-]{0,62}\z"));
static USERNAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"\A[a-z_][a-z0-9_-]{0,31}\z"));
static PASSWORD_HASH: LazyLock<Regex> = LazyLock::new(|| pattern(r"\A\$[0-9a-z]+\$[!-~]+\z"));
static CODENAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"\A[a-z0-9-]+\z"));
static PACKAGE: LazyLock<Regex> = LazyLock::new(|| pattern(r"\A[a-z0-9][a-z0-9+.-]{0,127}\z"));

fn quoted(value: &str) -> String {
    serde_json::Value::from(value).to_string()
}

/// `meta-data` (`renderCloudInitMetaData`).
pub fn render_meta_data(instance_id: &str, hostname: &str) -> Result<String, BotComputerError> {
    if !IDENTIFIER.is_match(instance_id) {
        return Err(invalid("The cloud-init instance id has an unexpected shape."));
    }
    if !IDENTIFIER.is_match(hostname) {
        return Err(invalid("The guest hostname has an unexpected shape."));
    }
    Ok(format!("instance-id: {}\nlocal-hostname: {}\n", quoted(instance_id), quoted(hostname)))
}

/// A mirror's address as it goes into the package list. The check for spaces and newlines comes
/// first: a URL parser drops newlines, which would let one start a new YAML key.
fn mirror(address: &str) -> Result<String, BotComputerError> {
    if address.is_empty() || !address.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(invalid("APT snapshot URLs must not contain whitespace or control characters."));
    }
    let url = url::Url::parse(address).map_err(|_| invalid("APT snapshot URL is malformed."))?;
    if url.scheme() != "https" {
        return Err(invalid("APT snapshot URLs must use https."));
    }
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("APT snapshot URLs must not contain credentials, query strings, or fragments."));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// `user-data` (`renderCloudInitUserData`).
pub fn render_user_data(seed: &CloudInitSeed<'_>) -> Result<String, BotComputerError> {
    if !USERNAME.is_match(seed.username) {
        return Err(invalid("The guest username has an unexpected shape."));
    }
    if seed.password_hash.is_some_and(|hash| !PASSWORD_HASH.is_match(hash)) {
        return Err(invalid("The guest password hash is malformed."));
    }
    if !CODENAME.is_match(seed.snapshot.codename) {
        return Err(invalid("The Debian codename is malformed."));
    }
    if let Some(package) = seed.packages.iter().find(|package| !PACKAGE.is_match(package)) {
        return Err(invalid(format!("Invalid Debian package name: {package}")));
    }
    let key = parse_public_key(seed.ssh_authorized_key)?;
    let (archive, security) = (mirror(seed.snapshot.archive_url)?, mirror(seed.snapshot.security_url)?);
    let password = seed.password_hash.map(|hash| format!("    passwd: {}\n", quoted(hash))).unwrap_or_default();
    let mut text = format!(
        "#cloud-config
ssh_pwauth: false
disable_root: true
package_update: true
package_upgrade: false
users:
  - name: {username}
    groups: [sudo]
    shell: /bin/bash
    sudo: \"ALL=(ALL) ALL\"
    lock_passwd: {locked}
{password}    ssh_authorized_keys:
      - {key}
apt:
  preserve_sources_list: false
  conf: |
    Acquire::Check-Valid-Until \"false\";
  sources_list: |
    deb {archive} {codename} main contrib non-free-firmware
    deb {security} {codename}-security main contrib non-free-firmware
",
        username = quoted(seed.username),
        locked = seed.password_hash.is_none(),
        key = quoted(&key),
        codename = seed.snapshot.codename,
    );
    if !seed.packages.is_empty() {
        text.push_str("packages:\n");
    }
    for package in seed.packages {
        text.push_str(&format!("  - {}\n", quoted(package)));
    }
    Ok(text)
}

/// `network-config`: Debian asks for its address by hardware address, which macOS's lease table
/// lists, so Lume finds the VM (`renderCloudInitNetworkConfig`).
pub const CLOUD_INIT_NETWORK_CONFIG: &str = "version: 2
ethernets:
  aiden-virtio:
    match:
      name: \"en*\"
    dhcp4: true
    dhcp-identifier: mac
";

/// The whole seed disk (`buildCloudInitSeedIso`).
pub fn build_seed_iso(seed: &CloudInitSeed<'_>) -> Result<Vec<u8>, BotComputerError> {
    let meta_data = render_meta_data(seed.instance_id, seed.hostname)?;
    let user_data = render_user_data(seed)?;
    build_iso9660_image(
        CLOUD_INIT_VOLUME_LABEL,
        &[
            ("meta-data", meta_data.as_bytes()),
            ("network-config", CLOUD_INIT_NETWORK_CONFIG.as_bytes()),
            ("user-data", user_data.as_bytes()),
        ],
    )
}

/// Write the seed disk so only the owner can read it (`writeCloudInitSeedIso`).
pub fn write_seed_iso(path: &Path, seed: &CloudInitSeed<'_>) -> Result<(), BotComputerError> {
    let options = aiden_fs::durable::WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() };
    aiden_fs::durable::write_file_atomic(path, &build_seed_iso(seed)?, options).map_err(|error| {
        BotComputerError::new(
            BotComputerErrorCode::StartFailed,
            format!("Aiden couldn't write the setup disk: {error}"),
        )
    })
}
