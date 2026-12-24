//! Linux Bot computers, against main's own `cloud-init-iso.test.ts`, `linux-base.test.ts` and
//! `store.test.ts` cases. Those files aren't on this branch yet, so the ledger has no rows for them.

use aiden_bot_computers::linux::cloud_init::{
    CloudInitSeed, build_iso9660_image, build_seed_iso, render_meta_data, render_user_data, sha512_crypt,
    write_seed_iso,
};
use aiden_bot_computers::linux::state::LinuxComputers;
use aiden_bot_computers::linux::{
    AptSnapshot, BOT_COMPUTER_LINUX_APT_SNAPSHOT, bot_computer_pool_vm_name, bot_computer_workspace_dir_name,
    prepare_linux_base_disk,
};
use aiden_bot_computers::shared::{BotComputerSetupState, BotComputerUnsupportedReason};
use aiden_bot_computers::types::{BotComputerError, BotComputerErrorCode, BotComputerStartReason};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAidenKeyForBotComputerLinuxBaseTests0123456789";

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn assert_invalid<T>(result: Result<T, BotComputerError>, what: &str) {
    assert_eq!(result.err().map(|error| error.code), Some(BotComputerErrorCode::Invalid), "{what}");
}

/// rust-only: Drepper's reference vectors, as in main's test
#[test]
fn sha512_crypt_matches_glibc() {
    for (password, salt, hash) in [
        (
            "Hello world!",
            "saltstring",
            "svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1",
        ),
        (
            "This is just a test",
            "toolongsaltstrin",
            "lQ8jolhgVRVhY4b5pZKaysCLi0QBxGoNeKQzQ3glMhwllF7oGDZxUhx1yxdYcz/e1JSbq3y6JMxxl8audkUEm0",
        ),
        (
            "a very much longer text to encrypt.  This one even stretches over morethan one line.",
            "anotherlongsalts",
            "zCB2J77iwc/56nB80mcnR6gCDELuiqcwDzPCm3OZnzRQyxT9pVMJ2vfOf0YI0AvrvfVu.AqASga4nxwhEPO7Z0",
        ),
    ] {
        assert_eq!(sha512_crypt(password, Some(salt)).unwrap(), format!("$6${salt}${hash}"));
    }
    assert_ne!(sha512_crypt("pw", None).unwrap(), sha512_crypt("pw", None).unwrap(), "each gets its own salt");
    assert_invalid(sha512_crypt("", None), "an empty password");
    assert_invalid(sha512_crypt("pw", Some("bad salt")), "a salt with a space");
}

/// rust-only: the images are byte for byte what main's `buildCloudInitSeedIso` and
/// `buildIso9660Image` give for the same input (hashes taken from running main's code)
#[test]
fn seed_disks_are_the_same_bytes_as_main() {
    let mut seed = CloudInitSeed::new("aiden-base-20261123", "aiden-base", KEY);
    seed.password_hash = Some("$6$saltstring$hash");
    let iso = build_seed_iso(&seed).unwrap();
    assert_eq!(
        (iso.len(), sha256(&iso).as_str()),
        (49_152, "19fe6253ee8e26866130829d5f3276587ea595154170dec306e1872b15c3b469")
    );

    // Thirty files take the root folder past one sector.
    let files: Vec<(String, String)> =
        (0..30).map(|index| (format!("file-{index:02}.txt"), format!("payload-{index}"))).collect();
    let files: Vec<(&str, &[u8])> = files.iter().map(|(name, content)| (name.as_str(), content.as_bytes())).collect();
    let iso = build_iso9660_image("CIDATA", &files).unwrap();
    assert_eq!(
        (iso.len(), sha256(&iso).as_str()),
        (106_496, "91fa450e28dc7537b83f0d063435f134957756887fc5f226feadd1fac653284f")
    );
}

/// rust-only: only the owner can read the seed disk, and it is written into a new folder
#[test]
fn the_seed_disk_is_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/seed.iso");
    let seed = CloudInitSeed::new("aiden-base-1", "aiden-base", KEY);
    write_seed_iso(&path, &seed).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), build_seed_iso(&seed).unwrap());
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
}

/// rust-only: nothing that could add a line or a command to the YAML gets in
#[test]
fn seed_values_that_could_change_the_yaml_are_refused() {
    let seed = CloudInitSeed::new("aiden-base", "aiden-base", KEY);
    assert!(render_user_data(&seed).unwrap().contains("lock_passwd: true\n    ssh_authorized_keys:"));
    assert_invalid(render_meta_data("bad id\n", "ok"), "an id with a newline");
    assert_invalid(render_meta_data("ok", "ok\n"), "a trailing newline");
    assert_invalid(render_user_data(&CloudInitSeed { username: "Root!", ..seed.clone() }), "a username");
    assert_invalid(render_user_data(&CloudInitSeed { password_hash: Some("plain"), ..seed.clone() }), "a password");
    assert_invalid(render_user_data(&CloudInitSeed { packages: &["ok", "bad;rm -rf /"], ..seed.clone() }), "a package");
    for archive_url in [
        "http://insecure.example/debian",
        "https://snapshot.debian.org/a\n  runcmd:\n    - id",
        "https://snapshot.debian.org/a\r\n  runcmd:",
        "https://snapshot.debian.org/a b",
        "https://user:pass@snapshot.debian.org/debian",
        "https://snapshot.debian.org/debian?q=1",
    ] {
        let snapshot = AptSnapshot { archive_url, ..BOT_COMPUTER_LINUX_APT_SNAPSHOT };
        assert_invalid(render_user_data(&CloudInitSeed { snapshot, ..seed.clone() }), archive_url);
    }
    for (label, files) in [
        ("bad label!", vec![("a", &b"x"[..])]),
        ("CIDATA", vec![]),
        ("CIDATA", vec![("../escape", &b"x"[..])]),
        ("CIDATA", vec![("meta-data", &b"a"[..]), ("META-DATA", &b"b"[..])]),
    ] {
        assert_invalid(build_iso9660_image(label, &files), label);
    }
}

/// rust-only: the Debian disk keeps its bytes and grows without taking the space
#[test]
fn the_base_disk_is_the_image_grown_sparsely() {
    let dir = tempfile::tempdir().unwrap();
    let (source, target) = (dir.path().join("debian.raw"), dir.path().join("vms/aiden-base/disk.img"));
    std::fs::write(&source, "DEBIAN-13-RAW-GPT-HEADER").unwrap();
    let size = 1 << 30;
    prepare_linux_base_disk(&source, &target, size).unwrap();
    let info = std::fs::metadata(&target).unwrap();
    assert_eq!(info.len(), size);
    assert!(info.blocks() * 512 < 1 << 20, "{} blocks", info.blocks());
    let mut start = [0; 24];
    std::io::Read::read_exact(&mut std::fs::File::open(&target).unwrap(), &mut start).unwrap();
    assert_eq!(&start, b"DEBIAN-13-RAW-GPT-HEADER");

    assert_invalid(prepare_linux_base_disk(&source, &target, 4), "smaller than the image");
    assert_invalid(prepare_linux_base_disk(&dir.path().join("none.raw"), &target, size), "no image");
    let link = dir.path().join("link.raw");
    std::os::unix::fs::symlink(&source, &link).unwrap();
    assert_invalid(prepare_linux_base_disk(&link, &target, size), "a link");
    let left: Vec<_> = std::fs::read_dir(target.parent().unwrap()).unwrap().collect();
    assert_eq!(left.len(), 1, "no staging file stays");
}

/// rust-only: names main gives the same ids (values taken from running main's code)
#[test]
fn computer_and_folder_names_match_main() {
    assert_eq!(bot_computer_pool_vm_name("shared").unwrap(), "aiden-vm-shared");
    assert_eq!(bot_computer_pool_vm_name("vm-abc123").unwrap(), "aiden-vm-e286b5ec934ad846");
    assert_invalid(bot_computer_pool_vm_name(""), "no id");
    for (bot_id, folder) in [
        ("bot-ada", "bot-ada"),
        ("a..b", "a-b-f62b42414c51"),
        ("bot:with/odd~chars and a much longer tail", "bot-with-odd-chars-and-a-76c11c7333c8"),
        ("a-:/b", "a--b-723f428ae312"),
        ("--é--", "bot-9941ab6961cc"),
    ] {
        assert_eq!(bot_computer_workspace_dir_name(bot_id).unwrap(), folder);
    }
}

/// rust-only: main's `store.test.ts` cases for shared computers, unsafe entries and older files
#[test]
fn linux_computers_are_read_as_main_reads_them() {
    let state = LinuxComputers::parse(&crate::store::linux_state());
    assert_eq!(state.bots_on("shared"), ["ada", "ben"]);
    let own = state.computer_of("cyd").unwrap();
    assert_eq!((own.name.as_str(), own.shared, own.migrated_from_macos), ("Research", false, true));
    assert_eq!(own.legacy_owner_bot_id.as_deref(), Some("cyd"));
    let removal = state.macos_removal.unwrap();
    assert_eq!((removal.completed_at, removal.freed_bytes), (None, 58_000_000_000));
    assert_eq!(removal.pending_notes, ["cyd", "ada"]);

    let vm = |vm_name: &str, name: &str| json!({ "name": name, "kind": "dedicated", "vmName": vm_name, "baseBuild": "20261123-2671", "createdAt": 1 });
    let unsafe_entries = LinuxComputers::parse(&json!({
        "vms": {
            "constructor": vm("aiden-vm-0123456789abcdef", "Evil"),
            "vm-base": vm("aiden-base", "Base"),
            "vm-staging": vm("aiden-base-next", "Staging"),
            "vm-foreign": vm("my-own-vm", "Mine"),
            "vm-takes-shared": vm("aiden-vm-shared", "Shared"),
            "shared": vm("aiden-vm-0123456789abcdef", "Wrong VM"),
            "vm-good": vm("aiden-vm-fedcba9876543210", "Evil\u{202e}VM"),
            "vm-again": vm("aiden-vm-fedcba9876543210", "Same VM")
        },
        "assignments": { "ada": "vm-good", "ben": "constructor", "cyd": "vm-base", "toLocaleString": "vm-good" },
        "macosMigration": { "completedAt": -1, "freedBytes": 0 }
    }));
    assert_eq!(unsafe_entries.computers.keys().collect::<Vec<_>>(), ["vm-good"]);
    assert_eq!(unsafe_entries.computers["vm-good"].name, "Dedicated computer");
    assert_eq!(unsafe_entries.assignments.keys().collect::<Vec<_>>(), ["ada"]);
    assert_eq!(unsafe_entries.macos_removal, None);

    // Only `computers` is left: Bots that named one VM share it again.
    let entry = |vm_name: &str| json!({ "vmName": vm_name, "baseBuild": "20261123-2671", "createdAt": 1 });
    let older = LinuxComputers::parse(&json!({ "computers": {
        "ada": entry("aiden-vm-shared"),
        "ben": entry("aiden-vm-shared"),
        "cyd": entry("aiden-bot-0000000000000001"),
        "dee": entry("aiden-bot-0000000000000002"),
        "eli": entry("aiden-bot-0000000000000001")
    } }));
    assert_eq!(older.bots_on("shared"), ["ada", "ben"]);
    assert_eq!(older.bots_on("aiden-bot-0000000000000001"), ["cyd", "eli"]);
    assert_eq!(older.computer_of("cyd").unwrap().name, "Dedicated computer");
    assert_eq!(older.computer_of("dee").unwrap().name, "Dedicated computer 2");
    assert_eq!(older.computer_of("eli").unwrap().legacy_owner_bot_id.as_deref(), Some("cyd"));
}

/// rust-only: once a newer Aiden has moved Bot computers to Linux, nothing here runs Lume, deletes a
/// file or changes a record, whatever is asked for.
#[tokio::test]
async fn linux_bot_computers_are_left_alone() {
    let context = crate::host::Harness::integration_default();
    let state = crate::store::linux_state();
    let root = context.base_dir().join("bot-computers");
    let file = root.join("state.json");
    let disk = root.join("vms/aiden-vm-shared/disk.img");
    std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
    std::fs::write(&disk, "disk").unwrap();
    std::fs::write(&file, state.to_string()).unwrap();
    let host = context.service();

    host.reconcile().await.unwrap();
    let status = host.status().await.unwrap();
    let reason = BotComputerUnsupportedReason::LinuxComputers;
    assert_eq!(status.setup, BotComputerSetupState::Unsupported { reason });
    assert_eq!(status.computers.len(), 3, "the Bots still show the computers they have");
    assert!(!host.base_ready().await);
    assert!(host.guest_driver("ada").await.is_none());
    let refusals = [
        host.set_up().await.unwrap_err(),
        host.update_base().await.unwrap_err(),
        host.set_up_element_control().await.unwrap_err(),
        host.give("dee").await.unwrap_err(),
        host.reset("cyd").await.unwrap_err(),
        host.ensure_running("ada", BotComputerStartReason::Tool, None).await.unwrap_err(),
        host.run_guest_command("ada", "true", 5_000, 4_096, None).await.unwrap_err(),
        host.remove_everything().await.unwrap_err(),
    ];
    for refusal in refusals {
        assert_eq!(refusal.code, BotComputerErrorCode::Unsupported, "{refusal}");
        assert!(refusal.message.contains("moved Bot computers to Linux"), "{refusal}");
    }
    let saved = || -> Value { serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap() };
    assert_eq!(saved(), state);

    // Deleting a Bot goes through, and leaves the computer Ben shares.
    host.delete_for_bot("ada").await.unwrap();
    assert_eq!(saved()["vms"], state["vms"]);
    assert_eq!(saved()["assignments"], json!({ "ben": "shared", "cyd": "aiden-bot-0123456789abcdef" }));
    assert!(disk.exists());
    assert!(context.lume_cli_calls().is_empty(), "Lume never ran");
    assert!(!root.join("restore-images").exists(), "nothing was downloaded");
    context.shutdown().await;
}

/// rust-only: with Set up off, an empty profile is told why and nothing is downloaded or run.
#[tokio::test]
async fn set_up_off_downloads_nothing_on_an_empty_profile() {
    let context = crate::host::Harness::integration_default();
    let host = context.service();
    host.turn_off_set_up();

    let status = host.status().await.unwrap();
    let reason = BotComputerUnsupportedReason::SetUpOff;
    assert_eq!(status.setup, BotComputerSetupState::Unsupported { reason });
    assert!(status.set_up_off);
    let refusals =
        [host.set_up().await.unwrap_err(), host.update_base().await.unwrap_err(), host.give("ada").await.unwrap_err()];
    for refusal in refusals {
        assert!(refusal.message.contains("can't set them up yet"), "{refusal}");
    }
    host.set_up_element_control().await.unwrap();
    assert!(context.lume_cli_calls().is_empty(), "Lume never ran");
    let root = context.base_dir().join("bot-computers");
    assert!(!root.join("restore-images").exists(), "nothing was downloaded");
    assert!(!root.join("state.json").exists(), "nothing was saved");
    context.shutdown().await;
}

/// rust-only: a base made before Set up went off keeps working until it is removed for good.
#[tokio::test]
async fn set_up_off_keeps_an_existing_base_and_its_computers() {
    let context = crate::host::Harness::integration_default();
    let host = context.service();
    host.set_up().await.unwrap();
    host.turn_off_set_up();

    assert!(matches!(host.status().await.unwrap().setup, BotComputerSetupState::Ready { update_available: false, .. }));
    host.give("ada").await.unwrap();
    assert_eq!(host.status().await.unwrap().computers.len(), 1);
    assert_eq!(host.set_up().await.unwrap_err().code, BotComputerErrorCode::Unsupported);

    host.remove_everything().await.unwrap();
    let status = host.status().await.unwrap();
    let reason = BotComputerUnsupportedReason::SetUpOff;
    assert_eq!(status.setup, BotComputerSetupState::Unsupported { reason });
    assert!(status.computers.is_empty());
    context.shutdown().await;
}
