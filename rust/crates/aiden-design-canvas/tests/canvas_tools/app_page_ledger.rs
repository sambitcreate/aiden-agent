//! port-of: main/services/design-canvas/app-page-ledger.test.ts

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_canvas::canvas_tools::app_page_ledger::{
    AdoptOriginal, AdoptState, AdoptTrashedFile, BoxedLockTask, CopyState, PAGE_LEDGER_LIMIT, PageAdoptRecord,
    PageCopyRecord, PageFileAction, PageFileFailureReason, PageFileLedger, PageFileOutcome, PageLedgerDeps,
    PageLedgerRecord, PageTrashRecord, TrashState, lock_all_with, page_digest, record_files,
};
use aiden_design_canvas::canvas_tools::page_files::{
    AbsentStatus, AsyncFileLocks, PAGE_SOURCE_MAX_BYTES, ReadFileReason, ReadFileResult, RewriteHandle,
    RewriteRefusalReason, RewriteWriteOutcome, TargetReason, TargetResult, check_absent, confined_target,
    read_regular_file_bytes, resolve_lexical, rewrite_confined_file, write_confined_file,
};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignFrame, DesignFrameKind, app_route_key, empty_design_canvas,
};
use tempfile::TempDir;
use tokio::sync::Notify;

const ROOT: &str = "/work";
const ORIGINAL: &str = "src/routes/pricing.tsx";
const V2: &str = "src/routes/pricing-v2.tsx";
const V3: &str = "src/routes/pricing-v3.tsx";
const BEFORE: &[u8] = b"export const Route = createFileRoute('/pricing')({ component: () => <h1>Pricing</h1> })\n";
const AFTER: &[u8] =
    b"export const Route = createFileRoute('/pricing')({ component: () => <h1>Bolder pricing</h1> })\n";
const V2_BYTES: &[u8] =
    b"export const Route = createFileRoute('/pricing-v2')({ component: () => <h1>Bolder pricing</h1> })\n";
const V3_BYTES: &[u8] =
    b"export const Route = createFileRoute('/pricing-v3')({ component: () => <h1>Quiet pricing</h1> })\n";

fn next_rev() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(10);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn doc_at(revision: u64, ids: &[&str]) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = revision;
    doc.frames = ids
        .iter()
        .map(|id| {
            let mut f = DesignFrame::new(*id, DesignFrameKind::Note, *id, "page-1");
            f.text = Some((*id).to_owned());
            f.w = 10.0;
            f.h = 10.0;
            f.created_by = DesignAuthor::Person;
            f
        })
        .collect();
    doc
}

fn doc_with(ids: &[&str]) -> DesignCanvas {
    doc_at(next_rev(), ids)
}

fn copy_file_path() -> String {
    resolve_lexical(Path::new(ROOT), "src/routes/pricing-v2.tsx").to_string_lossy().into_owned()
}

fn trash_file_path() -> String {
    resolve_lexical(Path::new(ROOT), "src/routes/about.tsx").to_string_lossy().into_owned()
}

fn copy_key() -> String {
    app_route_key(".", "/pricing-v2")
}

fn copy_record() -> PageCopyRecord {
    let data = b"export default function Pricing() {}\n".to_vec();
    let digest = page_digest(&data);
    PageCopyRecord {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_root: PathBuf::from(ROOT),
        app_root: ".".to_owned(),
        route: "/pricing-v2".to_owned(),
        file: "src/routes/pricing-v2.tsx".to_owned(),
        bytes: data,
        mode: 0o644,
        digest,
        frame_id: "copy-frame".to_owned(),
        state: CopyState::Present,
        revision: 1,
        new_folder: false,
    }
}

fn trash_record() -> PageTrashRecord {
    let data = b"export default function About() {}\n".to_vec();
    let digest = page_digest(&data);
    PageTrashRecord {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_root: PathBuf::from(ROOT),
        app_root: ".".to_owned(),
        route: "/about".to_owned(),
        file: "src/routes/about.tsx".to_owned(),
        bytes: data,
        mode: 0o644,
        digest,
        frame_ids: vec!["about-1".to_owned(), "about-2".to_owned()],
        state: TrashState::Trashed,
        revision: 1,
    }
}

// ── Fake workspace harness (copy / trash tests) ──

struct FakeDeps {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    trashed: Arc<Mutex<Vec<String>>>,
    written: Arc<Mutex<Vec<String>>>,
    outcomes: Arc<Mutex<Vec<PageFileOutcome>>>,
    log: Arc<Mutex<Vec<String>>>,
    can_act: Arc<AtomicBool>,
    trash_gate: Option<(Arc<Notify>, Arc<Notify>)>,
}

impl FakeDeps {
    fn new(can_act: bool, trash_gate: Option<(Arc<Notify>, Arc<Notify>)>) -> Arc<Self> {
        Arc::new(Self {
            files: Arc::new(Mutex::new(HashMap::new())),
            trashed: Arc::new(Mutex::new(Vec::new())),
            written: Arc::new(Mutex::new(Vec::new())),
            outcomes: Arc::new(Mutex::new(Vec::new())),
            log: Arc::new(Mutex::new(Vec::new())),
            can_act: Arc::new(AtomicBool::new(can_act)),
            trash_gate,
        })
    }
}

impl PageLedgerDeps for FakeDeps {
    fn lock(&self, absolute: String, task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>) -> BoxedLockTask<()> {
        let log = Arc::clone(&self.log);
        Box::pin(async move {
            log.lock().unwrap().push(format!("lock {absolute}"));
            task().await;
            log.lock().unwrap().push(format!("unlock {absolute}"));
        })
    }

    fn lock_all(
        &self,
        absolutes: Vec<String>,
        task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>,
    ) -> BoxedLockTask<()> {
        let log = Arc::clone(&self.log);
        let lock_fn: Arc<
            dyn Fn(String, Box<dyn FnOnce() -> BoxedLockTask<()> + Send>) -> BoxedLockTask<()> + Send + Sync,
        > = Arc::new(move |abs, inner| {
            let log = Arc::clone(&log);
            Box::pin(async move {
                log.lock().unwrap().push(format!("lock {abs}"));
                inner().await;
                log.lock().unwrap().push(format!("unlock {abs}"));
            })
        });
        lock_all_with(lock_fn, &absolutes, task)
    }

    fn rewrite<'a>(
        &'a self,
        _workspace_root: &'a Path,
        _file: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn RewriteHandle>, RewriteRefusalReason>> + Send + 'a>> {
        Box::pin(async { Err(RewriteRefusalReason::Unavailable) })
    }

    fn check_absent<'a>(
        &'a self,
        _workspace_root: &'a Path,
        _file: &'a str,
    ) -> Pin<Box<dyn Future<Output = AbsentStatus> + Send + 'a>> {
        Box::pin(async { AbsentStatus::Io })
    }

    fn read_single<'a>(&'a self, _absolute: &'a Path) -> Pin<Box<dyn Future<Output = ReadFileResult> + Send + 'a>> {
        Box::pin(async { ReadFileResult::Err(ReadFileReason::Io) })
    }

    fn can_act<'a>(
        &'a self,
        _chat_id: &'a str,
        _workspace_id: &'a str,
        _workspace_root: &'a Path,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        let ok = self.can_act.load(Ordering::SeqCst);
        Box::pin(async move { ok })
    }

    fn target<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
    ) -> Pin<Box<dyn Future<Output = TargetResult> + Send + 'a>> {
        let absolute = resolve_lexical(workspace_root, file);
        Box::pin(async move { TargetResult::Ok { absolute, created_folder: None } })
    }

    fn read<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = ReadFileResult> + Send + 'a>> {
        let key = absolute.to_string_lossy().into_owned();
        let bytes = self.files.lock().unwrap().get(&key).cloned();
        Box::pin(async move {
            match bytes {
                Some(b) => ReadFileResult::Ok { bytes: b, mode: 0o644 },
                None => ReadFileResult::Err(ReadFileReason::Missing),
            }
        })
    }

    fn trash<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        let key = absolute.to_string_lossy().into_owned();
        let files = Arc::clone(&self.files);
        let trashed = Arc::clone(&self.trashed);
        let log = Arc::clone(&self.log);
        let gate = self.trash_gate.clone();
        Box::pin(async move {
            if let Some((entered, release)) = gate {
                entered.notify_one();
                release.notified().await;
            }
            log.lock().unwrap().push(format!("trash {key}"));
            files.lock().unwrap().remove(&key);
            trashed.lock().unwrap().push(key);
            Ok(())
        })
    }

    fn write<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
        bytes: &'a [u8],
        _mode: u32,
        _create: bool,
    ) -> Pin<Box<dyn Future<Output = TargetResult> + Send + 'a>> {
        let abs = resolve_lexical(workspace_root, file);
        let key = abs.to_string_lossy().into_owned();
        self.log.lock().unwrap().push(format!("write {key}"));
        let mut files = self.files.lock().unwrap();
        let res = if files.contains_key(&key) {
            TargetResult::Err { reason: TargetReason::Exists, empty: None }
        } else {
            files.insert(key.clone(), bytes.to_vec());
            self.written.lock().unwrap().push(key);
            TargetResult::Ok { absolute: abs, created_folder: None }
        };
        Box::pin(async move { res })
    }

    fn remove_empty_folder<'a>(
        &'a self,
        _dir: &'a Path,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }

    fn notify(&self, outcome: PageFileOutcome) {
        self.outcomes.lock().unwrap().push(outcome);
    }
}

/// ts: undo of a copy moves the unchanged copy to the Trash, and its redo writes it again
#[tokio::test]
async fn undo_of_copy_trashes_and_redo_writes_again() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    let record = copy_record();
    deps.files.lock().unwrap().insert(copy_file_path(), record.bytes.clone());
    ledger.record(PageLedgerRecord::Copy(record.clone()));

    ledger.reconcile("ws-1", "chat-1", &doc_with(&[]), &[copy_key()], &[]).await;
    assert_eq!(*deps.trashed.lock().unwrap(), vec![copy_file_path()]);
    assert_eq!(
        *deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Done {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing-v2.tsx".to_owned(),
            n: None,
            done: PageFileAction::Trash,
        }]
    );
    assert!(matches!(ledger.list("ws-1")[0], PageLedgerRecord::Copy(ref c) if c.state == CopyState::Trashed));

    ledger.reconcile("ws-1", "chat-1", &doc_with(&["copy-frame"]), &[], &[]).await;
    assert_eq!(*deps.written.lock().unwrap(), vec![copy_file_path()]);
    assert_eq!(deps.files.lock().unwrap().get(&copy_file_path()), Some(&record.bytes));
    assert!(matches!(ledger.list("ws-1")[0], PageLedgerRecord::Copy(ref c) if c.state == CopyState::Present));
}

/// ts: undo of a changed copy keeps the file and forgets the record
#[tokio::test]
async fn undo_of_changed_copy_keeps_file_and_forgets() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    ledger.record(PageLedgerRecord::Copy(copy_record()));
    deps.files.lock().unwrap().insert(copy_file_path(), b"edited since".to_vec());

    ledger.reconcile("ws-1", "chat-1", &doc_with(&[]), &[copy_key()], &[]).await;
    assert!(deps.trashed.lock().unwrap().is_empty());
    assert_eq!(
        *deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing-v2.tsx".to_owned(),
            n: None,
            failed: PageFileAction::Trash,
            reason: PageFileFailureReason::Changed,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    assert!(ledger.list("ws-1").is_empty());
    ledger.reconcile("ws-1", "chat-1", &doc_with(&["copy-frame"]), &[], &[]).await;
    assert!(deps.written.lock().unwrap().is_empty(), "a later redo writes nothing");
}

/// ts: removing a copy's frame without undo keeps the file and forgets the record
#[tokio::test]
async fn removing_copy_frame_without_undo_keeps_file_and_forgets() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    let record = copy_record();
    deps.files.lock().unwrap().insert(copy_file_path(), record.bytes.clone());
    ledger.record(PageLedgerRecord::Copy(record));

    ledger.reconcile("ws-1", "chat-1", &doc_with(&[]), &[app_route_key(".", "/somewhere-else")], &[]).await;
    assert!(deps.trashed.lock().unwrap().is_empty());
    assert!(ledger.list("ws-1").is_empty());
    assert!(deps.files.lock().unwrap().contains_key(&copy_file_path()));
}

/// ts: redo of a copy never writes over a file: exists drops the record
#[tokio::test]
async fn redo_of_copy_never_overwrites_existing_file() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    ledger.record(PageLedgerRecord::Copy(PageCopyRecord { state: CopyState::Trashed, ..copy_record() }));
    deps.files.lock().unwrap().insert(copy_file_path(), b"someone else's".to_vec());

    ledger.reconcile("ws-1", "chat-1", &doc_with(&["copy-frame"]), &[], &[]).await;
    assert_eq!(deps.files.lock().unwrap().get(&copy_file_path()), Some(&b"someone else's".to_vec()));
    assert_eq!(
        *deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/pricing-v2.tsx".to_owned(),
            n: None,
            failed: PageFileAction::Restore,
            reason: PageFileFailureReason::Exists,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    assert!(ledger.list("ws-1").is_empty());
}

/// ts: undo of a trash restores the bytes with wx; an existing file refuses and drops the record
#[tokio::test]
async fn undo_of_trash_restores_with_wx_and_refuses_existing() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    let record = trash_record();
    ledger.record(PageLedgerRecord::Trash(record.clone()));

    ledger.reconcile("ws-1", "chat-1", &doc_with(&["about-2"]), &[], &[]).await;
    assert_eq!(deps.files.lock().unwrap().get(&trash_file_path()), Some(&record.bytes));
    assert_eq!(
        *deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Done {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/about.tsx".to_owned(),
            n: None,
            done: PageFileAction::Restore,
        }]
    );
    assert!(matches!(ledger.list("ws-1")[0], PageLedgerRecord::Trash(ref t) if t.state == TrashState::Restored));

    let other_deps = FakeDeps::new(true, None);
    let other_ledger = PageFileLedger::new(other_deps.clone());
    other_ledger.record(PageLedgerRecord::Trash(trash_record()));
    other_deps.files.lock().unwrap().insert(trash_file_path(), b"made again meanwhile".to_vec());
    other_ledger.reconcile("ws-1", "chat-1", &doc_with(&["about-1"]), &[], &[]).await;
    assert_eq!(other_deps.files.lock().unwrap().get(&trash_file_path()), Some(&b"made again meanwhile".to_vec()));
    assert_eq!(
        *other_deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "src/routes/about.tsx".to_owned(),
            n: None,
            failed: PageFileAction::Restore,
            reason: PageFileFailureReason::Exists,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    assert!(other_ledger.list("ws-1").is_empty());
}

/// ts: redo of a trash removes nothing and forgets the record
#[tokio::test]
async fn redo_of_trash_removes_nothing_and_forgets() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    ledger.record(PageLedgerRecord::Trash(trash_record()));
    ledger.reconcile("ws-1", "chat-1", &doc_with(&["about-1", "about-2"]), &[], &[]).await;
    assert!(deps.files.lock().unwrap().contains_key(&trash_file_path()));
    ledger.reconcile("ws-1", "chat-1", &doc_with(&[]), &[], &[]).await;
    assert!(deps.trashed.lock().unwrap().is_empty());
    assert!(deps.files.lock().unwrap().contains_key(&trash_file_path()), "the file stays");
    assert!(ledger.list("ws-1").is_empty());
}

/// ts: a newer record for the same file replaces the older
#[tokio::test]
async fn newer_record_for_same_file_replaces_older() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    ledger.record(PageLedgerRecord::Copy(PageCopyRecord {
        file: "src/routes/about.tsx".to_owned(),
        route: "/about".to_owned(),
        frame_id: "copy-frame".to_owned(),
        ..copy_record()
    }));
    let trashed_bytes = b"trashed bytes".to_vec();
    ledger.record(PageLedgerRecord::Trash(PageTrashRecord {
        digest: page_digest(&trashed_bytes),
        bytes: trashed_bytes.clone(),
        frame_ids: vec!["about-1".to_owned()],
        ..trash_record()
    }));
    assert_eq!(ledger.list("ws-1").len(), 1);
    assert!(matches!(ledger.list("ws-1")[0], PageLedgerRecord::Trash(_)));
    ledger.reconcile("ws-1", "chat-1", &doc_with(&["about-1"]), &[app_route_key(".", "/about")], &[]).await;
    assert!(deps.trashed.lock().unwrap().is_empty());
    assert_eq!(deps.files.lock().unwrap().get(&trash_file_path()), Some(&trashed_bytes));
}

/// ts: a refused gate does nothing and drops the record
#[tokio::test]
async fn refused_gate_does_nothing_and_drops_record() {
    let deps = FakeDeps::new(false, None);
    let ledger = PageFileLedger::new(deps.clone());
    let record = copy_record();
    deps.files.lock().unwrap().insert(copy_file_path(), record.bytes.clone());
    ledger.record(PageLedgerRecord::Copy(record));
    ledger.record(PageLedgerRecord::Trash(trash_record()));
    ledger.reconcile("ws-1", "chat-1", &doc_with(&["about-1"]), &[copy_key()], &[]).await;
    assert!(deps.trashed.lock().unwrap().is_empty());
    assert!(deps.written.lock().unwrap().is_empty());
    assert!(deps.outcomes.lock().unwrap().is_empty());
    assert!(ledger.list("ws-1").is_empty());

    deps.can_act.store(true, Ordering::SeqCst);
    ledger.reconcile("ws-1", "chat-1", &doc_with(&["about-1"]), &[copy_key()], &[]).await;
    assert!(deps.trashed.lock().unwrap().is_empty());
    assert!(deps.written.lock().unwrap().is_empty());
}

/// ts: records are per workspace and chat, and at most 16 are kept
#[tokio::test]
async fn records_are_per_workspace_and_chat_and_capped_at_16() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    let record = copy_record();
    deps.files.lock().unwrap().insert(copy_file_path(), record.bytes.clone());
    ledger.record(PageLedgerRecord::Copy(record.clone()));
    ledger.reconcile("ws-2", "chat-1", &doc_with(&[]), &[copy_key()], &[]).await;
    ledger.reconcile("ws-1", "chat-2", &doc_with(&[]), &[copy_key()], &[]).await;
    assert!(deps.trashed.lock().unwrap().is_empty());
    assert_eq!(ledger.list("ws-1").len(), 1);

    for index in 0..(PAGE_LEDGER_LIMIT + 3) {
        ledger.record(PageLedgerRecord::Copy(PageCopyRecord {
            file: format!("src/routes/p{index}.tsx"),
            frame_id: format!("f{index}"),
            ..copy_record()
        }));
    }
    let kept: Vec<String> = ledger.list("ws-1").iter().map(|e| record_files(e)[0].clone()).collect();
    assert_eq!(kept.len(), PAGE_LEDGER_LIMIT);
    assert_eq!(kept.last().unwrap(), &format!("src/routes/p{}.tsx", PAGE_LEDGER_LIMIT + 2));
    assert!(!kept.contains(&record.file));
}

/// ts: each action runs inside the file's lock, keyed on its resolved path
#[tokio::test]
async fn each_action_runs_inside_file_lock() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    let record = copy_record();
    deps.files.lock().unwrap().insert(copy_file_path(), record.bytes.clone());
    ledger.record(PageLedgerRecord::Copy(record));
    ledger.reconcile("ws-1", "chat-1", &doc_with(&[]), &[copy_key()], &[]).await;
    ledger.reconcile("ws-1", "chat-1", &doc_with(&["copy-frame"]), &[], &[]).await;
    let cf = copy_file_path();
    assert_eq!(
        *deps.log.lock().unwrap(),
        vec![
            format!("lock {cf}"),
            format!("trash {cf}"),
            format!("unlock {cf}"),
            format!("lock {cf}"),
            format!("write {cf}"),
            format!("unlock {cf}"),
        ]
    );
}

/// ts: saves reconcile in the order they committed
#[tokio::test]
async fn saves_reconcile_in_commit_order() {
    let deps = FakeDeps::new(true, None);
    let ledger = Arc::new(PageFileLedger::new(deps.clone()));
    let record = copy_record();
    deps.files.lock().unwrap().insert(copy_file_path(), record.bytes.clone());
    ledger.record(PageLedgerRecord::Copy(record));

    let d1 = doc_with(&[]);
    let d2 = doc_with(&["copy-frame"]);
    let undone = [copy_key()];
    let f1 = ledger.reconcile("ws-1", "chat-1", &d1, &undone, &[]);
    let f2 = ledger.reconcile("ws-1", "chat-1", &d2, &[], &[]);
    tokio::join!(f1, f2);
    let cf = copy_file_path();
    let ops: Vec<String> = deps
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|l| !l.starts_with("lock") && !l.starts_with("unlock"))
        .cloned()
        .collect();
    assert_eq!(ops, vec![format!("trash {cf}"), format!("write {cf}")]);
    assert!(deps.files.lock().unwrap().contains_key(&cf));
}

/// ts: a save committed before the Trash never puts the trashed file back
#[tokio::test]
async fn save_before_trash_never_restores() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    ledger.record(PageLedgerRecord::Trash(PageTrashRecord {
        revision: 7,
        frame_ids: vec!["about-1".to_owned()],
        ..trash_record()
    }));
    ledger.reconcile("ws-1", "chat-1", &doc_at(6, &["about-1"]), &[], &[]).await;
    assert!(deps.written.lock().unwrap().is_empty());
    assert!(deps.outcomes.lock().unwrap().is_empty());
    assert!(!deps.files.lock().unwrap().contains_key(&trash_file_path()));
    assert!(matches!(ledger.list("ws-1")[0], PageLedgerRecord::Trash(ref t) if t.state == TrashState::Trashed));

    ledger.reconcile("ws-1", "chat-1", &doc_at(8, &["about-1"]), &[], &[]).await;
    assert_eq!(*deps.written.lock().unwrap(), vec![trash_file_path()]);
}

/// ts: a save committed before the copy neither trashes the copy nor forgets it
#[tokio::test]
async fn save_before_copy_neither_trashes_nor_forgets() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    let record = PageCopyRecord { revision: 7, ..copy_record() };
    deps.files.lock().unwrap().insert(copy_file_path(), record.bytes.clone());
    ledger.record(PageLedgerRecord::Copy(record));

    ledger.reconcile("ws-1", "chat-1", &doc_at(6, &[]), &[copy_key()], &[]).await;
    assert!(deps.trashed.lock().unwrap().is_empty());
    assert!(matches!(ledger.list("ws-1")[0], PageLedgerRecord::Copy(ref c) if c.state == CopyState::Present));
    ledger.reconcile("ws-1", "chat-1", &doc_at(8, &[]), &[copy_key()], &[]).await;
    assert_eq!(*deps.trashed.lock().unwrap(), vec![copy_file_path()]);
}

/// ts: an action's own revision moves forward, so an older save can't turn it back
#[tokio::test]
async fn action_revision_moves_forward_blocking_older_saves() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    let record = copy_record();
    deps.files.lock().unwrap().insert(copy_file_path(), record.bytes.clone());
    ledger.record(PageLedgerRecord::Copy(record));

    ledger.reconcile("ws-1", "chat-1", &doc_at(20, &[]), &[copy_key()], &[]).await;
    assert!(matches!(ledger.list("ws-1")[0], PageLedgerRecord::Copy(ref c) if c.state == CopyState::Trashed));
    ledger.reconcile("ws-1", "chat-1", &doc_at(19, &["copy-frame"]), &[], &[]).await;
    assert!(deps.written.lock().unwrap().is_empty());
    ledger.reconcile("ws-1", "chat-1", &doc_at(21, &["copy-frame"]), &[], &[]).await;
    assert_eq!(*deps.written.lock().unwrap(), vec![copy_file_path()]);
}

/// ts: a record replaced while an earlier action waits is left to its replacement
#[tokio::test]
async fn record_replaced_while_waiting_is_left_to_replacement() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let deps = FakeDeps::new(true, Some((Arc::clone(&entered), Arc::clone(&release))));
    let ledger = Arc::new(PageFileLedger::new(deps.clone()));
    let copy = copy_record();
    deps.files.lock().unwrap().insert(copy_file_path(), copy.bytes.clone());
    ledger.record(PageLedgerRecord::Copy(copy));
    ledger.record(PageLedgerRecord::Trash(PageTrashRecord { frame_ids: vec!["about-1".to_owned()], ..trash_record() }));

    let ledger_run = Arc::clone(&ledger);
    let task = tokio::spawn(async move {
        ledger_run.reconcile("ws-1", "chat-1", &doc_at(32, &["about-1"]), &[copy_key()], &[]).await;
    });
    entered.notified().await;
    let newer = b"export default function About() { return 2; }\n".to_vec();
    ledger.record(PageLedgerRecord::Trash(PageTrashRecord {
        revision: 31,
        frame_ids: vec!["about-1".to_owned()],
        digest: page_digest(&newer),
        bytes: newer.clone(),
        ..trash_record()
    }));
    release.notify_one();
    task.await.unwrap();
    assert_eq!(*deps.written.lock().unwrap(), vec![trash_file_path()]);
    assert_eq!(deps.files.lock().unwrap().get(&trash_file_path()), Some(&newer));
}

/// ts: copy and trash records ignore redoneRoutes: a redo of the Trash still writes nothing
#[tokio::test]
async fn copy_and_trash_records_ignore_redone_routes() {
    let deps = FakeDeps::new(true, None);
    let ledger = PageFileLedger::new(deps.clone());
    ledger.record(PageLedgerRecord::Trash(trash_record()));
    ledger.reconcile("ws-1", "chat-1", &doc_with(&["about-1", "about-2"]), &[], &[]).await;
    assert!(matches!(ledger.list("ws-1")[0], PageLedgerRecord::Trash(ref t) if t.state == TrashState::Restored));
    ledger.reconcile("ws-1", "chat-1", &doc_with(&[]), &[], &[app_route_key(".", "/about")]).await;
    assert!(deps.trashed.lock().unwrap().is_empty());
    assert_eq!(*deps.written.lock().unwrap(), vec![trash_file_path()]);
    assert!(deps.files.lock().unwrap().contains_key(&trash_file_path()));
    assert!(ledger.list("ws-1").is_empty());

    let copy_deps = FakeDeps::new(true, None);
    let copy_ledger = PageFileLedger::new(copy_deps.clone());
    copy_ledger.record(PageLedgerRecord::Copy(PageCopyRecord { state: CopyState::Trashed, ..copy_record() }));
    copy_ledger.reconcile("ws-1", "chat-1", &doc_with(&["copy-frame"]), &[], &[copy_key()]).await;
    assert_eq!(*copy_deps.written.lock().unwrap(), vec![copy_file_path()]);
}

// ── 5c: Adopt records on a real workspace ──

struct LoggingRewriteHandle {
    file: String,
    inner: Arc<dyn RewriteHandle>,
    log: Arc<Mutex<Vec<String>>>,
    fail_first_partial: bool,
    writes: AtomicUsize,
}

impl RewriteHandle for LoggingRewriteHandle {
    fn before(&self) -> &[u8] {
        self.inner.before()
    }

    fn mode(&self) -> u32 {
        self.inner.mode()
    }

    fn write<'a>(&'a self, bytes: &'a [u8]) -> Pin<Box<dyn Future<Output = RewriteWriteOutcome> + Send + 'a>> {
        let log = Arc::clone(&self.log);
        let file = self.file.clone();
        let n = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
        let fail_partial = self.fail_first_partial && n == 1;
        Box::pin(async move {
            log.lock().unwrap().push(format!("rewrite {file}"));
            if fail_partial {
                let prefix = &bytes[..bytes.len().min(10)];
                let _ = self.inner.write(prefix).await;
                return RewriteWriteOutcome::Err {
                    reason: aiden_design_canvas::canvas_tools::page_files::RewriteWriteFailure::Io,
                    touched: true,
                };
            }
            self.inner.write(bytes).await
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        let log = Arc::clone(&self.log);
        let file = self.file.clone();
        Box::pin(async move {
            log.lock().unwrap().push(format!("close {file}"));
            self.inner.close().await;
        })
    }
}

#[derive(Default)]
struct AdoptOverrides {
    can_act: Option<bool>,
    fail_write_file: Option<String>,
    fail_trash_v3: bool,
    plant_after_trash_v2: Option<Vec<u8>>,
    edit_original_on_trash: Option<Vec<u8>>,
    fail_first_rewrite_partial: bool,
    record_lock_order: Option<Arc<Mutex<Vec<Vec<String>>>>>,
}

struct AdoptDeps {
    root: PathBuf,
    bin: PathBuf,
    locks: AsyncFileLocks,
    outcomes: Arc<Mutex<Vec<PageFileOutcome>>>,
    log: Arc<Mutex<Vec<String>>>,
    in_trash: Arc<Mutex<Vec<(PathBuf, PathBuf)>>>,
    overrides: AdoptOverrides,
}

impl PageLedgerDeps for AdoptDeps {
    fn lock(&self, absolute: String, task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>) -> BoxedLockTask<()> {
        let locks = self.locks.clone();
        Box::pin(async move {
            locks.with_lock(&absolute, task).await;
        })
    }

    fn lock_all(
        &self,
        absolutes: Vec<String>,
        task: Box<dyn FnOnce() -> BoxedLockTask<()> + Send>,
    ) -> BoxedLockTask<()> {
        let locks = self.locks.clone();
        let call_log = if let Some(ref rec) = self.overrides.record_lock_order {
            let entry = Arc::new(Mutex::new(Vec::<String>::new()));
            let rec_clone = Arc::clone(rec);
            let entry_clone = Arc::clone(&entry);
            let lock_fn: Arc<
                dyn Fn(String, Box<dyn FnOnce() -> BoxedLockTask<()> + Send>) -> BoxedLockTask<()> + Send + Sync,
            > = Arc::new(move |abs, inner| {
                let name = Path::new(&abs).file_name().unwrap().to_string_lossy().into_owned();
                entry_clone.lock().unwrap().push(name);
                let locks = locks.clone();
                Box::pin(async move { locks.with_lock(&abs, inner).await })
            });
            let fut = lock_all_with(lock_fn, &absolutes, task);
            return Box::pin(async move {
                fut.await;
                let taken = entry.lock().unwrap().clone();
                rec_clone.lock().unwrap().push(taken);
            });
        } else {
            None::<()>
        };
        let _ = call_log;
        let lock_fn: Arc<
            dyn Fn(String, Box<dyn FnOnce() -> BoxedLockTask<()> + Send>) -> BoxedLockTask<()> + Send + Sync,
        > = Arc::new(move |abs, inner| {
            let locks = locks.clone();
            Box::pin(async move { locks.with_lock(&abs, inner).await })
        });
        lock_all_with(lock_fn, &absolutes, task)
    }

    fn rewrite<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn RewriteHandle>, RewriteRefusalReason>> + Send + 'a>> {
        self.log.lock().unwrap().push(format!("open {file}"));
        let res = rewrite_confined_file(workspace_root, file, PAGE_SOURCE_MAX_BYTES).map(|inner| {
            let wrapped: Arc<dyn RewriteHandle> = Arc::new(LoggingRewriteHandle {
                file: file.to_owned(),
                inner,
                log: Arc::clone(&self.log),
                fail_first_partial: self.overrides.fail_first_rewrite_partial,
                writes: AtomicUsize::new(0),
            });
            wrapped
        });
        Box::pin(async move { res })
    }

    fn check_absent<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
    ) -> Pin<Box<dyn Future<Output = AbsentStatus> + Send + 'a>> {
        let status = check_absent(workspace_root, file);
        Box::pin(async move { status })
    }

    fn read_single<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = ReadFileResult> + Send + 'a>> {
        let rel = absolute.strip_prefix(&self.root).unwrap_or(absolute).to_string_lossy().into_owned();
        self.log.lock().unwrap().push(format!("read {rel}"));
        let res = read_regular_file_bytes(absolute, PAGE_SOURCE_MAX_BYTES, true);
        Box::pin(async move { res })
    }

    fn can_act<'a>(
        &'a self,
        _chat_id: &'a str,
        _workspace_id: &'a str,
        _workspace_root: &'a Path,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        let ok = self.overrides.can_act.unwrap_or(true);
        Box::pin(async move { ok })
    }

    fn target<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
    ) -> Pin<Box<dyn Future<Output = TargetResult> + Send + 'a>> {
        let res = confined_target(workspace_root, file, false);
        Box::pin(async move { res })
    }

    fn read<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = ReadFileResult> + Send + 'a>> {
        let res = read_regular_file_bytes(absolute, PAGE_SOURCE_MAX_BYTES, false);
        Box::pin(async move { res })
    }

    fn trash<'a>(&'a self, absolute: &'a Path) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        if let Some(ref edited) = self.overrides.edit_original_on_trash {
            let orig = absolute.parent().unwrap().join("pricing.tsx");
            fs::write(&orig, edited).unwrap();
            return Box::pin(async { Err("the Trash is unavailable".to_owned()) });
        }
        if self.overrides.fail_trash_v3 && absolute.to_string_lossy().ends_with("pricing-v3.tsx") {
            return Box::pin(async { Err("the Trash is unavailable".to_owned()) });
        }
        let rel = absolute.strip_prefix(&self.root).unwrap_or(absolute).to_string_lossy().into_owned();
        self.log.lock().unwrap().push(format!("trash {rel}"));
        let mut in_trash = self.in_trash.lock().unwrap();
        let stored = self.bin.join(format!("{}-{}", in_trash.len(), absolute.file_name().unwrap().to_string_lossy()));
        fs::rename(absolute, &stored).unwrap();
        in_trash.push((absolute.to_path_buf(), stored));
        drop(in_trash);
        if let Some(ref theirs) = self.overrides.plant_after_trash_v2 {
            fs::write(absolute, theirs).unwrap();
        }
        Box::pin(async { Ok(()) })
    }

    fn write<'a>(
        &'a self,
        workspace_root: &'a Path,
        file: &'a str,
        bytes: &'a [u8],
        mode: u32,
        create: bool,
    ) -> Pin<Box<dyn Future<Output = TargetResult> + Send + 'a>> {
        if self.overrides.fail_write_file.as_deref() == Some(file) {
            return Box::pin(async { TargetResult::Err { reason: TargetReason::Io, empty: None } });
        }
        self.log.lock().unwrap().push(format!("write {file}"));
        let res = write_confined_file(workspace_root, file, bytes, mode, create);
        Box::pin(async move { res })
    }

    fn remove_empty_folder<'a>(
        &'a self,
        dir: &'a Path,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        let res = fs::remove_dir(dir).map_err(|e| e.to_string());
        Box::pin(async move { res })
    }

    fn notify(&self, outcome: PageFileOutcome) {
        self.outcomes.lock().unwrap().push(outcome);
    }
}

struct AdoptHarness {
    _root_dir: TempDir,
    _bin_dir: TempDir,
    root: PathBuf,
    bin: PathBuf,
    deps: Arc<AdoptDeps>,
    ledger: PageFileLedger,
}

impl AdoptHarness {
    fn new(overrides: AdoptOverrides) -> Self {
        let root_dir = TempDir::new().unwrap();
        let bin_dir = TempDir::new().unwrap();
        let root = fs::canonicalize(root_dir.path()).unwrap();
        let bin = fs::canonicalize(bin_dir.path()).unwrap();
        let deps = Arc::new(AdoptDeps {
            root: root.clone(),
            bin: bin.clone(),
            locks: AsyncFileLocks::new(),
            outcomes: Arc::new(Mutex::new(Vec::new())),
            log: Arc::new(Mutex::new(Vec::new())),
            in_trash: Arc::new(Mutex::new(Vec::new())),
            overrides,
        });
        let ledger = PageFileLedger::new(deps.clone());
        Self { _root_dir: root_dir, _bin_dir: bin_dir, root, bin, deps, ledger }
    }

    fn at(&self, file: &str) -> PathBuf {
        self.root.join(file)
    }

    fn put(&self, file: &str, data: &[u8]) {
        let p = self.at(file);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, data).unwrap();
    }

    fn on_disk(&self, file: &str) -> Option<Vec<u8>> {
        fs::read(self.at(file)).ok()
    }

    fn trashed_bytes(&self, file: &str) -> Vec<Vec<u8>> {
        let target = self.at(file);
        self.deps
            .in_trash
            .lock()
            .unwrap()
            .iter()
            .filter(|(abs, _)| abs == &target)
            .map(|(_, stored)| fs::read(stored).unwrap())
            .collect()
    }

    fn binned(&self, file: &str, data: &[u8]) {
        let mut in_trash = self.deps.in_trash.lock().unwrap();
        let name = Path::new(file).file_name().unwrap().to_string_lossy();
        let stored = self.bin.join(format!("{}-{name}", in_trash.len()));
        fs::write(&stored, data).unwrap();
        in_trash.push((self.at(file), stored));
    }

    fn default_adopt_record(&self) -> PageAdoptRecord {
        PageAdoptRecord {
            chat_id: "chat-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            workspace_root: self.root.clone(),
            app_root: ".".to_owned(),
            revision: 1,
            n: 2,
            state: AdoptState::Adopted,
            original: AdoptOriginal {
                file: ORIGINAL.to_owned(),
                route: "/pricing".to_owned(),
                before: BEFORE.to_vec(),
                after: AFTER.to_vec(),
                mode: 0o644,
                before_digest: page_digest(BEFORE),
                after_digest: page_digest(AFTER),
            },
            trashed: vec![
                AdoptTrashedFile {
                    file: V2.to_owned(),
                    route: "/pricing-v2".to_owned(),
                    bytes: V2_BYTES.to_vec(),
                    mode: 0o644,
                    digest: page_digest(V2_BYTES),
                },
                AdoptTrashedFile {
                    file: V3.to_owned(),
                    route: "/pricing-v3".to_owned(),
                    bytes: V3_BYTES.to_vec(),
                    mode: 0o644,
                    digest: page_digest(V3_BYTES),
                },
            ],
            frame_ids: vec!["v2-frame".to_owned(), "v3-frame".to_owned(), "v2-phone".to_owned()],
            route_keys: vec![app_route_key(".", "/pricing-v2"), app_route_key(".", "/pricing-v3")],
        }
    }

    fn setup_adopted(&self, record: PageAdoptRecord) -> PageAdoptRecord {
        self.put(&record.original.file, &record.original.after);
        for entry in &record.trashed {
            self.binned(&entry.file, &entry.bytes);
        }
        self.ledger.record(PageLedgerRecord::Adopt(record.clone()));
        record
    }

    fn setup_undone(&self, record: PageAdoptRecord) -> PageAdoptRecord {
        self.put(&record.original.file, &record.original.before);
        for entry in &record.trashed {
            self.put(&entry.file, &entry.bytes);
        }
        self.ledger.record(PageLedgerRecord::Adopt(record.clone()));
        record
    }

    fn assert_nothing_lost(&self, record: &PageAdoptRecord, allowed_originals: &[&[u8]]) {
        let now = self.on_disk(&record.original.file).expect("original must stay on disk");
        assert!(allowed_originals.contains(&now.as_slice()), "the original is on disk with known bytes");
        for entry in &record.trashed {
            let disk = self.on_disk(&entry.file);
            let binned = self.trashed_bytes(&entry.file);
            assert!(
                disk.as_deref() == Some(entry.bytes.as_slice()) || binned.iter().any(|b| b == &entry.bytes),
                "{} must be on disk or in Trash with its bytes",
                entry.file
            );
        }
    }
}

fn redone_keys() -> Vec<String> {
    vec![app_route_key(".", "/pricing-v2"), app_route_key(".", "/pricing-v3")]
}

/// ts: undo of an adopt (a save showing the frames again) writes the trashed files back with wx, then the original's before bytes, and broadcasts adopt-undo with n
#[tokio::test]
async fn undo_of_adopt_writes_trashed_back_then_original_and_broadcasts() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let record = h.setup_adopted(h.default_adopt_record());
    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &["original", "v2-frame"]), &[], &[]).await;
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
    assert_eq!(h.on_disk(V2).as_deref(), Some(V2_BYTES));
    assert_eq!(h.on_disk(V3).as_deref(), Some(V3_BYTES));
    let log_no_close: Vec<String> =
        h.deps.log.lock().unwrap().iter().filter(|l| !l.starts_with("close")).cloned().collect();
    assert_eq!(
        log_no_close,
        vec![format!("open {ORIGINAL}"), format!("write {V2}"), format!("write {V3}"), format!("rewrite {ORIGINAL}")]
    );
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Done {
            chat_id: "chat-1".to_owned(),
            file: ORIGINAL.to_owned(),
            n: Some(2),
            done: PageFileAction::AdoptUndo,
        }]
    );
    let kept = match &h.ledger.list("ws-1")[0] {
        PageLedgerRecord::Adopt(a) => a.clone(),
        _ => panic!("expected adopt"),
    };
    assert_eq!((kept.state, kept.revision), (AdoptState::Undone, 10));
    assert_eq!(record.state, AdoptState::Adopted);
}

/// ts: undo when the original changed since is changed: nothing is written, the record is dropped
#[tokio::test]
async fn undo_when_original_changed_drops_record() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let record = h.setup_adopted(h.default_adopt_record());
    let edited = b"export default function Edited() {}\n";
    h.put(ORIGINAL, edited);
    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &["v2-frame"]), &[], &[]).await;
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(edited.as_slice()));
    assert_eq!(h.on_disk(V2), None);
    assert_eq!(h.on_disk(V3), None);
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: ORIGINAL.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptUndo,
            reason: PageFileFailureReason::Changed,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    assert!(h.ledger.list("ws-1").is_empty());
    let log = h.deps.log.lock().unwrap().clone();
    assert!(log.iter().all(|l| !l.starts_with("write") && !l.starts_with("rewrite")));
    assert!(log.contains(&format!("close {ORIGINAL}")));
    h.assert_nothing_lost(&record, &[edited]);
}

/// ts: undo with a file already at a trashed path is exists: nothing is written
#[tokio::test]
async fn undo_with_existing_file_at_trashed_path_is_exists() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let record = h.setup_adopted(h.default_adopt_record());
    let v2_in_trash = h.trashed_bytes(V2);
    let theirs = b"someone else's v3";
    h.put(V3, theirs);
    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &["v3-frame"]), &[], &[]).await;
    assert_eq!(h.on_disk(V3).as_deref(), Some(theirs.as_slice()));
    assert_eq!(h.on_disk(V2), None);
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(AFTER));
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: V3.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptUndo,
            reason: PageFileFailureReason::Exists,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    assert!(h.ledger.list("ws-1").is_empty());
    assert_eq!(h.trashed_bytes(V2), v2_in_trash);
    h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
    assert!(h.deps.log.lock().unwrap().iter().all(|l| !l.starts_with("write") && !l.starts_with("rewrite")));
}

/// ts: undo with a link where a trashed file's folder was is io, and nothing is written through it
#[tokio::test]
async fn undo_with_symlink_folder_is_io_and_writes_nothing_outside() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let outside_dir = TempDir::new().unwrap();
    let outside = fs::canonicalize(outside_dir.path()).unwrap();
    let mut rec = h.default_adopt_record();
    rec.trashed = vec![AdoptTrashedFile {
        file: "app/pricing-v2/page.tsx".to_owned(),
        route: "/pricing-v2".to_owned(),
        bytes: V2_BYTES.to_vec(),
        mode: 0o644,
        digest: page_digest(V2_BYTES),
    }];
    let record = h.setup_adopted(rec);
    fs::create_dir_all(h.at("app")).unwrap();
    symlink(&outside, h.at("app/pricing-v2")).unwrap();

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &["v2-frame"]), &[], &[]).await;
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(AFTER));
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: "app/pricing-v2/page.tsx".to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptUndo,
            reason: PageFileFailureReason::Io,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
}

/// ts: undo after the person removed the emptied route folder makes it again and writes the file back
#[tokio::test]
async fn undo_recreates_missing_route_folder_and_restores_mode() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let file = "app/pricing-v2/page.tsx";
    let mut rec = h.default_adopt_record();
    rec.original = AdoptOriginal {
        file: "app/pricing/page.tsx".to_owned(),
        route: "/pricing".to_owned(),
        before: BEFORE.to_vec(),
        after: AFTER.to_vec(),
        mode: 0o644,
        before_digest: page_digest(BEFORE),
        after_digest: page_digest(AFTER),
    };
    rec.trashed = vec![AdoptTrashedFile {
        file: file.to_owned(),
        route: "/pricing-v2".to_owned(),
        bytes: V2_BYTES.to_vec(),
        mode: 0o600,
        digest: page_digest(V2_BYTES),
    }];
    rec.route_keys = vec![app_route_key(".", "/pricing-v2")];
    h.setup_adopted(rec);
    fs::create_dir_all(h.at("app")).unwrap();
    assert_eq!(h.on_disk(file), None);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &["v2-frame"]), &[], &[]).await;
    assert_eq!(h.on_disk(file).as_deref(), Some(V2_BYTES));
    assert_eq!(fs::symlink_metadata(h.at(file)).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(h.on_disk("app/pricing/page.tsx").as_deref(), Some(BEFORE));
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Done {
            chat_id: "chat-1".to_owned(),
            file: "app/pricing/page.tsx".to_owned(),
            n: Some(2),
            done: PageFileAction::AdoptUndo,
        }]
    );
}

/// ts: an undo whose write-back fails part-way stops, keeps what it put back in left, names what's still in the Trash, and leaves the original as Adopt left it
#[tokio::test]
async fn partial_undo_write_back_failure_reports_left_and_in_trash() {
    let h = AdoptHarness::new(AdoptOverrides { fail_write_file: Some(V3.to_owned()), ..Default::default() });
    let record = h.setup_adopted(h.default_adopt_record());
    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &["v2-frame"]), &[], &[]).await;
    assert_eq!(h.on_disk(V2).as_deref(), Some(V2_BYTES));
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(AFTER));
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: V3.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptUndo,
            reason: PageFileFailureReason::Io,
            left: Some(vec![V2.to_owned()]),
            in_trash: Some(vec![V3.to_owned()]),
            unrestored: None,
        }]
    );
    assert!(h.ledger.list("ws-1").is_empty());
    h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
}

/// ts: redo (frames gone, every route key in redoneRoutes) writes after and trashes the direction files again
#[tokio::test]
async fn redo_writes_after_and_trashes_direction_files() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    h.setup_undone(rec);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &["original"]), &[], &redone_keys()).await;
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(AFTER));
    assert_eq!(h.on_disk(V2), None);
    assert_eq!(h.on_disk(V3), None);
    assert_eq!(h.trashed_bytes(V2), vec![V2_BYTES.to_vec()]);
    assert_eq!(h.trashed_bytes(V3), vec![V3_BYTES.to_vec()]);
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Done {
            chat_id: "chat-1".to_owned(),
            file: ORIGINAL.to_owned(),
            n: Some(2),
            done: PageFileAction::AdoptRedo,
        }]
    );
    let kept = match &h.ledger.list("ws-1")[0] {
        PageLedgerRecord::Adopt(a) => a.clone(),
        _ => panic!("expected adopt"),
    };
    assert_eq!((kept.state, kept.revision), (AdoptState::Adopted, 10));
}

/// ts: redo closes the original's handle before the first Trash move
#[tokio::test]
async fn redo_closes_original_handle_before_first_trash() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    h.setup_undone(rec);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &redone_keys()).await;
    let log = h.deps.log.lock().unwrap().clone();
    let idx = |line: &str| log.iter().position(|l| l == line).unwrap();
    assert!(idx(&format!("close {ORIGINAL}")) > idx(&format!("rewrite {ORIGINAL}")));
    assert!(idx(&format!("close {ORIGINAL}")) < idx(&format!("trash {V2}")));
    assert!(idx(&format!("read {V3}")) < idx(&format!("rewrite {ORIGINAL}")));
}

/// ts: frames gone without redoneRoutes drops the record and changes no file
#[tokio::test]
async fn frames_gone_without_redone_routes_drops_record() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    let record = h.setup_undone(rec);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &[app_route_key(".", "/pricing-v2")]).await;
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
    assert_eq!(h.on_disk(V2).as_deref(), Some(V2_BYTES));
    assert_eq!(h.on_disk(V3).as_deref(), Some(V3_BYTES));
    assert!(h.deps.outcomes.lock().unwrap().is_empty());
    assert!(h.ledger.list("ws-1").is_empty());

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(11, &[]), &[], &redone_keys()).await;
    assert!(h.deps.in_trash.lock().unwrap().is_empty());
    h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
}

/// ts: redo of a direction shown as /pricing-v2?plan=pro needs that exact key in redoneRoutes
#[tokio::test]
async fn redo_with_query_route_requires_exact_key() {
    let exact = app_route_key(".", "/pricing-v2?plan=pro");
    let h = AdoptHarness::new(AdoptOverrides::default());
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    rec.trashed.truncate(1);
    rec.route_keys = vec![exact.clone()];
    h.setup_undone(rec);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &[app_route_key(".", "/pricing-v2")]).await;
    assert!(h.deps.in_trash.lock().unwrap().is_empty());
    assert!(h.ledger.list("ws-1").is_empty());

    let again = AdoptHarness::new(AdoptOverrides::default());
    let mut rec2 = again.default_adopt_record();
    rec2.state = AdoptState::Undone;
    rec2.trashed.truncate(1);
    rec2.route_keys = vec![exact.clone()];
    again.setup_undone(rec2);
    again.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &[exact]).await;
    assert_eq!(again.trashed_bytes(V2), vec![V2_BYTES.to_vec()]);
    assert_eq!(again.on_disk(ORIGINAL).as_deref(), Some(AFTER));
}

/// ts: redo when a direction file came back changed is changed: nothing moves
#[tokio::test]
async fn redo_when_direction_file_changed_moves_nothing() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    let mut record = h.setup_undone(rec);
    let edited = b"export default function EditedV3() {}\n";
    h.put(V3, edited);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &redone_keys()).await;
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
    assert_eq!(h.on_disk(V2).as_deref(), Some(V2_BYTES));
    assert_eq!(h.on_disk(V3).as_deref(), Some(edited.as_slice()));
    assert!(h.deps.in_trash.lock().unwrap().is_empty());
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: V3.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Changed,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    assert!(h.ledger.list("ws-1").is_empty());
    record.trashed.truncate(1);
    h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
}

/// ts: redo when the original changed since the undo, or a direction file is gone, changes nothing
#[tokio::test]
async fn redo_when_original_changed_or_direction_missing_changes_nothing() {
    let changed = AdoptHarness::new(AdoptOverrides::default());
    let mut rec = changed.default_adopt_record();
    rec.state = AdoptState::Undone;
    let record = changed.setup_undone(rec);
    let edited = b"export default function Edited() {}\n";
    changed.put(ORIGINAL, edited);
    changed.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &redone_keys()).await;
    assert_eq!(changed.on_disk(ORIGINAL).as_deref(), Some(edited.as_slice()));
    assert!(changed.deps.in_trash.lock().unwrap().is_empty());
    assert_eq!(
        *changed.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: ORIGINAL.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Changed,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    changed.assert_nothing_lost(&record, &[edited]);

    let gone = AdoptHarness::new(AdoptOverrides::default());
    let mut rec2 = gone.default_adopt_record();
    rec2.state = AdoptState::Undone;
    gone.setup_undone(rec2);
    fs::remove_file(gone.at(V2)).unwrap();
    gone.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &redone_keys()).await;
    assert_eq!(gone.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
    assert_eq!(gone.on_disk(V3).as_deref(), Some(V3_BYTES));
    assert!(gone.deps.in_trash.lock().unwrap().is_empty());
    assert_eq!(
        *gone.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: V2.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Changed,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
}

/// ts: redo refuses a hard-linked direction file, so its bytes can't stay at another path
#[tokio::test]
async fn redo_refuses_hard_linked_direction_file() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    let record = h.setup_undone(rec);
    fs::hard_link(h.at(V2), h.at("src/elsewhere.tsx")).unwrap();

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &redone_keys()).await;
    assert!(h.deps.in_trash.lock().unwrap().is_empty());
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: V2.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Changed,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
}

/// ts: a redo whose direction file now resolves elsewhere (a folder swapped for a link) is changed, and nothing is read or trashed through it
#[tokio::test]
async fn redo_with_swapped_symlink_folder_is_changed_and_reads_nothing() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let outside_dir = TempDir::new().unwrap();
    let outside = fs::canonicalize(outside_dir.path()).unwrap();
    let file = "app/pricing-v2/page.tsx";
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    rec.trashed = vec![AdoptTrashedFile {
        file: file.to_owned(),
        route: "/pricing-v2".to_owned(),
        bytes: V2_BYTES.to_vec(),
        mode: 0o644,
        digest: page_digest(V2_BYTES),
    }];
    rec.route_keys = vec![app_route_key(".", "/pricing-v2")];
    h.setup_undone(rec);

    fs::rename(h.at("app/pricing-v2"), h.at("app/pricing-v2-aside")).unwrap();
    fs::write(outside.join("page.tsx"), V2_BYTES).unwrap();
    symlink(&outside, h.at("app/pricing-v2")).unwrap();

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &[app_route_key(".", "/pricing-v2")]).await;
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: file.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Changed,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    assert!(h.deps.in_trash.lock().unwrap().is_empty());
    assert!(h.deps.log.lock().unwrap().iter().all(|l| !l.starts_with("read") && !l.starts_with("open")));
    assert_eq!(fs::read(outside.join("page.tsx")).unwrap(), V2_BYTES);
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
}

/// ts: a trash that fails during redo rolls back: the original gets before again, already-trashed files are written back, and failed names the file
#[tokio::test]
async fn failed_trash_during_redo_rolls_back_all_changes() {
    let h = AdoptHarness::new(AdoptOverrides { fail_trash_v3: true, ..Default::default() });
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    let record = h.setup_undone(rec);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &redone_keys()).await;
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
    assert_eq!(h.on_disk(V2).as_deref(), Some(V2_BYTES));
    assert_eq!(h.trashed_bytes(V2), vec![V2_BYTES.to_vec()]);
    assert_eq!(h.on_disk(V3).as_deref(), Some(V3_BYTES));
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: V3.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Io,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    assert!(h.ledger.list("ws-1").is_empty());
    h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
}

/// ts: a redo whose rollback can't put a file back fails with unrestored naming it, and no left
#[tokio::test]
async fn redo_rollback_unrestored_file_is_named_with_no_left() {
    let theirs = b"made at v2's path meanwhile".to_vec();
    let h = AdoptHarness::new(AdoptOverrides {
        fail_trash_v3: true,
        plant_after_trash_v2: Some(theirs.clone()),
        ..Default::default()
    });
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    let record = h.setup_undone(rec);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &redone_keys()).await;
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: V3.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Io,
            left: None,
            in_trash: None,
            unrestored: Some(vec![V2.to_owned()]),
        }]
    );
    assert_eq!(h.on_disk(V2).as_deref(), Some(theirs.as_slice()));
    assert_eq!(h.trashed_bytes(V2), vec![V2_BYTES.to_vec()]);
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
    h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
}

/// ts: a redo whose original was edited while a Trash move failed leaves the edit and names it in unrestored
#[tokio::test]
async fn redo_with_edited_original_during_trash_failure_leaves_edit_in_unrestored() {
    let edited = b"edited during the redo".to_vec();
    let h = AdoptHarness::new(AdoptOverrides { edit_original_on_trash: Some(edited.clone()), ..Default::default() });
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    let record = h.setup_undone(rec);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &redone_keys()).await;
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(edited.as_slice()));
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: V2.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Io,
            left: None,
            in_trash: None,
            unrestored: Some(vec![ORIGINAL.to_owned()]),
        }]
    );
    h.assert_nothing_lost(&record, &[edited.as_slice()]);
}

/// ts: a redo whose original write throws after its first byte restores before through the same handle, and trashes nothing
#[tokio::test]
async fn redo_partial_original_write_restores_before_through_same_handle() {
    let h = AdoptHarness::new(AdoptOverrides { fail_first_rewrite_partial: true, ..Default::default() });
    let mut rec = h.default_adopt_record();
    rec.state = AdoptState::Undone;
    let record = h.setup_undone(rec);

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(10, &[]), &[], &redone_keys()).await;
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
    assert!(h.deps.in_trash.lock().unwrap().is_empty());
    assert_eq!(
        *h.deps.outcomes.lock().unwrap(),
        vec![PageFileOutcome::Failed {
            chat_id: "chat-1".to_owned(),
            file: ORIGINAL.to_owned(),
            n: Some(2),
            failed: PageFileAction::AdoptRedo,
            reason: PageFileFailureReason::Io,
            left: None,
            in_trash: None,
            unrestored: None,
        }]
    );
    h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
}

/// ts: a refused gate on an adopt record changes no file, drops the record and says so
#[tokio::test]
async fn refused_gate_on_adopt_record_notifies_and_drops() {
    for state in [AdoptState::Adopted, AdoptState::Undone] {
        let h = AdoptHarness::new(AdoptOverrides { can_act: Some(false), ..Default::default() });
        let mut rec = h.default_adopt_record();
        rec.state = state;
        let record = if state == AdoptState::Adopted { h.setup_adopted(rec) } else { h.setup_undone(rec) };
        let doc = if state == AdoptState::Adopted { doc_at(10, &["v2-frame"]) } else { doc_at(10, &[]) };
        h.ledger.reconcile("ws-1", "chat-1", &doc, &[], &redone_keys()).await;
        assert!(h.deps.log.lock().unwrap().is_empty());
        assert_eq!(
            *h.deps.outcomes.lock().unwrap(),
            vec![PageFileOutcome::Failed {
                chat_id: "chat-1".to_owned(),
                file: ORIGINAL.to_owned(),
                n: Some(2),
                failed: if state == AdoptState::Adopted {
                    PageFileAction::AdoptUndo
                } else {
                    PageFileAction::AdoptRedo
                },
                reason: PageFileFailureReason::Io,
                left: None,
                in_trash: None,
                unrestored: None,
            }]
        );
        assert!(h.ledger.list("ws-1").is_empty());
        h.assert_nothing_lost(&record, &[BEFORE, AFTER]);
    }
}

/// ts: a save not newer than the record's revision never acts on it
#[tokio::test]
async fn save_not_newer_than_adopt_revision_never_acts() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let mut rec = h.default_adopt_record();
    rec.revision = 7;
    h.setup_adopted(rec);
    h.ledger.reconcile("ws-1", "chat-1", &doc_at(6, &["v2-frame"]), &[], &[]).await;
    h.ledger.reconcile("ws-1", "chat-1", &doc_at(7, &["v2-frame"]), &[], &[]).await;
    assert!(h.deps.log.lock().unwrap().is_empty());
    assert!(h.deps.outcomes.lock().unwrap().is_empty());
    assert!(matches!(h.ledger.list("ws-1")[0], PageLedgerRecord::Adopt(ref a) if a.state == AdoptState::Adopted));

    h.ledger.reconcile("ws-1", "chat-1", &doc_at(8, &["v2-frame"]), &[], &[]).await;
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
}

/// ts: ⌘Z ⇧⌘Z ⌘Z as three queued saves ends undone, each step acting once, with the record's revision the last save's
#[tokio::test]
async fn undo_redo_undo_queued_saves_end_undone_at_last_revision() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    h.setup_adopted(h.default_adopt_record());
    let d1 = doc_at(10, &["v2-frame", "v3-frame", "v2-phone"]);
    let d2 = doc_at(11, &[]);
    let d3 = doc_at(12, &["v2-frame", "v3-frame", "v2-phone"]);
    let rk = redone_keys();
    tokio::join!(
        h.ledger.reconcile("ws-1", "chat-1", &d1, &[], &[]),
        h.ledger.reconcile("ws-1", "chat-1", &d2, &[], &rk),
        h.ledger.reconcile("ws-1", "chat-1", &d3, &[], &[]),
    );
    let actions: Vec<PageFileAction> = h
        .deps
        .outcomes
        .lock()
        .unwrap()
        .iter()
        .map(|o| match o {
            PageFileOutcome::Done { done, .. } => *done,
            PageFileOutcome::Failed { failed, .. } => *failed,
        })
        .collect();
    assert_eq!(actions, vec![PageFileAction::AdoptUndo, PageFileAction::AdoptRedo, PageFileAction::AdoptUndo]);
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
    assert_eq!(h.on_disk(V2).as_deref(), Some(V2_BYTES));
    assert_eq!(h.on_disk(V3).as_deref(), Some(V3_BYTES));
    let kept = match &h.ledger.list("ws-1")[0] {
        PageLedgerRecord::Adopt(a) => a.clone(),
        _ => panic!("expected adopt"),
    };
    assert_eq!((kept.state, kept.revision), (AdoptState::Undone, 12));
}

/// ts: recording an adopt drops a copy or trash record that shares any of its files, and keeps one that doesn't
#[tokio::test]
async fn recording_adopt_drops_overlapping_records_and_keeps_disjoint() {
    let h = AdoptHarness::new(AdoptOverrides::default());
    let shared = PageLedgerRecord::Copy(PageCopyRecord {
        workspace_root: h.root.clone(),
        file: V3.to_owned(),
        route: "/pricing-v3".to_owned(),
        frame_id: "v3-copy".to_owned(),
        ..copy_record()
    });
    let original = PageLedgerRecord::Trash(PageTrashRecord {
        workspace_root: h.root.clone(),
        file: ORIGINAL.to_owned(),
        route: "/pricing".to_owned(),
        ..trash_record()
    });
    let other = PageLedgerRecord::Trash(PageTrashRecord { file: "src/routes/about.tsx".to_owned(), ..trash_record() });
    h.ledger.record(shared);
    h.ledger.record(original);
    h.ledger.record(other.clone());
    let adopt = PageLedgerRecord::Adopt(h.default_adopt_record());
    h.ledger.record(adopt.clone());
    assert_eq!(h.ledger.list("ws-1"), vec![other.clone(), adopt]);

    let later = PageLedgerRecord::Copy(PageCopyRecord {
        file: V2.to_owned(),
        route: "/pricing-v2".to_owned(),
        ..copy_record()
    });
    h.ledger.record(later.clone());
    assert_eq!(h.ledger.list("ws-1"), vec![other, later]);
}

/// ts: lockAll with a repeated path takes it once and finishes
#[tokio::test]
async fn lock_all_deduplicates_and_sorts_paths() {
    let locks = AsyncFileLocks::new();
    let taken = Arc::new(Mutex::new(Vec::<String>::new()));
    let taken_c = Arc::clone(&taken);
    let lock_fn: Arc<dyn Fn(String, Box<dyn FnOnce() -> BoxedLockTask<()> + Send>) -> BoxedLockTask<()> + Send + Sync> =
        Arc::new(move |file, inner| {
            taken_c.lock().unwrap().push(file.clone());
            let locks = locks.clone();
            Box::pin(async move { locks.with_lock(&file, inner).await })
        });
    let done = Arc::new(AtomicBool::new(false));
    let done_c = Arc::clone(&done);
    let paths = vec!["/w/b".to_owned(), "/w/a".to_owned(), "/w/b".to_owned(), "/w/a".to_owned()];
    tokio::time::timeout(
        Duration::from_secs(2),
        lock_all_with(
            lock_fn,
            &paths,
            Box::new(move || {
                done_c.store(true, Ordering::SeqCst);
                Box::pin(async {})
            }),
        ),
    )
    .await
    .expect("must not deadlock");
    assert!(done.load(Ordering::SeqCst));
    assert_eq!(*taken.lock().unwrap(), vec!["/w/a", "/w/b"]);
}

/// ts: two adopts sharing a file take their locks in sorted order and both finish
#[tokio::test]
async fn two_adopts_sharing_a_file_take_sorted_locks_and_both_finish() {
    let order = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let h = AdoptHarness::new(AdoptOverrides { record_lock_order: Some(Arc::clone(&order)), ..Default::default() });
    h.setup_adopted(h.default_adopt_record());
    let mut rec2 = h.default_adopt_record();
    rec2.workspace_id = "ws-2".to_owned();
    rec2.trashed = vec![rec2.trashed[1].clone()];
    rec2.route_keys = vec![app_route_key(".", "/pricing-v3")];
    h.ledger.record(PageLedgerRecord::Adopt(rec2));

    let d1 = doc_at(10, &["v2-frame"]);
    let d2 = doc_at(10, &["v3-frame"]);
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            h.ledger.reconcile("ws-1", "chat-1", &d1, &[], &[]),
            h.ledger.reconcile("ws-2", "chat-1", &d2, &[], &[]),
        );
    })
    .await
    .expect("must not deadlock");

    let recorded = order.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    for call in &recorded {
        let mut sorted = call.clone();
        sorted.sort();
        assert_eq!(call, &sorted, "each takes its files in sorted order");
    }
    let mut summary: Vec<String> = h
        .deps
        .outcomes
        .lock()
        .unwrap()
        .iter()
        .map(|o| match o {
            PageFileOutcome::Done { done: PageFileAction::AdoptUndo, .. } => "adopt-undo".to_owned(),
            PageFileOutcome::Failed {
                failed: PageFileAction::AdoptUndo,
                reason: PageFileFailureReason::Changed,
                ..
            } => "adopt-undo changed".to_owned(),
            other => format!("{other:?}"),
        })
        .collect();
    summary.sort();
    assert_eq!(summary, vec!["adopt-undo", "adopt-undo changed"]);
    assert_eq!(h.on_disk(ORIGINAL).as_deref(), Some(BEFORE));
}
