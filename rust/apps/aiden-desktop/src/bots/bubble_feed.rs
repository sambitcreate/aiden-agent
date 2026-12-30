//! What the Bot lists and the floating Bot heads know about every Bot: its live summary, and for a
//! Bot in a bubble its conversation, waiting approvals, unread replies and face.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use aiden_bot_runtime::live_projection::BotLiveSummary;
use aiden_feature_bot_bubbles::head_status::{
    BotLiveSnapshotData, BotLiveSummaryData, BotSessionKind, BotTranscriptEntry as HeadEntry, PeerDirection,
    PeerMessageKind,
};
use aiden_feature_bot_bubbles::heads::{BotApprovalPromptData, BotHeadData, BotPhotoData, BubbleFace};
use aiden_feature_bot_bubbles::shared::{BotBubbleHost, BotBubbleState};
use aiden_feature_bots::bot_avatar::AvatarFaceModel;
use aiden_feature_bots::sprite::{BotAvatar, BotAvatarState};
use aiden_feature_bots_pages::chat_pane::BotLiveSnapshot;
use aiden_feature_bots_pages::chat_pause::BotSessionState;
use aiden_feature_bots_pages::turns::{
    BotPeerDirection, BotPeerMessageKind, BotTranscriptEntry, bot_handoff_result_line,
};
use rune::{El, canvas, el};

use super::live::{BotLiveFeed, BotUiOutcome, inbox_summary};
use crate::app::App;

/// How often every Bot's summary is read again. An unchanged conversation answers from memory.
const SUMMARIES_EVERY_MS: i64 = 10_000;

/// One Bot's face, as the heads draw it.
#[derive(Clone)]
pub struct HeadFace {
    pub avatar: BotAvatar,
    pub photo: Option<rune::Image>,
}

/// Everything the heads draw, shared by the Aiden window and the overlays.
#[derive(Clone, Default)]
pub struct HeadBoard {
    /// Goes up with each change.
    pub revision: u64,
    pub data: HashMap<String, BotHeadData>,
    pub seen_reply_at: HashMap<String, i64>,
    pub seen_since: i64,
    pub faces: HashMap<String, HeadFace>,
}

/// A bubbled Bot's live conversation.
struct HeadFeed {
    feed: BotLiveFeed,
    snapshot: Option<BotLiveSnapshotData>,
    failed: bool,
}

/// A Bot's photo, decoded once per revision.
#[derive(Clone)]
pub struct KnownPhoto {
    pub asset_revision: String,
    pub data_url: String,
    pub image: rune::Image,
}

/// The live reads behind the Bot lists and heads.
#[derive(Default)]
pub struct BotFeeds {
    heads: HashMap<String, HeadFeed>,
    summaries: HashMap<String, BotLiveSummary>,
    /// Bots whose summary is being read.
    reading: HashSet<String>,
    read_at: Option<i64>,
    known_bots: Vec<String>,
    /// The photo read for each Bot: `None` inside means it has none.
    photos: HashMap<String, Option<KnownPhoto>>,
    /// A phone can change a photo too, so the revisions are looked at again now and then.
    check_photos: bool,
}

impl BotFeeds {
    /// Read every photo again.
    pub fn forget_photos(&mut self) {
        self.photos.clear();
    }

    pub fn photo(&self, bot_id: &str) -> Option<&KnownPhoto> {
        self.photos.get(bot_id)?.as_ref()
    }

    pub fn summaries(&self) -> impl Iterator<Item = &BotLiveSummary> {
        self.summaries.values()
    }

    /// Follow this Bot again after its conversation failed to load.
    pub fn reload(&mut self, bot_id: &str) {
        if let Some(head) = self.heads.remove(bot_id) {
            head.feed.unwatch();
        }
    }

    pub fn stop(&mut self) {
        for (_, head) in self.heads.drain() {
            head.feed.unwatch();
        }
    }
}

/// Keeps the summaries and the heads' data level. Returns whether anything shown changed.
pub(crate) fn sync(app: &mut App, tx: Option<&mut rune::Tx>) -> bool {
    if !app.services.bots.capabilities.bots {
        return false;
    }
    let mut changed = sync_summaries(app, tx);
    let state = app.services.bots.bubbles.current_state();
    sync_head_feeds(app, &state);
    changed |= sync_photos(app);
    let board = head_board(app, &state);
    app.services.bots.bubbles.set_board(board) || changed
}

fn sync_summaries(app: &mut App, tx: Option<&mut rune::Tx>) -> bool {
    let bots: Vec<String> = app.bots_ui.cached_bots.iter().map(|bot| bot.id.clone()).collect();
    if bots.is_empty() {
        return false;
    }
    let now = app.now();
    let mut due: HashSet<String> = app.services.bots.take_attention().into_iter().collect();
    let feeds = &mut app.bots_ui.feeds;
    due.extend(bots.iter().filter(|id| !feeds.known_bots.contains(id)).cloned());
    if feeds.read_at.is_none_or(|at| now - at >= SUMMARIES_EVERY_MS || now < at) {
        feeds.read_at = Some(now);
        feeds.check_photos = true;
        due.extend(bots.iter().cloned());
    }
    feeds.summaries.retain(|id, _| bots.contains(id));
    feeds.known_bots.clone_from(&bots);
    let due: Vec<String> = due.into_iter().filter(|id| bots.contains(id) && feeds.reading.insert(id.clone())).collect();
    for bot_id in due {
        if !app.services.bots.read_summary_async(&bot_id) {
            app.bots_ui.feeds.reading.remove(&bot_id);
        }
    }
    if let Some(tx) = tx {
        app.periodic_wakes.ask(tx, "bot-summaries", Duration::from_millis(SUMMARIES_EVERY_MS as u64));
    }
    false
}

/// A summary read in the background arrived.
pub(super) fn land_summary(app: &mut App, bot_id: &str, result: Result<BotLiveSummary, String>) {
    app.bots_ui.feeds.reading.remove(bot_id);
    // One that can't be read keeps what was last shown; the next round reads it again.
    if let Ok(summary) = result {
        take_summary(app, summary);
    }
}

/// Shows a summary in the Bot lists. One that says what the last one did changes nothing.
pub(super) fn take_summary(app: &mut App, summary: BotLiveSummary) {
    let feeds = &mut app.bots_ui.feeds;
    if feeds.summaries.get(&summary.bot_id) == Some(&summary) {
        return;
    }
    let now = app.now();
    app.bots_ui.inbox_summaries.insert(summary.bot_id.clone(), inbox_summary(&summary, now));
    app.bots_ui.feeds.summaries.insert(summary.bot_id.clone(), summary);
}

/// The heads that follow a conversation: over other apps every head does, in the Aiden window only
/// the one whose chat is open.
fn followed(state: &BotBubbleState) -> Vec<String> {
    state
        .bubbles
        .iter()
        .map(|bubble| bubble.bot_id.clone())
        .filter(|id| match state.host {
            BotBubbleHost::Overlay => true,
            BotBubbleHost::Window => state.open_bot_id.as_ref() == Some(id),
            BotBubbleHost::Off => false,
        })
        .collect()
}

fn sync_head_feeds(app: &mut App, state: &BotBubbleState) {
    let wanted = followed(state);
    let gone: Vec<String> = app.bots_ui.feeds.heads.keys().filter(|id| !wanted.contains(id)).cloned().collect();
    for bot_id in gone {
        app.bots_ui.feeds.reload(&bot_id);
    }
    for bot_id in wanted {
        if !app.bots_ui.feeds.heads.contains_key(&bot_id)
            && let Some(feed) = app.services.bots.follow_bot(&bot_id)
        {
            app.bots_ui.feeds.heads.insert(bot_id.clone(), HeadFeed { feed, snapshot: None, failed: false });
        }
        let Some(head) = app.bots_ui.feeds.heads.get_mut(&bot_id) else { continue };
        let (snapshot, failure, finals, summaries) = head.feed.take_live();
        if let Some(snapshot) = snapshot {
            head.snapshot = Some(head_snapshot(&snapshot, &finals));
            head.failed = false;
        }
        head.failed |= failure.is_some() && head.snapshot.is_none();
        for summary in summaries {
            take_summary(app, summary);
        }
    }
}

fn sync_photos(app: &mut App) -> bool {
    let bots: Vec<String> = app.bots_ui.cached_bots.iter().map(|bot| bot.id.clone()).collect();
    let mut changed = false;
    let check = std::mem::take(&mut app.bots_ui.feeds.check_photos);
    let services = &app.services.bots;
    app.bots_ui.feeds.photos.retain(|id, photo| {
        let known = photo.as_ref().map(|photo| photo.asset_revision.clone());
        bots.contains(id) && (!check || services.photo_revision(id) == known)
    });
    for bot_id in bots {
        if app.bots_ui.feeds.photos.contains_key(&bot_id) {
            continue;
        }
        let photo = app.services.bots.canonical_photo(&bot_id).map(|(photo, bytes)| KnownPhoto {
            asset_revision: photo.asset_revision,
            data_url: photo.data_url,
            image: app.shell_cores.image_cache.load(bytes),
        });
        changed |= photo.is_some();
        app.bots_ui.feeds.photos.insert(bot_id, photo);
    }
    changed
}

fn head_board(app: &App, state: &BotBubbleState) -> HeadBoard {
    let ui = &app.bots_ui;
    let mut board = HeadBoard { seen_since: ui.sidebar.prefs_snapshot.since, ..HeadBoard::default() };
    for bubble in &state.bubbles {
        let bot_id = &bubble.bot_id;
        let bot = ui.cached_bots.iter().find(|bot| bot.id == *bot_id);
        let photo = ui.feeds.photo(bot_id);
        let head = ui.feeds.heads.get(bot_id);
        let pending_approvals = app.services.bots.runtime.approvals.pending(Some(bot_id));
        board.data.insert(
            bot_id.clone(),
            BotHeadData {
                name: bot.map(|bot| bot.name.clone()),
                loading: bot.is_none(),
                snapshot: head.and_then(|head| head.snapshot.clone()),
                summary: ui.feeds.summaries.get(bot_id).map(|summary| BotLiveSummaryData {
                    bot_id: bot_id.clone(),
                    preview: summary.preview.clone(),
                    state: session_kind(summary.state.kind_str()),
                    needs_you: summary.needs_you,
                    last_reply_at: summary.last_reply_at,
                    recent_reply_at: summary.recent_reply_at.clone(),
                }),
                pending_approvals: pending_approvals
                    .into_iter()
                    .map(|prompt| BotApprovalPromptData {
                        bot_id: prompt.bot_id,
                        wait_id: prompt.wait_id,
                        tool_call_id: prompt.tool_call_id,
                        tool_name: prompt.tool_name,
                        summary: prompt.summary,
                    })
                    .collect(),
                latest_photo: ui.feeds.photos.contains_key(bot_id).then(|| {
                    photo.map(|photo| BotPhotoData {
                        asset_revision: photo.asset_revision.clone(),
                        data_url: photo.data_url.clone(),
                    })
                }),
                failed: head.is_some_and(|head| head.failed),
                ..BotHeadData::default()
            },
        );
        if let Some(seen) = ui.seen_up_to(bot_id) {
            board.seen_reply_at.insert(bot_id.clone(), seen);
        }
        if let Some(bot) = bot {
            let face = HeadFace {
                avatar: crate::hosts::bots::ui_avatar(&bot.avatar),
                photo: photo.map(|photo| photo.image.clone()),
            };
            board.faces.insert(bot_id.clone(), face);
        }
    }
    board
}

/// Draws a Bot's photo, or its character.
pub(super) fn draw_face(board: &HeadBoard, face: BubbleFace<'_>) -> Option<El> {
    let known = board.faces.get(face.bot_id)?;
    if let Some(photo) = &known.photo {
        return Some(
            el().size(face.size, face.size).radius(face.size / 2.0).pixels_fit(photo.pixels(), rune::SurfaceFit::Fill),
        );
    }
    let state = if face.working { BotAvatarState::Thinking } else { BotAvatarState::Idle };
    // The character leaves the circle's edge free, as it does in its tile.
    let side = (face.size * 0.7).round();
    let model = AvatarFaceModel::new(known.avatar.clone(), side < 30.0, state);
    Some(
        el().size(face.size, face.size)
            .items_center()
            .justify_center()
            .child(canvas(model.shape()).a11y_hidden().size(side, side)),
    )
}

fn session_kind(kind: &str) -> BotSessionKind {
    match kind {
        "running" => BotSessionKind::Running,
        "paused" => BotSessionKind::Paused,
        "unavailable" => BotSessionKind::Unavailable,
        "needs_model" => BotSessionKind::NeedsModel,
        "model_error" => BotSessionKind::ModelError,
        "interrupted" => BotSessionKind::Interrupted,
        _ => BotSessionKind::Idle,
    }
}

fn head_snapshot(snapshot: &BotLiveSnapshot, finals: &HashSet<String>) -> BotLiveSnapshotData {
    let state = match &snapshot.state {
        BotSessionState::Idle => BotSessionKind::Idle,
        BotSessionState::Running { .. } => BotSessionKind::Running,
        BotSessionState::Interrupted { .. } => BotSessionKind::Interrupted,
        BotSessionState::Paused { .. } => BotSessionKind::Paused,
        BotSessionState::NeedsModel => BotSessionKind::NeedsModel,
        BotSessionState::ModelError { .. } => BotSessionKind::ModelError,
        BotSessionState::Unavailable => BotSessionKind::Unavailable,
    };
    let mut entries: Vec<HeadEntry> =
        snapshot.entries.iter().filter_map(|entry| head_entry(entry, finals.contains(entry.id()))).collect();
    if let Some(partial) = snapshot.partial.as_ref().filter(|partial| !partial.trim().is_empty()) {
        // The reply as it is being written: no time yet, so it is not an unread one.
        entries.push(HeadEntry::Assistant { id: "partial".to_owned(), text: partial.clone(), at: None });
    }
    BotLiveSnapshotData {
        state,
        entries,
        has_question: snapshot.question.is_some(),
        has_handoff: snapshot.handoff.is_some(),
        has_access_request: snapshot.access_request.is_some(),
        pending_plan: snapshot.plan.as_ref().is_some_and(|plan| plan.status == "pending"),
    }
}

/// The entries a head reads; the rest only show in the full chat.
fn head_entry(entry: &BotTranscriptEntry, is_final: bool) -> Option<HeadEntry> {
    Some(match entry {
        BotTranscriptEntry::User { id, text, image_count, at } => {
            HeadEntry::User { id: id.clone(), text: text.clone(), image_count: *image_count, at: *at }
        }
        BotTranscriptEntry::Assistant { id, text, at, .. } => {
            HeadEntry::Assistant { id: id.clone(), text: text.clone(), at: *at }
        }
        BotTranscriptEntry::QuestionAnswer { id, text, at } => {
            HeadEntry::QuestionAnswer { id: id.clone(), text: text.clone(), at: *at }
        }
        BotTranscriptEntry::HandoffResult { id, kind, outcome, action, origin, at, .. } => HeadEntry::HandoffResult {
            id: id.clone(),
            line: bot_handoff_result_line(*kind, *outcome, action, origin.as_deref()),
            at: *at,
        },
        BotTranscriptEntry::Routine { id, label, at, .. } => {
            HeadEntry::Routine { id: id.clone(), label: label.clone(), at: *at }
        }
        BotTranscriptEntry::RoutineReport { report, .. } if report.text.trim().is_empty() => return None,
        BotTranscriptEntry::RoutineReport { id, report } => {
            let text = format!("{}: {}", report.routine_name, report.text);
            HeadEntry::RoutineReport { id: id.clone(), text, at: report.at }
        }
        BotTranscriptEntry::Issue { id, status, at, .. } => {
            HeadEntry::Issue { id: id.clone(), open: status == "open", at: *at }
        }
        BotTranscriptEntry::Peer { id, exchange_id, direction, peer_bot_id, peer_name, message_kind, at } => {
            HeadEntry::Peer {
                id: id.clone(),
                exchange_id: exchange_id.clone(),
                direction: match direction {
                    BotPeerDirection::Sent => PeerDirection::Sent,
                    BotPeerDirection::Received => PeerDirection::Received,
                },
                peer_bot_id: peer_bot_id.clone(),
                peer_name: peer_name.clone(),
                message_kind: match message_kind {
                    BotPeerMessageKind::Request => PeerMessageKind::Request,
                    BotPeerMessageKind::Question => PeerMessageKind::Question,
                    BotPeerMessageKind::Result => PeerMessageKind::Result,
                    BotPeerMessageKind::Status | BotPeerMessageKind::Fyi => PeerMessageKind::Notice,
                },
                is_final,
                at: *at,
            }
        }
        _ => return None,
    })
}

impl super::DesktopBots {
    /// A feed of its own on `bot_id`'s conversation, for its head.
    fn follow_bot(&self, bot_id: &str) -> Option<BotLiveFeed> {
        let handle = super::locked(&self.tokio_handle).clone()?;
        let feed = BotLiveFeed::new(self.runtime.live_projection.clone(), self.ui.clone());
        feed.watch(&handle, bot_id);
        Some(feed)
    }

    /// Returns whether the read started; Bots still starting are read on the next round.
    pub(super) fn read_summary_async(self: &std::sync::Arc<Self>, bot_id: &str) -> bool {
        if super::locked(&self.tokio_handle).is_none() {
            return false;
        }
        let projection = self.runtime.live_projection.clone();
        let bot_id = bot_id.to_owned();
        self.spawn(async move {
            let result = projection.summary(&bot_id).await;
            BotUiOutcome::Summary { bot_id, result }
        });
        true
    }

    /// The Bot's photo and its bytes.
    pub(crate) fn canonical_photo(
        &self,
        bot_id: &str,
    ) -> Option<(aiden_bots::avatar_store::BotRendererCanonicalPhoto, Vec<u8>)> {
        use base64::Engine as _;
        let asset_revision = self.photo_revision(bot_id)?;
        let photo = self.photos().content(bot_id, &asset_revision).ok()?;
        let data = base64::engine::general_purpose::STANDARD.encode(&photo.bytes);
        let data_url = format!("data:image/png;base64,{data}");
        Some((aiden_bots::avatar_store::BotRendererCanonicalPhoto { asset_revision, data_url }, photo.bytes))
    }

    pub(crate) fn photo_revision(&self, bot_id: &str) -> Option<String> {
        let bot = self.get_bot(bot_id).ok()??;
        Some(self.photos().view(&bot.id, bot.avatar).ok()?.asset?.asset_revision)
    }

    /// The photo store, as this window changes it.
    pub(crate) fn photos(&self) -> aiden_bots::avatar_store::BotAvatarApplicationAdapter {
        aiden_bots::avatar_store::BotAvatarApplicationAdapter::new(
            std::sync::Arc::clone(&self.runtime.avatar_store),
            "desktop:local",
        )
    }
}
