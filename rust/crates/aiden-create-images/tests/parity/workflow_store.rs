//! port-of: main/services/create-images/workflow-store.test.ts

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::{IdSource as _, RandomIds};
use aiden_create_images::ipc_types::SaveWorkflowFailure;
use aiden_create_images::schema::{WorkflowDocV1, WorkflowEdge, WorkflowNode, WorkflowNodeData};
use aiden_create_images::templates::ImageWorkflowTemplate::{self, Blank, Starter};
use aiden_create_images::workflow_store::{
    AtomicWorkflowWriter, CreateWorkflowOptions, ImageWorkflowLoadError, ImageWorkflowStore, ImageWorkflowStoreError,
    ImageWorkflowStoreOptions, LiveNodes, WorkflowJsonWriter, WorkflowSaveResult,
};
use aiden_fs::StoreError;
use aiden_fs::durable::{DurableIo, WriteJson};
use aiden_json::{Value, json};
use aiden_testkit::TempRoot;
use pretty_assertions::assert_eq;

use crate::support::{Assets, TickingClock, document_file, image_input, nano_banana, prompt, workflow_holder};

/// Flip a flag to make that kind of JSON write fail, as a full disk or a permissions error would.
#[derive(Default)]
struct Faults {
    document: AtomicBool,
    index: AtomicBool,
    /// The document is renamed into place but the directory flush after it fails.
    document_sync: AtomicBool,
}

impl Faults {
    fn set(flag: &AtomicBool, on: bool) {
        flag.store(on, Ordering::SeqCst);
    }
}

struct NoDirectorySync;

impl DurableIo for NoDirectorySync {
    fn sync_directory(&self, _: &Path) -> io::Result<()> {
        Err(io::Error::other("EIO"))
    }
}

impl WorkflowJsonWriter for Faults {
    fn write(&self, target: &Path, value: &Value, mut options: WriteJson<'_>) -> Result<(), StoreError> {
        let is_index = target.file_name().is_some_and(|name| name == "index.json");
        let failing = if is_index { &self.index } else { &self.document };
        if failing.load(Ordering::SeqCst) {
            return Err(io::Error::other("disk full").into());
        }
        if !is_index && self.document_sync.load(Ordering::SeqCst) {
            options.write.io = Some(&NoDirectorySync);
        }
        AtomicWorkflowWriter.write(target, value, options)
    }
}

struct Fixture {
    // Dropped first: closes the database before its folder goes away.
    assets: Assets,
    root: TempRoot,
    clock: Arc<TickingClock>,
    faults: Arc<Faults>,
    issues: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    fn new() -> (Self, ImageWorkflowStore) {
        let root = TempRoot::new();
        let assets = Assets::open(&root.path().join("assets"));
        let fixture = Self {
            assets,
            root,
            clock: TickingClock::starting_at(1_000),
            faults: Arc::default(),
            issues: Arc::default(),
        };
        let store = fixture.open();
        (fixture, store)
    }

    fn open(&self) -> ImageWorkflowStore {
        let folder = self.root.path().join("create-images");
        let issues = Arc::clone(&self.issues);
        let store = ImageWorkflowStore::new(ImageWorkflowStoreOptions {
            clock: Arc::clone(&self.clock) as _,
            writer: Arc::clone(&self.faults) as _,
            report_issue: Arc::new(move |message, _| issues.lock().unwrap().push(message.to_owned())),
            ..ImageWorkflowStoreOptions::new(move || folder.clone(), Arc::clone(&self.assets.0) as _)
        });
        store.initialize().unwrap();
        store
    }

    fn file(&self, id: &str) -> PathBuf {
        document_file(&self.root, id)
    }

    fn text(&self, id: &str) -> String {
        fs::read_to_string(self.file(id)).unwrap()
    }

    fn index(&self) -> PathBuf {
        self.root.path().join("create-images/index.json")
    }

    fn issues(&self) -> Vec<String> {
        self.issues.lock().unwrap().clone()
    }
}

fn create(store: &ImageWorkflowStore, template: ImageWorkflowTemplate) -> WorkflowDocV1 {
    store.create(template, CreateWorkflowOptions::default()).unwrap()
}

fn create_titled(store: &ImageWorkflowStore, template: ImageWorkflowTemplate, title: &str) -> WorkflowDocV1 {
    store.create(template, CreateWorkflowOptions { title: Some(title.to_owned()), model: None }).unwrap()
}

fn titled(doc: &WorkflowDocV1, title: &str) -> WorkflowDocV1 {
    WorkflowDocV1 { title: title.to_owned(), ..doc.clone() }
}

fn with_input(doc: &WorkflowDocV1, asset_id: &str) -> WorkflowDocV1 {
    WorkflowDocV1 { nodes: vec![image_input("in", asset_id)], edges: Vec::new(), ..doc.clone() }
}

const fn saved(revision: u64) -> WorkflowSaveResult {
    WorkflowSaveResult::Saved { revision }
}

const fn refused(reason: SaveWorkflowFailure) -> WorkflowSaveResult {
    WorkflowSaveResult::Refused { reason, issues: None }
}

#[track_caller]
fn issues_of(result: &WorkflowSaveResult) -> String {
    match result {
        WorkflowSaveResult::Refused { reason: SaveWorkflowFailure::Invalid, issues: Some(issues) } => issues.join(" "),
        other => panic!("not refused as invalid: {other:?}"),
    }
}

fn listed(store: &ImageWorkflowStore) -> Vec<String> {
    store.list().into_iter().map(|entry| entry.id).collect()
}

fn sorted<T: Ord>(values: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut values: Vec<T> = values.into_iter().collect();
    values.sort();
    values
}

/// ts: create, save and reopen round-trip through the documents and the index
#[test]
fn create_save_and_reopen_round_trip_through_the_documents_and_the_index() {
    let (fixture, store) = Fixture::new();
    let created = store.create(Starter, CreateWorkflowOptions { title: None, model: Some(nano_banana()) }).unwrap();
    let mut edited = titled(&created, "Bicycles");
    let text = WorkflowNodeData::Prompt { text: "A red bicycle at dawn".to_owned() };
    edited.nodes[0].data = text.clone();
    assert_eq!(store.save_document(&created.id, 1, &edited).unwrap(), saved(2));

    let reopened = fixture.open();
    let list = reopened.list();
    assert_eq!(list.len(), 1);
    assert_eq!((&list[0].id, list[0].title.as_str(), list[0].revision), (&created.id, "Bicycles", 2));
    let loaded = reopened.get(&created.id).unwrap().unwrap();
    assert_eq!(loaded.revision, 2);
    assert_eq!(loaded.created_at, created.created_at);
    assert!(loaded.updated_at > created.updated_at);
    assert_eq!(loaded.nodes[0].data, text);
}

/// ts: a stale base revision is a conflict and leaves the file unchanged
#[test]
fn a_stale_base_revision_is_a_conflict_and_leaves_the_file_unchanged() {
    let (fixture, store) = Fixture::new();
    let created = create(&store, Blank);
    assert_eq!(store.save_document(&created.id, 1, &titled(&created, "One")).unwrap(), saved(2));
    let before = fixture.text(&created.id);
    let second = store.save_document(&created.id, 1, &titled(&created, "Two")).unwrap();
    assert_eq!(second, refused(SaveWorkflowFailure::Conflict));
    assert_eq!(fixture.text(&created.id), before);
}

/// ts: concurrent saves from one base revision: exactly one wins
#[test]
fn concurrent_saves_from_one_base_revision_exactly_one_wins() {
    let (_fixture, store) = Fixture::new();
    let created = create(&store, Blank);
    let results = std::thread::scope(|scope| {
        let saves = ["Left", "Right"].map(|title| {
            let (store, created) = (&store, &created);
            scope.spawn(move || store.save_document(&created.id, 1, &titled(created, title)).unwrap().ok())
        });
        saves.map(|save| save.join().unwrap())
    });
    assert_eq!(sorted(results), [false, true]);
    assert_eq!(store.get(&created.id).unwrap().unwrap().revision, 2);
}

/// ts: invalid documents are rejected: unknown keys, cycles, foreign ids and missing assets
#[test]
fn invalid_documents_are_rejected_unknown_keys_cycles_foreign_ids_and_missing_assets() {
    let (fixture, store) = Fixture::new();
    let held = fixture.assets.put_png(4, 1);
    let other = fixture.assets.put_png(4, 2);
    let mut created = create(&store, Starter);
    created.nodes.push(image_input("keep", &held.asset_id));
    assert_eq!(store.save_document(&created.id, 1, &created).unwrap(), saved(2));
    let before = fixture.text(&created.id);

    let mut extra = aiden_json::to_value(&created).unwrap();
    extra.as_object_mut().unwrap().insert("extra", json!(true));
    let foreign = WorkflowDocV1 { id: "another-id".to_owned(), ..created.clone() };
    let mut looped = created.clone();
    let generate = &created.nodes[1].id;
    looped.edges.push(WorkflowEdge::new("loop", generate, "images", generate, "references"));
    // One real new asset beside a missing one: the whole save is refused, so the real one is not held either.
    let mut missing = created.clone();
    missing.nodes.push(image_input("fresh", &other.asset_id));
    missing.nodes.push(image_input("in", &"b".repeat(64)));
    let value = |doc: &WorkflowDocV1| aiden_json::to_value(doc).unwrap();
    for (label, document) in
        [("extra", extra), ("foreign", value(&foreign)), ("looped", value(&looped)), ("missing", value(&missing))]
    {
        let result = store.save(&created.id, 2, &document).unwrap();
        assert!(
            matches!(result, WorkflowSaveResult::Refused { reason: SaveWorkflowFailure::Invalid, .. }),
            "{label}: {result:?}"
        );
    }
    assert_eq!(fixture.text(&created.id), before);
    assert_eq!(store.get(&created.id).unwrap().unwrap().revision, 2);
    assert_eq!(fixture.assets.0.holders(&held.asset_id).unwrap(), [workflow_holder(&created.id)]);
    assert_eq!(fixture.assets.0.holders(&other.asset_id).unwrap(), []);
    assert_eq!(store.save_document("missing", 1, &created).unwrap(), refused(SaveWorkflowFailure::NotFound));
}

/// `doc` with a second Generate node and an edge each way between the two.
fn cyclic(doc: &WorkflowDocV1) -> WorkflowDocV1 {
    let mut doc = doc.clone();
    let first = doc.nodes[1].id.clone();
    doc.nodes.push(WorkflowNode { id: "generate-two".to_owned(), ..doc.nodes[1].clone() });
    doc.edges.push(WorkflowEdge::new("forward", &first, "images", "generate-two", "references"));
    doc.edges.push(WorkflowEdge::new("back", "generate-two", "images", &first, "references"));
    doc
}

fn dangling(doc: &WorkflowDocV1) -> WorkflowDocV1 {
    let mut doc = doc.clone();
    doc.edges.push(WorkflowEdge::new("ghost", doc.nodes[1].id.clone(), "images", "nowhere", "references"));
    doc
}

/// ts: a save with a dangling edge or a two-node cycle is refused with readable issues
#[test]
fn a_save_with_a_dangling_edge_or_a_two_node_cycle_is_refused_with_readable_issues() {
    let (_fixture, store) = Fixture::new();
    let created = create(&store, Starter);
    let result = store.save_document(&created.id, 1, &dangling(&created)).unwrap();
    assert!(issues_of(&result).contains("no longer exists"));
    let result = store.save_document(&created.id, 1, &cyclic(&created)).unwrap();
    assert!(issues_of(&result).contains("Cycles"));
    assert_eq!(store.get(&created.id).unwrap().unwrap().revision, 1);
}

/// ts: Image Input assets are held by their workflow and released on delete
#[test]
fn image_input_assets_are_held_by_their_workflow_and_released_on_delete() {
    let (fixture, store) = Fixture::new();
    let asset = fixture.assets.put_png(4, 1).asset_id;
    let created = create(&store, Blank);
    assert!(store.save_document(&created.id, 1, &with_input(&created, &asset)).unwrap().ok());
    assert_eq!(fixture.assets.0.holders(&asset).unwrap(), [workflow_holder(&created.id)]);

    let copy = store.duplicate(&created.id).unwrap().unwrap();
    assert_ne!(copy.id, created.id);
    assert_eq!(copy.revision, 1);
    assert_eq!(fixture.assets.holder_ids(&asset), sorted([created.id.clone(), copy.id.clone()]));

    assert!(store.delete(&created.id).unwrap());
    assert_eq!(fixture.assets.0.holders(&asset).unwrap(), [workflow_holder(&copy.id)]);
    assert_eq!(store.get(&created.id).unwrap(), None);
    assert_eq!(listed(&store), [copy.id]);
}

/// ts: rename bumps the revision and a missing or corrupt index is rebuilt from the documents
#[test]
fn rename_bumps_the_revision_and_a_missing_or_corrupt_index_is_rebuilt_from_the_documents() {
    let (fixture, store) = Fixture::new();
    let first = create_titled(&store, Blank, "First");
    let second = create(&store, Starter);
    assert_eq!(store.rename(&first.id, "Renamed").unwrap(), saved(2));
    assert!(!store.rename(&first.id, "   ").unwrap().ok());

    fs::write(fixture.index(), "{not json").unwrap();
    let titles = sorted(fixture.open().list().into_iter().map(|entry| (entry.id, entry.title)));
    assert_eq!(titles, sorted([(first.id, "Renamed".to_owned()), (second.id, second.title)]));
    fs::remove_file(fixture.index()).unwrap();
    assert_eq!(fixture.open().list().len(), 2);
}

/// ts: an index that disagrees with the directory is rebuilt
#[test]
fn an_index_that_disagrees_with_the_directory_is_rebuilt() {
    let (fixture, store) = Fixture::new();
    let kept = create_titled(&store, Blank, "Kept");
    let removed = create_titled(&store, Blank, "Removed by hand");
    fs::remove_file(fixture.file(&removed.id)).unwrap();
    assert_eq!(listed(&fixture.open()), [kept.id]);
}

#[track_caller]
fn load_refusal<T: std::fmt::Debug>(result: Result<T, ImageWorkflowStoreError>) -> ImageWorkflowLoadError {
    match result {
        Err(ImageWorkflowStoreError::Load(error)) => error,
        other => panic!("not a load refusal: {other:?}"),
    }
}

/// ts: a hand-edited cycle or dangling edge refuses to open, and the other workflows still list and open
#[test]
fn a_hand_edited_cycle_or_dangling_edge_refuses_to_open_and_the_other_workflows_still_list_and_open() {
    let (fixture, store) = Fixture::new();
    let good = create_titled(&store, Starter, "Good");
    let cycle = create_titled(&store, Starter, "Cyclic");
    let ghost = create_titled(&store, Starter, "Dangling");
    let unreadable = create_titled(&store, Blank, "Unreadable");
    let edit = |id: &str, change: fn(&WorkflowDocV1) -> WorkflowDocV1| {
        let doc: WorkflowDocV1 = aiden_json::from_value(aiden_json::parse(&fixture.text(id)).unwrap()).unwrap();
        fs::write(fixture.file(id), aiden_json::to_string(&aiden_json::to_value(&change(&doc)).unwrap())).unwrap();
    };
    edit(&cycle.id, cyclic);
    edit(&ghost.id, dangling);
    fs::write(fixture.file(&unreadable.id), "{ this is not json").unwrap();

    // The cached index is only a cache: with it gone, every well-formed document is re-read.
    fs::remove_file(fixture.index()).unwrap();
    let before = fixture.issues().len();
    let reopened = fixture.open();
    // The unreadable file is reported by count, never by its contents.
    assert_eq!(fixture.issues()[before..], ["1 image workflow file could not be read and was left in place."]);
    assert_eq!(reopened.unreadable_ids().into_iter().collect::<Vec<_>>(), [unreadable.id.as_str()]);
    assert_eq!(
        reopened.node_ids(&unreadable.id),
        Some(LiveNodes::All),
        "retention must keep everything of a file kept for repair"
    );
    let ids = listed(&reopened);
    assert!(ids.contains(&good.id));
    assert!(!ids.contains(&unreadable.id), "an unparseable file is left on disk but not indexed");
    assert_eq!(fixture.text(&unreadable.id), "{ this is not json");
    assert_eq!(reopened.get(&good.id).unwrap().unwrap().title, "Good");

    let cycle_refusal = load_refusal(reopened.get(&cycle.id)).to_string();
    assert!(cycle_refusal.contains("can't be opened") && cycle_refusal.contains("Cycles"), "{cycle_refusal}");
    let ghost_refusal = load_refusal(reopened.get(&ghost.id));
    assert!(ghost_refusal.to_string().contains("can't be opened"));
    let dangles = "This connection points at a node that no longer exists.".to_owned();
    assert_eq!(ghost_refusal.issues, std::slice::from_ref(&dangles));

    // Nothing else republishes a broken document either, and nothing repaired it on disk.
    let rename = reopened.rename(&ghost.id, "Renamed").unwrap();
    assert_eq!(
        rename,
        WorkflowSaveResult::Refused { reason: SaveWorkflowFailure::Invalid, issues: Some(vec![dangles]) }
    );
    load_refusal(reopened.duplicate(&cycle.id));
    assert!(fixture.text(&ghost.id).contains("\"ghost\""));
    assert_eq!(reopened.list().into_iter().find(|entry| entry.id == ghost.id).unwrap().title, "Dangling");
}

/// ts: a failed document write leaves the old document and every hold it needs in place
#[test]
fn a_failed_document_write_leaves_the_old_document_and_every_hold_it_needs_in_place() {
    let (fixture, store) = Fixture::new();
    let removed = fixture.assets.put_png(4, 1).asset_id;
    let added = fixture.assets.put_png(4, 2).asset_id;
    let created = create(&store, Blank);
    assert!(store.save_document(&created.id, 1, &with_input(&created, &removed)).unwrap().ok());
    let holder = workflow_holder(&created.id);
    let before = fixture.text(&created.id);

    Faults::set(&fixture.faults.document, true);
    let failed = store.save_document(&created.id, 2, &with_input(&created, &added)).unwrap_err();
    assert!(failed.to_string().contains("disk full"), "{failed}");
    Faults::set(&fixture.faults.document, false);

    // The persisted document still references the removed asset, so it must still be held.
    assert_eq!(fixture.text(&created.id), before);
    assert_eq!(fixture.assets.0.holders(&removed).unwrap(), std::slice::from_ref(&holder));

    // A later successful save settles membership to exactly what the document references.
    assert_eq!(store.save_document(&created.id, 2, &with_input(&created, &added)).unwrap(), saved(3));
    assert_eq!(fixture.assets.0.holders(&removed).unwrap(), []);
    assert_eq!(fixture.assets.0.holders(&added).unwrap(), [holder]);
}

/// ts: the index is a cache: a failed index write neither fails a save nor desyncs the list
#[test]
fn the_index_is_a_cache_a_failed_index_write_neither_fails_a_save_nor_desyncs_the_list() {
    let (fixture, store) = Fixture::new();
    let created = create(&store, Blank);
    Faults::set(&fixture.faults.index, true);
    assert_eq!(store.save_document(&created.id, 1, &titled(&created, "Saved anyway")).unwrap(), saved(2));
    assert_eq!(store.rename(&created.id, "Renamed anyway").unwrap(), saved(3));
    let current = |store: &ImageWorkflowStore| {
        store.list().into_iter().map(|entry| (entry.title, entry.revision)).collect::<Vec<_>>()
    };
    assert_eq!(current(&store), [("Renamed anyway".to_owned(), 3)]);
    assert!(fixture.issues().len() >= 2, "each failed index write is reported");
    Faults::set(&fixture.faults.index, false);
    let reopened = fixture.open();
    assert_eq!(reopened.get(&created.id).unwrap().unwrap().revision, 3);
    // The stale index.json on disk lists the same ids: the summaries must still come from the documents.
    assert_eq!(current(&reopened), [("Renamed anyway".to_owned(), 3)]);
}

/// ts: a document published before its directory flush fails counts as written: the copy keeps its holds and the list is current
#[test]
fn a_document_published_before_its_directory_flush_fails_counts_as_written() {
    let (fixture, store) = Fixture::new();
    let asset = fixture.assets.put_png(4, 1).asset_id;
    let created = create(&store, Blank);
    let with_image = with_input(&created, &asset);
    assert!(store.save_document(&created.id, 1, &with_image).unwrap().ok());

    Faults::set(&fixture.faults.document_sync, true);
    let copy = store.duplicate(&created.id).unwrap().expect("the duplicate is reported: its file is complete on disk");
    assert_eq!(
        fixture.assets.holder_ids(&asset),
        sorted([created.id.clone(), copy.id.clone()]),
        "the copy keeps the holds on the image it shows"
    );
    // A save whose document landed is a save: the list reflects it at once, and the next save from
    // the new revision is not told it conflicts with itself.
    assert_eq!(store.save_document(&created.id, 2, &titled(&with_image, "Landed")).unwrap(), saved(3));
    assert_eq!(store.list().into_iter().find(|entry| entry.id == created.id).unwrap().revision, 3);
    assert!(!fixture.issues().is_empty(), "the missed flush is reported");
    Faults::set(&fixture.faults.document_sync, false);
    assert_eq!(store.save_document(&created.id, 3, &titled(&with_image, "Again")).unwrap(), saved(4));

    let reopened = fixture.open();
    assert_eq!(sorted(listed(&reopened)), sorted([created.id, copy.id.clone()]));
    assert_eq!(reopened.get(&copy.id).unwrap().unwrap().nodes, with_image.nodes);
}

/// ts: delete releases the workflow's holds even if the index cannot be rewritten, and leaves unindexed files alone
#[test]
fn delete_releases_the_workflow_s_holds_even_if_the_index_cannot_be_rewritten() {
    let (fixture, store) = Fixture::new();
    let asset = fixture.assets.put_png(4, 1).asset_id;
    let created = create(&store, Blank);
    assert!(store.save_document(&created.id, 1, &with_input(&created, &asset)).unwrap().ok());

    Faults::set(&fixture.faults.index, true);
    assert!(store.delete(&created.id).unwrap());
    Faults::set(&fixture.faults.index, false);
    assert_eq!(fixture.assets.0.holders(&asset).unwrap(), []);
    assert_eq!(store.get(&created.id).unwrap(), None);
    assert_eq!(store.list(), []);

    let unreadable = create(&store, Blank);
    fs::write(fixture.file(&unreadable.id), "{ not json").unwrap();
    fs::remove_file(fixture.index()).unwrap();
    let reopened = fixture.open();
    assert_eq!(reopened.list(), [], "the unparseable file is not indexed");
    // Delete acts only on indexed workflows; the unparseable file stays for a person to repair.
    assert!(!reopened.delete(&unreadable.id).unwrap());
    assert_eq!(fixture.text(&unreadable.id), "{ not json");
    assert!(!reopened.delete("../escape").unwrap());
}

/// ts: an id differing only in case never deletes another workflow's file
#[test]
fn an_id_differing_only_in_case_never_deletes_another_workflow_s_file() {
    let (fixture, store) = Fixture::new();
    let created = create_titled(&store, Blank, "Keep me");
    let upper = created.id.to_uppercase();
    assert_ne!(upper, created.id, "a random id has a letter");
    assert!(!store.delete(&upper).unwrap());
    let stored = aiden_json::parse(&fixture.text(&created.id)).unwrap();
    assert_eq!(stored.get("title").unwrap().as_str(), Some("Keep me"));
    assert_eq!(listed(&store), [created.id]);
}

/// ts: a duplicate's title is cut on a character boundary, never inside an emoji
#[test]
fn a_duplicate_s_title_is_cut_on_a_character_boundary_never_inside_an_emoji() {
    let (_fixture, store) = Fixture::new();
    // 114 letters then a two-unit emoji: a plain 115-unit slice would keep half of the emoji.
    let created = create_titled(&store, Blank, &format!("{}\u{1F600}", "a".repeat(114)));
    let copy = store.duplicate(&created.id).unwrap().unwrap();
    assert_eq!(copy.title, format!("{} copy", "a".repeat(114)));
    assert_eq!(store.get(&copy.id).unwrap().unwrap().title, copy.title);
}

/// ts: staging files left by a crash are swept on open; other files are left alone
#[test]
fn staging_files_left_by_a_crash_are_swept_on_open_other_files_are_left_alone() {
    let (fixture, store) = Fixture::new();
    let created = create(&store, Blank);
    let uuid = RandomIds.uuid();
    let workflows = fixture.root.path().join("create-images/workflows");
    let staged_document = workflows.join(format!(".{}.json.{uuid}.tmp", created.id));
    let staged_index = fixture.root.path().join(format!("create-images/.index.json.{uuid}.tmp"));
    let unrelated = workflows.join(".notes.txt");
    for file in [&staged_document, &staged_index, &unrelated] {
        fs::write(file, "partial").unwrap();
    }
    let reopened = fixture.open();
    assert!(!staged_document.exists());
    assert!(!staged_index.exists());
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "partial");
    assert!(!fixture.text(&created.id).is_empty());
    assert_eq!(listed(&reopened), [created.id]);
}

/// ts: node ids follow the stored document through save, reopen and delete
#[test]
fn node_ids_follow_the_stored_document_through_save_reopen_and_delete() {
    let (fixture, store) = Fixture::new();
    let created = create(&store, Blank);
    let nodes = |ids: &[&str]| Some(LiveNodes::Only(Arc::new(ids.iter().map(|id| (*id).to_owned()).collect())));
    assert_eq!(store.node_ids(&created.id), nodes(&[]));
    let edited = WorkflowDocV1 { nodes: vec![prompt("p1", "")], ..created.clone() };
    assert!(store.save_document(&created.id, 1, &edited).unwrap().ok());
    assert_eq!(store.node_ids(&created.id), nodes(&["p1"]));
    let reopened = fixture.open();
    assert_eq!(reopened.node_ids(&created.id), nodes(&["p1"]));
    assert!(reopened.delete(&created.id).unwrap());
    assert_eq!(reopened.node_ids(&created.id), None);
}

/// ts: imageInputAssets lists each workflow's distinct Image Input assets and skips workflows without any
#[test]
fn image_input_assets_lists_each_workflow_s_distinct_image_input_assets() {
    let (fixture, store) = Fixture::new();
    let first = fixture.assets.put_png(4, 11).asset_id;
    let second = fixture.assets.put_png(4, 12).asset_id;
    let mut with_images = create(&store, Blank);
    with_images.nodes = vec![image_input("a", &first), image_input("b", &first), image_input("c", &second)];
    assert_eq!(store.save_document(&with_images.id, 1, &with_images).unwrap(), saved(2));
    create(&store, Blank);
    assert_eq!(store.image_input_assets().into_iter().collect::<Vec<_>>(), [(with_images.id, sorted([first, second]))]);
}

/// ts: imageInputAssets answers from what the store wrote, without re-reading every file
#[test]
fn image_input_assets_answers_from_what_the_store_wrote_without_re_reading_every_file() {
    let (fixture, store) = Fixture::new();
    let asset = fixture.assets.put_png(4, 13).asset_id;
    let created = create(&store, Blank);
    assert!(store.save_document(&created.id, 1, &with_input(&created, &asset)).unwrap().ok());
    // A file damaged behind the store's back is not re-parsed by a list.
    fs::write(fixture.file(&created.id), "{ damaged").unwrap();
    assert_eq!(store.image_input_assets().into_iter().collect::<Vec<_>>(), [(created.id, vec![asset])]);
}
