//! port-of: main/services/studio-assets/store.test.ts

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::time::Duration;

use aiden_core::{Clock, FakeClock};
use aiden_fs::StoreError;
use aiden_fs::sha256::sha256_hex;
use aiden_studio::{
    PutStudioAssetInput, RealStudioAssetIo, STUDIO_ASSET_GC_INTERVAL_MS, STUDIO_ASSET_LIMITS, StoreErrorCallback,
    StoreWarningCallback, StudioAssetErrorCode, StudioAssetGcResult, StudioAssetHolder, StudioAssetHolderKind,
    StudioAssetLimits, StudioAssetMediaType, StudioAssetRecord, StudioAssetStore, StudioAssetStoreIo,
    StudioAssetStoreOptions, StudioAssetStoreStatus, StudioAssetStoreTimers, StudioAssetThumbnailEdge,
    StudioAssetUsage, StudioDirEntry, TimerHandle,
};
use rusqlite::Connection;
use tempfile::TempDir;

use crate::fixture::{FakeThumbnailer, png_bytes};

const HOUR: u64 = 60 * 60 * 1000;
const DATABASE: &str = "assets-v1.sqlite";

#[derive(Clone, Default)]
struct FakeTimers {
    state: Arc<Mutex<FakeTimersState>>,
}

type TimerCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct FakeTimersState {
    next: TimerHandle,
    live: BTreeMap<TimerHandle, (TimerCallback, u64)>,
}

impl FakeTimers {
    fn new() -> Self {
        Self::default()
    }

    fn intervals_ms(&self) -> Vec<u64> {
        self.state.lock().unwrap().live.values().map(|(_, ms)| *ms).collect()
    }

    fn live_count(&self) -> usize {
        self.state.lock().unwrap().live.len()
    }

    fn tick(&self) {
        let callbacks: Vec<Arc<dyn Fn() + Send + Sync>> =
            self.state.lock().unwrap().live.values().map(|(cb, _)| Arc::clone(cb)).collect();
        for cb in callbacks {
            cb();
        }
    }
}

impl StudioAssetStoreTimers for FakeTimers {
    fn set_interval(&self, callback: Arc<dyn Fn() + Send + Sync>, ms: u64) -> TimerHandle {
        let mut state = self.state.lock().unwrap();
        state.next += 1;
        let id = state.next;
        state.live.insert(id, (callback, ms));
        id
    }

    fn clear_interval(&self, handle: TimerHandle) {
        self.state.lock().unwrap().live.remove(&handle);
    }
}

struct StoreFixture {
    _dir: TempDir,
    root: PathBuf,
    clock: FakeClock,
    thumbs: FakeThumbnailer,
    timers: FakeTimers,
    limits: StudioAssetLimits,
    on_error: Option<StoreErrorCallback>,
    on_warning: Option<StoreWarningCallback>,
    io: Arc<dyn StudioAssetStoreIo>,
    store: StudioAssetStore,
    opened: Mutex<Vec<StudioAssetStore>>,
}

impl StoreFixture {
    fn new(
        limits: StudioAssetLimits,
        on_error: Option<StoreErrorCallback>,
        on_warning: Option<StoreWarningCallback>,
        io: Option<Arc<dyn StudioAssetStoreIo>>,
    ) -> Self {
        let dir = tempfile::Builder::new().prefix("aiden-studio-assets-").tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let clock = FakeClock::new(1_000_000);
        let thumbs = FakeThumbnailer::new();
        let timers = FakeTimers::new();
        let io_impl: Arc<dyn StudioAssetStoreIo> = io.unwrap_or_else(|| Arc::new(RealStudioAssetIo));

        let store = Self::build_store(
            &root,
            &clock,
            &thumbs,
            &timers,
            limits,
            on_error.clone(),
            on_warning.clone(),
            Arc::clone(&io_impl),
        );
        store.initialize().unwrap();

        Self {
            _dir: dir,
            root,
            clock,
            thumbs,
            timers,
            limits,
            on_error,
            on_warning,
            io: io_impl,
            store: store.clone(),
            opened: Mutex::new(vec![store]),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_store(
        root: &Path,
        clock: &FakeClock,
        thumbs: &FakeThumbnailer,
        timers: &FakeTimers,
        limits: StudioAssetLimits,
        on_error: Option<StoreErrorCallback>,
        on_warning: Option<StoreWarningCallback>,
        io: Arc<dyn StudioAssetStoreIo>,
    ) -> StudioAssetStore {
        let root_buf = root.to_path_buf();
        let mut opts = StudioAssetStoreOptions::new(move || root_buf.clone(), Arc::new(thumbs.clone()));
        opts.clock = Arc::new(clock.clone());
        opts.limits = limits;
        opts.on_error = on_error;
        opts.on_warning = on_warning;
        opts.timers = Arc::new(timers.clone());
        opts.io = io;
        StudioAssetStore::new(opts)
    }

    fn open(&self) -> Result<StudioAssetStore, aiden_studio::StudioAssetStoreError> {
        let store = Self::build_store(
            &self.root,
            &self.clock,
            &self.thumbs,
            &self.timers,
            self.limits,
            self.on_error.clone(),
            self.on_warning.clone(),
            Arc::clone(&self.io),
        );
        store.initialize()?;
        self.opened.lock().unwrap().push(store.clone());
        Ok(store)
    }

    fn advance(&self, ms: u64) {
        self.clock.advance(ms);
    }

    fn blob_files(&self) -> Vec<String> {
        let mut files = Vec::new();
        for shard in fs::read_dir(self.root.join("blobs")).unwrap() {
            let shard = shard.unwrap();
            if !shard.file_type().unwrap().is_dir() {
                continue;
            }
            for entry in fs::read_dir(shard.path()).unwrap() {
                files.push(entry.unwrap().file_name().to_string_lossy().into_owned());
            }
        }
        files
    }
}

impl Drop for StoreFixture {
    fn drop(&mut self) {
        let stores = self.opened.lock().unwrap().clone();
        for store in stores {
            store.close();
        }
    }
}

fn default_fixture() -> StoreFixture {
    StoreFixture::new(STUDIO_ASSET_LIMITS, None, None, None)
}

fn remove_database(root: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let target = root.join(format!("{DATABASE}{suffix}"));
        if let Err(err) = fs::remove_file(&target) {
            assert_eq!(err.kind(), io::ErrorKind::NotFound, "remove {}", target.display());
        }
    }
}

fn dir_names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
}

fn is_hex_64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// ts: put stores validated bytes once and deduplicates identical content
#[test]
fn put_stores_validated_bytes_once_and_deduplicates_identical_content() {
    let f = default_fixture();
    let raw = Connection::open(f.root.join(DATABASE)).unwrap();
    let auto_vacuum: i64 = raw.query_row("PRAGMA auto_vacuum", [], |r| r.get(0)).unwrap();
    assert_eq!(auto_vacuum, 2);
    drop(raw);

    let bytes = png_bytes(640, 480, 1);
    let first = f.store.put(PutStudioAssetInput { bytes: &bytes, declared_mime_type: Some("image/png") }).unwrap();
    let second = f.store.put(PutStudioAssetInput { bytes: &bytes, declared_mime_type: None }).unwrap();
    assert!(is_hex_64(&first.asset_id));
    assert_eq!(second, first);
    assert_eq!(first.media_type, StudioAssetMediaType::Png);
    assert_eq!(first.width, 640);
    assert_eq!(first.height, 480);
    assert_eq!(first.bytes, bytes.len() as u64);
    assert_eq!(f.store.read(&first.asset_id).unwrap().bytes, bytes);
    assert_eq!(f.store.usage().unwrap(), StudioAssetUsage { assets: 1, bytes: bytes.len() as u64 });
    assert_eq!(f.blob_files(), vec![first.asset_id]);
}

/// ts: rejected images write nothing
#[test]
fn rejected_images_write_nothing() {
    let limits = StudioAssetLimits { max_asset_bytes: 1_000, ..STUDIO_ASSET_LIMITS };
    let f = StoreFixture::new(limits, None, None, None);

    let err1 = f.store.put(PutStudioAssetInput { bytes: b"not an image", declared_mime_type: None }).unwrap_err();
    assert_eq!(err1.code(), Some(StudioAssetErrorCode::InvalidImage));

    let err2 =
        f.store.put(PutStudioAssetInput { bytes: &png_bytes(20_000, 2, 0), declared_mime_type: None }).unwrap_err();
    assert_eq!(err2.code(), Some(StudioAssetErrorCode::TooLarge));

    let err3 = f.store.put(PutStudioAssetInput { bytes: &vec![0u8; 1_001], declared_mime_type: None }).unwrap_err();
    assert_eq!(err3.code(), Some(StudioAssetErrorCode::TooLarge));

    assert_eq!(f.store.usage().unwrap(), StudioAssetUsage { assets: 0, bytes: 0 });
    assert!(f.blob_files().is_empty());
}

/// ts: only unheld assets past the grace period are collected, across a restart
#[test]
fn only_unheld_assets_past_the_grace_period_are_collected_across_a_restart() {
    let f = default_fixture();
    let held = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
    let loose = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 2), declared_mime_type: None }).unwrap();
    let holder = StudioAssetHolder::new(StudioAssetHolderKind::Design, "project-1");
    f.store.retain(&holder, &[&held.asset_id]).unwrap();

    assert_eq!(f.store.collect_garbage().unwrap(), StudioAssetGcResult { deleted_assets: 0, freed_bytes: 0 });
    f.advance(2 * HOUR);
    f.store.close();
    let restarted = f.open().unwrap();
    assert_eq!(restarted.get(&loose.asset_id).unwrap(), None);
    assert_eq!(restarted.read(&loose.asset_id).unwrap_err().code(), Some(StudioAssetErrorCode::NotFound));
    assert_eq!(restarted.holders(&held.asset_id).unwrap(), vec![holder.clone()]);
    assert_eq!(restarted.read(&held.asset_id).unwrap().bytes.len() as u64, held.bytes, "held blob survives the sweep");

    restarted.release(&holder, &[&held.asset_id]).unwrap();
    assert_eq!(restarted.collect_garbage().unwrap().deleted_assets, 0, "a fresh release is still within grace");
    f.advance(2 * HOUR);
    assert_eq!(restarted.collect_garbage().unwrap().deleted_assets, 1);
    assert!(f.blob_files().is_empty());
}

/// ts: holders are independent; releaseAll and replace change only their own holds
#[test]
fn holders_are_independent_release_all_and_replace_change_only_their_own_holds() {
    let f = default_fixture();
    let a = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
    let b = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 2), declared_mime_type: None }).unwrap();
    let c = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 3), declared_mime_type: None }).unwrap();
    let workflow = StudioAssetHolder::new(StudioAssetHolderKind::ImagesWorkflow, "wf-1");
    let run = StudioAssetHolder::new(StudioAssetHolderKind::ImagesRun, "run-1");
    let run2 = StudioAssetHolder::new(StudioAssetHolderKind::ImagesRun, "run-2");

    f.store.retain(&workflow, &[&a.asset_id, &b.asset_id]).unwrap();
    f.store.retain(&run, &[&b.asset_id]).unwrap();

    f.store.retain(&run2, &[&a.asset_id]).unwrap();
    assert_eq!(
        f.store.holder_ids(StudioAssetHolderKind::ImagesRun).unwrap(),
        vec!["run-1".to_owned(), "run-2".to_owned()]
    );
    assert!(f.store.holder_ids(StudioAssetHolderKind::Design).unwrap().is_empty());
    f.store.release_all_for_holder(&run2).unwrap();

    assert_eq!(f.store.release_all_for_holder(&workflow).unwrap(), 2);
    assert!(f.store.holders(&a.asset_id).unwrap().is_empty());
    assert_eq!(f.store.holders(&b.asset_id).unwrap(), vec![run.clone()]);

    f.store.replace_holder(&workflow, &[&b.asset_id, &c.asset_id]).unwrap();
    f.store.replace_holder(&workflow, &[&c.asset_id]).unwrap();
    assert_eq!(f.store.holders(&b.asset_id).unwrap(), vec![run]);
    assert_eq!(f.store.holders(&c.asset_id).unwrap(), vec![workflow]);
}

/// ts: retain is atomic and refuses unknown assets and unsafe holders
#[test]
fn retain_is_atomic_and_refuses_unknown_assets_and_unsafe_holders() {
    let f = default_fixture();
    let a = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
    let unknown = "f".repeat(64);
    let err = f
        .store
        .retain(
            &StudioAssetHolder::new(StudioAssetHolderKind::Design, "project-1"),
            &[a.asset_id.as_str(), unknown.as_str()],
        )
        .unwrap_err();
    assert_eq!(err.code(), Some(StudioAssetErrorCode::NotFound));
    assert!(f.store.holders(&a.asset_id).unwrap().is_empty());

    let bad_holder = f
        .store
        .retain(&StudioAssetHolder::new(StudioAssetHolderKind::Design, "../x"), &[a.asset_id.as_str()])
        .unwrap_err();
    assert_eq!(bad_holder.code(), Some(StudioAssetErrorCode::InvalidHolder));
}

/// ts: a blob whose bytes do not match its name is swept on restart
#[test]
fn a_blob_whose_bytes_do_not_match_its_name_is_swept_on_restart() {
    let f = default_fixture();
    let orphan_id = "a".repeat(64);
    let shard = f.root.join("blobs").join("aa");
    fs::create_dir_all(&shard).unwrap();
    fs::write(shard.join(&orphan_id), png_bytes(4, 4, 0)).unwrap();
    fs::write(shard.join(format!(".{orphan_id}.crash.tmp")), "partial").unwrap();
    fs::write(f.root.join("thumbs").join(format!("{orphan_id}-256.png")), png_bytes(4, 4, 0)).unwrap();

    f.store.close();
    let _ = f.open().unwrap();
    assert!(f.blob_files().is_empty());
    assert!(dir_names(&f.root.join("thumbs")).is_empty());
}

/// ts: store-wide quota fails closed
#[test]
fn store_wide_quota_fails_closed() {
    let limits = StudioAssetLimits { max_assets: 1, ..STUDIO_ASSET_LIMITS };
    let f = StoreFixture::new(limits, None, None, None);
    f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
    let err = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 2), declared_mime_type: None }).unwrap_err();
    assert_eq!(err.code(), Some(StudioAssetErrorCode::Quota));
    assert_eq!(f.store.usage().unwrap().assets, 1);
}

/// ts: thumbnails render once, are cached, and fall back to the original
#[test]
fn thumbnails_render_once_are_cached_and_fall_back_to_the_original() {
    let f = default_fixture();
    let large =
        f.store.put(PutStudioAssetInput { bytes: &png_bytes(2_000, 1_000, 1), declared_mime_type: None }).unwrap();
    let small = f.store.put(PutStudioAssetInput { bytes: &png_bytes(100, 100, 2), declared_mime_type: None }).unwrap();

    let first = f.store.thumbnail(&large.asset_id, StudioAssetThumbnailEdge::Edge256).unwrap();
    let again = f.store.thumbnail(&large.asset_id, StudioAssetThumbnailEdge::Edge256).unwrap();
    assert_eq!(first.media_type, StudioAssetMediaType::Png);
    assert_eq!(again.bytes, first.bytes);
    assert_eq!(f.thumbs.calls(), vec![256]);

    let tiny = f.store.thumbnail(&small.asset_id, StudioAssetThumbnailEdge::Edge256).unwrap();
    assert_eq!(tiny.bytes, f.store.read(&small.asset_id).unwrap().bytes);
    assert_eq!(f.thumbs.calls(), vec![256], "an image within the edge is served as-is");

    f.thumbs.fail_next();
    let fallback = f.store.thumbnail(&large.asset_id, StudioAssetThumbnailEdge::Edge512).unwrap();
    assert_eq!(fallback.bytes, f.store.read(&large.asset_id).unwrap().bytes);
    let again512 = f.store.thumbnail(&large.asset_id, StudioAssetThumbnailEdge::Edge512).unwrap();
    assert_eq!(again512.bytes, fallback.bytes);
    assert_eq!(f.thumbs.calls(), vec![256, 512], "a failed decode is remembered, not retried");
    assert_eq!(
        dir_names(&f.root.join("thumbs")),
        vec![format!("{}-256.png", large.asset_id)],
        "a failed render writes no cache file"
    );
}

/// ts: concurrent requests for one uncached thumbnail share a single render
#[test]
fn concurrent_requests_for_one_uncached_thumbnail_share_a_single_render() {
    let f = default_fixture();
    let large =
        f.store.put(PutStudioAssetInput { bytes: &png_bytes(2_000, 1_000, 1), declared_mime_type: None }).unwrap();
    let barrier = Arc::new(Barrier::new(20));
    let mut handles = Vec::new();
    for _ in 0..20 {
        let store = f.store.clone();
        let id = large.asset_id.clone();
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            store.thumbnail(&id, StudioAssetThumbnailEdge::Edge256).unwrap()
        }));
    }
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(f.thumbs.calls(), vec![256]);
    for result in &results {
        assert_eq!(result.media_type, StudioAssetMediaType::Png);
        assert_eq!(result.bytes, results[0].bytes);
    }
}

struct GatedBlobUnlinkIo {
    armed: Mutex<bool>,
    reached: (Mutex<bool>, Condvar),
    gate: (Mutex<bool>, Condvar),
}

impl GatedBlobUnlinkIo {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            armed: Mutex::new(false),
            reached: (Mutex::new(false), Condvar::new()),
            gate: (Mutex::new(false), Condvar::new()),
        })
    }

    fn arm(&self) {
        *self.armed.lock().unwrap() = true;
    }

    fn wait_reached(&self) {
        let (lock, cvar) = &self.reached;
        let mut arrived = lock.lock().unwrap();
        while !*arrived {
            arrived = cvar.wait(arrived).unwrap();
        }
    }

    fn release(&self) {
        let (lock, cvar) = &self.gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
}

impl StudioAssetStoreIo for GatedBlobUnlinkIo {
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let is_blob = path.components().any(|c| c.as_os_str() == "blobs");
        if is_blob && *self.armed.lock().unwrap() {
            {
                let (lock, cvar) = &self.reached;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
            }
            let (lock, cvar) = &self.gate;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = cvar.wait(released).unwrap();
            }
        }
        RealStudioAssetIo.remove_file(path)
    }
}

/// ts: a put racing a collection of the same unheld digest stays readable (GC first)
#[test]
fn a_put_racing_a_collection_of_the_same_unheld_digest_stays_readable_gc_first() {
    let gate = GatedBlobUnlinkIo::new();
    let f = StoreFixture::new(STUDIO_ASSET_LIMITS, None, None, Some(Arc::clone(&gate) as Arc<dyn StudioAssetStoreIo>));
    let bytes = png_bytes(10, 10, 5);
    let loose = f.store.put(PutStudioAssetInput { bytes: &bytes, declared_mime_type: None }).unwrap();
    f.advance(2 * HOUR);
    gate.arm();

    let gc_store = f.store.clone();
    let collecting = std::thread::spawn(move || gc_store.collect_garbage().unwrap());
    gate.wait_reached(); // GC has dropped the row and is about to unlink the blob

    let put_store = f.store.clone();
    let put_bytes = bytes.clone();
    let put_done = Arc::new((Mutex::new(false), Condvar::new()));
    let put_done_flag = Arc::clone(&put_done);
    let putting = std::thread::spawn(move || {
        let rec = put_store.put(PutStudioAssetInput { bytes: &put_bytes, declared_mime_type: None }).unwrap();
        let (lock, cvar) = &*put_done_flag;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
        rec
    });

    // Without serialization the put would finish here against the doomed blob.
    {
        let (lock, cvar) = &*put_done;
        let guard = lock.lock().unwrap();
        let (guard, _) = cvar.wait_timeout(guard, Duration::from_millis(30)).unwrap();
        assert!(!*guard, "put must wait behind in-flight GC");
    }

    gate.release();
    let swept = collecting.join().unwrap();
    let record = putting.join().unwrap();

    assert_eq!(swept, StudioAssetGcResult { deleted_assets: 1, freed_bytes: bytes.len() as u64 });
    assert_eq!(record, StudioAssetRecord { created_at: record.created_at, ..loose });
    assert_eq!(f.store.read(&record.asset_id).unwrap().bytes, bytes);
    assert_eq!(f.store.get(&record.asset_id).unwrap(), Some(record.clone()));
    assert_eq!(f.store.usage().unwrap(), StudioAssetUsage { assets: 1, bytes: bytes.len() as u64 });
    assert_eq!(f.blob_files(), vec![record.asset_id]);
}

struct GatedClock {
    inner: FakeClock,
    armed: Mutex<bool>,
    reached: (Mutex<bool>, Condvar),
    gate: (Mutex<bool>, Condvar),
}

impl GatedClock {
    fn new(start_ms: i64) -> Arc<Self> {
        Arc::new(Self {
            inner: FakeClock::new(start_ms),
            armed: Mutex::new(false),
            reached: (Mutex::new(false), Condvar::new()),
            gate: (Mutex::new(false), Condvar::new()),
        })
    }

    fn advance(&self, ms: u64) {
        self.inner.advance(ms);
    }

    fn arm_once(&self) {
        *self.armed.lock().unwrap() = true;
    }

    fn wait_reached(&self) {
        let (lock, cvar) = &self.reached;
        let mut arrived = lock.lock().unwrap();
        while !*arrived {
            arrived = cvar.wait(arrived).unwrap();
        }
    }

    fn release(&self) {
        let (lock, cvar) = &self.gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
}

impl Clock for GatedClock {
    fn now_ms(&self) -> i64 {
        let should_gate = {
            let mut armed = self.armed.lock().unwrap();
            if *armed {
                *armed = false;
                true
            } else {
                false
            }
        };
        if should_gate {
            {
                let (lock, cvar) = &self.reached;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
            }
            let (lock, cvar) = &self.gate;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = cvar.wait(released).unwrap();
            }
        }
        self.inner.now_ms()
    }

    fn monotonic(&self) -> Duration {
        self.inner.monotonic()
    }
}

struct GatedBlobWriteIo {
    armed: Mutex<Option<bool>>,
    reached: (Mutex<bool>, Condvar),
    gate: (Mutex<bool>, Condvar),
}

impl GatedBlobWriteIo {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            armed: Mutex::new(None),
            reached: (Mutex::new(false), Condvar::new()),
            gate: (Mutex::new(false), Condvar::new()),
        })
    }

    fn arm_once(&self, fail_on_release: bool) {
        *self.armed.lock().unwrap() = Some(fail_on_release);
    }

    fn wait_reached(&self) {
        let (lock, cvar) = &self.reached;
        let mut arrived = lock.lock().unwrap();
        while !*arrived {
            arrived = cvar.wait(arrived).unwrap();
        }
    }

    fn release(&self) {
        let (lock, cvar) = &self.gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
}

impl StudioAssetStoreIo for GatedBlobWriteIo {
    fn write_blob(&self, target: &Path, bytes: &[u8]) -> Result<(), StoreError> {
        let maybe_fail = self.armed.lock().unwrap().take();
        if let Some(fail_on_release) = maybe_fail {
            {
                let (lock, cvar) = &self.reached;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
            }
            let (lock, cvar) = &self.gate;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = cvar.wait(released).unwrap();
            }
            if fail_on_release {
                return Err(StoreError::other("injected blob write failure"));
            }
        }
        RealStudioAssetIo.write_blob(target, bytes)
    }
}

/// ts: a put queued before a collection keeps the digest alive (put first)
#[test]
fn a_put_queued_before_a_collection_keeps_the_digest_alive_put_first() {
    let dir = tempfile::Builder::new().prefix("aiden-studio-assets-").tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let clock = GatedClock::new(1_000_000);
    let root_for_store = root.clone();
    let mut opts = StudioAssetStoreOptions::new(move || root_for_store.clone(), Arc::new(FakeThumbnailer::new()));
    opts.clock = Arc::clone(&clock) as Arc<dyn Clock>;
    opts.timers = Arc::new(FakeTimers::new());
    let store = StudioAssetStore::new(opts);
    store.initialize().unwrap();

    let bytes = png_bytes(10, 10, 6);
    let loose = store.put(PutStudioAssetInput { bytes: &bytes, declared_mime_type: None }).unwrap();
    clock.advance(2 * HOUR);

    // Hold the dedup put inside the blob-write queue before it updates touched_at, then enqueue GC.
    clock.arm_once();
    let put_store = store.clone();
    let put_bytes = bytes.clone();
    let putting = std::thread::spawn(move || {
        put_store.put(PutStudioAssetInput { bytes: &put_bytes, declared_mime_type: None }).unwrap()
    });
    clock.wait_reached();

    let gc_store = store.clone();
    let gc_done = Arc::new((Mutex::new(false), Condvar::new()));
    let gc_done_flag = Arc::clone(&gc_done);
    let collecting = std::thread::spawn(move || {
        let swept = gc_store.collect_garbage().unwrap();
        let (lock, cvar) = &*gc_done_flag;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
        swept
    });

    {
        let (lock, cvar) = &*gc_done;
        let guard = lock.lock().unwrap();
        let (guard, _) = cvar.wait_timeout(guard, Duration::from_millis(30)).unwrap();
        assert!(!*guard, "GC must wait behind in-flight put");
    }

    clock.release();
    let record = putting.join().unwrap();
    let swept = collecting.join().unwrap();

    assert_eq!(swept, StudioAssetGcResult { deleted_assets: 0, freed_bytes: 0 });
    assert_eq!(record, loose);
    assert_eq!(store.read(&record.asset_id).unwrap().bytes, bytes);
    let mut blob_files = Vec::new();
    for shard in fs::read_dir(root.join("blobs")).unwrap() {
        let shard = shard.unwrap();
        if shard.file_type().unwrap().is_dir() {
            for entry in fs::read_dir(shard.path()).unwrap() {
                blob_files.push(entry.unwrap().file_name().to_string_lossy().into_owned());
            }
        }
    }
    assert_eq!(blob_files, vec![record.asset_id]);
    store.close();
}

/// ts: concurrent puts of identical new bytes converge on one record and one blob
#[test]
fn concurrent_puts_of_identical_new_bytes_converge_on_one_record_and_one_blob() {
    let f = default_fixture();
    let bytes = Arc::new(png_bytes(12, 12, 9));
    let barrier = Arc::new(Barrier::new(3));
    let mut handles = Vec::new();
    for _ in 0..3 {
        let store = f.store.clone();
        let data = Arc::clone(&bytes);
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            store.put(PutStudioAssetInput { bytes: &data, declared_mime_type: None }).unwrap()
        }));
    }
    let records: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(records[1], records[0]);
    assert_eq!(records[2], records[0]);
    assert_eq!(f.store.usage().unwrap(), StudioAssetUsage { assets: 1, bytes: bytes.len() as u64 });
    assert_eq!(f.blob_files(), vec![records[0].asset_id.clone()]);
}

/// ts: a failed put does not block later queued operations
#[test]
fn a_failed_put_does_not_block_later_queued_operations() {
    let gate = GatedBlobWriteIo::new();
    let limits = StudioAssetLimits { max_asset_bytes: 1_000, ..STUDIO_ASSET_LIMITS };
    let f = StoreFixture::new(limits, None, None, Some(Arc::clone(&gate) as Arc<dyn StudioAssetStoreIo>));

    // Hold a failing put at its blob write while queuing both a too_large put and an accepted put behind it.
    gate.arm_once(true);
    let fail_store = f.store.clone();
    let failing = std::thread::spawn(move || {
        fail_store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 9), declared_mime_type: None })
    });
    gate.wait_reached();

    let rejected_done = Arc::new((Mutex::new(false), Condvar::new()));
    let rejected_done_flag = Arc::clone(&rejected_done);
    let rejected_store = f.store.clone();
    let rejected_handle = std::thread::spawn(move || {
        let err =
            rejected_store.put(PutStudioAssetInput { bytes: &vec![0u8; 1_001], declared_mime_type: None }).unwrap_err();
        let (lock, cvar) = &*rejected_done_flag;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
        err
    });

    let accepted_done = Arc::new((Mutex::new(false), Condvar::new()));
    let accepted_done_flag = Arc::clone(&accepted_done);
    let accepted_store = f.store.clone();
    let accepted_handle = std::thread::spawn(move || {
        let rec =
            accepted_store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
        let (lock, cvar) = &*accepted_done_flag;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
        rec
    });

    for (flag, label) in [(&rejected_done, "rejected"), (&accepted_done, "accepted")] {
        let (lock, cvar) = &**flag;
        let guard = lock.lock().unwrap();
        let (guard, _) = cvar.wait_timeout(guard, Duration::from_millis(30)).unwrap();
        assert!(!*guard, "{label} put must wait behind in-flight failing put");
    }

    gate.release();
    let write_err = failing.join().unwrap().unwrap_err();
    assert!(write_err.to_string().contains("injected blob write failure"), "unexpected error: {write_err}");
    let rejected = rejected_handle.join().unwrap();
    let accepted = accepted_handle.join().unwrap();
    assert_eq!(rejected.code(), Some(StudioAssetErrorCode::TooLarge));
    assert_eq!(accepted.width, 10);
    assert_eq!(f.store.collect_garbage().unwrap(), StudioAssetGcResult { deleted_assets: 0, freed_bytes: 0 });
}

/// ts: a blob unlinked after its row was found reads as not_found
#[test]
fn a_blob_unlinked_after_its_row_was_found_reads_as_not_found() {
    let f = default_fixture();
    let large =
        f.store.put(PutStudioAssetInput { bytes: &png_bytes(2_000, 1_000, 1), declared_mime_type: None }).unwrap();
    let small = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 2), declared_mime_type: None }).unwrap();
    for asset in [&large, &small] {
        fs::remove_file(f.root.join("blobs").join(&asset.asset_id[..2]).join(&asset.asset_id)).unwrap();
    }
    assert_eq!(f.store.read(&large.asset_id).unwrap_err().code(), Some(StudioAssetErrorCode::NotFound));
    assert_eq!(
        f.store.thumbnail(&large.asset_id, StudioAssetThumbnailEdge::Edge256).unwrap_err().code(),
        Some(StudioAssetErrorCode::NotFound)
    );
    assert_eq!(
        f.store.thumbnail(&small.asset_id, StudioAssetThumbnailEdge::Edge256).unwrap_err().code(),
        Some(StudioAssetErrorCode::NotFound)
    );
}

/// rust-only: a backup holds the database for a moment, and the picture is still stored.
#[test]
fn a_short_lock_of_another_program_only_delays_a_picture() {
    let f = default_fixture();
    let store = &f.store;
    let other = Connection::open(f.root.join(DATABASE)).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::thread::scope(|scope| {
        let (done, answer) = std::sync::mpsc::channel();
        scope.spawn(move || {
            done.send(store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 5), declared_mime_type: None }))
        });
        let early = answer.recv_timeout(std::time::Duration::from_millis(400));
        assert!(early.is_err(), "it waits for the lock: {early:?}");
        other.execute_batch("ROLLBACK").unwrap();
        answer.recv().unwrap().unwrap();
    });
}

/// ts: close during an in-flight put never surfaces a native sqlite error
#[test]
fn close_during_an_in_flight_put_never_surfaces_a_native_sqlite_error() {
    let gate = GatedBlobWriteIo::new();
    let f = StoreFixture::new(STUDIO_ASSET_LIMITS, None, None, Some(Arc::clone(&gate) as Arc<dyn StudioAssetStoreIo>));
    gate.arm_once(false);

    let put_store = f.store.clone();
    let putting = std::thread::spawn(move || {
        put_store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 3), declared_mime_type: None })
    });
    gate.wait_reached(); // confirm put reached its blob write before closing

    let close_done = Arc::new((Mutex::new(false), Condvar::new()));
    let close_done_flag = Arc::clone(&close_done);
    let close_store = f.store.clone();
    let closing = std::thread::spawn(move || {
        close_store.close();
        let (lock, cvar) = &*close_done_flag;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    });

    while f.store.status() != StudioAssetStoreStatus::Closed {
        std::thread::yield_now();
    }
    {
        let (lock, cvar) = &*close_done;
        let guard = lock.lock().unwrap();
        let (guard, _) = cvar.wait_timeout(guard, Duration::from_millis(30)).unwrap();
        assert!(!*guard, "close must drain the in-flight put before closing SQLite");
    }

    gate.release();
    let put_err = putting.join().unwrap().unwrap_err();
    assert_eq!(put_err.code(), Some(StudioAssetErrorCode::Unavailable), "{put_err}");
    closing.join().unwrap();

    assert_eq!(
        f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 4), declared_mime_type: None }).unwrap_err().code(),
        Some(StudioAssetErrorCode::Unavailable)
    );
    assert_eq!(f.store.usage().unwrap_err().code(), Some(StudioAssetErrorCode::Unavailable));
    f.store.close(); // closing twice is a no-op
}

/// ts: a failing ROLLBACK does not mask the original transaction error
#[test]
fn a_failing_rollback_does_not_mask_the_original_transaction_error() {
    let f = default_fixture();
    let a = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
    let side = Connection::open(f.root.join(DATABASE)).unwrap();
    side.execute_batch(
        "CREATE TRIGGER abort_holds BEFORE INSERT ON holds BEGIN SELECT RAISE(ROLLBACK, 'holds are frozen'); END;",
    )
    .unwrap();
    drop(side);

    let err = f
        .store
        .retain(&StudioAssetHolder::new(StudioAssetHolderKind::Design, "project-1"), &[a.asset_id.as_str()])
        .unwrap_err();
    assert!(err.to_string().contains("holds are frozen"), "unexpected error: {err}");
}

/// ts: concurrent initialize calls share one open
#[test]
fn concurrent_initialize_calls_share_one_open() {
    let dir = tempfile::Builder::new().prefix("aiden-studio-assets-").tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let root_calls = Arc::new(AtomicUsize::new(0));
    let root_calls_clone = Arc::clone(&root_calls);
    let opts = StudioAssetStoreOptions::new(
        move || {
            root_calls_clone.fetch_add(1, Ordering::SeqCst);
            root.clone()
        },
        Arc::new(FakeThumbnailer::new()),
    );
    let store = StudioAssetStore::new(opts);

    let barrier = Arc::new(Barrier::new(3));
    let mut handles = Vec::new();
    for _ in 0..3 {
        let s = store.clone();
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            s.initialize().unwrap();
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(root_calls.load(Ordering::SeqCst), 1);

    let record = store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
    assert_eq!(store.read(&record.asset_id).unwrap().bytes.len() as u64, record.bytes);
    store.close(); // one close is enough
    assert_eq!(store.usage().unwrap_err().code(), Some(StudioAssetErrorCode::Unavailable));
}

/// ts: status reports closed, open, then closed again after shutdown
#[test]
fn status_reports_closed_open_then_closed_again_after_shutdown() {
    let dir = tempfile::Builder::new().prefix("aiden-studio-assets-").tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let store =
        StudioAssetStore::new(StudioAssetStoreOptions::new(move || root.clone(), Arc::new(FakeThumbnailer::new())));
    assert_eq!(store.status(), StudioAssetStoreStatus::Closed);
    store.initialize().unwrap();
    assert_eq!(store.status(), StudioAssetStoreStatus::Open);
    store.close();
    assert_eq!(store.status(), StudioAssetStoreStatus::Closed);
}

struct FailingThumbsDirIo {
    thumbs_dir: PathBuf,
}

impl StudioAssetStoreIo for FailingThumbsDirIo {
    fn read_dir(&self, dir: &Path) -> io::Result<Vec<StudioDirEntry>> {
        if dir == self.thumbs_dir {
            return Err(io::Error::other("thumbs unreadable"));
        }
        RealStudioAssetIo.read_dir(dir)
    }
}

/// ts: a failed startup sweep is reported and the store stays usable
#[test]
fn a_failed_startup_sweep_is_reported_and_the_store_stays_usable() {
    let dir = tempfile::Builder::new().prefix("aiden-studio-assets-").tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let errors_clone = Arc::clone(&errors);
    let root_for_store = root.clone();
    let mut opts = StudioAssetStoreOptions::new(move || root_for_store.clone(), Arc::new(FakeThumbnailer::new()));
    opts.on_error = Some(Arc::new(move |err| {
        errors_clone.lock().unwrap().push(err.to_string());
    }));
    opts.io = Arc::new(FailingThumbsDirIo { thumbs_dir: root.join("thumbs") });
    let store = StudioAssetStore::new(opts);

    store.initialize().unwrap();
    assert_eq!(errors.lock().unwrap().as_slice(), &["thumbs unreadable".to_owned()]);
    assert_eq!(store.status(), StudioAssetStoreStatus::Open);
    let record = store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 5), declared_mime_type: None }).unwrap();
    assert_eq!(store.read(&record.asset_id).unwrap().bytes.len() as u64, record.bytes);
    store.close();
}

/// ts: a database that cannot open leaves the store failed, and a later initialize retries
#[test]
fn a_database_that_cannot_open_leaves_the_store_failed_and_a_later_initialize_retries() {
    let dir = tempfile::Builder::new().prefix("aiden-studio-assets-").tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let root_for_store = root.clone();
    let store = StudioAssetStore::new(StudioAssetStoreOptions::new(
        move || root_for_store.clone(),
        Arc::new(FakeThumbnailer::new()),
    ));
    let database = root.join(DATABASE);
    fs::create_dir_all(&database).unwrap();

    assert!(store.initialize().is_err());
    assert_eq!(store.status(), StudioAssetStoreStatus::Failed);
    let corrupt_files: Vec<_> = dir_names(&root).into_iter().filter(|name| name.contains(".corrupt-")).collect();
    assert!(corrupt_files.is_empty(), "an I/O failure is not mistaken for corruption");
    assert_eq!(store.usage().unwrap_err().code(), Some(StudioAssetErrorCode::Unavailable));
    assert_eq!(
        store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 6), declared_mime_type: None }).unwrap_err().code(),
        Some(StudioAssetErrorCode::Unavailable)
    );

    fs::remove_dir_all(&database).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.status(), StudioAssetStoreStatus::Open);
    let record = store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 6), declared_mime_type: None }).unwrap();
    assert_eq!(store.get(&record.asset_id).unwrap().map(|r| r.asset_id), Some(record.asset_id));
    store.close();
}

/// ts: a lost database is rebuilt from stored blobs, which stay readable and in grace
#[test]
fn a_lost_database_is_rebuilt_from_stored_blobs_which_stay_readable_and_in_grace() {
    let warnings: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let warnings_clone = Arc::clone(&warnings);
    let f = StoreFixture::new(
        STUDIO_ASSET_LIMITS,
        None,
        Some(Arc::new(move |message, _| {
            warnings_clone.lock().unwrap().push(message.to_owned());
        })),
        None,
    );
    let large =
        f.store.put(PutStudioAssetInput { bytes: &png_bytes(2_000, 1_000, 1), declared_mime_type: None }).unwrap();
    let small = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 2), declared_mime_type: None }).unwrap();
    f.store.thumbnail(&large.asset_id, StudioAssetThumbnailEdge::Edge256).unwrap();
    f.store
        .retain(&StudioAssetHolder::new(StudioAssetHolderKind::Design, "project-1"), &[large.asset_id.as_str()])
        .unwrap();
    f.store.close();
    remove_database(&f.root);

    f.advance(30 * 60 * 1000);
    let reopened = f.open().unwrap();
    assert_eq!(reopened.usage().unwrap(), StudioAssetUsage { assets: 2, bytes: large.bytes + small.bytes });
    for asset in [&large, &small] {
        let output = reopened.read(&asset.asset_id).unwrap();
        assert_eq!(output.record.media_type, asset.media_type);
        assert_eq!(output.record.width, asset.width);
        assert_eq!(output.record.height, asset.height);
        assert_eq!(output.bytes.len() as u64, asset.bytes);
        assert!(reopened.holders(&asset.asset_id).unwrap().is_empty(), "holds are not recoverable from blobs");
    }
    reopened.thumbnail(&large.asset_id, StudioAssetThumbnailEdge::Edge256).unwrap();
    assert_eq!(f.thumbs.calls(), vec![256], "the cached thumbnail of a rebuilt row is kept");
    {
        let warns = warnings.lock().unwrap();
        assert_eq!(warns.len(), 1);
        assert!(warns[0].contains("Re-indexed 2 stored studio images"), "{}", warns[0]);
    }

    f.advance(3 * HOUR);
    assert_eq!(reopened.collect_garbage().unwrap(), StudioAssetGcResult { deleted_assets: 0, freed_bytes: 0 });
    reopened.close();
    let restarted = f.open().unwrap();
    f.advance(3 * HOUR);
    assert_eq!(restarted.collect_garbage().unwrap(), StudioAssetGcResult { deleted_assets: 0, freed_bytes: 0 });
    let mut blobs = f.blob_files();
    blobs.sort();
    let mut expected = vec![large.asset_id.clone(), small.asset_id.clone()];
    expected.sort();
    assert_eq!(blobs, expected);

    let project = StudioAssetHolder::new(StudioAssetHolderKind::Design, "project-1");
    restarted.retain(&project, &[large.asset_id.as_str()]).unwrap();
    restarted.release(&project, &[large.asset_id.as_str()]).unwrap();
    let workflow = StudioAssetHolder::new(StudioAssetHolderKind::ImagesWorkflow, "wf-copy");
    restarted.replace_holder(&workflow, &[small.asset_id.as_str()]).unwrap();
    restarted.replace_holder::<&str>(&workflow, &[]).unwrap();
    f.advance(3 * HOUR);
    assert_eq!(restarted.collect_garbage().unwrap(), StudioAssetGcResult { deleted_assets: 0, freed_bytes: 0 });
    let mut blobs = f.blob_files();
    blobs.sort();
    assert_eq!(blobs, expected);

    let fresh = restarted.put(PutStudioAssetInput { bytes: &png_bytes(12, 12, 9), declared_mime_type: None }).unwrap();
    f.advance(2 * HOUR);
    assert_eq!(
        restarted.collect_garbage().unwrap(),
        StudioAssetGcResult { deleted_assets: 1, freed_bytes: fresh.bytes }
    );
}

#[cfg(unix)]
struct RestoreModeGuard {
    path: PathBuf,
    mode: u32,
}

#[cfg(unix)]
impl Drop for RestoreModeGuard {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        drop(fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode)));
    }
}

/// ts: a rebuild interrupted before it re-indexes resumes on the next start instead of deleting images
#[test]
fn a_rebuild_interrupted_before_it_re_indexes_resumes_on_the_next_start_instead_of_deleting_images() {
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let errors_clone = Arc::clone(&errors);
    let f = StoreFixture::new(
        STUDIO_ASSET_LIMITS,
        Some(Arc::new(move |err| {
            errors_clone.lock().unwrap().push(err.to_string());
        })),
        None,
        None,
    );
    let image = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
    f.store
        .retain(&StudioAssetHolder::new(StudioAssetHolderKind::ImagesWorkflow, "wf-1"), &[image.asset_id.as_str()])
        .unwrap();
    f.store.close();
    remove_database(&f.root);

    let shard = f.root.join("blobs").join(&image.asset_id[..2]);
    #[cfg(unix)]
    let _restore = {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&shard, fs::Permissions::from_mode(0o000)).unwrap();
        RestoreModeGuard { path: shard.clone(), mode: 0o700 }
    };

    let failed = f.open().unwrap();
    assert_eq!(errors.lock().unwrap().len(), 1);
    assert_eq!(failed.get(&image.asset_id).unwrap(), None);
    failed.close();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&shard, fs::Permissions::from_mode(0o700)).unwrap();
    }

    let restarted = f.open().unwrap();
    assert_eq!(restarted.read(&image.asset_id).unwrap().bytes.len() as u64, image.bytes);
    f.advance(3 * HOUR);
    assert_eq!(
        restarted.collect_garbage().unwrap(),
        StudioAssetGcResult { deleted_assets: 0, freed_bytes: 0 },
        "it is protected as recovered"
    );

    restarted.close();
    let stray = png_bytes(11, 11, 6);
    let stray_id = sha256_hex(&stray);
    let stray_dir = f.root.join("blobs").join(&stray_id[..2]);
    fs::create_dir_all(&stray_dir).unwrap();
    fs::write(stray_dir.join(&stray_id), &stray).unwrap();
    let ordinary = f.open().unwrap();
    assert_eq!(ordinary.get(&stray_id).unwrap(), None);
    assert_eq!(f.blob_files(), vec![image.asset_id]);
}

/// ts: a quota refusal says how much space recovered images keep, since deleting items never frees it
#[test]
fn a_quota_refusal_says_how_much_space_recovered_images_keep_since_deleting_items_never_frees_it() {
    let limits = StudioAssetLimits { max_assets: 2, ..STUDIO_ASSET_LIMITS };
    let f = StoreFixture::new(limits, None, None, None);
    let recovered =
        f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
    f.store.close();
    remove_database(&f.root);
    let reopened = f.open().unwrap();
    reopened.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 2), declared_mime_type: None }).unwrap();
    let err = reopened.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 3), declared_mime_type: None }).unwrap_err();
    assert_eq!(err.code(), Some(StudioAssetErrorCode::Quota));
    let msg = err.to_string();
    assert!(msg.contains(&format!("keeps 1 image ({} bytes) recovered", recovered.bytes)), "{msg}");
    assert!(msg.contains("deleting items does not free that space"), "{msg}");
}

/// ts: on an ordinary start a valid blob without a row is removed, never re-indexed
#[test]
fn on_an_ordinary_start_a_valid_blob_without_a_row_is_removed_never_re_indexed() {
    let f = default_fixture();
    let kept = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 5), declared_mime_type: None }).unwrap();
    let stray = png_bytes(11, 11, 6);
    let stray_id = sha256_hex(&stray);
    let stray_dir = f.root.join("blobs").join(&stray_id[..2]);
    fs::create_dir_all(&stray_dir).unwrap();
    fs::write(stray_dir.join(&stray_id), &stray).unwrap();
    f.store.close();
    let reopened = f.open().unwrap();
    assert_eq!(reopened.get(&stray_id).unwrap(), None);
    assert_eq!(f.blob_files(), vec![kept.asset_id]);
}

/// ts: an unindexed blob that is not an accepted image is removed even when its name matches
#[test]
fn an_unindexed_blob_that_is_not_an_accepted_image_is_removed_even_when_its_name_matches() {
    let f = default_fixture();
    let kept = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 3), declared_mime_type: None }).unwrap();
    let junk = b"not an image";
    let junk_id = sha256_hex(junk);
    let junk_dir = f.root.join("blobs").join(&junk_id[..2]);
    fs::create_dir_all(&junk_dir).unwrap();
    fs::write(junk_dir.join(&junk_id), junk).unwrap();
    f.store.close();
    remove_database(&f.root);
    let reopened = f.open().unwrap();
    assert_eq!(f.blob_files(), vec![kept.asset_id.clone()]);
    assert_eq!(reopened.get(&junk_id).unwrap(), None);
    assert_eq!(reopened.get(&kept.asset_id).unwrap().map(|r| r.width), Some(10));
}

/// ts: a corrupt database is quarantined and rebuilt, keeping every image
#[test]
fn a_corrupt_database_is_quarantined_and_rebuilt_keeping_every_image() {
    let warnings: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let warnings_clone = Arc::clone(&warnings);
    let f = StoreFixture::new(
        STUDIO_ASSET_LIMITS,
        None,
        Some(Arc::new(move |message, _| {
            warnings_clone.lock().unwrap().push(message.to_owned());
        })),
        None,
    );
    let asset = f.store.put(PutStudioAssetInput { bytes: &png_bytes(40, 30, 4), declared_mime_type: None }).unwrap();
    f.store.close();
    let garbage = vec![0x5au8; 8_192];
    remove_database(&f.root);
    let db_path = f.root.join(DATABASE);
    fs::write(&db_path, &garbage).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&db_path, fs::Permissions::from_mode(0o644)).unwrap();
    }

    let reopened = f.open().unwrap();
    assert_eq!(reopened.status(), StudioAssetStoreStatus::Open);
    assert_eq!(reopened.read(&asset.asset_id).unwrap().bytes.len() as u64, asset.bytes);
    let quarantined: Vec<_> =
        dir_names(&f.root).into_iter().filter(|name| name.starts_with(&format!("{DATABASE}.corrupt-"))).collect();
    assert_eq!(quarantined.len(), 1);
    assert_eq!(fs::read(f.root.join(&quarantined[0])).unwrap(), garbage);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(f.root.join(&quarantined[0])).unwrap().permissions().mode() & 0o777;
        assert_eq!(format!("{mode:o}"), "600");
    }
    assert!(warnings.lock().unwrap().iter().any(|message| message.contains(&quarantined[0])));
    let next = reopened.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 5), declared_mime_type: None }).unwrap();
    assert_eq!(reopened.get(&next.asset_id).unwrap().map(|r| r.asset_id), Some(next.asset_id));
}

/// ts: a damaged table page first met by the startup scan is quarantined and rebuilt, keeping every image
#[test]
fn a_damaged_table_page_first_met_by_the_startup_scan_is_quarantined_and_rebuilt_keeping_every_image() {
    let warnings: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let warnings_clone = Arc::clone(&warnings);
    let errors_clone = Arc::clone(&errors);
    let f = StoreFixture::new(
        STUDIO_ASSET_LIMITS,
        Some(Arc::new(move |err| {
            errors_clone.lock().unwrap().push(err.to_string());
        })),
        Some(Arc::new(move |message, _| {
            warnings_clone.lock().unwrap().push(message.to_owned());
        })),
        None,
    );
    let asset = f.store.put(PutStudioAssetInput { bytes: &png_bytes(40, 30, 4), declared_mime_type: None }).unwrap();
    f.store.close();

    let file = f.root.join(DATABASE);
    let page_size: u64 = {
        let raw = Connection::open(&file).unwrap();
        let mut insert = raw
            .prepare(
                "INSERT INTO assets (id, media_type, bytes, width, height, created_at, touched_at) VALUES (?1, 'image/png', 1, 1, 1, 0, 0)",
            )
            .unwrap();
        for index in 0..400u32 {
            let synthetic_id = sha256_hex(index.to_string().as_bytes());
            insert.execute([synthetic_id]).unwrap();
        }
        drop(insert);
        let ps: i64 = raw.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
        u64::try_from(ps).unwrap()
    };
    let size = fs::metadata(&file).unwrap().len();
    let mut handle = OpenOptions::new().read(true).write(true).open(&file).unwrap();
    handle.seek(SeekFrom::Start(size - page_size * 2)).unwrap();
    handle.write_all(&vec![0xa5u8; (page_size * 2) as usize]).unwrap();
    drop(handle);

    let reopened = f.open().unwrap();
    assert!(errors.lock().unwrap().is_empty());
    assert_eq!(reopened.status(), StudioAssetStoreStatus::Open);
    assert_eq!(reopened.read(&asset.asset_id).unwrap().bytes.len() as u64, asset.bytes);
    assert_eq!(reopened.usage().unwrap(), StudioAssetUsage { assets: 1, bytes: asset.bytes });
    let quarantined: Vec<_> = dir_names(&f.root)
        .into_iter()
        .filter(|name| {
            name.starts_with(&format!("{DATABASE}.corrupt-")) && !name.ends_with("-wal") && !name.ends_with("-shm")
        })
        .collect();
    assert_eq!(quarantined.len(), 1);
    assert!(warnings.lock().unwrap().iter().any(|message| message.contains(&quarantined[0])));
    let next = reopened.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 5), declared_mime_type: None }).unwrap();
    assert_eq!(reopened.get(&next.asset_id).unwrap().map(|r| r.asset_id), Some(next.asset_id));
}

/// ts: a rebuild re-indexes only blobs whose bytes hash to their name in their own shard
#[test]
fn a_rebuild_re_indexes_only_blobs_whose_bytes_hash_to_their_name_in_their_own_shard() {
    let f = default_fixture();
    let kept = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 3), declared_mime_type: None }).unwrap();
    f.store.close();
    remove_database(&f.root);

    let misnamed_id = sha256_hex(&png_bytes(12, 12, 8));
    let misnamed_dir = f.root.join("blobs").join(&misnamed_id[..2]);
    fs::create_dir_all(&misnamed_dir).unwrap();
    fs::write(misnamed_dir.join(&misnamed_id), png_bytes(13, 13, 9)).unwrap();

    let misplaced = png_bytes(14, 14, 7);
    let misplaced_id = sha256_hex(&misplaced);
    let wrong_shard = if misplaced_id.starts_with("00") { "ff" } else { "00" };
    let wrong_dir = f.root.join("blobs").join(wrong_shard);
    fs::create_dir_all(&wrong_dir).unwrap();
    fs::write(wrong_dir.join(&misplaced_id), &misplaced).unwrap();

    let reopened = f.open().unwrap();
    assert_eq!(reopened.get(&misnamed_id).unwrap(), None);
    assert_eq!(reopened.get(&misplaced_id).unwrap(), None);
    assert_eq!(reopened.get(&kept.asset_id).unwrap().map(|r| r.width), Some(10));
    assert_eq!(f.blob_files(), vec![kept.asset_id]);
}

/// ts: a database with an invalid schema version is quarantined and rebuilt
#[test]
fn a_database_with_an_invalid_schema_version_is_quarantined_and_rebuilt() {
    let f = default_fixture();
    let asset = f.store.put(PutStudioAssetInput { bytes: &png_bytes(40, 30, 6), declared_mime_type: None }).unwrap();
    f.store.close();
    let raw = Connection::open(f.root.join(DATABASE)).unwrap();
    raw.execute_batch("PRAGMA user_version=-1;").unwrap();
    drop(raw);

    let reopened = f.open().unwrap();
    assert_eq!(reopened.get(&asset.asset_id).unwrap().map(|r| r.width), Some(40));
    let quarantined: Vec<_> = dir_names(&f.root)
        .into_iter()
        .filter(|name| {
            name.contains(".corrupt-")
                && !name.ends_with("-wal")
                && !name.ends_with("-shm")
                && name.split_once(".corrupt-").is_some_and(|(_, tail)| !tail.starts_with('-'))
        })
        .collect();
    assert_eq!(quarantined.len(), 1);
}

/// ts: a database from a newer build is left untouched and the store stays unavailable
#[test]
fn a_database_from_a_newer_build_is_left_untouched_and_the_store_stays_unavailable() {
    let f = default_fixture();
    let asset = f.store.put(PutStudioAssetInput { bytes: &png_bytes(40, 30, 6), declared_mime_type: None }).unwrap();
    f.store
        .retain(&StudioAssetHolder::new(StudioAssetHolderKind::Design, "project-1"), &[asset.asset_id.as_str()])
        .unwrap();
    f.store.close();
    let file = f.root.join(DATABASE);
    let raw = Connection::open(&file).unwrap();
    raw.execute_batch("PRAGMA user_version=2;").unwrap();
    drop(raw);

    assert_eq!(f.open().err().unwrap().code(), Some(StudioAssetErrorCode::Unavailable));
    let corrupt: Vec<_> = dir_names(&f.root).into_iter().filter(|name| name.contains(".corrupt-")).collect();
    assert!(corrupt.is_empty());
    assert_eq!(f.blob_files(), vec![asset.asset_id]);

    let check = Connection::open(&file).unwrap();
    let version: i64 = check.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 2);
    let mut stmt = check.prepare("SELECT holder FROM holds").unwrap();
    let holders: Vec<String> = stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
    assert_eq!(holders, vec!["design:project-1".to_owned()]);
}

/// ts: database files are private (0600)
#[test]
fn database_files_are_private_0600() {
    let f = default_fixture();
    f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 7), declared_mime_type: None }).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for suffix in ["", "-wal", "-shm"] {
            let path = f.root.join(format!("{DATABASE}{suffix}"));
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(format!("{mode:o}"), "600", "{DATABASE}{suffix}");
        }
        f.store.close();
        let db_path = f.root.join(DATABASE);
        fs::set_permissions(&db_path, fs::Permissions::from_mode(0o644)).unwrap();
        let _ = f.open().unwrap();
        let mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(format!("{mode:o}"), "600");
    }
}

/// ts: hitting the quota collects eligible unheld assets first, then accepts the put
#[test]
fn hitting_the_quota_collects_eligible_unheld_assets_first_then_accepts_the_put() {
    let limits = StudioAssetLimits { max_assets: 2, ..STUDIO_ASSET_LIMITS };
    let f = StoreFixture::new(limits, None, None, None);
    let held = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 1), declared_mime_type: None }).unwrap();
    let loose = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 2), declared_mime_type: None }).unwrap();
    f.store
        .retain(&StudioAssetHolder::new(StudioAssetHolderKind::ImagesWorkflow, "wf-1"), &[held.asset_id.as_str()])
        .unwrap();

    let err = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 3), declared_mime_type: None }).unwrap_err();
    assert_eq!(err.code(), Some(StudioAssetErrorCode::Quota));
    let msg = err.to_string();
    assert!(msg.contains("up to an hour after you delete them"), "{msg}");
    assert!(!msg.contains("recovered"), "{msg}");

    f.advance(2 * HOUR);
    let next = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 3), declared_mime_type: None }).unwrap();
    assert_eq!(f.store.get(&loose.asset_id).unwrap(), None);
    assert_eq!(
        f.store.get(&held.asset_id).unwrap().map(|r| r.asset_id),
        Some(held.asset_id.clone()),
        "held assets are never collected"
    );
    assert_eq!(f.store.get(&next.asset_id).unwrap().map(|r| r.asset_id), Some(next.asset_id.clone()));
    let mut blobs = f.blob_files();
    blobs.sort();
    let mut expected = vec![held.asset_id, next.asset_id];
    expected.sort();
    assert_eq!(blobs, expected);
}

/// ts: an open store collects periodically, and closing stops the timer
#[test]
fn an_open_store_collects_periodically_and_closing_stops_the_timer() {
    let f = default_fixture();
    assert_eq!(f.timers.intervals_ms(), vec![STUDIO_ASSET_GC_INTERVAL_MS]);
    let loose = f.store.put(PutStudioAssetInput { bytes: &png_bytes(10, 10, 8), declared_mime_type: None }).unwrap();
    f.timers.tick();
    assert!(f.store.get(&loose.asset_id).unwrap().is_some(), "a tick inside the grace period keeps the asset");

    f.advance(2 * HOUR);
    f.timers.tick();
    assert_eq!(f.store.get(&loose.asset_id).unwrap(), None);
    assert!(f.blob_files().is_empty());

    f.store.close();
    assert_eq!(f.timers.live_count(), 0);
}
