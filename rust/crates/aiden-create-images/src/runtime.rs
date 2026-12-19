//! Port of `main/services/create-images/runtime.ts`: owns the Create Images stores for one app
//! session. The app supplies the data folder, the studio asset store, the port and the notices.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::error::Error;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_limits::zone::{LocalZone, UTC};
use aiden_studio::{StudioAssetHolder, StudioAssetHolderKind, StudioAssetStoreStatus};

use crate::assets::{AssetResult, ImageAssets, ReportIssue, blocking};
use crate::image_export::{CreateImagesExports, CreateImagesExportsOptions, ExportFileSystem, NativeExportFileSystem};
use crate::port::ImageGenerationPort;
use crate::run_coordinator::{ImageRunCoordinator, NotifyRun, RunCoordinatorDependencies, StoredWorkflows};
use crate::run_ledger::{
    ImageRunLedger, ImageRunLedgerCode, ImageRunLedgerError, ImageRunLedgerOptions, RUN_RETENTION, RunHistory,
};
use crate::scheduler_core::BoxError;
use crate::workflow_store::{ImageWorkflowStore, ImageWorkflowStoreOptions};

const UNAVAILABLE: &str = "Create Images storage is unavailable.";
const RETRY_COOLDOWN: Duration = Duration::from_secs(5);

/// `CreateImagesServices`.
#[derive(Clone)]
pub struct CreateImagesServices {
    /// The documents.
    pub workflows: Arc<ImageWorkflowStore>,
    /// The runs.
    pub coordinator: ImageRunCoordinator,
    /// The provider port.
    pub port: Arc<dyn ImageGenerationPort>,
    /// The studio asset store.
    pub assets: Arc<dyn ImageAssets>,
    /// Auto-saved copies in the Pictures folder, and on-demand exports.
    pub exports: CreateImagesExports,
}

/// Where a folder is, read when it is first needed.
pub type Folder = Arc<dyn Fn() -> PathBuf + Send + Sync>;

/// `CreateImagesRuntimeOptions`.
#[derive(Clone)]
pub struct CreateImagesRuntimeOptions {
    /// `<userData>/create-images`.
    pub root: Folder,
    /// The studio asset store.
    pub assets: Arc<dyn ImageAssets>,
    /// Builds the provider port; called once per open.
    pub port: Arc<dyn Fn() -> Arc<dyn ImageGenerationPort> + Send + Sync>,
    /// Told about run progress.
    pub notify: NotifyRun,
    /// The auto-save folder, `<Pictures>/Aiden/Create Images` in the app. Without it nothing is
    /// written outside userData: tests opt in with a temporary folder.
    pub save_root: Option<Folder>,
    /// File system for exports (tests inject failures).
    pub export_fs: Arc<dyn ExportFileSystem>,
    /// The zone auto-saved files are named in.
    pub zone: Arc<dyn LocalZone>,
    /// Non-fatal failures from the workflow store and the run coordinator.
    pub report_issue: ReportIssue,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// Newest runs kept by pruning.
    pub retain_runs: usize,
    /// After a failed open, calls within this window repeat its error instead of retrying.
    pub retry_cooldown: Duration,
}

impl CreateImagesRuntimeOptions {
    /// Production defaults, telling nobody and saving nothing outside `root`.
    pub fn new(
        root: impl Fn() -> PathBuf + Send + Sync + 'static,
        assets: Arc<dyn ImageAssets>,
        port: impl Fn() -> Arc<dyn ImageGenerationPort> + Send + Sync + 'static,
    ) -> Self {
        Self {
            root: Arc::new(root),
            assets,
            port: Arc::new(port),
            notify: Arc::new(|_| {}),
            save_root: None,
            export_fs: Arc::new(NativeExportFileSystem),
            zone: Arc::new(UTC),
            report_issue: Arc::new(|_, _| {}),
            clock: Arc::new(SystemClock::new()),
            retain_runs: RUN_RETENTION,
            retry_cooldown: RETRY_COOLDOWN,
        }
    }
}

/// `CreateImagesUnavailableError`: what a caller sees when storage could not open; the source keeps
/// the underlying failure for logs.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct CreateImagesUnavailableError {
    /// User-facing text.
    pub message: String,
    /// What went wrong.
    #[source]
    pub cause: Option<Arc<dyn Error + Send + Sync>>,
}

impl CreateImagesUnavailableError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), cause: None }
    }

    fn from_open(error: BoxError) -> Self {
        let error = match error.downcast::<Self>() {
            Ok(unavailable) => return *unavailable,
            Err(error) => error,
        };
        let unsafe_file = error
            .downcast_ref::<ImageRunLedgerError>()
            .is_some_and(|error| error.code() == Some(ImageRunLedgerCode::Unsafe));
        let message = if unsafe_file {
            "Create Images storage is unavailable because its run history file (create-images/runs-v1.sqlite) is a link, has extra hard links, or belongs to another user. Aiden won't open it. Move that file out of Aiden's data folder to start a new run history.".to_owned()
        } else {
            format!("{UNAVAILABLE} Aiden will try again the next time you use Images.")
        };
        Self { message, cause: Some(Arc::from(error)) }
    }
}

/// Told why storage did not open.
pub type OnOpenError = Arc<dyn Fn(&CreateImagesUnavailableError) + Send + Sync>;

#[derive(Default)]
struct State {
    current: Option<Arc<CreateImagesServices>>,
    enabled: bool,
    on_error: Option<OnOpenError>,
    failure: Option<(CreateImagesUnavailableError, i64)>,
}

struct Inner {
    options: CreateImagesRuntimeOptions,
    state: Mutex<State>,
    /// One open at a time: the restart sweep must run exactly once, before any run can start.
    opening: tokio::sync::Mutex<()>,
    /// Opens finished so far; a caller that waited for one takes its result.
    opened: AtomicU64,
}

/// `CreateImagesRuntime`. Clones share one runtime. Its methods need a tokio runtime.
#[derive(Clone)]
pub struct CreateImagesRuntime(Arc<Inner>);

impl CreateImagesRuntime {
    /// A runtime that has opened nothing.
    pub fn new(options: CreateImagesRuntimeOptions) -> Self {
        Self(Arc::new(Inner {
            options,
            state: Mutex::default(),
            opening: tokio::sync::Mutex::default(),
            opened: AtomicU64::new(0),
        }))
    }

    /// `initialize`: disabled means no directory, ledger or port. A failure is reported and the app
    /// still starts.
    pub async fn initialize(&self, enabled: bool, on_error: OnOpenError) -> bool {
        if !enabled {
            return false;
        }
        {
            let mut state = self.0.state();
            state.enabled = true;
            state.on_error = Some(on_error);
        }
        self.open_once().await
    }

    /// `ready`: the services, opening storage again if an earlier open failed (for example the studio
    /// asset store opened late). Repeated failures within the cooldown repeat the last error.
    pub async fn ready(&self) -> Result<Arc<CreateImagesServices>, CreateImagesUnavailableError> {
        {
            let state = self.0.state();
            if let Some(current) = &state.current {
                return Ok(Arc::clone(current));
            }
            if !state.enabled {
                return Err(CreateImagesUnavailableError::new(UNAVAILABLE));
            }
            let cooldown = i64::try_from(self.0.options.retry_cooldown.as_millis()).unwrap_or(i64::MAX);
            if let Some((error, at)) = &state.failure
                && self.0.options.clock.now_ms().saturating_sub(*at) < cooldown
            {
                return Err(error.clone());
            }
        }
        self.open_once().await;
        self.services()
    }

    /// `services`: the open services, or why there are none.
    pub fn services(&self) -> Result<Arc<CreateImagesServices>, CreateImagesUnavailableError> {
        let state = self.0.state();
        if let Some(current) = &state.current {
            return Ok(Arc::clone(current));
        }
        let failure = state.failure.as_ref().map(|(error, _)| error.clone());
        Err(failure.unwrap_or_else(|| CreateImagesUnavailableError::new(UNAVAILABLE)))
    }

    /// `inFlightRequests`: requests sent and not yet answered.
    pub fn in_flight_requests(&self) -> usize {
        self.0.state().current.as_ref().map_or(0, |current| current.coordinator.in_flight_requests())
    }

    /// `shutdown`: ends every run and closes the ledger.
    pub async fn shutdown(&self, reason: &str) {
        let current = {
            let mut state = self.0.state();
            state.enabled = false;
            state.current.take()
        };
        if let Some(current) = current {
            current.coordinator.shutdown(reason).await;
        }
    }

    /// Opens, or waits for the open already going and takes its result.
    async fn open_once(&self) -> bool {
        let inner = Arc::clone(&self.0);
        let seen = inner.opened.load(Ordering::SeqCst);
        // A task of its own, so a caller that leaves never abandons a half-finished open.
        let open = tokio::spawn(async move {
            let _turn = inner.opening.lock().await;
            if inner.state().current.is_some() {
                return true;
            }
            if inner.opened.load(Ordering::SeqCst) != seen {
                return false;
            }
            let work = Arc::clone(&inner);
            let opened = blocking(move || open(&work.options))
                .await
                .unwrap_or_else(|| Err("Opening Create Images was interrupted.".into()));
            let succeeded = inner.finish_open(opened);
            inner.opened.fetch_add(1, Ordering::SeqCst);
            succeeded
        });
        open.await.unwrap_or(false)
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn finish_open(&self, opened: Result<Opened, BoxError>) -> bool {
        let mut state = self.state();
        match opened {
            Ok(opened) if state.enabled => {
                state.current = Some(Arc::new(opened.services));
                state.failure = None;
                true
            }
            Ok(opened) => {
                // Quit came while storage was opening.
                opened.ledger.close();
                false
            }
            Err(error) => {
                let error = CreateImagesUnavailableError::from_open(error);
                state.failure = Some((error.clone(), self.options.clock.now_ms()));
                let on_error = state.on_error.clone();
                drop(state);
                if let Some(on_error) = on_error {
                    on_error(&error);
                }
                false
            }
        }
    }
}

struct Opened {
    services: CreateImagesServices,
    ledger: Arc<ImageRunLedger>,
}

fn open(options: &CreateImagesRuntimeOptions) -> Result<Opened, BoxError> {
    if options.assets.status() != StudioAssetStoreStatus::Open {
        let message = format!("{UNAVAILABLE} The studio image store isn't open.");
        return Err(CreateImagesUnavailableError::new(message).into());
    }
    let root = (options.root)();
    let workflows = {
        let root = root.clone();
        Arc::new(ImageWorkflowStore::new(ImageWorkflowStoreOptions {
            clock: Arc::clone(&options.clock),
            report_issue: Arc::clone(&options.report_issue),
            ..ImageWorkflowStoreOptions::new(move || root.clone(), Arc::clone(&options.assets))
        }))
    };
    workflows.initialize()?;
    let ledger = {
        let (documents, report) = (Arc::clone(&workflows), Arc::clone(&options.report_issue));
        Arc::new(ImageRunLedger::open(&ImageRunLedgerOptions {
            clock: Arc::clone(&options.clock),
            live_node_ids: Some(Arc::new(move |workflow_id| documents.node_ids(workflow_id))),
            quarantine_damaged: Some(Arc::new(move |moved, error| {
                let message = format!(
                    "The image run history could not be read and was moved to {}. Aiden started an empty run history.",
                    moved.display()
                );
                report(&message, &error.to_string());
            })),
            ..ImageRunLedgerOptions::new(root)
        })?)
    };
    let port = (options.port)();
    let exports = CreateImagesExports::new(CreateImagesExportsOptions {
        root: options.save_root.clone(),
        fs: Arc::clone(&options.export_fs),
        clock: Arc::clone(&options.clock),
        zone: Arc::clone(&options.zone),
        report_issue: Arc::clone(&options.report_issue),
        ..CreateImagesExportsOptions::new(Arc::clone(&ledger) as _, Arc::clone(&options.assets))
    });
    let coordinator = ImageRunCoordinator::new(RunCoordinatorDependencies {
        exports: Some(exports.clone()),
        notify: Arc::clone(&options.notify),
        clock: Arc::clone(&options.clock),
        report_issue: Arc::clone(&options.report_issue),
        retain_runs: options.retain_runs,
        ..RunCoordinatorDependencies::new(
            Arc::clone(&ledger) as _,
            Arc::clone(&port),
            Arc::clone(&options.assets),
            Arc::new(StoredWorkflows(Arc::clone(&workflows))),
        )
    });
    // A failure from here closes the ledger: every handle to it is dropped with this call's locals.
    coordinator.recover_after_restart()?;
    let mut inputs = workflows.image_input_assets();
    let documents = workflows
        .list()
        .into_iter()
        .map(|entry| {
            let held = inputs.remove(&entry.id).unwrap_or_default();
            (entry.id, held)
        })
        .collect();
    let reconciled = reconcile_image_holds(&ImageHolds {
        assets: &*options.assets,
        runs: &ledger.run_asset_ids()?,
        workflows: &documents,
        keep_workflows: &workflows.unreadable_ids(),
        report_issue: &*options.report_issue,
    });
    if let Err(error) = reconciled {
        // Holds are repaired on the next start; they never block opening.
        (options.report_issue)("Could not reconcile Create Images asset holds.", &error.to_string());
    }
    let services = CreateImagesServices { workflows, coordinator, port, assets: Arc::clone(&options.assets), exports };
    Ok(Opened { services, ledger })
}

/// What [`reconcile_image_holds`] makes the holders match.
pub struct ImageHolds<'a> {
    /// The studio asset store.
    pub assets: &'a dyn ImageAssets,
    /// Each run in the ledger, with the images it generated.
    pub runs: &'a BTreeMap<String, Vec<String>>,
    /// Each stored document, with its Image Input assets.
    pub workflows: &'a BTreeMap<String, Vec<String>>,
    /// Documents that exist but cannot be parsed.
    pub keep_workflows: &'a BTreeSet<String>,
    /// Told about holders that could not be repaired.
    pub report_issue: &'a (dyn Fn(&str, &str) + Send + Sync),
}

/// `reconcileImageHolds`: makes the `images-run` holders equal the runs in the ledger (holding their
/// generated outputs) and the `images-workflow` holders equal the stored documents (holding their
/// Image Input assets). The ledger, the documents and the asset index commit separately, so a crash
/// or a failed release between them can strand holds or, after an asset index rebuild, lose them.
/// Only assets that still exist are re-held. Other holder kinds (Design Studio) are never touched,
/// and holders of documents that exist but cannot be parsed are kept in case the file is repaired.
pub fn reconcile_image_holds(input: &ImageHolds<'_>) -> AssetResult<()> {
    let assets = input.assets;
    let mut existing: HashSet<&str> = HashSet::new();
    for asset_id in input.runs.values().chain(input.workflows.values()).flatten() {
        if !existing.contains(asset_id.as_str()) && assets.get(asset_id)?.is_some() {
            existing.insert(asset_id);
        }
    }
    let attempt = |holder: &StudioAssetHolder, work: AssetResult<()>| {
        if let Err(error) = work {
            let message = format!("Could not reconcile the image holds of {}:{}.", holder.kind.as_str(), holder.id);
            (input.report_issue)(&message, &error.to_string());
        }
    };
    let kinds =
        [(StudioAssetHolderKind::ImagesRun, input.runs), (StudioAssetHolderKind::ImagesWorkflow, input.workflows)];
    for (kind, desired) in kinds {
        for id in current_holder_ids(assets, kind, &existing)? {
            let keep = kind == StudioAssetHolderKind::ImagesWorkflow && input.keep_workflows.contains(&id);
            if !desired.contains_key(&id) && !keep {
                let holder = StudioAssetHolder::new(kind, id);
                attempt(&holder, assets.release_all_for_holder(&holder));
            }
        }
        for (id, asset_ids) in desired {
            let holder = StudioAssetHolder::new(kind, id);
            let held: Vec<String> =
                asset_ids.iter().filter(|asset_id| existing.contains(asset_id.as_str())).cloned().collect();
            attempt(&holder, assets.replace_holder(&holder, &held));
        }
    }
    Ok(())
}

fn current_holder_ids(
    assets: &dyn ImageAssets,
    kind: StudioAssetHolderKind,
    known: &HashSet<&str>,
) -> AssetResult<BTreeSet<String>> {
    if let Some(ids) = assets.holder_ids(kind)? {
        return Ok(ids.into_iter().collect());
    }
    let mut found = BTreeSet::new();
    for asset_id in known {
        found
            .extend(assets.holders(asset_id)?.into_iter().filter(|holder| holder.kind == kind).map(|holder| holder.id));
    }
    Ok(found)
}
