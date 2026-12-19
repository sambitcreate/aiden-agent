//! Design Canvas storage, views, protocol, grants, config, watcher, cleanup, carry, entry,
//! liveness, offer log, title follow, written pages, and zoom gate.

pub mod canvas_config;
pub mod canvas_snapshots;
pub mod carry;
pub mod cleanup;
pub mod entry;
pub mod grants;
pub mod lazy_claim;
pub mod lazy_main;
pub mod liveness;
pub mod offer_log;
pub mod offline_policy;
pub mod protocol;
pub mod refused_workspaces;
pub mod resolve_core;
pub mod retired_design_system_offers;
pub mod store;
pub mod title_follow;
pub mod views;
pub mod watch;
pub mod written_pages;
pub mod zoom_gate;

pub use canvas_config::{
    AppKind, AttachRoot, CANVAS_CONFIG_MAX_BYTES, CANVAS_CONFIG_PATH, CANVAS_CONFIG_VERSION, CanvasConfig,
    CanvasConfigApp, CanvasConfigInspection, CanvasConfigRouteLimits, CanvasConfigText, DesignTarget, DetectedApp,
    ParsedAttachUrl, SaveCanvasConfigChoice, SaveCanvasConfigOutcome, WebAppDetection, attach_roots, configured_roots,
    described_roots, design_target, inspect_canvas_config, is_safe_script_name, is_safe_workspace_relative_path,
    parse_attach_url, parse_canvas_config, parse_canvas_config_object, read_canvas_config, read_canvas_config_text,
    save_canvas_config_app,
};
pub use canvas_snapshots::{
    DESIGN_CANVAS_SNAPSHOT_CHANNEL, DESIGN_SNAPSHOT_MAX_CHARS, DESIGN_SNAPSHOT_TIMEOUT_MS, DesignCanvasSnapshotRequest,
    DesignCanvasSnapshots, DesignSnapshot, SnapshotAbortSignal, SnapshotOwner, SnapshotOwnerIdentity,
    SnapshotOwnerKind,
};
pub use carry::{
    BroadcastCanvasUpdateFn, DesignCanvasCarry, DesignCanvasCarryDeps, DesignCanvasCarryInput,
    DesignCanvasCarryOutcome, DesignCanvasCarryService, NewIdFn, create_design_canvas_carry,
};
pub use cleanup::{
    CleanupStoreBackend, CleanupViewsBackend, DeletedChatCanvasRecovery, DesignChatCleanup, DesignChatCleanupDeps,
    DesignChatCleanupScope, DesignChatCleanupService, DesignDeletedChatCanvasRecovery, DesignWorkspaceCleanupDeps,
    DesignWorkspaceCleanupService, StylesWatchCleanup, WorkspaceAppsCleanup, WorkspaceCleanupStoreBackend,
    WorkspaceCleanupViewsBackend, create_design_chat_cleanup, create_design_workspace_cleanup,
    recover_deleted_chat_canvas,
};
pub use entry::{
    DesignEntryDeps, DesignEntryLiveDeps, DesignEntryService, DesignFocusRequest, DesignPagesOnEntry, EnteringChat,
    EntryTitleFollower, create_design_entry,
};
pub use grants::{DESIGN_GRANTS, DesignGrant, DesignGrantRegistry};
pub use lazy_claim::{ClaimWithRoomInput, claim_with_room};
pub use lazy_main::{
    DESIGN_CANVAS_VIEW_MUTATING_CHANNELS, DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS, DesignCanvasFlushableModule,
    DesignCanvasFlushableViews, DesignCanvasLoader, DesignCanvasLoaderDeps, FlushViewsOptions, TrackedIpcHandler,
    is_design_canvas_view_mutating_channel, track_design_canvas_view_handlers, wait_within_ms,
};
pub use liveness::{ChatIndexLister, DesignLiveChats, LiveChatMeta, create_design_live_chats};
pub use offer_log::{OfferLog, OfferLogOptions, hmac_sha256_hex};
pub use offline_policy::{
    DESIGN_OFFLINE_PARTITION, DESIGN_OFFLINE_PROXY, DESIGN_OFFLINE_SANDBOX_POLICY, DesignOfflineProxy,
    GENERATIVE_UI_OFFLINE_SANDBOX_POLICY, GENERATIVE_UI_PROTOCOL_SCHEME, OfflineCompletedDetails,
    OfflineMissingFileWatchers, design_offline_missing_file, design_offline_request_allowed, is_design_offline_notice,
    with_design_offline_sandbox,
};
pub use protocol::{
    DESIGN_BRIDGE_PATH, DESIGN_BRIDGE_SOURCE, DESIGN_CONTENT_SECURITY_POLICY, DesignLibrary, DesignProtocolDeps,
    DesignProtocolHandlerFn, DesignProtocolRegistrar, DesignProtocolTarget, DesignRequest, DesignResponse,
    DesignResponseDeps, ReadFileFn, ReadLibraryFn, design_bridge_source, design_protocol_handler, design_response,
    inject_design_bridge, read_design_file, read_design_host_library,
};
pub use refused_workspaces::{
    DESIGN_REFUSED_WORKSPACES, DesignRefusedWorkspaces, DesignRefusedWorkspacesPort, InvalidSaveSettlement,
    REFUSED_DESIGN_MOVE_ERROR, create_design_refused_workspaces,
};
pub use resolve_core::{DESIGN_MAX_FILE_BYTES, DesignResolveResult, design_url, resolve_design_file};
pub use retired_design_system_offers::{
    FailureCallback, RETIRED_DESIGN_SYSTEM_OFFER_FILES, RemoveFileFn, RetiredOffersCleanupOptions,
    clean_up_retired_design_system_offers,
};
pub use store::{
    BeforeWriteHook, BoxFuture, ChatCanvasesStoreBackend, ChatIsLiveFn, ChatSaveOptions, ChatUpdateOptions,
    ChatsLiveHook, DESIGN_CANVAS_BACKUP_PENDING, DESIGN_CANVAS_LAYOUT_MARKER, DESIGN_CANVAS_UPDATED_CHANNEL,
    DesignCanvasSaveResult, DesignCanvasStore, DesignCanvasStoreError, DesignCanvasStoreOptions, DesignCanvasUpdated,
    DesignChatCanvasRead, DesignChatCanvasSave, DesignChatCanvases, DesignChatCanvasesOptions, MAX_DOCUMENT_BYTES,
    OnCommittedHook, SaveOptions, StoreWriteJsonFn, UpdateOptions, WorkspaceExistsFn, WorkspaceIdOfFn,
    assert_design_canvas_chat_id, assert_design_canvas_workspace_id, is_workspace_artifact_workspace_id,
};
pub use title_follow::{
    DesignTitleFollowDeps, DesignTitleFollowService, TitleFollowErrorFn, TitleOfFn, create_design_title_follow,
};
pub use views::{
    DesignCanvasViews, DesignCanvasViewsOptions, DesignKeptView, DesignTurnPageResolver, DesignTurnPages,
    DesignTurnPagesOptions, PresenceListener, ViewsReadError, ViewsReadTextFn, ViewsWriteJsonFn, WindowShownFn,
    design_turn_pages,
};
pub use watch::{
    DESIGN_FILES_CHANGED_CHANNEL, DESIGN_NEIGHBOURHOOD_LIMIT, DESIGN_OWN_WRITE_WINDOW_MS, DESIGN_WATCH_DEBOUNCE_MS,
    DESIGN_WATCH_LIMIT, DESIGN_WATCH_POLL_ENTRY_CAP, DESIGN_WATCH_POLL_INTERVAL_MS, DesignFileWatcher,
    DesignFileWatcherDeps, DesignFilesChanged, NotingHook, WatchBackend, WatchFolderOptions, WatchHandle,
    WatchListener, default_polling_watch_backend, polling_watch_backend,
};
pub use written_pages::{
    DESIGN_PAGES_FOLDER, EARLIER_PAGES_LIMIT, LoadWrittenRouteDataFn, PendingEntries, PlaceWrittenAppRoutesResult,
    PlaceWrittenComponentCardsResult, PlaceWrittenComponentsInput, PlaceWrittenComponentsOutcome,
    PlaceWrittenEntryOptions, PlaceWrittenPagesInput, PlaceWrittenPagesOutcome, ProducedFile,
    RECENT_WRITTEN_PAGES_LIMIT, RecentWrittenPages, RouteWrittenFileSinks, WrittenAppRoute, WrittenComponentCard,
    WrittenRouteData, WrittenRouteOwner, WrittenRouteTurn, create_written_route_turn, is_design_html_path,
    pages_written_in_chat, parse_produced_file, place_written_app_routes, place_written_component_cards,
    place_written_components_on_canvas, place_written_pages_on_canvas, route_for_written_file, route_written_file,
    written_app_route, written_file_path, written_page_path, written_route_data, written_route_pattern,
};
pub use zoom_gate::{
    DesignZoomGate, ZoomGateAbortSignal, ZoomGateAbortedError, ZoomGuard, create_design_zoom_gate,
    shared_design_zoom_gate,
};
