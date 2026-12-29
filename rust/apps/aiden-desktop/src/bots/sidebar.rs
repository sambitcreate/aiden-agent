//! The Bot list on `/bots`: what it shows comes from the running app, and what it is asked to do is
//! carried out by the app.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use aiden_bot_runtime::live_projection::{BotLastTurnEnd, BotLiveSessionState, BotLiveSummary as RuntimeSummary};
use aiden_feature_bot_bubbles::shared as bubbles;
use aiden_feature_bots::bot_create_flow::{open_create_dialog, open_templates_dialog};
use aiden_feature_bots::bot_sidebar::{
    BotBubble, BotBubbleHost, BotBubblePlacement, BotBubbleSettings, BotBubbleState, BotDefinition, BotLiveSummary,
    BotSessionState, BotSidebarHost, BotSidebarMount, BotTurnEnd, ListReply, LocalBotPhoto, PeerFeedBotAvatar,
    PeerFeedBotRow, PeerHostFeed, PeerHostStatus, PeerHostView, PeerStatusKind, RemoteBotPhotoAsset, RemoteBotsData,
    RemoteOpenReply, SummaryReply, bot_sidebar_view_in,
};
use aiden_json::Value;
use aiden_peer::types::{PeerHostFeedSnapshot, PeerSupervisorState};
use aiden_shared::bots::routes::bot_chat_route_bot_id;
use aiden_shell_core::route::Route;
use rune::{El, Tx, col};

use super::ui::BotDeleteConfirm;
use crate::app::App;

/// Something the list asked for that the app has to do.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Pause(String),
    Unpause(String),
    Bubble { bot_id: String, source_rect: Option<[f32; 4]> },
    OpenBubble(String),
    BringBack(String),
    RemoteChat { host_id: String, bot_id: String, request_id: u64 },
    Restart,
}

/// What the app last told the list.
struct Known {
    list: Result<Vec<BotDefinition>, String>,
    summaries: HashMap<String, BotLiveSummary>,
    bubbles: BotBubbleState,
    remote: RemoteBotsData,
    asks: Vec<Ask>,
}

impl Default for Known {
    fn default() -> Self {
        Self {
            list: Ok(Vec::new()),
            summaries: HashMap::new(),
            bubbles: BotBubbleState::default(),
            remote: RemoteBotsData::default(),
            asks: Vec::new(),
        }
    }
}

/// The app's side of the list.
#[derive(Clone, Default)]
pub struct SidebarLink(Rc<RefCell<Known>>);

impl SidebarLink {
    fn ask(&self, ask: Ask) {
        self.0.borrow_mut().asks.push(ask);
    }

    fn state_now(&self, bot_id: &str) -> BotSessionState {
        self.0.borrow().summaries.get(bot_id).map_or(BotSessionState::Idle, |summary| summary.state.clone())
    }
}

impl BotSidebarHost for SidebarLink {
    fn list_bots(&mut self, _request_id: u64) -> ListReply {
        ListReply::Ready(self.0.borrow().list.clone())
    }

    fn retry_startup(&mut self) {
        self.ask(Ask::Restart);
    }

    fn live_summary(&mut self, bot_id: &str, _read_id: u64) -> SummaryReply {
        let known = self.0.borrow().summaries.get(bot_id).cloned();
        SummaryReply::Ready(known.unwrap_or_else(|| BotLiveSummary::idle(bot_id)))
    }

    // The row changes once the Bot has really stopped or gone on.
    fn pause_bot(&mut self, bot_id: &str) -> Result<BotSessionState, String> {
        self.ask(Ask::Pause(bot_id.to_owned()));
        Ok(self.state_now(bot_id))
    }

    fn unpause_bot(&mut self, bot_id: &str) -> Result<BotSessionState, String> {
        self.ask(Ask::Unpause(bot_id.to_owned()));
        Ok(self.state_now(bot_id))
    }

    /// Only the app's own confirmation deletes a Bot.
    fn delete_bot(&mut self, _bot_id: &str) -> Result<(), String> {
        Err("Confirm the delete first.".to_owned())
    }

    fn open_remote_bot_chat(&mut self, host_id: &str, bot_id: &str, request_id: u64) -> RemoteOpenReply {
        self.ask(Ask::RemoteChat { host_id: host_id.to_owned(), bot_id: bot_id.to_owned(), request_id });
        RemoteOpenReply::Pending(request_id)
    }

    fn bubbles_state(&mut self) -> BotBubbleState {
        self.0.borrow().bubbles.clone()
    }

    fn bubbles_bring_back(&mut self, bot_id: &str) -> BotBubbleState {
        self.ask(Ask::BringBack(bot_id.to_owned()));
        self.bubbles_state()
    }

    fn bubbles_bubble(&mut self, bot_id: &str, source_rect: Option<[f32; 4]>) -> BotBubbleState {
        self.ask(Ask::Bubble { bot_id: bot_id.to_owned(), source_rect });
        self.bubbles_state()
    }

    fn bubbles_open(&mut self, bot_id: &str) -> BotBubbleState {
        self.ask(Ask::OpenBubble(bot_id.to_owned()));
        self.bubbles_state()
    }
}

/// Whether the sidebar slot shows the Bot list instead of the workspace sidebar
/// (`sidebarShowsBotList` in `renderer/lib/bot-routes.ts`).
pub(crate) fn shows_bot_sidebar(app: &App, pathname: &str) -> bool {
    if !app.services.bots.capabilities.bots || super::ui::parse_bots_route(pathname).is_none() {
        return false;
    }
    let inbox_view = app.shell.view == aiden_shell_core::sidebar::organize::SidebarView::Inbox;
    !inbox_view || app.bot_list_requested()
}

/// Whether the Bot list is what the sidebar shows on the page that is open: Previous Chat, Next Chat
/// and ⌘1–⌘9 are its commands then (`bot-sidebar.tsx`).
pub(crate) fn takes_chat_commands(app: &App) -> bool {
    shows_bot_sidebar(app, &app.route().path())
}

/// Whether the list has a Bot for `command` to open.
pub(crate) fn chat_command_available(app: &App, command: aiden_keymap::CommandId) -> bool {
    app.bots_ui.sidebar.chat_command_target(command.as_str()).is_some()
}

/// Opens the Bot `command` names in the list.
pub(crate) fn run_chat_command(app: &mut App, command: aiden_keymap::CommandId, tx: &mut Tx) {
    if !app.held_by_open_work() && app.bots_ui.sidebar.run_command(command.as_str()) {
        settle(app, tx);
    }
}

/// The Bot list inside the app window's sidebar slot (`BotSidebar`).
pub(crate) fn sidebar_view(s: &App, cx: &rune::Cx<App>) -> El {
    let look = aiden_feature_bots::host::host_look(s, cx.system_dark());
    view(s, &look)
}

/// The Bot list inside the app window.
pub(super) fn view(s: &App, look: &aiden_feature_bots::Look) -> El {
    let mount = BotSidebarMount { state: |app: &mut App| &mut app.bots_ui.sidebar, settle };
    col().key("bots-home").w_full().h_full().min_h(0.0).child(bot_sidebar_view_in(mount, &s.bots_ui.sidebar, look))
}

/// How long `/bots` waits for live chat-activity summaries before falling back to Bot `updatedAt`
/// (`SUMMARIES_GRACE_MS` in `renderer/main/bots-view.tsx`).
const SUMMARIES_GRACE_MS: i64 = 800;

/// `/bots` with no Bot selected (`BotsIndex` in `renderer/main/bots-view.tsx`): opens the last
/// viewed Bot on this computer, else the one with the newest activity.
pub(crate) fn maybe_auto_open_latest_bot(app: &mut App, tx: Option<&mut Tx>) -> bool {
    if super::ui::parse_bots_route(&app.route().path()) != Some(super::ui::DesktopBotsRoute::Home) {
        return false;
    }
    let creating =
        app.bots_ui.create_dialog_open || app.bots_ui.create.create_open || app.bots_ui.create.templates_open;
    if creating {
        return false;
    }
    let Some(bots) = app.bots_ui.sidebar.bots_data.as_ref() else {
        return false;
    };
    if bots.is_empty() {
        return false;
    }
    let live_ids: std::collections::HashSet<String> = bots.iter().map(|b| b.id.clone()).collect();
    let target = if let Some(viewed) =
        aiden_shared::bots::sidebar_preferences::last_viewed_bot_id(&app.bots_ui.sidebar.prefs_snapshot, &live_ids)
    {
        Some(viewed)
    } else {
        let summaries_settled = bots.iter().all(|b| app.bots_ui.sidebar.summaries.contains_key(&b.id));
        let now = app.now();
        let entered = *app.bots_ui.bots_home_entered_at_ms.get_or_insert(now);
        let grace_over = now.saturating_sub(entered) >= SUMMARIES_GRACE_MS;
        if summaries_settled || grace_over {
            app.bots_ui.sidebar.rows().first().map(|r| r.bot.id.clone())
        } else {
            if let Some(tx) = tx {
                let remaining = (SUMMARIES_GRACE_MS - now.saturating_sub(entered)).max(1) as u64;
                tx.wake_after(std::time::Duration::from_millis(remaining));
            }
            None
        }
    };
    let Some(target) = target else {
        return false;
    };
    app.replace_bot_route(&target);
    true
}

/// The list's name for the page that is open.
fn shown_route(app: &App) -> String {
    let path = app.route().path();
    if let Some(super::ui::DesktopBotsRoute::RemoteBot { host_id, bot_id }) = super::ui::parse_bots_route(&path) {
        return format!("/host/{host_id}/bots/{bot_id}/chat");
    }
    match path.strip_prefix("/bots/") {
        Some(bot_id) if !bot_id.contains('/') && bot_id != "new" => format!("/bots/{bot_id}/chat"),
        _ => path,
    }
}

/// Shows the list what the app knows now. Only what changed is passed on.
pub(crate) fn refresh(app: &mut App, listed: Result<Vec<aiden_bots::types::BotDefinition>, String>) {
    super::ui::load_remote_seen(app);
    let route = shown_route(app);
    // Without its services no Bot can act, so what went wrong replaces the names.
    let locked_out = app.services.bots.startup_failed();
    let list = listed.map(|bots| bots.iter().map(row).collect::<Vec<_>>());
    let summaries: HashMap<String, BotLiveSummary> =
        app.bots_ui.feeds.summaries().map(|summary| (summary.bot_id.clone(), row_summary(summary))).collect();
    let heads = row_bubbles(&app.services.bots.bubbles.current_state());
    let remote = remote_bots(app);
    let name = app.services.profile.name().ok().flatten();
    let photos = app
        .bots_ui
        .cached_bots
        .iter()
        .filter_map(|bot| {
            let photo = app.bots_ui.feeds.photo(&bot.id)?;
            Some((bot.id.clone(), LocalBotPhoto { url: photo.data_url.clone(), pixels: photo.image.pixels().clone() }))
        })
        .collect();
    let now = app.now();

    let ui = &mut app.bots_ui;
    let (new_list, changed, new_heads, new_remote) = {
        let mut known = ui.sidebar_link.0.borrow_mut();
        let new_list = known.list != list || ui.sidebar.bots_data.is_none() && ui.sidebar.list_error.is_none();
        let changed: Vec<String> = summaries
            .iter()
            .filter(|(id, summary)| known.summaries.get(*id) != Some(*summary))
            .map(|(id, _)| id.clone())
            .collect();
        let new_heads = known.bubbles != heads;
        let new_remote = known.remote != remote;
        known.list = list;
        known.summaries = summaries;
        known.bubbles = heads.clone();
        known.remote = remote.clone();
        (new_list, changed, new_heads, new_remote)
    };
    let sidebar = &mut ui.sidebar;
    sidebar.profile_name = name;
    sidebar.local_photos = photos;
    if sidebar.route != route {
        sidebar.set_route(&route);
    }
    if new_heads {
        sidebar.bubbles = heads;
    }
    if new_remote {
        sidebar.set_remote_data(remote);
    }
    if new_list {
        if locked_out {
            sidebar.bots_data = None;
        }
        sidebar.load_bots();
    }
    for bot_id in changed {
        sidebar.start_summary_read(&bot_id);
    }
    sidebar.tick(now);
    super::ui::save_remote_seen(app);
    super::ui::drain_remote_photo_requests(app);
    super::ui::sync_remote_bot_route(app);
}

/// Shows paired computers' Bots again after one of them connected, went away or sent news.
pub(crate) fn refresh_remote(app: &mut App) {
    let remote = remote_bots(app);
    {
        let mut known = app.bots_ui.sidebar_link.0.borrow_mut();
        if known.remote == remote {
            return;
        }
        known.remote = remote.clone();
    }
    super::ui::load_remote_seen(app);
    app.bots_ui.sidebar.set_remote_data(remote);
    super::ui::save_remote_seen(app);
    super::ui::drain_remote_photo_requests(app);
    super::ui::sync_remote_bot_route(app);
}

/// Changes a face that is due to change, drains settled remote Bot peer events, and wakes the window for the next tick.
pub(super) fn tick_faces(app: &mut App, tx: &mut Tx) -> bool {
    super::ui::drain_remote_photo_requests(app);
    let remote_changed = super::ui::poll_remote_bot(app, tx) | super::ui::take_remote_bot_changed(app);
    let auto_opened = maybe_auto_open_latest_bot(app, Some(tx));
    if !shows_bot_sidebar(app, &app.route().path()) {
        return remote_changed || auto_opened;
    }
    let now = app.now();
    let due = app.bots_ui.sidebar.next_face_change().is_some_and(|at| at <= now);
    if due {
        app.bots_ui.sidebar.tick(now);
    }
    if let Some(at) = app.bots_ui.sidebar.next_face_change() {
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(at - now).unwrap_or(0).max(1)));
    }
    due || remote_changed || auto_opened
}

/// Carries out what a press in the list asked for.
fn settle(app: &mut App, tx: &mut Tx) {
    let asks = std::mem::take(&mut app.bots_ui.sidebar_link.0.borrow_mut().asks);
    for ask in asks {
        carry_out(app, ask);
    }
    if let Some(deleting) = app.bots_ui.sidebar.delete.take() {
        app.bots_ui.delete_confirm =
            Some(BotDeleteConfirm { bot_id: deleting.bot_id, bot_name: deleting.bot_name, busy: false });
    }
    match app.bots_ui.sidebar.create_dialog.take().as_deref() {
        Some("Templates") => open_templates_dialog(app),
        Some(_) => {
            open_create_dialog(app, tx);
            app.bots_ui.create_dialog_open = true;
        }
        None => {}
    }
    if let Some(error) = app.bots_ui.sidebar.last_error.take() {
        app.toast_error_now(&error, None);
    }
    if let Some(key) = app.bots_ui.sidebar.focus_request.take() {
        tx.focus_when_shown(key, false);
    }
    follow_route(app);
    app.sync();
}

fn carry_out(app: &mut App, ask: Ask) {
    let heads = &app.services.bots.bubbles.service;
    let refused: Option<String> = match ask {
        Ask::Restart => {
            app.services.bots.retry_startup();
            None
        }
        Ask::Pause(bot_id) => {
            app.services.bots.pause_bot_async(&bot_id);
            None
        }
        Ask::Unpause(bot_id) => {
            app.services.bots.unpause_bot_async(&bot_id);
            None
        }
        Ask::Bubble { bot_id, source_rect } => {
            super::bubbles::bubble_bot_with_shrink(app, &bot_id, source_rect);
            return;
        }
        Ask::OpenBubble(bot_id) => {
            heads.open(Some(&bot_id), None);
            None
        }
        Ask::BringBack(bot_id) => {
            heads.close(&bot_id);
            None
        }
        Ask::RemoteChat { host_id, bot_id, request_id } => {
            app.peers.open_remote_bot_chat(&host_id, &bot_id, request_id);
            None
        }
    };
    if let Some(error) = refused {
        app.toast_error_now(&error, None);
    }
    app.bots_ui.sync_bubbles(&app.services.bots.bubbles.current_state());
}

impl App {
    /// Open a Bot conversation (`/bots/<bot_id>`), pausing any active keep-going goal on the
    /// currently open chat before switching. Unfinished work in an open file or Git keeps the person
    /// where they are.
    pub fn open_bot_route(&mut self, bot_id: &str) {
        if self.held_by_open_work() {
            return;
        }
        if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
            self.pause_goal(&chat_id);
        }
        super::ui::show_bot(self, bot_id);
        self.navigate(Route::NotFound { pathname: format!("/bots/{bot_id}") });
    }
}

/// Opens the page the list moved to.
fn follow_route(app: &mut App) {
    let route = app.bots_ui.sidebar.route.clone();
    let section = app.bots_ui.sidebar.location_search_section.take();
    if route == shown_route(app) || app.held_by_open_work() {
        return;
    }
    if let Some(bot_id) = bot_chat_route_bot_id(&route) {
        app.open_bot_route(&bot_id);
    } else if let Some(super::ui::DesktopBotsRoute::RemoteBot { host_id, bot_id }) = super::ui::parse_bots_route(&route)
    {
        app.navigate(Route::parse(&route));
        super::ui::open_remote_bot(app, &host_id, &bot_id);
    } else if route == "/settings" && section.is_some() {
        app.navigate(Route::Settings { section });
    } else {
        app.navigate(Route::parse(&route));
    }
}

/// `createBotChat` on a paired computer settled.
pub(crate) fn land_remote_chat(app: &mut App, request_id: u64, result: Result<String, String>) {
    app.bots_ui.sidebar.complete_remote_open(request_id, result);
    if let Some(error) = app.bots_ui.sidebar.last_error.take() {
        app.toast_error_now(&error, None);
    }
    let route = app.bots_ui.sidebar.route.clone();
    if let Some(crate::peers::PeerRoute::Chat { host_id, chat_id }) = crate::peers::parse_peer_route(&route) {
        crate::remote_chat::hold::open(app, &host_id, &chat_id, None);
    }
    app.sync();
}

fn row(bot: &aiden_bots::types::BotDefinition) -> BotDefinition {
    BotDefinition {
        id: bot.id.clone(),
        name: bot.name.clone(),
        description: bot.description.clone(),
        avatar: crate::hosts::bots::ui_avatar(&bot.avatar),
        updated_at: bot.updated_at,
    }
}

fn row_summary(summary: &RuntimeSummary) -> BotLiveSummary {
    BotLiveSummary {
        bot_id: summary.bot_id.clone(),
        preview: summary.preview.clone(),
        updated_at: summary.updated_at,
        state: match &summary.state {
            BotLiveSessionState::Idle => BotSessionState::Idle,
            BotLiveSessionState::NeedsModel | BotLiveSessionState::ModelError { .. } => BotSessionState::NeedsModel,
            BotLiveSessionState::Running { submission_id } => {
                BotSessionState::Running { submission_id: submission_id.clone() }
            }
            BotLiveSessionState::Interrupted { submission_id } => {
                BotSessionState::Interrupted { submission_id: submission_id.clone() }
            }
            BotLiveSessionState::Paused { since, by, interrupted } => {
                BotSessionState::Paused { since: *since, by: by.clone(), interrupted: interrupted.clone() }
            }
            BotLiveSessionState::Unavailable { .. } => BotSessionState::Unavailable,
        },
        needs_you: summary.needs_you,
        last_reply_at: summary.last_reply_at,
        last_turn_end: summary.last_turn_end.as_ref().map(|end| match end {
            BotLastTurnEnd::Failed => BotTurnEnd::Failed,
            BotLastTurnEnd::Stopped => BotTurnEnd::Stopped,
        }),
    }
}

fn row_bubbles(state: &bubbles::BotBubbleState) -> BotBubbleState {
    BotBubbleState {
        bubbles: state
            .bubbles
            .iter()
            .map(|bubble| BotBubble {
                bot_id: bubble.bot_id.clone(),
                placement: BotBubblePlacement {
                    side: match bubble.placement.side {
                        bubbles::BotBubbleSide::Left => "left",
                        bubbles::BotBubbleSide::Right => "right",
                    },
                    y: bubble.placement.y as f32,
                    display_id: bubble.placement.display_id,
                },
            })
            .collect(),
        open_bot_id: state.open_bot_id.clone(),
        recents: state.recents.clone(),
        settings: BotBubbleSettings {
            enabled: state.settings.enabled,
            float_over_apps: state.settings.float_over_apps,
        },
        host: match state.host {
            bubbles::BotBubbleHost::Overlay => BotBubbleHost::Overlay,
            bubbles::BotBubbleHost::Window => BotBubbleHost::Window,
            bubbles::BotBubbleHost::Off => BotBubbleHost::Off,
        },
        float_over_apps_available: state.float_over_apps_available,
    }
}

/// The paired computers and the Bots their feeds list.
fn remote_bots(app: &App) -> RemoteBotsData {
    let hosts: Vec<PeerHostView> = app
        .peers
        .cached_hosts
        .iter()
        .map(|host| PeerHostView {
            id: host.id.clone(),
            name: host.name.clone(),
            enabled: host.enabled,
            features: host.features.clone(),
            capabilities: host.capabilities.clone(),
        })
        .collect();
    if hosts.is_empty() {
        return RemoteBotsData::default();
    }
    let statuses = app
        .peers
        .live_statuses()
        .into_iter()
        .map(|status| PeerHostStatus {
            host_id: status.host_id,
            generation: i64::try_from(status.generation).unwrap_or(i64::MAX),
            kind: match status.state {
                PeerSupervisorState::Connected { .. } => PeerStatusKind::Connected,
                PeerSupervisorState::Backoff { .. } => PeerStatusKind::Backoff,
                PeerSupervisorState::Blocked { .. } => PeerStatusKind::Blocked,
                PeerSupervisorState::Connecting { .. } | PeerSupervisorState::Disabled => PeerStatusKind::Connecting,
            },
            feed: serde_json::to_value(status.feed)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
            stale: status.stale,
        })
        .collect();
    let feeds = hosts
        .iter()
        .filter(|host| host.enabled)
        .filter_map(|host| app.peers.manager.feed_snapshot(&host.id).ok().flatten())
        .map(|feed| (feed.host_id.clone(), remote_feed(&feed)))
        .collect();
    RemoteBotsData { hosts, statuses, feeds }
}

fn remote_feed(feed: &PeerHostFeedSnapshot) -> PeerHostFeed {
    PeerHostFeed {
        host_id: feed.host_id.clone(),
        epoch: feed.epoch.clone(),
        sequence: i64::try_from(feed.sequence).unwrap_or(i64::MAX),
        stale: feed.stale,
        bots: feed.bots.iter().filter_map(remote_row).collect(),
    }
}

/// One Bot another computer listed. Nothing in the row is trusted beyond its type.
fn remote_row(row: &Value) -> Option<PeerFeedBotRow> {
    let text = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
    let avatar = row.get("avatar").map(|avatar| PeerFeedBotAvatar {
        semantic: avatar
            .get("semantic")
            .filter(|semantic| semantic.get("version").and_then(Value::as_i64) == Some(1))
            .and_then(|semantic| serde_json::from_value(serde_json::to_value(semantic).ok()?).ok()),
        asset: avatar.get("asset").and_then(|asset| {
            (asset.get("mimeType").and_then(Value::as_str) == Some("image/png")).then_some(())?;
            Some(RemoteBotPhotoAsset {
                asset_revision: asset.get("assetRevision")?.as_str()?.to_owned(),
                byte_size: u64::try_from(asset.get("byteSize")?.as_i64()?).ok()?,
            })
        }),
    });
    Some(PeerFeedBotRow {
        id: text("id").filter(|id| !id.is_empty())?,
        name: text("name").unwrap_or_default(),
        purpose: text("purpose"),
        avatar,
        session_state: text("sessionState"),
        needs_you: row.get("needsYou").and_then(Value::as_bool) == Some(true),
        summarized: row.get("summarized").and_then(Value::as_bool) == Some(true),
        last_reply_at: text("lastReplyAt"),
        preview: text("preview"),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn test_app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = crate::app::LaunchEnv {
            platform: aiden_core::Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        let paths = crate::launch::test_profile(dir.path());
        crate::launch::bootstrap(&paths).expect("bootstrap");
        let app = App::new(paths, env);
        app.services.bots.run_on_test_runtime();
        (dir, app)
    }

    #[test]
    fn follow_route_opens_paired_computer_bot_chat_without_refusal() {
        let (_dir, mut app) = test_app();
        app.bots_ui.sidebar.remote_hosts = vec![PeerHostView {
            id: "host-studio".to_owned(),
            name: "Studio".to_owned(),
            enabled: true,
            features: vec![aiden_peer::registry::AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE.to_owned()],
            capabilities: vec![
                "bot:read".to_owned(),
                "bot:write".to_owned(),
                "chat:read".to_owned(),
                "chat:write".to_owned(),
            ],
        }];
        app.bots_ui.sidebar.remote_feeds.insert(
            "host-studio".to_owned(),
            PeerHostFeed::new("host-studio", vec![PeerFeedBotRow::new("bot-remote-1", "Reviewer", Some("idle"))]),
        );

        app.bots_ui.sidebar.open_remote_bot("host-studio", "bot-remote-1");
        follow_route(&mut app);

        assert_eq!(app.route().path(), "/host/host-studio/bots/bot-remote-1/chat");
        assert_eq!(shown_route(&app), "/host/host-studio/bots/bot-remote-1/chat");
        assert!(
            app.live_toasts().is_empty(),
            "opening a paired computer's Bot must not emit a refusal toast: {:?}",
            app.live_toasts()
        );
        let active = app.bots_ui.remote_bot.as_ref().expect("remote Bot chat mounted");
        assert_eq!(active.state.host_id, "host-studio");
        assert_eq!(active.state.host_name, "Studio");
        assert_eq!(active.state.bot_id, "bot-remote-1");
        assert_eq!(active.state.bot_name, "Reviewer");
    }
}
