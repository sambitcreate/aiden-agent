//! port-of: main/services/bot-computers/lume-binary.test.ts

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_bot_computers::lume_binary::{
    LUME_PINS, LumeInstallationOptions, LumeVerifyDeps, lume_signing_requirement, resolve_lume_installation,
};
use aiden_bot_computers::lume_cli::LUME_PRIVACY_ENVIRONMENT;
use aiden_bot_computers::types::{BotComputerError, BotComputerErrorCode};
use async_trait::async_trait;
use serde_json::Value;

struct FakeDeps {
    calls: Arc<Mutex<Vec<Vec<String>>>>,
    hash: String,
    identifier: String,
    codesign: i32,
}

impl FakeDeps {
    fn new(calls: Arc<Mutex<Vec<Vec<String>>>>) -> Self {
        Self {
            calls,
            hash: LUME_PINS.binary_sha256.to_owned(),
            identifier: LUME_PINS.bundle_identifier.to_owned(),
            codesign: 0,
        }
    }
}

#[async_trait]
impl LumeVerifyDeps for FakeDeps {
    async fn run_tool(&self, command: &str, args: &[String]) -> Result<(Option<i32>, String), BotComputerError> {
        let mut row = vec![command.to_owned()];
        row.extend(args.iter().cloned());
        self.calls.lock().unwrap().push(row);
        if command == "/usr/bin/plutil" {
            let key = args.get(1).map(String::as_str).unwrap_or("");
            let out =
                if key == "CFBundleIdentifier" { self.identifier.clone() } else { LUME_PINS.bundle_version.to_owned() };
            return Ok((Some(0), out));
        }
        Ok((Some(self.codesign), String::new()))
    }

    async fn hash_file(&self, _path: &Path) -> Result<String, BotComputerError> {
        Ok(self.hash.clone())
    }
}

fn make_bundle(root: &Path) -> PathBuf {
    let app = root.join("build").join("bot-computers").join("lume.app");
    std::fs::create_dir_all(app.join("Contents").join("MacOS")).unwrap();
    let binary = app.join("Contents").join("MacOS").join("lume");
    let f = std::fs::File::create(&binary).unwrap();
    f.set_len(LUME_PINS.binary_bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(app.join("Contents").join("Info.plist"), "<plist/>").unwrap();
    binary
}

/// ts: the compiled pins, the packaging pins and the provenance JSON agree
#[test]
fn the_compiled_pins_the_packaging_pins_and_the_provenance_json_agree() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let provenance_raw = std::fs::read_to_string(repo_root.join("resources/bot-computers/lume-artifact.json")).unwrap();
    let provenance: Value = serde_json::from_str(&provenance_raw).unwrap();
    assert_eq!(provenance["version"], LUME_PINS.version);
    assert_eq!(provenance["tag"], LUME_PINS.tag);
    assert_eq!(provenance["bundleIdentifier"], LUME_PINS.bundle_identifier);
    assert_eq!(provenance["bundleVersion"], LUME_PINS.bundle_version);
    assert_eq!(provenance["binarySha256"], LUME_PINS.binary_sha256);
    assert_eq!(provenance["binaryBytes"], LUME_PINS.binary_bytes);
    assert_eq!(provenance["upstreamSigningTeamId"], LUME_PINS.upstream_signing_team_id);
    assert_eq!(provenance["sha256"], LUME_PINS.archive_sha256);

    let pins_mjs = std::fs::read_to_string(repo_root.join("scripts/bot-computers-lume-pins.mjs")).unwrap();
    assert!(pins_mjs.contains(LUME_PINS.binary_sha256));
    assert!(pins_mjs.contains(LUME_PINS.upstream_signing_team_id));
    for &(k, v) in LUME_PRIVACY_ENVIRONMENT {
        assert!(pins_mjs.contains(k), "missing {k}");
        assert!(pins_mjs.contains(v), "missing {v}");
    }
    assert!(lume_signing_requirement().contains(LUME_PINS.bundle_identifier));
}

/// ts: the pinned development bundle resolves to its own binary after hash, identity and signature checks
#[tokio::test]
async fn the_pinned_development_bundle_resolves_to_its_own_binary_after_hash_identity_and_signature_checks() {
    let root = tempfile::tempdir().unwrap();
    make_bundle(root.path());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let deps = FakeDeps::new(Arc::clone(&calls));
    let inst = resolve_lume_installation(LumeInstallationOptions {
        platform: "darwin",
        arch: "arm64",
        is_packaged: false,
        resources_path: PathBuf::from("/unused"),
        app_path: root.path().to_path_buf(),
        cancel: None,
        deps: &deps,
    })
    .await
    .unwrap();
    assert_eq!(inst.invocation.command, inst.binary_path.to_string_lossy());
    assert_eq!(inst.binary_path.file_name().and_then(|s| s.to_str()), Some("lume"));
    let req = format!("-R={}", lume_signing_requirement());
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.first().map(String::as_str) == Some("/usr/bin/codesign") && c.contains(&req))
    );
}

/// ts: a symlinked binary, a changed binary, another bundle id or a failed signature is refused
#[tokio::test]
async fn a_symlinked_binary_a_changed_binary_another_bundle_id_or_a_failed_signature_is_refused() {
    let linked = tempfile::tempdir().unwrap();
    let binary = make_bundle(linked.path());
    let elsewhere = linked.path().join("elsewhere");
    let f = std::fs::File::create(&elsewhere).unwrap();
    f.set_len(LUME_PINS.binary_bytes).unwrap();
    std::fs::remove_file(&binary).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, &binary).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let deps = FakeDeps::new(Arc::clone(&calls));
    assert!(
        resolve_lume_installation(LumeInstallationOptions {
            platform: "darwin",
            arch: "arm64",
            is_packaged: false,
            resources_path: PathBuf::from("/unused"),
            app_path: linked.path().to_path_buf(),
            cancel: None,
            deps: &deps,
        })
        .await
        .is_err()
    );
    assert!(calls.lock().unwrap().is_empty());

    let changed = tempfile::tempdir().unwrap();
    make_bundle(changed.path());
    let hash_calls = Arc::new(Mutex::new(Vec::new()));
    let mut bad_hash = FakeDeps::new(Arc::clone(&hash_calls));
    bad_hash.hash = "0".repeat(64);
    assert!(
        resolve_lume_installation(LumeInstallationOptions {
            platform: "darwin",
            arch: "arm64",
            is_packaged: false,
            resources_path: PathBuf::from("/unused"),
            app_path: changed.path().to_path_buf(),
            cancel: None,
            deps: &bad_hash,
        })
        .await
        .is_err()
    );
    assert!(hash_calls.lock().unwrap().is_empty());

    let other = tempfile::tempdir().unwrap();
    make_bundle(other.path());
    let mut bad_id = FakeDeps::new(Arc::new(Mutex::new(Vec::new())));
    bad_id.identifier = "com.example.lume".to_owned();
    assert!(
        resolve_lume_installation(LumeInstallationOptions {
            platform: "darwin",
            arch: "arm64",
            is_packaged: false,
            resources_path: PathBuf::from("/unused"),
            app_path: other.path().to_path_buf(),
            cancel: None,
            deps: &bad_id,
        })
        .await
        .is_err()
    );

    let mut bad_sig = FakeDeps::new(Arc::new(Mutex::new(Vec::new())));
    bad_sig.codesign = 1;
    assert!(
        resolve_lume_installation(LumeInstallationOptions {
            platform: "darwin",
            arch: "arm64",
            is_packaged: false,
            resources_path: PathBuf::from("/unused"),
            app_path: other.path().to_path_buf(),
            cancel: None,
            deps: &bad_sig,
        })
        .await
        .is_err()
    );
}

/// ts: Linux and Intel never look for Lume
#[tokio::test]
async fn linux_and_intel_never_look_for_lume() {
    for (platform, arch) in [("linux", "x64"), ("linux", "arm64"), ("darwin", "x64")] {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let deps = FakeDeps::new(Arc::clone(&calls));
        let err = resolve_lume_installation(LumeInstallationOptions {
            platform,
            arch,
            is_packaged: false,
            resources_path: PathBuf::from("/unused"),
            app_path: PathBuf::from("/nonexistent"),
            cancel: None,
            deps: &deps,
        })
        .await
        .unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Unsupported);
        assert!(calls.lock().unwrap().is_empty());
    }
}

/// ts: the packaged bundle is looked up beside Resources in Contents/Helpers
#[tokio::test]
async fn the_packaged_bundle_is_looked_up_beside_resources_in_contents_helpers() {
    let root = tempfile::tempdir().unwrap();
    let contents = root.path().join("Aiden Agent.app").join("Contents");
    std::fs::create_dir_all(contents.join("Resources")).unwrap();
    let app = contents.join("Helpers").join("lume.app");
    std::fs::create_dir_all(app.join("Contents").join("MacOS")).unwrap();
    let binary = app.join("Contents").join("MacOS").join("lume");
    let f = std::fs::File::create(&binary).unwrap();
    f.set_len(LUME_PINS.binary_bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let deps = FakeDeps::new(Arc::new(Mutex::new(Vec::new())));
    let inst = resolve_lume_installation(LumeInstallationOptions {
        platform: "darwin",
        arch: "arm64",
        is_packaged: true,
        resources_path: contents.join("Resources"),
        app_path: PathBuf::from("/unused"),
        cancel: None,
        deps: &deps,
    })
    .await
    .unwrap();
    assert!(inst.app_path.ends_with(Path::new("Contents/Helpers/lume.app")));
}
