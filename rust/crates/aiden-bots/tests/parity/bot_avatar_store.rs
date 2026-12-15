//! port-of: main/services/bot-avatar-store.test.ts

use std::collections::VecDeque;
use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::avatar_store::{
    BOT_AVATAR_ASSETS_DIRECTORY, BOT_AVATAR_MANIFEST, BOT_AVATAR_SOURCE_MAX_BYTES, BOT_AVATAR_STORE_VERSION,
    BotAvatarApplicationAdapter, BotAvatarApplicationMutation, BotAvatarAssetMetadata, BotAvatarContent,
    BotAvatarDimensions, BotAvatarError, BotAvatarMutationScope, BotAvatarNormalizer, BotAvatarProjectionSource,
    BotAvatarSource, BotAvatarSourceMimeType, BotAvatarStorage, BotAvatarUploadRequest, BotAvatarView,
    BotRendererCanonicalPhoto, FileBotAvatarStorage, FileBotAvatarStorageOptions, PutBotAvatarInput,
    create_file_bot_avatar_store, inspect_bot_avatar_source, project_bot_avatar_for_renderer,
};
use aiden_bots::types::{BotAvatarAppearance, BotAvatarColor, BotAvatarShape, BotDefinition};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tempfile::tempdir;

const OWNER_A: &str = "owner:local-aiden";
const OWNER_B: &str = "owner:other-aiden";
const BOT_A: &str = "bot:alpha";
const BOT_B: &str = "bot:beta";
const ASSET_A: &str = "10000000-0000-4000-8000-000000000001";
const ASSET_B: &str = "20000000-0000-4000-8000-000000000002";
const REVISION_A: &str = "avatar_revision_10000000000040008000000000000001";
const REVISION_B: &str = "avatar_revision_20000000000040008000000000000002";

fn png(width: u32, height: u32, tail: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; 33 + tail];
    bytes[0..8].copy_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    bytes[8..12].copy_from_slice(&13u32.to_be_bytes());
    bytes[12..16].copy_from_slice(b"IHDR");
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());
    bytes[24] = 8;
    bytes[25] = 6;
    bytes
}

fn jpeg(width: u16, height: u16) -> Vec<u8> {
    vec![
        0xff,
        0xd8,
        0xff,
        0xe0,
        0x00,
        0x04,
        0,
        0,
        0xff,
        0xc0,
        0x00,
        0x0b,
        0x08,
        ((height >> 8) & 0xff) as u8,
        (height & 0xff) as u8,
        ((width >> 8) & 0xff) as u8,
        (width & 0xff) as u8,
        1,
        1,
        0x11,
        0,
        0xff,
        0xd9,
    ]
}

struct FixedNormalizer(Vec<u8>);
impl BotAvatarNormalizer for FixedNormalizer {
    fn normalize(&self, _: &BotAvatarSource, _: BotAvatarDimensions) -> Result<Vec<u8>, BotAvatarError> {
        Ok(self.0.clone())
    }
}

fn default_normalizer() -> Box<dyn BotAvatarNormalizer> {
    Box::new(FixedNormalizer(png(512, 512, 8)))
}

fn mode_bits(path: &std::path::Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o777
}

fn list_names(path: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(path).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn make_bot() -> BotDefinition {
    BotDefinition {
        id: BOT_A.to_owned(),
        revision: "bot-revision-a".to_owned(),
        name: "Planner".to_owned(),
        description: None,
        instructions: "Plan carefully.".to_owned(),
        avatar: BotAvatarAppearance { version: 1, shape: BotAvatarShape::Wisp, color: BotAvatarColor::Lilac },
        created_at: 1,
        updated_at: 1,
        chat_activity: None,
        interruptions: None,
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
    }
}

/// ts: source inspection accepts only matching bounded PNG/JPEG containers
#[test]
fn source_inspection_accepts_only_matching_bounded_png_jpeg_containers() {
    assert_eq!(
        inspect_bot_avatar_source(&BotAvatarSource {
            mime_type: BotAvatarSourceMimeType::ImagePng,
            bytes: png(640, 480, 0),
        })
        .unwrap(),
        BotAvatarDimensions { width: 640, height: 480 }
    );
    assert_eq!(
        inspect_bot_avatar_source(&BotAvatarSource {
            mime_type: BotAvatarSourceMimeType::ImageJpeg,
            bytes: jpeg(320, 200),
        })
        .unwrap(),
        BotAvatarDimensions { width: 320, height: 200 }
    );
    assert!(matches!(
        inspect_bot_avatar_source(&BotAvatarSource {
            mime_type: BotAvatarSourceMimeType::ImagePng,
            bytes: jpeg(10, 10),
        }),
        Err(BotAvatarError::Input(_))
    ));
    assert!(matches!(
        inspect_bot_avatar_source(&BotAvatarSource {
            mime_type: BotAvatarSourceMimeType::ImageJpeg,
            bytes: png(10, 10, 0),
        }),
        Err(BotAvatarError::Input(_))
    ));
    let err1 = inspect_bot_avatar_source(&BotAvatarSource {
        mime_type: BotAvatarSourceMimeType::ImagePng,
        bytes: png(4_097, 1, 0),
    })
    .unwrap_err();
    assert!(err1.to_string().contains("dimensions"));
    let err2 = inspect_bot_avatar_source(&BotAvatarSource {
        mime_type: BotAvatarSourceMimeType::ImagePng,
        bytes: png(4_000, 4_001, 0),
    })
    .unwrap_err();
    assert!(err2.to_string().contains("dimensions"));
    let mut oversized = png(1, 1, 0);
    oversized.extend(vec![0u8; BOT_AVATAR_SOURCE_MAX_BYTES]);
    let err3 =
        inspect_bot_avatar_source(&BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImagePng, bytes: oversized })
            .unwrap_err();
    assert!(err3.to_string().contains("bounded"));
}

/// ts: canonical avatar persists privately and survives restart with exact scope binding
#[test]
fn canonical_avatar_persists_privately_and_survives_restart_with_exact_scope_binding() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let root_clone = root.clone();
    let service = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || root_clone.clone()), before_manifest_publish: None },
        default_normalizer(),
        Some(Box::new(|| 42)),
        Some(Box::new(|| ASSET_A.to_owned())),
        Some(Box::new(|| REVISION_A.to_owned())),
    );
    let metadata = service
        .put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: OWNER_A.to_owned(),
                bot_id: BOT_A.to_owned(),
                expected_asset_revision: None,
                operation_id: "device-1:avatar-1".to_owned(),
            },
            source: BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImageJpeg, bytes: jpeg(640, 480) },
        })
        .unwrap();
    assert_eq!(
        metadata,
        BotAvatarAssetMetadata {
            asset_revision: REVISION_A.to_owned(),
            mime_type: "image/png".to_owned(),
            width: 512,
            height: 512,
            byte_size: 41,
        }
    );
    assert_eq!(service.read(OWNER_A, BOT_A, REVISION_A).unwrap().bytes, png(512, 512, 8));
    assert!(matches!(service.read(OWNER_B, BOT_A, REVISION_A), Err(BotAvatarError::Unavailable(_))));
    assert!(matches!(service.read(OWNER_A, BOT_B, REVISION_A), Err(BotAvatarError::Unavailable(_))));
    assert!(matches!(service.read(OWNER_A, BOT_A, REVISION_B), Err(BotAvatarError::Unavailable(_))));

    let root_restart = root.clone();
    let restarted = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || root_restart.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        None,
        None,
    );
    assert_eq!(restarted.metadata(OWNER_A, BOT_A).unwrap(), Some(metadata));
    assert_eq!(mode_bits(&root), 0o700);
    assert_eq!(mode_bits(&root.join(BOT_AVATAR_ASSETS_DIRECTORY)), 0o700);
    assert_eq!(mode_bits(&root.join(BOT_AVATAR_MANIFEST)), 0o600);
    let names = list_names(&root.join(BOT_AVATAR_ASSETS_DIRECTORY));
    assert_eq!(names, vec![format!("avatar-{ASSET_A}.png")]);
    assert_eq!(mode_bits(&root.join(BOT_AVATAR_ASSETS_DIRECTORY).join(&names[0])), 0o600);
    let manifest = fs::read_to_string(root.join(BOT_AVATAR_MANIFEST)).unwrap();
    assert!(!manifest.contains(&dir.path().to_string_lossy().to_string()));
    assert!(!manifest.contains(".png"));
}

/// ts: stale updates and operation replay fail closed
#[test]
fn stale_updates_and_operation_replay_fail_closed() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let ids = Arc::new(Mutex::new(VecDeque::from([ASSET_A.to_owned(), ASSET_B.to_owned()])));
    let revs = Arc::new(Mutex::new(VecDeque::from([REVISION_A.to_owned(), REVISION_B.to_owned()])));
    let root_c = root.clone();
    let ids_c = ids.clone();
    let revs_c = revs.clone();
    let service = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || root_c.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        Some(Box::new(move || ids_c.lock().unwrap().pop_front().unwrap())),
        Some(Box::new(move || revs_c.lock().unwrap().pop_front().unwrap())),
    );
    let first = PutBotAvatarInput {
        scope: BotAvatarMutationScope {
            owner_id: OWNER_A.to_owned(),
            bot_id: BOT_A.to_owned(),
            expected_asset_revision: None,
            operation_id: "device-1:avatar-1".to_owned(),
        },
        source: BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImagePng, bytes: png(300, 300, 0) },
    };
    assert_eq!(service.put(first.clone()).unwrap().asset_revision, REVISION_A);
    assert_eq!(service.put(first.clone()).unwrap().asset_revision, REVISION_A);

    let mut wrong_bot = first.clone();
    wrong_bot.scope.bot_id = BOT_B.to_owned();
    assert!(matches!(service.put(wrong_bot), Err(BotAvatarError::Replay(_))));

    let mut stale = first.clone();
    stale.scope.operation_id = "device-1:stale".to_owned();
    assert!(matches!(
        service.put(stale),
        Err(BotAvatarError::RevisionConflict { current_asset_revision: Some(ref r) }) if r == REVISION_A
    ));

    let mut second = first.clone();
    second.scope.expected_asset_revision = Some(REVISION_A.to_owned());
    second.scope.operation_id = "device-1:avatar-2".to_owned();
    assert_eq!(service.put(second).unwrap().asset_revision, REVISION_B);
    assert!(matches!(service.put(first), Err(BotAvatarError::Replay(_))));
    assert!(matches!(service.read(OWNER_A, BOT_A, REVISION_A), Err(BotAvatarError::Unavailable(_))));
    assert_eq!(list_names(&root.join(BOT_AVATAR_ASSETS_DIRECTORY)), vec![format!("avatar-{ASSET_B}.png")]);
}

/// ts: delete is revision-checked, durable, and idempotent
#[test]
fn delete_is_revision_checked_durable_and_idempotent() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let root_c = root.clone();
    let service = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || root_c.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        Some(Box::new(|| ASSET_A.to_owned())),
        Some(Box::new(|| REVISION_A.to_owned())),
    );
    service
        .put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: OWNER_A.to_owned(),
                bot_id: BOT_A.to_owned(),
                expected_asset_revision: None,
                operation_id: "put-1".to_owned(),
            },
            source: BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImagePng, bytes: png(512, 512, 0) },
        })
        .unwrap();
    assert!(matches!(
        service.delete(BotAvatarMutationScope {
            owner_id: OWNER_A.to_owned(),
            bot_id: BOT_A.to_owned(),
            expected_asset_revision: None,
            operation_id: "delete-stale".to_owned(),
        }),
        Err(BotAvatarError::RevisionConflict { .. })
    ));
    let deletion = BotAvatarMutationScope {
        owner_id: OWNER_A.to_owned(),
        bot_id: BOT_A.to_owned(),
        expected_asset_revision: Some(REVISION_A.to_owned()),
        operation_id: "delete-1".to_owned(),
    };
    service.delete(deletion.clone()).unwrap();
    service.delete(deletion).unwrap();
    assert_eq!(service.metadata(OWNER_A, BOT_A).unwrap(), None);
    assert!(list_names(&root.join(BOT_AVATAR_ASSETS_DIRECTORY)).is_empty());

    let root_r = root.clone();
    let restarted = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || root_r.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        None,
        None,
    );
    assert_eq!(restarted.metadata(OWNER_A, BOT_A).unwrap(), None);
}

/// ts: invalid normalized output is rejected before publication
#[test]
fn invalid_normalized_output_is_rejected_before_publication() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let root_c = root.clone();
    let service = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || root_c.clone()), before_manifest_publish: None },
        Box::new(FixedNormalizer(png(511, 512, 0))),
        None,
        Some(Box::new(|| ASSET_A.to_owned())),
        Some(Box::new(|| REVISION_A.to_owned())),
    );
    let err = service
        .put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: OWNER_A.to_owned(),
                bot_id: BOT_A.to_owned(),
                expected_asset_revision: None,
                operation_id: "put-invalid".to_owned(),
            },
            source: BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImagePng, bytes: png(20, 20, 0) },
        })
        .unwrap_err();
    assert!(err.to_string().contains("normalized"));
    assert!(list_names(&root.join(BOT_AVATAR_ASSETS_DIRECTORY)).is_empty());
}

/// ts: failed manifest publication removes new bytes and preserves current bytes
#[test]
fn failed_manifest_publication_removes_new_bytes_and_preserves_current_bytes() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let root1 = root.clone();
    create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || root1.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        Some(Box::new(|| ASSET_A.to_owned())),
        Some(Box::new(|| REVISION_A.to_owned())),
    )
    .put(PutBotAvatarInput {
        scope: BotAvatarMutationScope {
            owner_id: OWNER_A.to_owned(),
            bot_id: BOT_A.to_owned(),
            expected_asset_revision: None,
            operation_id: "put-1".to_owned(),
        },
        source: BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImagePng, bytes: png(32, 32, 0) },
    })
    .unwrap();

    let root2 = root.clone();
    let failing = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions {
            root: Box::new(move || root2.clone()),
            before_manifest_publish: Some(Box::new(|| Err(BotAvatarError::Storage("disk publication failed".into())))),
        },
        default_normalizer(),
        None,
        Some(Box::new(|| ASSET_B.to_owned())),
        Some(Box::new(|| REVISION_B.to_owned())),
    );
    let err = failing
        .put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: OWNER_A.to_owned(),
                bot_id: BOT_A.to_owned(),
                expected_asset_revision: Some(REVISION_A.to_owned()),
                operation_id: "put-2".to_owned(),
            },
            source: BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImagePng, bytes: png(32, 32, 0) },
        })
        .unwrap_err();
    assert!(err.to_string().contains("disk publication failed"));

    let root3 = root.clone();
    let restarted = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || root3.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        None,
        None,
    );
    assert_eq!(restarted.metadata(OWNER_A, BOT_A).unwrap().unwrap().asset_revision, REVISION_A);
    assert_eq!(list_names(&root.join(BOT_AVATAR_ASSETS_DIRECTORY)), vec![format!("avatar-{ASSET_A}.png")]);
}

/// ts: corrupt descriptors and symlinked private directories fail closed
#[test]
fn corrupt_descriptors_and_symlinked_private_directories_fail_closed() {
    let dir1 = tempdir().unwrap();
    let root1 = dir1.path().join("private-bot-avatars");
    fs::create_dir_all(root1.join(BOT_AVATAR_ASSETS_DIRECTORY)).unwrap();
    fs::set_permissions(&root1, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(root1.join(BOT_AVATAR_ASSETS_DIRECTORY), fs::Permissions::from_mode(0o700)).unwrap();
    let manifest_path = root1.join(BOT_AVATAR_MANIFEST);
    let doc = serde_json::json!({
        "version": BOT_AVATAR_STORE_VERSION,
        "records": [{
            "ownerId": OWNER_A, "botId": BOT_A, "assetRevision": REVISION_A,
            "asset": {
                "assetId": "../../outside", "byteSize": 33, "digest": "0".repeat(64),
                "incarnation": { "device": "0", "inode": "1" }
            },
            "updatedAt": 1
        }],
        "receipts": []
    });
    fs::write(&manifest_path, serde_json::to_string(&doc).unwrap()).unwrap();
    fs::set_permissions(&manifest_path, fs::Permissions::from_mode(0o600)).unwrap();
    let r1 = root1.clone();
    assert!(matches!(
        create_file_bot_avatar_store(
            FileBotAvatarStorageOptions { root: Box::new(move || r1.clone()), before_manifest_publish: None },
            default_normalizer(),
            None,
            None,
            None,
        )
        .initialize(),
        Err(BotAvatarError::State(_))
    ));

    let dir2 = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let root2 = dir2.path().join("private-bot-avatars");
    fs::create_dir(&root2).unwrap();
    fs::set_permissions(&root2, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(outside.path(), root2.join(BOT_AVATAR_ASSETS_DIRECTORY)).unwrap();
    let r2 = root2.clone();
    let err = FileBotAvatarStorage::new(FileBotAvatarStorageOptions {
        root: Box::new(move || r2.clone()),
        before_manifest_publish: None,
    })
    .read_manifest()
    .unwrap_err();
    assert!(err.to_string().contains("privately owned"));
    assert!(list_names(outside.path()).is_empty());
}

/// ts: manifest publication revalidates parent identity and never cleans through a swapped root
#[test]
fn manifest_publication_revalidates_parent_identity_and_never_cleans_through_a_swapped_root() {
    let dir = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let displaced = dir.path().join("private-bot-avatars-displaced");
    let r1 = root.clone();
    let r_hook = root.clone();
    let d_hook = displaced.clone();
    let out_hook = outside.path().to_path_buf();
    let service = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions {
            root: Box::new(move || r1.clone()),
            before_manifest_publish: Some(Box::new(move || {
                fs::rename(&r_hook, &d_hook).unwrap();
                symlink(&out_hook, &r_hook).unwrap();
                Ok(())
            })),
        },
        default_normalizer(),
        None,
        Some(Box::new(|| ASSET_A.to_owned())),
        Some(Box::new(|| REVISION_A.to_owned())),
    );
    let err = service
        .put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: OWNER_A.to_owned(),
                bot_id: BOT_A.to_owned(),
                expected_asset_revision: None,
                operation_id: "put-during-swap".to_owned(),
            },
            source: BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImagePng, bytes: png(64, 64, 0) },
        })
        .unwrap_err();
    assert!(err.to_string().contains("directory changed"));
    assert!(list_names(outside.path()).is_empty());
    assert_eq!(list_names(&displaced.join(BOT_AVATAR_ASSETS_DIRECTORY)), vec![format!("avatar-{ASSET_A}.png")]);
}

/// ts: restart reconciliation removes only store-shaped orphan assets
#[test]
fn restart_reconciliation_removes_only_store_shaped_orphan_assets() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let r1 = root.clone();
    let storage = FileBotAvatarStorage::new(FileBotAvatarStorageOptions {
        root: Box::new(move || r1.clone()),
        before_manifest_publish: None,
    });
    storage.write_asset(ASSET_A, &png(512, 512, 0)).unwrap();
    let foreign = root.join(BOT_AVATAR_ASSETS_DIRECTORY).join("do-not-touch.txt");
    fs::write(&foreign, "owned elsewhere").unwrap();
    fs::set_permissions(&foreign, fs::Permissions::from_mode(0o600)).unwrap();

    let r2 = root.clone();
    create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || r2.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        None,
        None,
    )
    .initialize()
    .unwrap();
    assert_eq!(list_names(&root.join(BOT_AVATAR_ASSETS_DIRECTORY)), vec!["do-not-touch.txt"]);
}

/// ts: application adapter projects semantic fallback and exposes only canonical content
#[test]
fn application_adapter_projects_semantic_fallback_and_exposes_only_canonical_content() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let r1 = root.clone();
    let store = Arc::new(create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || r1.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        Some(Box::new(|| ASSET_A.to_owned())),
        Some(Box::new(|| REVISION_A.to_owned())),
    ));
    let adapter = BotAvatarApplicationAdapter::new(store, OWNER_A);
    let semantic = BotAvatarAppearance { version: 1, shape: BotAvatarShape::Wisp, color: BotAvatarColor::Lilac };
    assert_eq!(adapter.view(BOT_A, semantic).unwrap(), BotAvatarView { semantic, asset: None });

    let asset = adapter
        .put(
            BotAvatarApplicationMutation {
                bot_id: BOT_A.to_owned(),
                expected_asset_revision: None,
                operation_id: "remote-operation-1".to_owned(),
            },
            BotAvatarUploadRequest {
                mime_type: BotAvatarSourceMimeType::ImageJpeg,
                data: BASE64.encode(jpeg(100, 80)),
            },
        )
        .unwrap();
    assert_eq!(adapter.view(BOT_A, semantic).unwrap(), BotAvatarView { semantic, asset: Some(asset) });
    assert_eq!(adapter.content(BOT_A, REVISION_A).unwrap().bytes, png(512, 512, 8));
    adapter
        .delete(BotAvatarApplicationMutation {
            bot_id: BOT_A.to_owned(),
            expected_asset_revision: Some(REVISION_A.to_owned()),
            operation_id: "remote-operation-2".to_owned(),
        })
        .unwrap();
    assert_eq!(adapter.view(BOT_A, semantic).unwrap(), BotAvatarView { semantic, asset: None });
}

struct AdapterProjectionSource {
    bot: Option<BotDefinition>,
    adapter: BotAvatarApplicationAdapter,
}

impl BotAvatarProjectionSource for AdapterProjectionSource {
    fn get_bot(&self, _: &str) -> Result<Option<BotDefinition>, String> {
        Ok(self.bot.clone())
    }
    fn view(&self, bot_id: &str, semantic: BotAvatarAppearance) -> Result<BotAvatarView, String> {
        self.adapter.view(bot_id, semantic).map_err(|e| e.to_string())
    }
    fn content(&self, bot_id: &str, asset_revision: &str) -> Result<BotAvatarContent, String> {
        self.adapter.content(bot_id, asset_revision).map_err(|e| e.to_string())
    }
}

/// ts: renderer projection returns exact canonical bytes without exposing private store paths
#[test]
fn renderer_projection_returns_exact_canonical_bytes_without_exposing_private_store_paths() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let r1 = root.clone();
    let store = Arc::new(create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || r1.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        Some(Box::new(|| ASSET_A.to_owned())),
        Some(Box::new(|| REVISION_A.to_owned())),
    ));
    let adapter = BotAvatarApplicationAdapter::new(store, OWNER_A);
    adapter
        .put(
            BotAvatarApplicationMutation {
                bot_id: BOT_A.to_owned(),
                expected_asset_revision: None,
                operation_id: "renderer-projection-put".to_owned(),
            },
            BotAvatarUploadRequest {
                mime_type: BotAvatarSourceMimeType::ImagePng,
                data: BASE64.encode(png(512, 512, 0)),
            },
        )
        .unwrap();
    let src = AdapterProjectionSource { bot: Some(make_bot()), adapter };
    let projected = project_bot_avatar_for_renderer(BOT_A, &src).unwrap();
    assert_eq!(
        projected,
        BotRendererCanonicalPhoto {
            asset_revision: REVISION_A.to_owned(),
            data_url: format!("data:image/png;base64,{}", BASE64.encode(png(512, 512, 8))),
        }
    );
    let json = serde_json::to_string(&projected).unwrap();
    assert!(!json.contains("bot-avatar-store"));
    assert!(!json.contains("assetfilename"));
    assert!(!json.contains("private/"));
}

struct FailingProjectionSource {
    bot: Option<BotDefinition>,
    has_asset: bool,
}

impl BotAvatarProjectionSource for FailingProjectionSource {
    fn get_bot(&self, _: &str) -> Result<Option<BotDefinition>, String> {
        Ok(self.bot.clone())
    }
    fn view(&self, _: &str, semantic: BotAvatarAppearance) -> Result<BotAvatarView, String> {
        Ok(BotAvatarView {
            semantic,
            asset: self.has_asset.then(|| BotAvatarAssetMetadata {
                asset_revision: REVISION_A.to_owned(),
                mime_type: "image/png".to_owned(),
                width: 512,
                height: 512,
                byte_size: 1,
            }),
        })
    }
    fn content(&self, _: &str, _: &str) -> Result<BotAvatarContent, String> {
        Err("concurrently replaced".to_owned())
    }
}

/// ts: renderer projection preserves the semantic fallback for missing or stale raster state
#[test]
fn renderer_projection_preserves_the_semantic_fallback_for_missing_or_stale_raster_state() {
    assert_eq!(project_bot_avatar_for_renderer(BOT_A, &FailingProjectionSource { bot: None, has_asset: false }), None);
    assert_eq!(
        project_bot_avatar_for_renderer(BOT_A, &FailingProjectionSource { bot: Some(make_bot()), has_asset: true }),
        None
    );
}

struct RacingProjectionSource {
    views: AtomicUsize,
    bytes: Vec<u8>,
}

impl BotAvatarProjectionSource for RacingProjectionSource {
    fn get_bot(&self, _: &str) -> Result<Option<BotDefinition>, String> {
        Ok(Some(make_bot()))
    }
    fn view(&self, _: &str, semantic: BotAvatarAppearance) -> Result<BotAvatarView, String> {
        let n = self.views.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(BotAvatarView {
            semantic,
            asset: Some(BotAvatarAssetMetadata {
                asset_revision: if n == 1 { REVISION_A } else { REVISION_B }.to_owned(),
                mime_type: "image/png".to_owned(),
                width: 512,
                height: 512,
                byte_size: self.bytes.len(),
            }),
        })
    }
    fn content(&self, _: &str, asset_revision: &str) -> Result<BotAvatarContent, String> {
        if asset_revision == REVISION_A {
            return Err("concurrently replaced".to_owned());
        }
        Ok(BotAvatarContent {
            metadata: BotAvatarAssetMetadata {
                asset_revision: REVISION_B.to_owned(),
                mime_type: "image/png".to_owned(),
                width: 512,
                height: 512,
                byte_size: self.bytes.len(),
            },
            bytes: self.bytes.clone(),
        })
    }
}

/// ts: renderer projection reconciles one concurrent canonical-photo replacement
#[test]
fn renderer_projection_reconciles_one_concurrent_canonical_photo_replacement() {
    let bytes = b"replacement".to_vec();
    let src = RacingProjectionSource { views: AtomicUsize::new(0), bytes: bytes.clone() };
    let projected = project_bot_avatar_for_renderer(BOT_A, &src).unwrap();
    assert_eq!(src.views.load(Ordering::SeqCst), 2);
    assert_eq!(
        projected,
        BotRendererCanonicalPhoto {
            asset_revision: REVISION_B.to_owned(),
            data_url: format!("data:image/png;base64,{}", BASE64.encode(&bytes)),
        }
    );
}

/// ts: Bot delete erases every owner's photo for that Bot and survives restart
#[test]
fn bot_delete_erases_every_owners_photo_for_that_bot_and_survives_restart() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("private-bot-avatars");
    let assets = Arc::new(Mutex::new(VecDeque::from([
        ASSET_A.to_owned(),
        ASSET_B.to_owned(),
        "30000000-0000-4000-8000-000000000003".to_owned(),
    ])));
    let revs = Arc::new(Mutex::new(VecDeque::from([
        REVISION_A.to_owned(),
        REVISION_B.to_owned(),
        "avatar_revision_30000000000040008000000000000003".to_owned(),
    ])));
    let r1 = root.clone();
    let a_c = assets.clone();
    let rev_c = revs.clone();
    let service = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || r1.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        Some(Box::new(move || a_c.lock().unwrap().pop_front().unwrap())),
        Some(Box::new(move || rev_c.lock().unwrap().pop_front().unwrap())),
    );
    let source = BotAvatarSource { mime_type: BotAvatarSourceMimeType::ImagePng, bytes: png(640, 480, 0) };
    service
        .put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: OWNER_A.into(),
                bot_id: BOT_A.into(),
                expected_asset_revision: None,
                operation_id: "op-a".into(),
            },
            source: source.clone(),
        })
        .unwrap();
    service
        .put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: OWNER_B.into(),
                bot_id: BOT_A.into(),
                expected_asset_revision: None,
                operation_id: "op-b".into(),
            },
            source: source.clone(),
        })
        .unwrap();
    let kept = service
        .put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: OWNER_A.into(),
                bot_id: BOT_B.into(),
                expected_asset_revision: None,
                operation_id: "op-c".into(),
            },
            source: source.clone(),
        })
        .unwrap();

    service.delete_bot(BOT_A).unwrap();
    assert_eq!(service.metadata(OWNER_A, BOT_A).unwrap(), None);
    assert_eq!(service.metadata(OWNER_B, BOT_A).unwrap(), None);
    assert!(matches!(service.read(OWNER_A, BOT_A, REVISION_A), Err(BotAvatarError::Unavailable(_))));
    assert_eq!(list_names(&root.join(BOT_AVATAR_ASSETS_DIRECTORY)).len(), 1);
    service.delete_bot(BOT_A).unwrap();

    let r2: PathBuf = root.clone();
    let restarted = create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || r2.clone()), before_manifest_publish: None },
        default_normalizer(),
        None,
        None,
        None,
    );
    assert_eq!(restarted.metadata(OWNER_A, BOT_A).unwrap(), None);
    assert_eq!(restarted.metadata(OWNER_A, BOT_B).unwrap(), Some(kept));
    let again = restarted
        .put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: OWNER_A.into(),
                bot_id: BOT_A.into(),
                expected_asset_revision: None,
                operation_id: "op-a".into(),
            },
            source,
        })
        .unwrap();
    assert_eq!(again.mime_type, "image/png");
}
