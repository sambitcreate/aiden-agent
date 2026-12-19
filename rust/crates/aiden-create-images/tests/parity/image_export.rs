//! port-of: main/services/create-images/image-export.test.ts

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_create_images::image_export::{
    CreateImagesExports, CreateImagesExportsOptions, ExportError, NativeExportFileSystem, export_day_folder,
    export_file_name, replace_file, write_unique_file,
};
use aiden_create_images::run_ledger::{ExportRecords as _, ImageRunLedger, ImageRunLedgerOptions, RunHistory as _};
use aiden_create_images::run_types::{ImageMediaType, OutputRef};
use aiden_limits::zone::FixedOffset;
use aiden_testkit::{FakeClock, TempRoot};
use pretty_assertions::assert_eq;

use crate::support::{Assets, Gate, HookedAssets, HookedFs, PathHook, Write, file_names, files_under, io_error};

const ASSET: &str = "ab12cd3400000000000000000000000000000000000000000000000000000000";
/// Two hours east of UTC.
const ZONE: FixedOffset = FixedOffset(2 * 60 * 60 * 1_000);
/// 31 October 2026, 07:05:09 local time.
const AT: i64 = 1_793_423_109_000;
const PNG: ImageMediaType = ImageMediaType::Png;
const LEFTOVER: &str = ".aiden-0b5e6a1c-3f7d-4e2a-9c81-2d4f6b8a0e13.tmp";

/// Paths below `root`, with `/`.
fn relative(root: &Path) -> Vec<String> {
    let shown = |file: PathBuf| file.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
    files_under(root).into_iter().map(shown).collect()
}

fn read(file: &Path) -> String {
    fs::read_to_string(file).unwrap()
}

/// An exporter over the real ledger and asset store, with two stored images.
struct Env {
    exports: CreateImagesExports,
    ledger: Arc<ImageRunLedger>,
    assets: Arc<HookedAssets>,
    issues: Arc<Mutex<Vec<(String, String)>>>,
    first: OutputRef,
    other: OutputRef,
    save: PathBuf,
    _store: Assets,
    _root: TempRoot,
}

impl Env {
    fn new(fs: HookedFs) -> Self {
        Self::with(fs, true)
    }

    fn with(fs: HookedFs, saves: bool) -> Self {
        let root = TempRoot::new();
        let store = Assets::open(&root.path().join("assets"));
        let [first, other] = [1, 2].map(|seed| {
            let record = store.put_png(8, seed);
            OutputRef { asset_id: record.asset_id, width: 8, height: 8, media_type: PNG }
        });
        let ledger = Arc::new(ImageRunLedger::open(&ImageRunLedgerOptions::new(root.path().join("runs"))).unwrap());
        let assets = Arc::new(HookedAssets::new(&store));
        let issues = Arc::new(Mutex::new(Vec::new()));
        let save = root.path().join("Pictures");
        let (folder, seen) = (save.clone(), Arc::clone(&issues));
        let exports = CreateImagesExports::new(CreateImagesExportsOptions {
            root: if saves { Some(Arc::new(move || folder.clone())) } else { None },
            fs: Arc::new(fs),
            clock: Arc::new(FakeClock::new(AT)),
            zone: Arc::new(ZONE),
            report_issue: Arc::new(move |message, error| {
                seen.lock().unwrap().push((message.to_owned(), error.to_owned()));
            }),
            ..CreateImagesExportsOptions::new(Arc::clone(&ledger) as _, Arc::clone(&assets) as _)
        });
        Self { exports, ledger, assets, issues, first, other, save, _store: store, _root: root }
    }

    async fn save(&self, image: &OutputRef, title: Option<&str>) -> Result<PathBuf, Arc<ExportError>> {
        self.exports.ensure_exported(&image.asset_id, image.media_type, title).await
    }

    fn recorded(&self, image: &OutputRef) -> Option<PathBuf> {
        self.ledger.export_path(&image.asset_id).unwrap().map(PathBuf::from)
    }

    /// `070509 <title> <sha8>.<ext>` in the day folder.
    fn name(&self, image: &OutputRef, title: &str, extension: &str) -> String {
        format!("2026-10-31/070509 {title} {}.{extension}", &image.asset_id[..8])
    }

    async fn saved(&self, ids: &[&str]) -> HashSet<String> {
        self.exports.saved_asset_ids(&ids.iter().map(|id| (*id).to_owned()).collect()).await.unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.ledger.close();
    }
}

/// ts: the first save of a session removes staged files a cut-off write left in recent day folders, and nothing else
#[tokio::test]
async fn the_first_save_of_a_session_removes_leftover_staged_files_only() {
    let env = Env::new(HookedFs::default());
    for day in ["2026-10-30", "2026-10-31"] {
        fs::create_dir_all(env.save.join(day)).unwrap();
        fs::write(env.save.join(day).join(LEFTOVER), "half an image").unwrap();
        fs::write(env.save.join(day).join("070509 Bikes 12345678.png"), "a saved image").unwrap();
    }
    fs::write(env.save.join("2026-10-31/.aiden-notes.tmp"), "not a staged write").unwrap();
    fs::write(env.save.join(LEFTOVER), "outside a day folder").unwrap();
    env.save(&env.first, None).await.unwrap();
    let mut expected = vec![
        LEFTOVER.to_owned(),
        "2026-10-30/070509 Bikes 12345678.png".to_owned(),
        "2026-10-31/.aiden-notes.tmp".to_owned(),
        "2026-10-31/070509 Bikes 12345678.png".to_owned(),
        env.name(&env.first, "Image", "png"),
    ];
    expected.sort();
    assert_eq!(relative(&env.save), expected);
}

/// ts: the leftover sweep spares the staging file of a Save As still being written into a day folder
#[tokio::test]
async fn the_sweep_spares_a_save_as_still_being_written() {
    let env = Env::new(HookedFs::default());
    let day = env.save.join("2026-10-31");
    fs::create_dir_all(&day).unwrap();
    // Save As has staged its bytes and is about to rename them into place.
    let gate = Gate::default();
    let gated = HookedFs { rename_gate: Some(gate.clone()), ..HookedFs::default() };
    let target = day.join("mine.png");
    let saving = {
        let target = target.clone();
        tokio::spawn(async move { replace_file(&gated, &target, b"saved by hand").await })
    };
    gate.reached().await;

    env.save(&env.first, None).await.unwrap();
    gate.open();
    saving.await.unwrap().unwrap();
    assert_eq!(read(&target), "saved by hand");
    assert_eq!(relative(&env.save), [env.name(&env.first, "Image", "png"), "2026-10-31/mine.png".to_owned()]);
}

fn named(title: Option<&str>, media_type: ImageMediaType) -> String {
    export_file_name(AT, &ZONE, title, ASSET, media_type)
}

/// ts: names use the local day folder, local time, a safe workflow title and the hash prefix
#[test]
fn names_use_local_time_a_safe_title_and_the_hash_prefix() {
    assert_eq!(export_day_folder(AT, &ZONE), "2026-10-31");
    assert_eq!(named(Some("Bikes"), PNG), "070509 Bikes ab12cd34.png");
    assert_eq!(named(Some("Spring/Summer: v1.2"), ImageMediaType::Jpeg), "070509 Spring Summer v1.2 ab12cd34.jpg");
    // A title that cleans to nothing, or no title at all, falls back to "Image".
    assert_eq!(named(Some("..//"), ImageMediaType::Webp), "070509 Image ab12cd34.webp");
    assert_eq!(named(None, PNG), "070509 Image ab12cd34.png");
    // Right-to-left overrides could disguise the extension in a file manager.
    assert_eq!(named(Some("evil\u{202e}gnp.exe"), PNG), "070509 evil gnp.exe ab12cd34.png");
    let long = named(Some(&"é".repeat(500)), PNG);
    assert!(long.len() < 255, "{} bytes", long.len());
}

/// ts: names of long CJK and emoji titles stay under the 255-byte name limit, with a suffix, and never split a character
#[tokio::test]
async fn names_of_long_titles_stay_under_the_limit_and_never_split_a_character() {
    // Each title repeats one unit made of whole graphemes.
    let titles: BTreeMap<&str, (Vec<&str>, usize)> = BTreeMap::from([
        ("cjk", (vec!["東", "京", "の", "夜", "景"], 16)), // 80 three-byte characters
        ("emoji", (vec!["🚲"], 60)),                       // 60 four-byte characters, two UTF-16 units each
        ("family", (vec!["👨‍👩‍👧‍👦"], 30)),                      // 25-byte graphemes made of joined code points
        ("flags", (vec!["🇯🇵"], 60)),
        ("accents", (vec!["e\u{301}"], 150)), // a letter plus a combining accent
    ]);
    let root = TempRoot::new();
    for (kind, (graphemes, times)) in titles {
        let title = graphemes.concat().repeat(times);
        let name = named(Some(&title), ImageMediaType::Webp);
        let stem = name.strip_suffix(".webp").unwrap();
        assert!(format!("{stem} (999).webp").len() <= 255, "{kind}: {} bytes", name.len());
        // The kept title is a whole-grapheme prefix of the original: nothing cut mid-character.
        let kept = stem.strip_prefix("070509 ").unwrap().strip_suffix(" ab12cd34").unwrap();
        assert!(!kept.is_empty() && title.starts_with(kept), "{kind}");
        let mut ends = graphemes.iter().cycle().take(graphemes.len() * times).scan(0, |end, grapheme| {
            *end += grapheme.len();
            Some(*end)
        });
        assert!(ends.any(|end| end == kept.len()), "{kind} ends between graphemes");
        // The real file system accepts the name and its numbered sibling.
        let bytes = kind.as_bytes();
        let first = write_unique_file(&NativeExportFileSystem, root.path(), &name, bytes).await.unwrap();
        let second = write_unique_file(&NativeExportFileSystem, root.path(), &name, bytes).await.unwrap();
        assert_eq!(second.file_name().unwrap().to_str().unwrap(), format!("{stem} (1).webp"));
        assert_eq!(read(&first), kind);
    }
}

/// ts: a write cut short leaves no file under the image's name, and folders without hard links still save
#[tokio::test]
async fn a_write_cut_short_leaves_no_file_and_folders_without_links_still_save() {
    let root = TempRoot::new();
    // Mid-write (where a forced quit could stop it) only a hidden staging file exists.
    let gate = Gate::default();
    let held = gate.clone();
    let slow = HookedFs { write: Some(Box::new(move |_| Write::Held(3, held.clone()))), ..HookedFs::default() };
    let folder = root.path().to_path_buf();
    let writing = tokio::spawn(async move { write_unique_file(&slow, &folder, "slow.png", b"complete bytes").await });
    gate.reached().await;
    let visible: Vec<String> = file_names(root.path()).into_iter().filter(|name| !name.starts_with('.')).collect();
    assert_eq!(visible, Vec::<String>::new());
    gate.open();
    assert_eq!(read(&writing.await.unwrap().unwrap()), "complete bytes");
    assert_eq!(file_names(root.path()), ["slow.png"]);
    fs::remove_file(root.path().join("slow.png")).unwrap();

    // The disk fills mid-write: the staging file is removed and the visible name never appears.
    let full = HookedFs { write: Some(Box::new(|_| Write::Cut(3))), ..HookedFs::default() };
    let cut = write_unique_file(&full, root.path(), "cut.png", b"complete bytes").await.unwrap_err();
    assert_eq!(cut.summary(), "ENOSPC");
    assert_eq!(file_names(root.path()), Vec::<String>::new());

    // A volume that refuses hard links (some external and network drives) gets the file written in place.
    let no_links = HookedFs { no_links: true, ..HookedFs::default() };
    let first = write_unique_file(&no_links, root.path(), "x.png", b"one").await.unwrap();
    let second = write_unique_file(&no_links, root.path(), "x.png", b"two").await.unwrap();
    assert_eq!(file_names(root.path()), ["x (1).png", "x.png"]);
    assert_eq!([read(&first), read(&second)], ["one", "two"]);
}

/// ts: a taken name gets a numbered suffix and nothing is overwritten
#[tokio::test]
async fn a_taken_name_gets_a_numbered_suffix() {
    let root = TempRoot::new();
    let folder = root.path().join("a/b");
    let first = write_unique_file(&NativeExportFileSystem, &folder, "x.png", b"one").await.unwrap();
    let second = write_unique_file(&NativeExportFileSystem, &folder, "x.png", b"two").await.unwrap();
    assert_eq!([&first, &second], [&folder.join("x.png"), &folder.join("x (1).png")]);
    assert_eq!([read(&first), read(&second)], ["one", "two"]);
}

/// ts: auto-save writes each image once into the dated folder and records where it went
#[tokio::test]
async fn auto_save_writes_each_image_once_and_records_it() {
    let env = Env::new(HookedFs::default());
    let jpeg = OutputRef { media_type: ImageMediaType::Jpeg, ..env.other.clone() };
    env.exports.auto_save(&[env.first.clone(), jpeg.clone()], Some("Bikes"));
    env.exports.when_idle(None).await;
    let mut expected = [env.name(&env.first, "Bikes", "png"), env.name(&jpeg, "Bikes", "jpg")];
    let file = env.save.join(&expected[0]);
    expected.sort();
    assert_eq!(relative(&env.save), expected);
    assert_eq!(env.recorded(&env.first), Some(file.clone()));
    assert_eq!(fs::read(&file).unwrap(), env._store.0.read(&env.first.asset_id).unwrap().bytes);

    // Already exported and still there: no second copy, no second read.
    env.exports.auto_save(std::slice::from_ref(&env.first), Some("Bikes"));
    env.exports.when_idle(None).await;
    assert_eq!(env.save(&env.first, Some("Bikes")).await.unwrap(), file);
    let reads = env.assets.reads.lock().unwrap().iter().filter(|id| **id == env.first.asset_id).count();
    assert_eq!(reads, 1);
    let (first, other) = (env.first.asset_id.as_str(), env.other.asset_id.as_str());
    assert_eq!(env.saved(&[first, other, &"f".repeat(64)]).await, HashSet::from([first.to_owned(), other.to_owned()]));
    assert_eq!(*env.issues.lock().unwrap(), []);
}

/// ts: a moved or deleted copy counts as unsaved and is written again on demand
#[tokio::test]
async fn a_deleted_copy_counts_as_unsaved_and_is_written_again() {
    let env = Env::new(HookedFs::default());
    let first = env.save(&env.first, Some("Bikes")).await.unwrap();
    fs::remove_file(first).unwrap();
    assert_eq!(env.exports.saved_path(&env.first.asset_id).await.unwrap(), None);
    assert_eq!(env.saved(&[&env.first.asset_id]).await, HashSet::new());
    let again = env.save(&env.first, Some("Bikes")).await.unwrap();
    assert_eq!(fs::read(&again).unwrap(), env._store.0.read(&env.first.asset_id).unwrap().bytes);
    assert_eq!(env.exports.saved_path(&env.first.asset_id).await.unwrap(), Some(again));
}

/// ts: concurrent requests for the same image write one copy
#[tokio::test]
async fn concurrent_requests_for_the_same_image_write_one_copy() {
    let env = Env::new(HookedFs::default());
    let (left, right) = tokio::join!(env.save(&env.first, Some("A")), env.save(&env.first, Some("A")));
    assert_eq!(left.unwrap(), right.unwrap());
    assert_eq!(files_under(&env.save).len(), 1);
}

/// ts: a failing auto-save is reported by error code only, never thrown, and records nothing
#[tokio::test]
async fn a_failing_auto_save_is_reported_by_code_only() {
    let create: PathHook<std::io::Result<()>> = Box::new(|_| Err(io_error(rustix::io::Errno::ACCESS)));
    let env = Env::new(HookedFs { create: Some(create), ..HookedFs::default() });
    env.exports.auto_save(std::slice::from_ref(&env.first), Some("Secret Bikes"));
    env.exports.when_idle(None).await;
    assert_eq!(env.ledger.export_paths().unwrap().len(), 0);
    // The file error may name the path, and so the workflow title; the log gets the code alone.
    let reported = ("Could not auto-save a generated image to the Pictures folder.".to_owned(), "EACCES".to_owned());
    assert_eq!(*env.issues.lock().unwrap(), [reported]);
    assert_eq!(env.save(&env.first, Some("Bikes")).await.unwrap_err().summary(), "EACCES");
}

/// ts: without a save folder nothing is written and folder access is refused
#[tokio::test]
async fn without_a_save_folder_nothing_is_written() {
    let env = Env::with(HookedFs::default(), false);
    assert!(!env.exports.available());
    env.exports.auto_save(std::slice::from_ref(&env.first), Some("Bikes"));
    env.exports.when_idle(None).await;
    assert_eq!(env.assets.reads.lock().unwrap().len(), 0);
    assert_eq!(env.ledger.export_paths().unwrap().len(), 0);
    assert!(env.exports.folder().unwrap_err().to_string().contains("isn't available"));
    assert_eq!(env.exports.folder_label(), "Pictures › Aiden › Create Images");
}
