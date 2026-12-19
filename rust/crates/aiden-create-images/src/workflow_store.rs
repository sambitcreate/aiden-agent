//! Port of `main/services/create-images/workflow-store.ts`: one JSON file per workflow. The index
//! is a rebuildable cache of their summaries.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::{StoreError, WriteAtomic, WriteJson, write_json_atomic};
use aiden_json::Value;
use aiden_studio::{StudioAssetErrorCode, StudioAssetStoreError};

use crate::assets::{ImageAssets, ReportIssue, workflow_holder};
use crate::ipc_types::{SaveWorkflowFailure, SaveWorkflowResponse};
use crate::ports::{WorkflowGraphOptions, image_node_definition, validate_workflow_graph};
use crate::schema::{
    IMAGE_WORKFLOW_LIMITS, ImageModelRef, ImageNodeType, WorkflowDocV1, WorkflowNodeData, WorkflowSummary,
    is_image_workflow_id,
};
use crate::templates::{ImageWorkflowTemplate, TemplateInput, workflow_from_template};
use crate::workflow_schema::parse_workflow_doc_v1;

/// `ImageWorkflowLoadError`: a stored document that is well-formed but whose graph is invalid (a
/// cycle, a dangling edge, a bad port connection), for example after a hand edit. The store refuses
/// to open it and never repairs it; the file stays untouched.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("This workflow can't be opened because its connections are invalid. {}", issues.join(" "))]
pub struct ImageWorkflowLoadError {
    /// The workflow.
    pub workflow_id: String,
    /// Distinct graph problems in reading order.
    pub issues: Vec<String>,
}

/// What a workflow store operation fails with.
#[derive(Debug, thiserror::Error)]
pub enum ImageWorkflowStoreError {
    /// The document's graph is invalid.
    #[error(transparent)]
    Load(#[from] ImageWorkflowLoadError),
    /// A durable write failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Another file operation failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The studio asset store failed.
    #[error(transparent)]
    Assets(#[from] StudioAssetStoreError),
    /// Anything else, with its user-facing text.
    #[error("{0}")]
    Other(String),
}

type StoreResult<T> = Result<T, ImageWorkflowStoreError>;

/// `WorkflowSaveResult`.
pub type WorkflowSaveResult = SaveWorkflowResponse;

/// The atomic JSON writer, and the seam write failures are injected through.
pub trait WorkflowJsonWriter: Send + Sync {
    /// Publishes `value` at `target` with `options`.
    fn write(&self, target: &Path, value: &Value, options: WriteJson<'_>) -> Result<(), StoreError>;
}

/// `writeJsonAtomic`.
#[derive(Debug, Clone, Copy, Default)]
pub struct AtomicWorkflowWriter;

impl WorkflowJsonWriter for AtomicWorkflowWriter {
    fn write(&self, target: &Path, value: &Value, options: WriteJson<'_>) -> Result<(), StoreError> {
        write_json_atomic(target, value, options)
    }
}

/// `ImageWorkflowStoreOptions`.
pub struct ImageWorkflowStoreOptions {
    /// The `create-images` folder, resolved by `initialize`.
    pub root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Holds each workflow's Image Input assets.
    pub assets: Arc<dyn ImageAssets>,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// Makes workflow, node and edge ids.
    pub ids: Arc<dyn IdSource>,
    /// Writes the JSON files.
    pub writer: Arc<dyn WorkflowJsonWriter>,
    /// Receives non-fatal failures (a cache write that did not land).
    pub report_issue: ReportIssue,
}

impl ImageWorkflowStoreOptions {
    /// Production defaults around `root` and `assets`.
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static, assets: Arc<dyn ImageAssets>) -> Self {
        Self {
            root: Arc::new(root),
            assets,
            clock: Arc::new(SystemClock::new()),
            ids: Arc::new(RandomIds),
            writer: Arc::new(AtomicWorkflowWriter),
            report_issue: Arc::new(|_, _| {}),
        }
    }
}

/// The options of `create`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateWorkflowOptions {
    /// A title other than the template's.
    pub title: Option<String>,
    /// The Generate node's model.
    pub model: Option<ImageModelRef>,
}

/// The nodes retention must consider live in one workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveNodes {
    /// The file exists but cannot be read: it is kept for repair, so nothing of it may be pruned.
    All,
    /// The stored document's nodes.
    Only(Arc<HashSet<String>>),
}

/// What the store remembers of each indexed document, so hot reads never re-parse files.
#[derive(Debug)]
struct DocumentFacts {
    node_ids: Arc<HashSet<String>>,
    image_inputs: Vec<String>,
    /// Generate node id to its title as the editor shows it (the node type's name when untitled).
    generate_titles: HashMap<String, String>,
}

fn image_input_assets(doc: &WorkflowDocV1) -> Vec<String> {
    doc.nodes
        .iter()
        .filter_map(|node| match &node.data {
            WorkflowNodeData::ImageInput { asset_id, .. } => asset_id.clone(),
            _ => None,
        })
        .collect()
}

fn facts_of(doc: &WorkflowDocV1) -> DocumentFacts {
    let generate_titles = doc
        .nodes
        .iter()
        .filter(|node| node.node_type() == ImageNodeType::GenerateImage)
        .map(|node| {
            let title = node
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .unwrap_or(image_node_definition(ImageNodeType::GenerateImage).title);
            (node.id.clone(), title.to_owned())
        })
        .collect();
    DocumentFacts {
        node_ids: Arc::new(doc.nodes.iter().map(|node| node.id.clone()).collect()),
        image_inputs: image_input_assets(doc).into_iter().collect::<BTreeSet<_>>().into_iter().collect(),
        generate_titles,
    }
}

fn summary(doc: &WorkflowDocV1) -> WorkflowSummary {
    WorkflowSummary { id: doc.id.clone(), title: doc.title.clone(), revision: doc.revision, updated_at: doc.updated_at }
}

/// Whether `name` is `<prefix>.<uuid>.tmp`, a `write_json_atomic` staging name, with a prefix `accepts`.
fn is_staged(name: &str, accepts: impl Fn(&str) -> bool) -> bool {
    let Some((prefix, id)) = name.strip_suffix(".tmp").and_then(|stem| stem.rsplit_once('.')) else { return false };
    let groups: Vec<&str> = id.split('-').collect();
    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups.iter().all(|group| group.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        && accepts(prefix)
}

enum LoadedDocument {
    Ok(Box<WorkflowDocV1>),
    Missing,
    Unreadable,
}

/// Distinct graph problems in reading order; a document with many bad edges repeats the same sentence.
fn graph_problems(doc: &WorkflowDocV1) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    for issue in validate_workflow_graph(doc, &WorkflowGraphOptions::default()) {
        if !problems.contains(&issue.message) {
            problems.push(issue.message);
        }
    }
    problems
}

#[derive(Default)]
struct Library {
    root: PathBuf,
    /// In insertion order, as the TypeScript map lists workflows of one `updatedAt`.
    index: Vec<WorkflowSummary>,
    facts: BTreeMap<String, DocumentFacts>,
    /// Files that exist but cannot be parsed: left in place, never listed, their holds left alone.
    unreadable: BTreeSet<String>,
}

impl Library {
    fn remember(&mut self, doc: &WorkflowDocV1) {
        match self.index.iter_mut().find(|entry| entry.id == doc.id) {
            Some(entry) => *entry = summary(doc),
            None => self.index.push(summary(doc)),
        }
        self.facts.insert(doc.id.clone(), facts_of(doc));
        self.unreadable.remove(&doc.id);
    }

    fn list(&self) -> Vec<WorkflowSummary> {
        let mut listed = self.index.clone();
        listed.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
        listed
    }
}

fn invalid(issues: Vec<String>) -> WorkflowSaveResult {
    WorkflowSaveResult::Refused { reason: SaveWorkflowFailure::Invalid, issues: Some(issues) }
}

const fn refused(reason: SaveWorkflowFailure) -> WorkflowSaveResult {
    WorkflowSaveResult::Refused { reason, issues: None }
}

const ASSET_GONE: &str = "An image in this workflow is no longer available.";
const JSON_FILE: WriteAtomic<'static> = WriteAtomic {
    mode: Some(0o600),
    exclusive: false,
    no_fsync: false,
    mkdir_mode: Some(0o700),
    before_publish: None,
    assert_current: None,
    io: None,
    ids: None,
};

/// `ImageWorkflowStore`. Blocking: call it off the async threads.
pub struct ImageWorkflowStore {
    options: ImageWorkflowStoreOptions,
    library: Mutex<Library>,
    /// One write at a time, so a revision check and the write it allows are one step.
    writes: Mutex<()>,
}

impl ImageWorkflowStore {
    /// A store that must be initialized before use.
    pub fn new(options: ImageWorkflowStoreOptions) -> Self {
        Self { options, library: Mutex::default(), writes: Mutex::default() }
    }

    fn library(&self) -> MutexGuard<'_, Library> {
        self.library.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn writing(&self) -> MutexGuard<'_, ()> {
        self.writes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads every document. The summaries always come from the documents: a cached `index.json`
    /// can be stale when its write failed after a document landed, and the file names alone cannot
    /// tell. Every well-formed document is indexed, graph-invalid ones included, so a broken
    /// workflow stays visible and deletable; opening it is what is refused.
    pub fn initialize(&self) -> StoreResult<()> {
        let _writing = self.writing();
        let root = (self.options.root)();
        let workflows = root.join("workflows");
        *self.library() = Library { root: root.clone(), ..Library::default() };
        create_private_directory(&workflows)?;
        let names = file_names(&workflows)?;
        // Nothing writes before initialize finishes, so any staging file left here is from a crash.
        self.sweep_staged(&workflows, &names, |prefix| {
            prefix.len() > "..json".len() && prefix.starts_with('.') && prefix.ends_with(".json")
        });
        self.sweep_staged(&root, &file_names(&root)?, |prefix| prefix == ".index.json");
        let mut library = Library { root, ..Library::default() };
        for id in names.iter().filter_map(|name| name.strip_suffix(".json")).filter(|id| is_image_workflow_id(id)) {
            match self.load_document(id)? {
                LoadedDocument::Ok(doc) => library.remember(&doc),
                LoadedDocument::Unreadable => {
                    library.unreadable.insert(id.to_owned());
                }
                LoadedDocument::Missing => {}
            }
        }
        let count = library.unreadable.len();
        if count > 0 {
            // Ids only: a parse error message can quote the file's contents, which include prompts.
            let (files, were) = if count == 1 { ("file", "was") } else { ("files", "were") };
            (self.options.report_issue)(
                &format!("{count} image workflow {files} could not be read and {were} left in place."),
                &library.unreadable.iter().cloned().collect::<Vec<_>>().join(", "),
            );
        }
        *self.library() = library;
        let matches = self.read_index().is_some_and(|cached| {
            let library = self.library();
            cached.len() == library.index.len() && cached.iter().all(|entry| library.index.contains(entry))
        });
        if !matches {
            self.write_index();
        }
        Ok(())
    }

    /// Every indexed workflow, newest first.
    pub fn list(&self) -> Vec<WorkflowSummary> {
        self.library().list()
    }

    /// `imageInputAssets`: distinct Image Input assets per workflow, from memory kept in step with
    /// every write. A workflow whose graph is invalid still counts, because its images are still
    /// held; an unreadable file does not.
    pub fn image_input_assets(&self) -> BTreeMap<String, Vec<String>> {
        self.library()
            .facts
            .iter()
            .filter(|(_, facts)| !facts.image_inputs.is_empty())
            .map(|(id, facts)| (id.clone(), facts.image_inputs.clone()))
            .collect()
    }

    /// `nodeIds`: the nodes the stored document has now, or `None` once the workflow is gone.
    pub fn node_ids(&self, workflow_id: &str) -> Option<LiveNodes> {
        let library = self.library();
        if library.unreadable.contains(workflow_id) {
            return Some(LiveNodes::All);
        }
        library.facts.get(workflow_id).map(|facts| LiveNodes::Only(Arc::clone(&facts.node_ids)))
    }

    /// `generateNodeTitle`: a Generate node's current title, or `None` when the workflow or node no
    /// longer exists. From memory.
    pub fn generate_node_title(&self, workflow_id: &str, node_id: &str) -> Option<String> {
        self.library().facts.get(workflow_id)?.generate_titles.get(node_id).cloned()
    }

    /// `unreadableIds`: ids whose file exists but cannot be parsed. Their holds are kept, in case
    /// the file is repaired.
    pub fn unreadable_ids(&self) -> BTreeSet<String> {
        self.library().unreadable.clone()
    }

    /// Creates a workflow from a template.
    pub fn create(
        &self,
        template: ImageWorkflowTemplate,
        options: CreateWorkflowOptions,
    ) -> StoreResult<WorkflowDocV1> {
        let doc = workflow_from_template(TemplateInput {
            template,
            workflow_id: self.options.ids.uuid(),
            now: self.options.clock.now_ms(),
            next_id: &mut || self.options.ids.uuid(),
            title: options.title,
            model: options.model,
        });
        let parsed = parse_workflow_doc_v1(&document_value(&doc)?)
            .ok()
            .filter(|doc| graph_problems(doc).is_empty())
            .ok_or_else(|| ImageWorkflowStoreError::Other("The workflow template is invalid.".to_owned()))?;
        let _writing = self.writing();
        self.publish(&parsed)?;
        Ok(parsed)
    }

    /// `None` when no readable document has this id; [`ImageWorkflowLoadError`] when the document
    /// parses but its graph is invalid.
    pub fn get(&self, workflow_id: &str) -> StoreResult<Option<WorkflowDocV1>> {
        let Some(doc) = self.read_document(workflow_id)? else { return Ok(None) };
        let issues = graph_problems(&doc);
        if issues.is_empty() {
            return Ok(Some(doc));
        }
        Err(ImageWorkflowLoadError { workflow_id: workflow_id.to_owned(), issues }.into())
    }

    /// Saves an untrusted document over `base_revision`.
    pub fn save(&self, workflow_id: &str, base_revision: u64, document: &Value) -> StoreResult<WorkflowSaveResult> {
        let _writing = self.writing();
        // Only the stored revision and creation time matter here; the incoming document is what
        // gets validated, so a broken file can be replaced by a valid one.
        let Some(current) = self.read_document(workflow_id)? else {
            return Ok(refused(SaveWorkflowFailure::NotFound));
        };
        if current.revision != base_revision {
            return Ok(refused(SaveWorkflowFailure::Conflict));
        }
        let parsed = match parse_workflow_doc_v1(document) {
            Ok(parsed) => parsed,
            Err(issues) => return Ok(invalid(issues)),
        };
        if parsed.id != workflow_id {
            return Ok(invalid(vec!["The document belongs to another workflow.".to_owned()]));
        }
        let next = WorkflowDocV1 {
            revision: base_revision + 1,
            created_at: current.created_at,
            updated_at: self.options.clock.now_ms().max(current.updated_at + 1),
            ..parsed
        };
        let problems = graph_problems(&next);
        if !problems.is_empty() {
            return Ok(invalid(problems));
        }
        // Crash-safe order: add holds for the new document's assets (a missing asset refuses here,
        // before any write), commit the document, and only then shrink membership to exact. A failed
        // or interrupted write therefore never leaves the still-persisted old document referencing
        // an unheld asset.
        if !self.retain_assets(&next)? {
            return Ok(invalid(vec![ASSET_GONE.to_owned()]));
        }
        self.publish(&next)?;
        self.settle_holds(&next);
        Ok(WorkflowSaveResult::Saved { revision: next.revision })
    }

    /// [`Self::save`] for a document already in its type.
    pub fn save_document(
        &self,
        workflow_id: &str,
        base_revision: u64,
        document: &WorkflowDocV1,
    ) -> StoreResult<WorkflowSaveResult> {
        self.save(workflow_id, base_revision, &document_value(document)?)
    }

    /// Renames a workflow, as a new revision.
    pub fn rename(&self, workflow_id: &str, title: &str) -> StoreResult<WorkflowSaveResult> {
        let _writing = self.writing();
        let current = match self.get(workflow_id) {
            Ok(Some(current)) => current,
            Ok(None) => return Ok(refused(SaveWorkflowFailure::NotFound)),
            Err(ImageWorkflowStoreError::Load(error)) => return Ok(invalid(error.issues)),
            Err(error) => return Err(error),
        };
        let next = WorkflowDocV1 {
            title: title.to_owned(),
            revision: current.revision + 1,
            updated_at: self.options.clock.now_ms().max(current.updated_at + 1),
            ..current
        };
        match parse_workflow_doc_v1(&document_value(&next)?) {
            Ok(parsed) => {
                self.publish(&parsed)?;
                Ok(WorkflowSaveResult::Saved { revision: parsed.revision })
            }
            Err(issues) => Ok(invalid(issues)),
        }
    }

    /// Copies a workflow, holding its images for the copy too.
    pub fn duplicate(&self, workflow_id: &str) -> StoreResult<Option<WorkflowDocV1>> {
        const SUFFIX: &str = " copy";
        let Some(source) = self.get(workflow_id)? else { return Ok(None) };
        let now = self.options.clock.now_ms();
        let kept = aiden_core::utf16_prefix(&source.title, IMAGE_WORKFLOW_LIMITS.max_title_length - SUFFIX.len());
        let copy = WorkflowDocV1 {
            id: self.options.ids.uuid(),
            title: format!("{kept}{SUFFIX}"),
            revision: 1,
            created_at: now,
            updated_at: now,
            ..source
        };
        let _writing = self.writing();
        if !self.retain_assets(&copy)? {
            return Err(ImageWorkflowStoreError::Other(ASSET_GONE.to_owned()));
        }
        if let Err(error) = self.publish(&copy) {
            self.options.assets.release_all_for_holder(&workflow_holder(&copy.id))?;
            return Err(error);
        }
        Ok(Some(copy))
    }

    /// Deletes an indexed workflow and its holds. Only indexed ids: callers' busy checks are keyed
    /// by the exact id, and on a case-insensitive volume a near-miss id could otherwise name
    /// another workflow's file.
    pub fn delete(&self, workflow_id: &str) -> StoreResult<bool> {
        let _writing = self.writing();
        if !self.library().index.iter().any(|entry| entry.id == workflow_id) {
            return Ok(false);
        }
        remove_file(&self.file(workflow_id))?;
        {
            let mut library = self.library();
            library.index.retain(|entry| entry.id != workflow_id);
            library.facts.remove(workflow_id);
        }
        self.write_index();
        self.options.assets.release_all_for_holder(&workflow_holder(workflow_id))?;
        Ok(true)
    }

    /// Additive holds. False when an asset is gone, before anything is written.
    fn retain_assets(&self, doc: &WorkflowDocV1) -> StoreResult<bool> {
        match self.options.assets.retain(&workflow_holder(&doc.id), &image_input_assets(doc)) {
            Ok(()) => Ok(true),
            Err(error) if error.code() == Some(StudioAssetErrorCode::NotFound) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// After the document is committed: drop holds the document no longer references.
    fn settle_holds(&self, doc: &WorkflowDocV1) {
        if let Err(error) = self.options.assets.replace_holder(&workflow_holder(&doc.id), &image_input_assets(doc)) {
            // Holds are a superset until the next save; the committed document is not undone.
            self.report(&format!("Could not trim image holds for workflow {}.", doc.id), &error);
        }
    }

    /// The document write is the commit point; the index is only a cache of it.
    fn publish(&self, doc: &WorkflowDocV1) -> StoreResult<()> {
        let options = WriteJson { write: JSON_FILE, ..WriteJson::default() };
        if let Err(error) = self.options.writer.write(&self.file(&doc.id), &document_value(doc)?, options) {
            // The atomic write can fail after the document was renamed into place (the directory
            // flush). The document then exists and is what readers see, so it counts as committed:
            // dropping it from the index (or its holds) would desync the library from the files.
            let landed = self
                .read_document(&doc.id)?
                .is_some_and(|stored| stored.revision == doc.revision && stored.updated_at == doc.updated_at);
            if !landed {
                return Err(error.into());
            }
            self.report(&format!("Workflow {} was written but could not be flushed to disk.", doc.id), &error);
        }
        self.library().remember(doc);
        self.write_index();
        Ok(())
    }

    fn sweep_staged(&self, directory: &Path, names: &[String], accepts: impl Fn(&str) -> bool) {
        for name in names.iter().filter(|name| is_staged(name, &accepts)) {
            if let Err(error) = remove_file(&directory.join(name)) {
                self.report("Could not remove a leftover image workflow staging file.", &error);
            }
        }
    }

    /// Shape-parses the stored file. A file that cannot be parsed is left in place and reads as absent.
    fn read_document(&self, workflow_id: &str) -> StoreResult<Option<WorkflowDocV1>> {
        Ok(match self.load_document(workflow_id)? {
            LoadedDocument::Ok(doc) => Some(*doc),
            LoadedDocument::Missing | LoadedDocument::Unreadable => None,
        })
    }

    fn load_document(&self, workflow_id: &str) -> StoreResult<LoadedDocument> {
        if !is_image_workflow_id(workflow_id) {
            return Ok(LoadedDocument::Missing);
        }
        let bytes = match fs::read(self.file(workflow_id)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(LoadedDocument::Missing),
            Err(error) => return Err(error.into()),
        };
        let parsed = aiden_json::parse(&String::from_utf8_lossy(&bytes))
            .ok()
            .and_then(|value| parse_workflow_doc_v1(&value).ok())
            .filter(|doc| doc.id == workflow_id);
        Ok(parsed.map_or(LoadedDocument::Unreadable, |doc| LoadedDocument::Ok(Box::new(doc))))
    }

    fn read_index(&self) -> Option<Vec<WorkflowSummary>> {
        let value = aiden_json::parse_bytes(&fs::read(self.index_file()).ok()?).ok()?;
        let entries: Vec<WorkflowSummary> = aiden_json::from_value(value).ok()?;
        entries.iter().all(|entry| is_image_workflow_id(&entry.id)).then_some(entries)
    }

    /// A failed cache write is reported, never returned: the index is rebuilt from the documents.
    fn write_index(&self) {
        let options = WriteJson { write: JSON_FILE, ..WriteJson::default() };
        let written = aiden_json::to_value(&self.list())
            .map_err(StoreError::other)
            .and_then(|value| self.options.writer.write(&self.index_file(), &value, options));
        if let Err(error) = written {
            self.report("Could not write the image workflow index.", &error);
        }
    }

    fn report(&self, message: &str, error: &dyn std::error::Error) {
        (self.options.report_issue)(message, &error.to_string());
    }

    fn file(&self, workflow_id: &str) -> PathBuf {
        self.library().root.join("workflows").join(format!("{workflow_id}.json"))
    }

    fn index_file(&self) -> PathBuf {
        self.library().root.join("index.json")
    }
}

fn document_value(doc: &WorkflowDocV1) -> StoreResult<Value> {
    aiden_json::to_value(doc).map_err(|error| ImageWorkflowStoreError::Other(error.to_string()))
}

fn remove_file(target: &Path) -> io::Result<()> {
    match fs::remove_file(target) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn file_names(directory: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(directory)? {
        if let Ok(name) = entry?.file_name().into_string() {
            names.push(name);
        }
    }
    // Directory order is not stable; workflows saved in the same millisecond list in name order.
    names.sort();
    Ok(names)
}

/// `mkdir -p` with mode 0700.
pub(crate) fn create_private_directory(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(directory)
}
