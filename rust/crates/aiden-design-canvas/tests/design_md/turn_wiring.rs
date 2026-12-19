//! port-of: main/services/design-canvas/design-md/turn-wiring.test.ts

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_design_canvas::design_md::draft::LiveVarsPayload;
use aiden_design_canvas::design_md::locate::{DesignAppRootsResult, LocatedDesignMd};
use aiden_design_canvas::design_md::offers::DesignMdOffer;
use aiden_design_canvas::design_md::reader::{DesignMdReader, DesignMdState};
use aiden_design_canvas::design_md::support::{CancellationToken, DesignPromptMode, design_mode_prompt_section};
use aiden_design_canvas::design_md::turn::DesignMdOfferStore;
use aiden_design_canvas::design_md::turn_wiring::{
    DesignMdTurnDepsInput, DesignMdTurnServices, DesignNoteTurn, DesignOfferableChat, DesignStylesPlaceableChat,
    create_design_note_offers, design_md_live, design_md_turn_deps, design_offerable, design_styles_placeable,
};

struct NoopOffers;
impl DesignMdOfferStore for NoopOffers {
    fn offer_for<'a>(
        &'a self,
        _workspace_root: &'a Path,
        _app_root: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<DesignMdOffer>> + Send + 'a>> {
        Box::pin(async { None })
    }
    fn settle<'a>(&'a self, _key: &'a str, _delivered: bool) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
}

fn base_chat() -> DesignOfferableChat {
    DesignOfferableChat {
        bot: false,
        assistant_mode: false,
        windowless: false,
        permission: "workspace-write".to_owned(),
        write_file_excluded: false,
    }
}

fn base_services() -> DesignMdTurnServices {
    DesignMdTurnServices {
        reader: Arc::new(DesignMdReader::default()),
        offers: Arc::new(NoopOffers),
        app_roots: Arc::new(|_, _, _| {
            Box::pin(async { Ok(DesignAppRootsResult { roots: vec![".".to_owned()], more: 0 }) })
        }),
        report: None,
        log: None,
        live_tokens: None,
        place_styles: None,
    }
}

/// ts: only a chat that could write the files gets an offer
#[test]
fn only_a_chat_that_could_write_the_files_gets_an_offer() {
    let chat = base_chat();
    assert!(design_offerable(&chat));

    let mut c = chat.clone();
    c.bot = true;
    assert!(!design_offerable(&c), "a Bot");

    let mut c = chat.clone();
    c.assistant_mode = true;
    assert!(!design_offerable(&c), "the assistant");

    let mut c = chat.clone();
    c.windowless = true;
    assert!(!design_offerable(&c), "a windowless turn");

    let mut c = chat.clone();
    c.permission = "none".to_owned();
    assert!(!design_offerable(&c), "no access");

    let mut c = chat.clone();
    c.permission = "read-only".to_owned();
    assert!(!design_offerable(&c), "read-only");

    let mut c = chat;
    c.write_file_excluded = true;
    assert!(!design_offerable(&c), "write_file excluded");
}

/// ts: the DESIGN.md turn exists only with the live flag, and carries the turn's offer conditions
#[tokio::test]
async fn the_design_md_turn_exists_only_with_the_live_flag_and_carries_the_turns_offer_conditions() {
    let off = design_md_turn_deps(DesignMdTurnDepsInput {
        live: false,
        workspace_root: PathBuf::from("/ws"),
        offerable: true,
        ask_offered: false,
        still_available: Arc::new(|| Box::pin(async { true })),
        services: base_services(),
    });
    assert!(off.is_none());

    let deps = design_md_turn_deps(DesignMdTurnDepsInput {
        live: true,
        workspace_root: PathBuf::from("/ws"),
        offerable: true,
        ask_offered: false,
        still_available: Arc::new(|| Box::pin(async { true })),
        services: base_services(),
    })
    .expect("live deps");
    assert_eq!(deps.workspace_root, PathBuf::from("/ws"));
    assert!(deps.offerable);
    assert!(!deps.ask_offered);
    assert!(deps.still_available.expect("still_available")().await);
    // Sanity check reader works through forwarded Arc.
    let missing = deps
        .reader
        .read(
            Path::new("/ws"),
            &LocatedDesignMd::Missing { searched: Vec::new(), override_wait: None },
            Default::default(),
        )
        .await
        .expect("read missing");
    assert!(matches!(missing, DesignMdState::Missing { .. }));
}

/// ts: a turn that excludes design_system gets no DESIGN.md glue and no prompt bullet naming the tool
#[test]
fn a_turn_that_excludes_design_system_gets_no_design_md_glue_and_no_prompt_bullet_naming_the_tool() {
    let excluded: HashSet<String> = HashSet::from(["design_system".to_owned()]);
    let other: HashSet<String> = HashSet::from(["write_file".to_owned()]);
    assert!(design_md_live(true, None));
    assert!(design_md_live(true, Some(&other)));
    assert!(!design_md_live(false, None));
    assert!(!design_md_live(true, Some(&excluded)));
    assert!(
        !design_mode_prompt_section(design_md_live(true, Some(&excluded)), DesignPromptMode::Limited)
            .contains("design_system")
    );
    assert!(
        design_mode_prompt_section(design_md_live(true, None), DesignPromptMode::Limited).contains("design_system")
    );
}

struct FakeTurn {
    calls: Arc<Mutex<Vec<String>>>,
}

impl DesignNoteTurn for FakeTurn {
    fn status_sentence<'a>(
        &'a self,
        _signal: Option<&'a CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        let calls = Arc::clone(&self.calls);
        Box::pin(async move {
            calls.lock().expect("lock").push("md.sentence".to_owned());
            "DESIGN.md: \"DESIGN.md\" (0 errors, 0 warnings).".to_owned()
        })
    }

    fn settle<'a>(&'a self, delivered: bool) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        let calls = Arc::clone(&self.calls);
        Box::pin(async move {
            calls.lock().expect("lock").push(format!("md.settle {delivered}"));
            Ok(())
        })
    }
}

/// ts: flag on it carries the DESIGN.md sentence, and settle settles the DESIGN.md turn
#[tokio::test]
async fn flag_on_it_carries_the_design_md_sentence_and_settle_settles_the_design_md_turn() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let md_turn = Arc::new(FakeTurn { calls: Arc::clone(&calls) });
    let notes = create_design_note_offers(true, Some(md_turn), CancellationToken::new(), Arc::new(|_, _| {}));
    assert_eq!(
        notes.status_line("Canvas: 1 page.").await,
        "Canvas: 1 page. DESIGN.md: \"DESIGN.md\" (0 errors, 0 warnings)."
    );
    notes.settle(true);
    tokio::task::yield_now().await;
    assert_eq!(*calls.lock().expect("lock"), vec!["md.sentence".to_owned(), "md.settle true".to_owned()]);
}

/// ts: flag off the status line is the plain line, and nothing is read or settled
#[tokio::test]
async fn flag_off_the_status_line_is_the_plain_line_and_nothing_is_read_or_settled() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let _unused = FakeTurn { calls: Arc::clone(&calls) };
    let notes = create_design_note_offers(false, None, CancellationToken::new(), Arc::new(|_, _| {}));
    assert_eq!(notes.status_line("Canvas: 1 page.").await, "Canvas: 1 page.");
    notes.settle(true);
    let bare = create_design_note_offers(true, None, CancellationToken::new(), Arc::new(|_, _| {}));
    assert_eq!(bare.status_line("Canvas: 1 page.").await, "Canvas: 1 page.");
    tokio::task::yield_now().await;
    assert!(calls.lock().expect("lock").is_empty());
}

/// ts: designMdTurnDeps forwards liveTokens and placeStyles when given, and leaves them out otherwise
#[tokio::test]
async fn design_md_turn_deps_forwards_live_tokens_and_place_styles_when_given_and_leaves_them_out_otherwise() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let h1 = Arc::clone(&heard);
    let h2 = Arc::clone(&heard);
    let mut services = base_services();
    services.live_tokens = Some(Arc::new(move |app_root, _| {
        let h = Arc::clone(&h1);
        Box::pin(async move {
            h.lock().expect("lock").push(format!("live {app_root}"));
            Ok(Some(LiveVarsPayload { root_font_size: 16.0, vars: Vec::new() }))
        })
    }));
    services.place_styles = Some(Arc::new(move |app_root| {
        let h = Arc::clone(&h2);
        Box::pin(async move {
            h.lock().expect("lock").push(format!("place {app_root}"));
            Ok(())
        })
    }));

    let deps = design_md_turn_deps(DesignMdTurnDepsInput {
        live: true,
        workspace_root: PathBuf::from("/ws"),
        offerable: true,
        ask_offered: true,
        still_available: Arc::new(|| Box::pin(async { true })),
        services,
    })
    .expect("deps");

    let live_res = deps.live_tokens.expect("live_tokens")("web".to_owned(), Some(CancellationToken::new()))
        .await
        .expect("live ok");
    assert_eq!(live_res, Some(LiveVarsPayload { root_font_size: 16.0, vars: Vec::new() }));
    deps.place_styles.expect("place_styles")("web".to_owned()).await.expect("place ok");
    assert_eq!(*heard.lock().expect("lock"), vec!["live web".to_owned(), "place web".to_owned()]);

    let bare = design_md_turn_deps(DesignMdTurnDepsInput {
        live: true,
        workspace_root: PathBuf::from("/ws"),
        offerable: true,
        ask_offered: true,
        still_available: Arc::new(|| Box::pin(async { true })),
        services: base_services(),
    })
    .expect("bare");
    assert!(bare.live_tokens.is_none());
    assert!(bare.place_styles.is_none());

    let mut off_services = base_services();
    off_services.live_tokens = Some(Arc::new(|_, _| Box::pin(async { Ok(None) })));
    assert!(
        design_md_turn_deps(DesignMdTurnDepsInput {
            live: false,
            workspace_root: PathBuf::from("/ws"),
            offerable: true,
            ask_offered: true,
            still_available: Arc::new(|| Box::pin(async { true })),
            services: off_services,
        })
        .is_none()
    );
}

/// ts: designStylesPlaceable is false for a Bot, the assistant, a windowless chat, a chat with canvas_place_frame excluded, a non-workspace chat or the flag off, and true for an attended desktop workspace chat
#[test]
fn design_styles_placeable_checks_all_attended_desktop_workspace_conditions() {
    let attended = DesignStylesPlaceableChat {
        design_live: true,
        workspace: true,
        bot: false,
        assistant_mode: false,
        windowless: false,
        canvas_holdable: true,
        place_frame_excluded: false,
    };
    assert!(design_styles_placeable(&attended));

    let mut c = attended.clone();
    c.design_live = false;
    assert!(!design_styles_placeable(&c));

    let mut c = attended.clone();
    c.workspace = false;
    assert!(!design_styles_placeable(&c));

    let mut c = attended.clone();
    c.bot = true;
    assert!(!design_styles_placeable(&c));

    let mut c = attended.clone();
    c.assistant_mode = true;
    assert!(!design_styles_placeable(&c));

    let mut c = attended.clone();
    c.windowless = true;
    assert!(!design_styles_placeable(&c));

    let mut c = attended.clone();
    c.canvas_holdable = false;
    assert!(!design_styles_placeable(&c));

    let mut c = attended;
    c.place_frame_excluded = true;
    assert!(!design_styles_placeable(&c));
}
