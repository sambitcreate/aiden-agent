//! Turn-wiring decision helpers for `DESIGN.md` (R5–R7, S241)
//! (`main/services/design-canvas/design-md/turn-wiring.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use crate::design_md::locate::DesignAppRootsFn;
use crate::design_md::support::CancellationToken;
use crate::design_md::tool::{DesignSystemReader, LiveTokensFn, StillAvailableFn};
use crate::design_md::turn::{
    DesignMdOfferStore, DesignMdTurn, DesignMdTurnDeps, DraftReportFn, PlaceStylesFn, TurnLogFn,
};

/// Chat attributes determining whether a turn may offer a `DESIGN.md` draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignOfferableChat {
    /// Bot chat.
    pub bot: bool,
    /// Assistant mode chat.
    pub assistant_mode: bool,
    /// Windowless turn.
    pub windowless: bool,
    /// Workspace permission level (`"none"`, `"read-only"`, `"workspace-write"`, ...).
    pub permission: String,
    /// True when `write_file` is excluded.
    pub write_file_excluded: bool,
}

/// True when the chat could write offered files (not a Bot, assistant, windowless, read-only, or without `write_file`).
pub fn design_offerable(chat: &DesignOfferableChat) -> bool {
    !chat.bot
        && !chat.assistant_mode
        && !chat.windowless
        && chat.permission != "none"
        && chat.permission != "read-only"
        && !chat.write_file_excluded
}

/// Chat attributes determining whether a drafted `DESIGN.md` places a Styles frame at turn end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignStylesPlaceableChat {
    /// Live design apps enabled.
    pub design_live: bool,
    /// Workspace-backed chat.
    pub workspace: bool,
    /// Bot chat.
    pub bot: bool,
    /// Assistant mode chat.
    pub assistant_mode: bool,
    /// Windowless turn.
    pub windowless: bool,
    /// Turn could hold the canvas tools.
    pub canvas_holdable: bool,
    /// `canvas_place_frame` excluded.
    pub place_frame_excluded: bool,
}

/// 5b (S241): true only for an attended desktop workspace turn with live apps enabled and canvas placement allowed.
pub fn design_styles_placeable(chat: &DesignStylesPlaceableChat) -> bool {
    chat.design_live
        && chat.workspace
        && !chat.bot
        && !chat.assistant_mode
        && !chat.windowless
        && chat.canvas_holdable
        && !chat.place_frame_excluded
}

/// True when live apps are enabled and `design_system` is not excluded.
pub fn design_md_live(live: bool, exclude_tool_names: Option<&HashSet<String>>) -> bool {
    live && !exclude_tool_names.is_some_and(|set| set.contains("design_system"))
}

/// Services forwarded into [`design_md_turn_deps`].
pub struct DesignMdTurnServices {
    /// `DESIGN.md` reader.
    pub reader: Arc<dyn DesignSystemReader>,
    /// Shared offer store.
    pub offers: Arc<dyn DesignMdOfferStore>,
    /// App roots resolver.
    pub app_roots: DesignAppRootsFn,
    /// Optional analytics reporter.
    pub report: Option<DraftReportFn>,
    /// Optional logger.
    pub log: Option<TurnLogFn>,
    /// Optional live CSS variable probe.
    pub live_tokens: Option<LiveTokensFn>,
    /// Optional Styles frame placement hook.
    pub place_styles: Option<PlaceStylesFn>,
}

/// Input to [`design_md_turn_deps`].
pub struct DesignMdTurnDepsInput {
    /// Whether live apps + `design_system` are enabled.
    pub live: bool,
    /// Workspace root.
    pub workspace_root: PathBuf,
    /// Whether the chat may receive a draft offer.
    pub offerable: bool,
    /// Whether `ask_user_question` is offered this turn.
    pub ask_offered: bool,
    /// Availability check.
    pub still_available: StillAvailableFn,
    /// Services bundle.
    pub services: DesignMdTurnServices,
}

/// Build [`DesignMdTurnDeps`] when `live` is true, or `None` when disabled.
pub fn design_md_turn_deps(input: DesignMdTurnDepsInput) -> Option<DesignMdTurnDeps> {
    if !input.live {
        return None;
    }
    Some(DesignMdTurnDeps {
        workspace_root: input.workspace_root,
        reader: input.services.reader,
        offers: input.services.offers,
        app_roots: input.services.app_roots,
        config: None,
        still_available: Some(input.still_available),
        offerable: input.offerable,
        ask_offered: input.ask_offered,
        report: input.services.report,
        log: input.services.log,
        draft_for: None,
        live_tokens: input.services.live_tokens,
        place_styles: input.services.place_styles,
        budget_ms: None,
    })
}

/// Minimal turn surface required by [`create_design_note_offers`].
pub trait DesignNoteTurn: Send + Sync {
    /// Status note `DESIGN.md` sentence.
    fn status_sentence<'a>(
        &'a self,
        signal: Option<&'a CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = String> + Send + 'a>>;

    /// Settle the turn.
    fn settle<'a>(&'a self, delivered: bool) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
}

impl DesignNoteTurn for DesignMdTurn {
    fn status_sentence<'a>(
        &'a self,
        signal: Option<&'a CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        Box::pin(DesignMdTurn::status_sentence(self, signal))
    }

    fn settle<'a>(&'a self, delivered: bool) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            DesignMdTurn::settle(self, delivered).await;
            Ok(())
        })
    }
}

/// Logger callback for [`DesignNoteOffers`].
pub type NoteOfferLogFn = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Status-note composer + fire-and-forget settler (`createDesignNoteOffers`).
pub struct DesignNoteOffers {
    live: bool,
    md_turn: Option<Arc<dyn DesignNoteTurn>>,
    signal: CancellationToken,
    log: NoteOfferLogFn,
}

impl DesignNoteOffers {
    /// Append the `DESIGN.md` sentence when `live` and `md_turn` are present.
    pub async fn status_line(&self, line: &str) -> String {
        let (true, Some(turn)) = (self.live, self.md_turn.as_ref()) else {
            return line.to_owned();
        };
        let sentence = turn.status_sentence(Some(&self.signal)).await;
        if sentence.is_empty() { line.to_owned() } else { format!("{line} {sentence}") }
    }

    /// Fire-and-forget settle (spawning on the runtime and logging any error).
    pub fn settle(&self, delivered: bool) {
        let Some(turn) = self.md_turn.clone() else {
            return;
        };
        let log = Arc::clone(&self.log);
        tokio::spawn(async move {
            if let Err(err) = turn.settle(delivered).await {
                log("Could not settle the DESIGN.md offer.", &err);
            }
        });
    }
}

/// Create [`DesignNoteOffers`].
pub fn create_design_note_offers(
    live: bool,
    md_turn: Option<Arc<dyn DesignNoteTurn>>,
    signal: CancellationToken,
    log: NoteOfferLogFn,
) -> DesignNoteOffers {
    DesignNoteOffers { live, md_turn, signal, log }
}
