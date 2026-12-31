//! The transcript's own view state: what React keeps in component state, keyed by stable row
//! keys so it survives the live-to-saved handoff (transcript.md 2.1, 2.2).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use aiden_composer_core::text_quotes::TextQuoteInput;
use aiden_markdown::ImageView;
use aiden_protocol::Attachment;
use aiden_transcript_core::effects::TranscriptImageConsent;
use aiden_transcript_core::reasoning::{
    ReasoningDisclosureEvent, ReasoningDisclosurePhase, reduce_reasoning_disclosure,
};
use aiden_transcript_core::reveal::{RevealGate, RevealGateInput, advance_streaming_reveal_gate};

use aiden_transcript_core::follow::JUMP_BUTTON_SHOW_DELAY_MS;

use crate::follow::{FollowController, Scrollport};

/// A reasoning row's disclosure.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReasoningUi {
    pub phase: ReasoningDisclosurePhase,
    /// When the fold started (it lands after [`REASONING_FOLD_MS`]).
    pub closing_since: Option<f64>,
    /// The live line kept while it fades out.
    pub last_line: String,
}

/// The fold lands even when no transition reports its end.
pub const REASONING_FOLD_MS: f64 = 320.0;

/// One external image in one scope.
#[derive(Clone, Default)]
pub struct ImageEntry {
    pub consent: TranscriptImageConsent,
    pub image: Option<rune::Image>,
}

/// A streamed reply's release gate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RevealUi {
    pub gate: RevealGate,
    pub wake: Option<f64>,
}

/// What the full view draws for one attachment.
#[derive(Clone)]
pub enum FullViewBody {
    Image(rune::Image),
    /// A PDF, drawn by the host ([`crate::host::TranscriptHost::document_surface`]).
    Document(Rc<Attachment>),
}

/// One image or PDF inside a full-size preview session.
#[derive(Clone)]
pub struct ExpandedImageItem {
    pub attachment_id: String,
    pub name: String,
    /// Bytes, for the dialog's description (`fileSize(preview.size)`).
    pub size: f64,
    pub body: FullViewBody,
}

/// Full-size preview state (`message-attachments.tsx` Dialog lightbox), supporting both a
/// single attachment and a gallery of images and PDFs (`#1128`, `#1202`).
#[derive(Clone)]
pub struct ExpandedImage {
    pub chat_id: Option<String>,
    pub attachment_id: String,
    pub name: String,
    /// Bytes, for the dialog's description (`fileSize(preview.size)`).
    pub size: f64,
    pub body: FullViewBody,
    /// Deduplicated gallery items when opened from a multi-image message or turn.
    pub gallery: Vec<ExpandedImageItem>,
    /// Index into `gallery` of the active image.
    pub active_index: usize,
}

impl ExpandedImage {
    /// Starts a single-image preview session.
    pub fn single(chat_id: Option<String>, item: ExpandedImageItem) -> Self {
        Self {
            chat_id,
            attachment_id: item.attachment_id.clone(),
            name: item.name.clone(),
            size: item.size,
            body: item.body.clone(),
            gallery: vec![item],
            active_index: 0,
        }
    }

    /// Starts a gallery preview session centered on `active_id`, deduplicating items by id.
    pub fn from_gallery(chat_id: Option<String>, items: Vec<ExpandedImageItem>, active_id: &str) -> Option<Self> {
        let mut unique: Vec<ExpandedImageItem> = Vec::with_capacity(items.len());
        let mut seen = BTreeSet::new();
        for item in items {
            if seen.insert(item.attachment_id.clone()) {
                unique.push(item);
            }
        }
        if unique.is_empty() {
            return None;
        }
        let active_index = unique.iter().position(|i| i.attachment_id == active_id).unwrap_or(0);
        let active = &unique[active_index];
        Some(Self {
            chat_id,
            attachment_id: active.attachment_id.clone(),
            name: active.name.clone(),
            size: active.size,
            body: active.body.clone(),
            gallery: unique,
            active_index,
        })
    }

    /// Steps the active image by `delta` (`-1` or `+1`), wrapping around the gallery.
    pub fn step(&mut self, delta: isize) {
        let len = self.gallery.len();
        if len <= 1 {
            return;
        }
        let next = (self.active_index as isize + delta).rem_euclid(len as isize) as usize;
        self.active_index = next;
        let active = &self.gallery[next];
        self.attachment_id = active.attachment_id.clone();
        self.name = active.name.clone();
        self.size = active.size;
        self.body = active.body.clone();
    }
}

/// Right-click context menu state on a transcript image (`message-attachments.tsx` ContextMenu).
/// It opens at the pointer, like Radix's ContextMenu.
#[derive(Clone)]
pub struct ImageContextMenu {
    /// The image the menu acts on (its full view opens from "Open full view").
    pub image: ExpandedImage,
    /// The zero-size anchor drawn inside the pressed image at the pointer (`{preview}-menu-anchor`).
    pub anchor_key: String,
    /// Where the secondary press landed, in the image's own layout points.
    pub x: f32,
    pub y: f32,
    /// The keyboard/pointer highlight among the menu's rows.
    pub highlighted: Option<usize>,
}

/// Live drawn-rect handles (`El::drawn_rect_into`) for an open sticky activity section.
/// Only attached while `open == true`, so on collapse they preserve the exact pre-collapse rects
/// with zero layout-feedback suppression and zero extra view commits.
#[derive(Clone)]
pub struct StickyLives {
    pub section: rune::Live<[f32; 4]>,
    pub header: rune::Live<[f32; 4]>,
}

impl Default for StickyLives {
    fn default() -> Self {
        Self { section: rune::Live::new([f32::NAN; 4]), header: rune::Live::new([f32::NAN; 4]) }
    }
}

/// Everything the transcript remembers between frames.
#[derive(Clone)]
pub struct TranscriptUi {
    /// The chat these states belong to; a different chat starts over.
    pub chat_id: String,
    pub follow: FollowController,
    pub port: Option<Scrollport>,
    /// Latest scrollport position from `SCROLL_KEY`'s `on_scroll_offset` (updated every scroll
    /// frame without rebuilding the view).
    pub scroll_pos: Rc<Cell<Option<rune::ScrollPos>>>,
    /// Whether `SCROLL_KEY` is currently following the tail (`[data-follow="true"]`). Updated on
    /// every `on_scroll_offset`; content shrinkage alone never flips `false` back to `true`.
    pub following: Rc<Cell<bool>>,
    /// Live drawn rect `[x, y, w, h]` of `SCROLL_KEY` in window points (`El::drawn_rect_into`).
    pub viewport_live: rune::Live<[f32; 4]>,
    /// The heights recently open chats' rows had, which outlive a chat switch.
    pub row_heights: Rc<crate::list::RowHeightRecall>,
    /// Current `--scroll-area-sticky-top` inset (measured toolbar height).
    pub sticky_top: Cell<f32>,
    /// Live drawn-rect handles for open sticky activity sections, keyed by feed key.
    pub sticky_lives: RefCell<BTreeMap<String, StickyLives>>,
    pub reasoning: BTreeMap<String, ReasoningUi>,
    /// User messages the reader unfolded.
    pub unfolded: BTreeSet<String>,
    /// The copy action that just succeeded (its key) and when.
    pub copied: Option<(String, f64)>,
    /// The rollback of each turn it was asked for (`turnId`).
    pub turn_checkpoints: BTreeMap<String, crate::turn_checkpoint::TurnCheckpointUi>,
    /// Activity disclosures the reader chose (`None`: the automatic choice).
    pub activity_choice: BTreeMap<String, bool>,
    /// Open live command output panels, by [`crate::command_output_panel::panel_key`].
    pub command_outputs: BTreeMap<String, crate::command_output_panel::CommandOutputPanelUi>,
    /// Sticky-header collapse & focus-return state per activity section (`useStickySectionCollapse`).
    pub sticky_sections: BTreeMap<String, crate::sticky::StickySectionCollapse>,
    /// Code blocks showing their drawing: (document key, block index).
    pub code_previews: BTreeSet<(String, usize)>,
    /// External images: (scope, exact source).
    pub images: BTreeMap<(String, String), ImageEntry>,
    pub reveal: BTreeMap<String, RevealUi>,
    /// The live reply's `generate_image` placeholders (`useImageGenerationSlots`).
    pub image_slots: crate::image_generation::ImageSlotsUi,
    /// The transcript stands far from its end: the jump button shows.
    pub far: bool,
    /// When `far` turned on (the button shows after [`JUMP_BUTTON_SHOW_DELAY_MS`]).
    pub far_since: Option<f64>,
    /// The island the jump button redraws in when its show delay ends (`jump_button`).
    pub jump_island: std::sync::Arc<rune::RetainedRegion>,
    /// Row keys a settled message took over from the live row (`handedOffKeysRef`).
    pub handed_off: BTreeMap<String, String>,
    /// The live row's base and held key (`liveKeyRef`).
    pub live_key: Option<(String, String)>,
    /// The prompt the live run started from and the message it hands over to (`liveRunRef`).
    pub live_run: Option<(String, Option<String>)>,
    /// Reply keys settled rows held at the last sync (`settledReplyKeysRef`).
    pub settled_reply_keys: BTreeSet<String>,
    /// Full-size image preview lightbox currently open, if any.
    pub expanded_image: Option<ExpandedImage>,
    /// Native Mermaid diagram spring-zoom lightbox currently open, if any.
    pub mermaid_lightbox: Option<crate::mermaid::MermaidLightbox>,
    /// Spring-zoom / pan state driving the active Mermaid diagram lightbox.
    pub mermaid_zoom: crate::mermaid::MermaidZoomSlot,
    /// Right-click context menu on a transcript image, if open.
    pub image_context_menu: Option<ImageContextMenu>,
    /// The transcript's hover cards and tooltips, and the floating side panel's dismissal epoch.
    pub hover: crate::hover_surfaces::HoverSurfaces,
    /// Ready fork summary cards expanded by the reader (keyed by `after_message_id`).
    pub fork_summary_open: BTreeSet<String>,
    /// True while a fork summary action (cancel/retry/skip) is in flight.
    pub fork_summary_busy: bool,
    /// Find in chat (`⌘F`, `ChatFindBar`) state.
    pub find: crate::chat_find_bar::ChatFindUi,
    /// Open right-click / Shift+F10 context menu on a settled message.
    pub fork_context_menu: Option<ForkContextMenu>,
    /// Selected text of one finished message, which the Quote button and the message menu offer.
    pub selected_quote: Option<crate::selection_quote::SelectedQuote>,
    /// The quote of a sent message whose whole text shows, if any.
    pub open_quote: Option<crate::quote_cards::OpenQuote>,
    /// Local interactive state overrides for native (`render_ui`) visuals, keyed by `visual.id`.
    pub visual_states: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    /// Pending follow-up prompt confirmation text per visual id (`send` action).
    pub visual_pending_prompts: BTreeMap<String, String>,
    /// Currently expanded HTML visual `(media_id, title)` if any.
    pub visual_expanded_html: Option<(String, String)>,
    /// Every mounted `HtmlArtifactFrame` plus the preview cache and draft heights, which outlive
    /// a chat switch as the TS module-level maps do.
    pub html_frames: crate::html_frame::HtmlFrames,
    /// The connector apps of every open chat (`mcp-app-frame.tsx`).
    pub mcp_apps: crate::mcp_app_frame::McpAppFrames,
    /// Per-HTML-artifact error callout (`media_id -> (kind, message)`), e.g. previous-version
    /// load fallback or export failure.
    pub visual_html_errors: BTreeMap<String, (String, String)>,
    /// The open "Actions for …" menu of an activity row that names a file.
    pub file_menu: aiden_ui::components::file_actions::FileMenuUi,
    /// Native visual id whose caption "Actions for <title>" menu is open.
    pub visual_menu_open: Option<String>,
    /// The lit row of that menu.
    pub visual_menu_highlighted: Option<usize>,
    /// Keep-in-Artifacts feedback per native visual id (`Ok("Kept in Artifacts.")` or `Err(reason)`).
    pub visual_keep_status: BTreeMap<String, Result<String, String>>,
    /// Send-to-canvas feedback per HTML visual `media_id` (`Ok(msg)` or `Err(reason)`).
    pub visual_canvas_status: BTreeMap<String, Result<String, String>>,
    /// HTML visual `media_id`s with a Send-to-canvas placement currently in flight (`busy` guard).
    pub visual_canvas_busy: BTreeSet<String>,
    /// A native visual's `<Disclosure>` open state flipped from its `open` default, keyed by the
    /// node key (`Disclosure`'s own React state; never saved with the visual).
    pub visual_disclosures_toggled: BTreeSet<String>,
    /// A link a visual asked to open, waiting in the "Open this link?" dialog.
    pub link_prompt: Option<String>,
    /// Full v0.4 link-opener state (surface/blocker counts, saved preference, prompt, context menu).
    pub link_opener: aiden_browser::link_opener::LinkOpenerState,
    /// Checkbox state for "Remember my choice" inside `LinkOpenDialog` (defaults to `true` on open).
    pub link_prompt_remember: bool,
    /// Highlighted row in the open link right-click context menu.
    pub link_menu_highlighted: Option<usize>,
    /// Where the open link context menu was asked for, in window points (`clientX`/`clientY`);
    /// `None` opens it at the transcript's top-left inset.
    pub link_menu_at: Option<(i32, i32)>,
    /// Open grabbed-element inspector chip key (`{key}-grabbed-element-chip-{id}`), if any.
    pub grabbed_chip_open: Option<String>,
    /// Grabbed-element chips with "Show more details" expanded.
    pub grabbed_chip_details_open: BTreeSet<String>,
    /// The chart marks under the pointer, which draw Chart.js's hover tooltip.
    pub chart_hover: Option<ChartHover>,
    /// Collapsed subagent generation groups (persists across live-to-saved handoff).
    pub collapsed_subagent_groups: BTreeSet<String>,
    /// Subagent run IDs whose inline Findings disclosure is open.
    pub open_subagent_findings: BTreeSet<String>,
    /// Findings read on open for runs the card has no snapshot for (TS `SubagentRunRow`
    /// `saved` / `readState`): `Some` is the saved snapshot, `None` means it was unavailable.
    pub subagent_findings_reads: BTreeMap<String, Option<Box<aiden_subagents::wire::SubagentRunSnapshot>>>,
    /// Currently focused subagent toggle or chip key, for focus handoff when a group moves.
    pub focused_subagent_key: Option<String>,
    /// Whether that subagent focus showed keyboard focus ring.
    pub focused_subagent_ring: bool,
    /// Last rendered live subagent slot (`"standalone"` vs `"step"`), to detect slot migration.
    pub live_subagent_slot: Option<&'static str>,
    /// Focus key queued for restoration across an unmount/remount slot migration.
    pub pending_subagent_focus: Option<String>,
    /// Subagent cards on screen right now, per group key (generation id) -> mount slots
    /// (`subagent-group-visibility.ts`). The composer pill steps aside while any card of its
    /// batch is on screen.
    pub subagent_groups_on_screen: aiden_transcript_core::subagent_group_visibility::SubagentGroupVisibility,
    /// Card elements (`group:slot`) the latest transcript view drew. Rune reports no
    /// `on_visible(false)` for an element that leaves the tree, so `sync` forgets observed cards
    /// that are no longer drawn (`useObserveSubagentGroup`'s unmount cleanup).
    pub drawn_subagent_cards: RefCell<BTreeSet<String>>,
    /// Opt-in Chat bubbles magnetic turn-card deck state (`TurnDeck`).
    pub turn_deck: crate::turn_deck::TurnDeckUi,
}

impl TranscriptUi {
    /// True while any of these groups' cards is on screen (`isAnySubagentGroupOnScreen`).
    pub fn is_any_subagent_group_on_screen<'a>(&self, group_keys: impl IntoIterator<Item = &'a str>) -> bool {
        self.subagent_groups_on_screen.is_any_on_screen(group_keys)
    }

    /// Records one card slot coming on screen or leaving it (`observeSubagentGroup`).
    pub fn set_subagent_group_on_screen(&mut self, group_key: &str, slot_id: &str, on: bool) {
        let element = format!("{group_key}:{slot_id}");
        let tracker = &mut self.subagent_groups_on_screen;
        if on && !tracker.is_observed(&element) {
            tracker.observe(&element, group_key);
        }
        tracker.report(&[(element.as_str(), on)]);
    }

    /// Observed cards the latest view no longer drew, as `(group_key, slot_id)`: they left the
    /// tree, so their `useObserveSubagentGroup` cleanup is due.
    pub fn undrawn_subagent_cards(&self) -> Vec<(String, String)> {
        let drawn = self.drawn_subagent_cards.borrow();
        self.subagent_groups_on_screen
            .observed_elements()
            .filter(|(element, _)| !drawn.contains(*element))
            .filter_map(|(element, group)| {
                let slot = element.strip_prefix(group)?.strip_prefix(':')?;
                Some((group.to_owned(), slot.to_owned()))
            })
            .collect()
    }

    /// The card left the tree (`useObserveSubagentGroup` cleanup).
    pub fn forget_subagent_group_card(&mut self, group_key: &str, slot_id: &str) {
        self.subagent_groups_on_screen.unobserve(&format!("{group_key}:{slot_id}"));
    }
}

/// Chart.js's active tooltip elements: the chart's key, each mark's `(dataset, row)`, and the
/// canvas size they were found at (the tooltip is placed against the same geometry).
#[derive(Clone, Debug, PartialEq)]
pub struct ChartHover {
    pub key: String,
    pub items: Vec<(usize, usize)>,
    pub size: [f32; 2],
}

/// Context menu state on a settled message (`DelegatedForkContextMenu`): Copy and Quote for text
/// selected in it, and its forks.
#[derive(Clone, Debug, PartialEq)]
pub struct ForkContextMenu {
    /// The text selected in the message when the menu opened.
    pub selected: Option<TextQuoteInput>,
    /// The forks the message offers.
    pub fork: Option<ForkMenuTarget>,
    /// The zero-size anchor drawn inside the pressed row at the pointer (`{row}-fork-menu-anchor`).
    pub anchor_key: String,
    /// Where the secondary press landed, in the row's own layout points (Radix opens the
    /// context menu at the pointer).
    pub x: f32,
    pub y: f32,
    pub highlighted: Option<usize>,
}

/// What the fork entries of a [`ForkContextMenu`] fork.
#[derive(Clone, Debug, PartialEq)]
pub struct ForkMenuTarget {
    pub message_id: String,
    pub position: aiden_transcript_core::effects::ForkPosition,
    pub can_summarize: bool,
}

impl Default for TranscriptUi {
    fn default() -> Self {
        Self {
            chat_id: String::new(),
            follow: FollowController::default(),
            port: None,
            scroll_pos: Rc::new(Cell::new(None)),
            following: Rc::new(Cell::new(true)),
            viewport_live: rune::Live::new([f32::NAN; 4]),
            row_heights: Rc::default(),
            sticky_top: Cell::new(0.0),
            sticky_lives: RefCell::new(BTreeMap::new()),
            reasoning: BTreeMap::new(),
            unfolded: BTreeSet::new(),
            copied: None,
            turn_checkpoints: BTreeMap::new(),
            activity_choice: BTreeMap::new(),
            command_outputs: BTreeMap::new(),
            sticky_sections: BTreeMap::new(),
            code_previews: BTreeSet::new(),
            images: BTreeMap::new(),
            reveal: BTreeMap::new(),
            image_slots: crate::image_generation::ImageSlotsUi::default(),
            far: false,
            far_since: None,
            jump_island: std::sync::Arc::default(),
            handed_off: BTreeMap::new(),
            live_key: None,
            live_run: None,
            settled_reply_keys: BTreeSet::new(),
            expanded_image: None,
            mermaid_lightbox: None,
            mermaid_zoom: crate::mermaid::MermaidZoomSlot::default(),
            image_context_menu: None,
            hover: crate::hover_surfaces::HoverSurfaces::default(),
            fork_summary_open: BTreeSet::new(),
            fork_summary_busy: false,
            find: crate::chat_find_bar::ChatFindUi::default(),
            fork_context_menu: None,
            selected_quote: None,
            open_quote: None,
            visual_states: BTreeMap::new(),
            visual_pending_prompts: BTreeMap::new(),
            visual_expanded_html: None,
            html_frames: crate::html_frame::HtmlFrames::default(),
            mcp_apps: crate::mcp_app_frame::McpAppFrames::default(),
            visual_html_errors: BTreeMap::new(),
            file_menu: aiden_ui::components::file_actions::FileMenuUi::default(),
            visual_menu_open: None,
            visual_menu_highlighted: None,
            visual_keep_status: BTreeMap::new(),
            visual_canvas_status: BTreeMap::new(),
            visual_canvas_busy: BTreeSet::new(),
            visual_disclosures_toggled: BTreeSet::new(),
            link_prompt: None,
            link_opener: aiden_browser::link_opener::LinkOpenerState::new(
                None,
                aiden_browser::link_routing::BrowserLinkOpening::Ask,
            ),
            link_prompt_remember: true,
            link_menu_highlighted: None,
            link_menu_at: None,
            grabbed_chip_open: None,
            grabbed_chip_details_open: BTreeSet::new(),
            chart_hover: None,
            collapsed_subagent_groups: BTreeSet::new(),
            open_subagent_findings: BTreeSet::new(),
            subagent_findings_reads: BTreeMap::new(),
            focused_subagent_key: None,
            focused_subagent_ring: false,
            live_subagent_slot: None,
            pending_subagent_focus: None,
            drawn_subagent_cards: RefCell::new(BTreeSet::new()),
            subagent_groups_on_screen: Default::default(),
            turn_deck: crate::turn_deck::TurnDeckUi::default(),
        }
    }
}

impl std::fmt::Debug for TranscriptUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscriptUi").field("chat_id", &self.chat_id).finish_non_exhaustive()
    }
}

/// How long Copied shows.
pub const COPIED_MS: f64 = 1_500.0;

impl TranscriptUi {
    /// Starts over for another chat (consent never crosses chats).
    pub fn open_chat(&mut self, chat_id: &str) {
        if self.chat_id != chat_id {
            let port = self.port;
            let scroll_pos = self.scroll_pos.clone();
            let following = self.following.clone();
            following.set(true);
            let viewport_live = self.viewport_live.clone();
            let row_heights = self.row_heights.clone();
            row_heights.leave(|key| self.disclosed(key));
            let sticky_top = self.sticky_top.clone();
            let mut link_opener = self.link_opener.clone();
            let html_frames = std::mem::take(&mut self.html_frames);
            let mcp_apps = std::mem::take(&mut self.mcp_apps);
            link_opener.cancel_prompt();
            link_opener.close_menu();
            *self = TranscriptUi {
                chat_id: chat_id.to_owned(),
                port,
                scroll_pos,
                following,
                viewport_live,
                row_heights,
                sticky_top,
                link_opener,
                html_frames,
                mcp_apps,
                ..TranscriptUi::default()
            };
            if let Some(port) = &mut self.port {
                self.follow.reset(port);
            }
        }
    }

    /// Whether the reader opened something in row `key`: this state starts over with its chat.
    fn disclosed(&self, key: &str) -> bool {
        let own = |k: &str| k.strip_prefix(key).is_some_and(|rest| rest.starts_with('-'));
        self.unfolded.contains(key)
            || self.activity_choice.keys().any(|k| own(k))
            || self.reasoning.keys().any(|k| own(k))
            || self.command_outputs.keys().any(|k| own(k))
            || self.code_previews.iter().any(|(doc, _)| own(doc))
    }

    /// Closes the command output panels of rows that left. The Cards work trace goes when it
    /// closes, with every panel in it.
    pub(crate) fn retain_command_outputs(&mut self, keep: impl Fn(&String) -> bool) {
        let trace = self.turn_deck.work_trace_open.as_deref().map(crate::turn_deck::trace_feed_key);
        self.command_outputs.retain(|k, _| match &trace {
            Some(trace) if k.starts_with(trace.as_str()) => true,
            _ => keep(k) && !crate::turn_deck::is_trace_key(k),
        });
    }

    /// The next frame of the live output subscription `id`. `false` when its panel is closed.
    pub fn apply_command_output_frame(
        &mut self,
        id: u64,
        frame: &aiden_shared::command_output::CommandOutputFrame,
    ) -> bool {
        self.command_outputs.values_mut().any(|panel| panel.apply(id, frame))
    }

    /// A reasoning row's disclosure state.
    pub fn reasoning(&self, key: &str) -> ReasoningUi {
        self.reasoning.get(key).cloned().unwrap_or_default()
    }

    /// The reader pressed a reasoning header.
    pub fn toggle_reasoning(&mut self, key: &str, animate: bool, now: f64) {
        let entry = self.reasoning.entry(key.to_owned()).or_default();
        entry.phase = reduce_reasoning_disclosure(entry.phase, ReasoningDisclosureEvent::Toggle { animate });
        entry.closing_since = (entry.phase == ReasoningDisclosurePhase::Closing).then_some(now);
    }

    /// Forgets the disclosure state of rows that left (a new answer starts closed).
    pub fn retain_rows(&mut self, live: &BTreeSet<String>) {
        self.reasoning.retain(|k, _| live.contains(k));
        self.activity_choice.retain(|k, _| live.contains(k));
        self.sticky_sections.retain(|k, _| live.contains(k));
        self.sticky_lives.borrow_mut().retain(|k, _| live.contains(k));
        self.reveal.retain(|k, _| live.contains(k));
    }

    /// Whether the transcript scrollport is currently following the tail (`[data-follow="true"]`).
    pub fn is_following(&self) -> bool {
        if self.scroll_pos.get().is_some() {
            return self.following.get();
        }
        self.port.map_or_else(|| self.follow.following(), |p| p.distance() <= 1.0)
    }

    /// Returns (or creates) the live drawn-rect handles for an open sticky activity section.
    pub fn sticky_lives_for(&self, key: &str) -> StickyLives {
        self.sticky_lives.borrow_mut().entry(key.to_owned()).or_default().clone()
    }

    /// Builds [`crate::sticky::StickyCollapseGeometry`] from the latest measured viewport, section,
    /// and drawn header rects for `key`.
    pub fn sticky_geometry(&self, key: &str) -> Option<crate::sticky::StickyCollapseGeometry> {
        let viewport = self.viewport_live.get();
        if !viewport[1].is_finite() || !viewport[3].is_finite() {
            return None;
        }
        let lives = self.sticky_lives.borrow().get(key).cloned()?;
        let section = lives.section.get();
        let header = lives.header.get();
        if !section[1].is_finite() || !header[1].is_finite() || !header[3].is_finite() {
            return None;
        }
        Some(crate::sticky::StickyCollapseGeometry {
            follow: self.is_following(),
            viewport_top: viewport[1],
            viewport_bottom: viewport[1] + viewport[3],
            sticky_top: self.sticky_top.get().max(0.0),
            section_top: section[1],
            header_top: header[1],
            header_bottom: header[1] + header[3],
        })
    }

    /// Reconciles an activity feed's open/closed state with [`crate::sticky::StickySectionCollapse`]:
    /// restores scroll when a visibly stuck header collapses while not tail-following.
    pub fn sync_activity_collapse(
        &mut self,
        key: &str,
        open: bool,
        geom: Option<crate::sticky::StickyCollapseGeometry>,
        tx: &mut rune::Tx,
    ) -> crate::sticky::StickyCollapseOutcome {
        let outcome = self.sticky_sections.entry(key.to_owned()).or_default().sync_open(open, geom);
        if !open {
            self.file_menu.close_under(&format!("{key}-file-"));
            self.sticky_lives.borrow_mut().remove(key);
        }
        if outcome.restore_scroll
            && let Some(g) = geom
        {
            // Matches `section.scrollIntoView({ block: "start", behavior: "auto" })` with
            // `.transcript-sticky-section { scroll-margin-top: var(--scroll-area-sticky-top, 0px); }`.
            tx.scroll_key_to(key.to_owned(), g.sticky_top.max(0.0));
        }
        outcome
    }

    /// The reader asked to load an image; `true` when the host should fetch it.
    pub fn press_image(&mut self, scope: &str, src: &str) -> bool {
        self.images.entry((scope.to_owned(), src.to_owned())).or_default().consent.press_load()
    }

    /// The host's fetch finished.
    pub fn image_fetched(&mut self, scope: &str, src: &str, result: Result<rune::Image, Option<String>>) {
        let entry = self.images.entry((scope.to_owned(), src.to_owned())).or_default();
        match result {
            Ok(image) => {
                entry.consent.fetched(Ok(()));
                entry.image = Some(image);
            }
            Err(message) => entry.consent.fetched(Err(message)),
        }
    }

    /// The host's fetch of `src` finished: every scope waiting on it updates.
    pub fn image_fetched_src(&mut self, src: &str, result: Result<rune::Image, Option<String>>) {
        let scopes: Vec<String> = self
            .images
            .iter()
            .filter(|((_, s), e)| s == src && e.consent.loading)
            .map(|((scope, _), _)| scope.clone())
            .collect();
        for scope in scopes {
            self.image_fetched(&scope, src, result.clone());
        }
    }

    /// The transcript stood far from its end, or came back.
    pub fn set_far(&mut self, far: bool, now: f64) {
        if far != self.far {
            self.far = far;
            self.far_since = far.then_some(now);
        }
    }

    /// The jump button shows: far for at least [`JUMP_BUTTON_SHOW_DELAY_MS`].
    pub fn jump_visible(&self, now: f64) -> bool {
        self.far && self.far_since.is_some_and(|since| now >= since + JUMP_BUTTON_SHOW_DELAY_MS)
    }

    /// What a document in `scope` shows for `src`.
    pub fn image_view(&self, scope: &str, src: &str) -> ImageView {
        match self.images.get(&(scope.to_owned(), src.to_owned())) {
            Some(ImageEntry { image: Some(image), consent }) if consent.loaded => ImageView::Loaded(image.clone()),
            Some(ImageEntry { consent, .. }) => {
                ImageView::Placeholder { loading: consent.loading, error: consent.error.clone() }
            }
            None => ImageView::default(),
        }
    }

    /// Advances a streamed reply's release gate; returns the visible prefix.
    pub fn advance_reveal(&mut self, key: &str, input: RevealGateInput<'_>, now: f64) -> String {
        let entry = self.reveal.entry(key.to_owned()).or_default();
        let (gate, wake) = advance_streaming_reveal_gate(&entry.gate, input, now);
        entry.gate = gate;
        entry.wake = wake;
        entry.gate.text.clone()
    }

    /// The visible prefix a reveal last released.
    pub fn revealed(&self, key: &str) -> Option<&str> {
        self.reveal.get(key).map(|r| r.gate.text.as_str())
    }

    /// Time-driven housekeeping: folds that landed and Copied that expired. Returns the next
    /// time anything here needs a frame.
    pub fn tick(&mut self, now: f64) -> Option<f64> {
        let mut next: Option<f64> = None;
        let mut soon = |t: f64| next = Some(next.map_or(t, |n: f64| n.min(t)));
        for r in self.reasoning.values_mut() {
            if let Some(since) = r.closing_since {
                if now >= since + REASONING_FOLD_MS {
                    r.phase = reduce_reasoning_disclosure(r.phase, ReasoningDisclosureEvent::Closed);
                    r.closing_since = None;
                } else {
                    soon(since + REASONING_FOLD_MS);
                }
            }
        }
        if let Some((_, at)) = &self.copied {
            if now >= at + COPIED_MS {
                self.copied = None;
            } else {
                soon(at + COPIED_MS);
            }
        }
        for r in self.reveal.values() {
            if let Some(w) = r.wake {
                soon(w);
            }
        }
        if let Some(since) = self.far_since
            && self.far
            && now < since + JUMP_BUTTON_SHOW_DELAY_MS
        {
            soon(since + JUMP_BUTTON_SHOW_DELAY_MS);
        }
        next
    }
}
