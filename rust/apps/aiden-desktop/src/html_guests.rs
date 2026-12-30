//! Live guest pages in chats: inline HTML visuals (`HtmlArtifactIframe` in
//! `renderer/components/html-artifact-frame.tsx`, `wrapStoredHtmlArtifact` +
//! `registerGenerativeUiPreviewDocument` in main) and connectors' apps (`McpAppFrame` in
//! `mcp-app-frame.tsx`, whose one-time document is `mcp-apps-document.ts`'s). An app's guest is
//! named `mcp-app:<id>`; its page may load only from the origins its connector declared.
//!
//! The transcript (`aiden_feature_transcript::html_frame`) asks for a preview `src` per presented
//! visual, mounts a frame per visual and routes the guest bridge. This module is the desktop half:
//!
//! - **Preview store** (`generative-ui-preview-store.ts`): one-time `aiden-genui://preview/<token>`
//!   documents, 30 minutes each. The stored HTML is wrapped exactly as main wraps it (inline,
//!   the person's theme). Deviation: React's guest loads Chart.js / Plotly / KaTeX from the
//!   `aiden-genui:` protocol; the offline engine tab cannot reach a protocol handler, so the
//!   libraries the visual references are inlined as the HTML snapshot and export paths already
//!   do (`inlineGenerativeUiHostLibraries`), which swaps in the export CSP (still no network).
//! - **Guest tabs**: each mounted frame with a preview is one offline engine tab
//!   ([`aiden_browser::engine::BrowserEngine::create_guest_page`]) whose `data:` host page
//!   holds the same `<iframe sandbox="allow-scripts">` and relays its bridge messages
//!   ([`aiden_browser::guest_page`]). Its frames draw into a Rune `NativeSurface` in the
//!   transcript slot; pointer, wheel and keys go back to the tab. Deviation: React needs no
//!   process for a visual; the Rune app starts the browser engine when an HTML visual is on
//!   screen (a visual's tab never touches the network: only `data:`/`about:` loads are allowed).
//! - **Off the UI thread**: React's iframe never blocks the renderer on another process, so every
//!   engine call a guest makes (creating its tab, which may boot the engine, resizing, re-theming,
//!   `postMessage`, input, closing) runs in order on one worker thread; a created tab is folded in
//!   on a later tick, and the frame shows its loading well until then.
//! - **Recovery**: a guest page that fails to open shows React's preview error for that visual
//!   only and is retried when the frame mounts again or the engine restarts; only an engine that
//!   cannot run here at all (no binary) disables every visual. Tabs from an engine process that
//!   died are re-created in the new one, as a reloaded iframe would be.

mod pdf_preview;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EngineInput};

use aiden_browser::guest_page::{GuestPage, GuestPageEvent, guest_background_expression, guest_post_expression};
use aiden_feature_transcript::host::HtmlArtifactPreview;
use aiden_feature_transcript::html_frame::{self, GuestMessageSource, HtmlGuestFrame};
use aiden_feature_transcript::mcp_app_frame;
use aiden_genui_core::generative_ui::GENERATIVE_UI_KIT_LIB;
use aiden_genui_core::host_libraries::{generative_ui_library_directory, load_generative_ui_host_libraries_in};
use aiden_genui_core::html::{
    GenerativeUiWrapOptions, inline_generative_ui_host_libraries, parse_generative_ui_theme, wrap_generative_ui_html,
};
use aiden_mcp::apps::document::{PendingMcpAppDocument, take_mcp_app_document};
pub use pdf_preview::{PdfSource, document_opens, document_surface};
use rune::native_surface::{ByteFrame, ColorInfo, Format};
use rune::{El, NativeSurface, Tx};

use crate::app::App;

/// `PREVIEW_TTL_MS`.
const PREVIEW_TTL_MS: u64 = 30 * 60 * 1000;
/// `aiden-genui://preview/` (`GENERATIVE_UI_PROTOCOL_SCHEME` + `GENERATIVE_UI_PREVIEW_HOST`).
const PREVIEW_PREFIX: &str = "aiden-genui://preview/";

struct Preview {
    document: String,
    expires_at: u64,
}

/// A connector's app document, kept while its frame shows it: it can be taken only once, and an
/// engine that restarts needs it again.
struct AppDocument {
    src: String,
    /// `None`: the address had already been used or was too old.
    document: Option<PendingMcpAppDocument>,
}

/// A frame of the transcript that shows a guest page, or the PDF open in the full view.
struct Wanted {
    owner: String,
    src: String,
    title: String,
    pdf: Option<PdfSource>,
}

struct GuestTab {
    tab_id: String,
    src: String,
    surface: NativeSurface,
    frame_id: u64,
    size: (f32, f32),
    scale: f32,
    /// The engine process the tab was created in ([`BrowserEngine::process_generation`]).
    generation: u64,
}

/// A guest page creation the worker finished.
struct Created {
    owner: String,
    tab_id: String,
    src: String,
    size: (f32, f32),
    scale: f32,
    result: Result<(), BrowserEngineError>,
    /// The engine's process generation right after the attempt.
    generation: u64,
}

/// A visual whose guest page failed to open: React's preview error for it alone, until the frame
/// mounts again or the engine process changes.
struct Failed {
    src: String,
    message: String,
    generation: u64,
}

type GuestJob = Box<dyn FnOnce() + Send>;

/// The one thread every guest engine call runs on, in the order the UI asked for them.
struct GuestWorker {
    jobs: Mutex<std::sync::mpsc::Sender<GuestJob>>,
}

impl GuestWorker {
    fn spawn() -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<GuestJob>();
        std::thread::Builder::new()
            .name("aiden-html-guests".to_owned())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .ok()?;
        Some(Self { jobs: Mutex::new(tx) })
    }
}

/// The desktop's preview documents and live guest tabs.
#[derive(Default)]
pub struct HtmlGuests {
    previews: HashMap<String, Preview>,
    /// The apps on screen, by owner.
    apps: HashMap<String, AppDocument>,
    tabs: HashMap<String, GuestTab>,
    /// The size each frame's slot was laid out at (owner -> CSS px).
    sizes: HashMap<String, (f32, f32)>,
    /// Device pixels for each CSS px, as the window draws them.
    scale: f32,
    background: String,
    next_tab: u64,
    /// Why this engine cannot draw any guest page (no engine binary here), shown as React's
    /// preview error instead of a loading well that never fills.
    error: Option<String>,
    /// Owners whose guest page the worker is creating: `(tab id, src)`.
    pending: HashMap<String, (String, String)>,
    /// Owners whose guest page failed to open.
    failed: HashMap<String, Failed>,
    /// Creations the worker finished, folded in on the next tick.
    created: Arc<Mutex<Vec<Created>>>,
    worker: OnceLock<Option<GuestWorker>>,
    pdf_links: pdf_preview::PdfLinks,
}

impl std::fmt::Debug for HtmlGuests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HtmlGuests").field("tabs", &self.tabs.len()).finish_non_exhaustive()
    }
}

impl HtmlGuests {
    /// Why no guest page can be drawn, once the engine has refused one.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The live engine tab drawing `owner`'s guest, if any.
    pub fn tab_id(&self, owner: &str) -> Option<&str> {
        self.tabs.get(owner).map(|t| t.tab_id.as_str())
    }

    /// Whether `owner`'s guest page is still being opened (its loading well shows).
    pub fn opening(&self, owner: &str) -> bool {
        self.pending.contains_key(owner)
    }

    /// Why `owner`'s guest page failed to open, if it did.
    pub fn failure(&self, owner: &str) -> Option<&str> {
        self.failed.get(owner).map(|f| f.message.as_str())
    }

    /// Run `job` on the guest worker after every call queued before it (here, if no thread can start).
    fn enqueue(&self, job: GuestJob) {
        let worker = self.worker.get_or_init(GuestWorker::spawn);
        let job = match worker {
            Some(worker) => match worker.jobs.lock().unwrap_or_else(|e| e.into_inner()).send(job) {
                Ok(()) => return,
                Err(returned) => returned.0,
            },
            None => job,
        };
        job();
    }

    /// Queue an engine call for `owner`'s guest tab, if it has one.
    fn on_tab(
        &self,
        engine: &Arc<dyn BrowserEngine>,
        owner: &str,
        call: impl FnOnce(&dyn BrowserEngine, &str) + Send + 'static,
    ) {
        if let Some(tab) = self.tabs.get(owner) {
            let (engine, tab_id) = (Arc::clone(engine), tab.tab_id.clone());
            self.enqueue(Box::new(move || call(engine.as_ref(), &tab_id)));
        }
    }

    fn close(&self, engine: &Arc<dyn BrowserEngine>, tab_id: String) {
        let engine = Arc::clone(engine);
        self.enqueue(Box::new(move || drop(engine.close_page(&tab_id))));
    }

    fn prune(&mut self, now: u64) {
        self.previews.retain(|_, p| p.expires_at > now);
    }
}

fn background_hex(app: &App) -> String {
    let hex = aiden_feature_transcript::TranscriptHost::markdown_theme(app).pal.background.hex();
    hex.get(..7).unwrap_or("#ffffff").to_owned()
}

/// `registerGenerativeUiPreviewDocument(body)`.
fn register_preview(app: &mut App, document: String) -> String {
    let now = u64::try_from(app.now()).unwrap_or_default();
    app.html_guests.prune(now);
    let token = format!("{}{}", app.env.ids.uuid(), app.env.ids.uuid()).replace('-', "");
    app.html_guests.previews.insert(token.clone(), Preview { document, expires_at: now + PREVIEW_TTL_MS });
    format!("{PREVIEW_PREFIX}{token}")
}

/// `chats:htmlArtifactSrcdoc` → `wrapStoredHtmlArtifact({ chatId, mediaId, theme })`.
pub fn artifact_preview(
    app: &mut App,
    chat_id: &str,
    media_id: &str,
    theme: &serde_json::Value,
) -> Result<Option<HtmlArtifactPreview>, String> {
    let store = std::sync::Arc::clone(app.services.extensions.generative_ui_artifacts());
    let html = store.html_for(chat_id, media_id).map_err(|e| e.to_string())?;
    let artifact = store.artifact_for(chat_id, media_id).map_err(|e| e.to_string())?;
    let (Some(html), Some(artifact)) = (html, artifact) else { return Ok(None) };
    let height = store.height_for(chat_id, media_id).map(|h| h as f32);
    let theme = serde_json::from_value::<aiden_json::Value>(theme.clone()).ok();
    let tokens = parse_generative_ui_theme(theme.as_ref());
    let wrapped = wrap_generative_ui_html(
        &html,
        &artifact.title,
        Some(&tokens),
        &GenerativeUiWrapOptions { inline: true, ..GenerativeUiWrapOptions::default() },
    )?;
    let libraries = load_generative_ui_host_libraries_in(&generative_ui_library_directory()).unwrap_or_default();
    let guest = inline_generative_ui_host_libraries(&wrapped, &libraries, |lib| {
        lib == GENERATIVE_UI_KIT_LIB
            || (aiden_browser::ui_state::referenced_library(&html, lib) && libraries.contains_key(lib))
    })?;
    Ok(Some(HtmlArtifactPreview { src: register_preview(app, guest), height }))
}

/// `guest.postMessage(message, "*")` to `owner`'s guest page.
pub fn post(app: &App, owner: &str, message: &serde_json::Value) {
    let expression = guest_post_expression(message);
    app.html_guests.on_tab(&app.services.browser.engine(), owner, move |engine, tab| {
        drop(engine.interact(tab, "evaluate", serde_json::json!({ "expression": expression })));
    });
}

/// Tells `owner`'s frame that its guest page exists or is gone.
fn set_guest_attached(app: &mut App, owner: &str, attached: bool) {
    if pdf_preview::is_pdf(owner) {
        return;
    }
    match mcp_app_frame::app_id_of_owner(owner) {
        Some(app_id) => mcp_app_frame::set_guest_attached(app, app_id, attached),
        None => html_frame::set_guest_attached(app, owner, attached),
    }
}

/// `noteTab`: a Tab key anywhere in the window, which makes the next guest that takes focus show
/// its focus ring.
pub fn note_keydown(app: &mut App, key: &rune::Key) {
    if *key != rune::Key::Tab {
        return;
    }
    let now = aiden_feature_transcript::TranscriptClock::now_ms(app);
    app.transcript_ui.html_frames.note_keydown("Tab", now);
    app.transcript_ui.mcp_apps.note_keydown("Tab", now);
}

/// `noteBlur`: `owner`'s guest page took or lost the keyboard.
fn guest_focus_changed(app: &mut App, owner: &str, focused: bool) {
    if pdf_preview::is_pdf(owner) {
        return;
    }
    let now = aiden_feature_transcript::TranscriptClock::now_ms(app);
    let app_id = mcp_app_frame::app_id_of_owner(owner);
    let (visuals, apps) = (&mut app.transcript_ui.html_frames, &mut app.transcript_ui.mcp_apps);
    match app_id {
        _ if !focused => {
            visuals.parent_focus_moved(None);
            apps.focus_left_guests(None);
        }
        Some(app_id) => apps.guest_focus_entered(app_id, now),
        None => visuals.guest_focus_entered(owner, now),
    }
}

/// Every frame on screen that shows a guest page. An app's document is taken as soon as its frame
/// has the address, because the address works once and only for a minute.
fn wanted_guests(app: &mut App) -> Vec<Wanted> {
    let visuals = app.transcript_ui.html_frames.frames.iter().filter_map(|(media, frame)| {
        Some(Wanted { owner: media.clone(), src: frame.src.clone()?, title: frame.title.clone(), pdf: None })
    });
    let apps = app.transcript_ui.mcp_apps.frames.values().filter_map(mcp_app_frame::McpAppFrameState::guest_frame);
    let apps: Vec<Wanted> =
        apps.map(|frame| Wanted { owner: frame.owner, src: frame.src, title: frame.title, pdf: None }).collect();
    let mut wanted: Vec<Wanted> = visuals.collect();
    let documents = &mut app.html_guests.apps;
    documents.retain(|owner, held| apps.iter().any(|one| one.owner == *owner && one.src == held.src));
    for one in &apps {
        documents
            .entry(one.owner.clone())
            .or_insert_with(|| AppDocument { src: one.src.clone(), document: take_mcp_app_document(&one.src) });
    }
    wanted.extend(apps);
    wanted.extend(pdf_preview::wanted(app));
    wanted
}

/// The page to open for `wanted`, or why there is none; `None` for a visual whose address lapsed.
fn guest_page(
    guests: &HtmlGuests,
    wanted: &Wanted,
    tab_id: &str,
    background: &str,
) -> Option<Result<GuestPage, String>> {
    if let Some(app) = guests.apps.get(&wanted.owner) {
        let Some(document) = &app.document else { return Some(Err("Reopen the chat to try again.".to_owned())) };
        return Some(Ok(GuestPage::mcp_app(tab_id, &document.html, &wanted.title, &document.csp, background)));
    }
    let preview = guests.previews.get(wanted.src.strip_prefix(PREVIEW_PREFIX)?)?;
    Some(Ok(GuestPage::visual(tab_id, preview.document.clone(), &wanted.title, background)))
}

/// What the worker opens in a tab.
enum Page {
    Guest(GuestPage),
    Pdf(pdf_preview::PdfRequest),
}

impl Page {
    fn open(&self, engine: &dyn BrowserEngine) -> Result<(), BrowserEngineError> {
        match self {
            Self::Guest(page) => engine.create_guest_page(page),
            Self::Pdf(request) => request.open(engine),
        }
    }
}

/// Fold in the guest pages the worker finished opening.
fn fold_created(app: &mut App, engine: &Arc<dyn BrowserEngine>) -> bool {
    let done = std::mem::take(&mut *app.html_guests.created.lock().unwrap_or_else(|e| e.into_inner()));
    let mut changed = false;
    for created in done {
        let current = app
            .html_guests
            .pending
            .get(&created.owner)
            .is_some_and(|(tab, src)| *tab == created.tab_id && *src == created.src);
        if !current {
            // The frame unmounted (or asked for another document) meanwhile: a tab nobody draws closes.
            let in_use = app.html_guests.tabs.values().any(|t| t.tab_id == created.tab_id)
                || app.html_guests.pending.values().any(|(tab, _)| *tab == created.tab_id);
            if created.result.is_ok() && !in_use {
                app.html_guests.close(engine, created.tab_id);
            }
            continue;
        }
        app.html_guests.pending.remove(&created.owner);
        changed = true;
        match created.result {
            Ok(()) => {
                app.html_guests.tabs.insert(
                    created.owner.clone(),
                    GuestTab {
                        tab_id: created.tab_id,
                        src: created.src,
                        surface: NativeSurface::new(),
                        frame_id: 0,
                        size: created.size,
                        scale: created.scale,
                        generation: created.generation,
                    },
                );
                set_guest_attached(app, &created.owner, true);
            }
            Err(error @ BrowserEngineError::SidecarUnavailable(_)) => app.html_guests.error = Some(error.to_string()),
            Err(error) => {
                app.html_guests.failed.insert(
                    created.owner,
                    Failed { src: created.src, message: error.to_string(), generation: created.generation },
                );
            }
        }
    }
    changed
}

/// Mounts, sizes, paints and listens to every presented visual's guest tab. Returns whether
/// anything the transcript draws changed.
pub fn tick(app: &mut App, tx: &mut Tx) -> bool {
    let engine = app.services.browser.engine();
    let mut changed = fold_created(app, &engine);
    let wanted = wanted_guests(app);
    let guests = &app.html_guests;
    if wanted.is_empty() && guests.tabs.is_empty() && guests.pending.is_empty() && guests.failed.is_empty() {
        return changed;
    }
    let is_wanted = |owner: &str, src: Option<&str>| {
        wanted.iter().any(|one| one.owner == owner && src.is_none_or(|src| src == one.src))
    };
    // Frames that unmounted (or whose visual left the chat) close their tab; a failed visual is
    // retried when its frame mounts again (or asks for another document).
    let gone: Vec<String> = app.html_guests.tabs.keys().filter(|owner| !is_wanted(owner, None)).cloned().collect();
    for owner in gone {
        if let Some(tab) = app.html_guests.tabs.remove(&owner) {
            app.html_guests.close(&engine, tab.tab_id);
        }
        app.html_guests.sizes.remove(&owner);
    }
    app.html_guests.pending.retain(|owner, _| is_wanted(owner, None));
    app.html_guests.failed.retain(|owner, failed| is_wanted(owner, Some(&failed.src)));
    if engine.availability().is_err() || app.html_guests.error.is_some() {
        return changed;
    }
    // A new engine process (the old one died or was ended) has none of the old guest tabs:
    // re-create them, and retry visuals that failed in the old process.
    let generation = engine.process_generation();
    let running = engine.is_running();
    let stale: Vec<String> = app
        .html_guests
        .tabs
        .iter()
        .filter(|(_, tab)| !running || tab.generation != generation)
        .map(|(owner, _)| owner.clone())
        .collect();
    for owner in stale {
        app.html_guests.tabs.remove(&owner);
        set_guest_attached(app, &owner, false);
        changed = true;
    }
    app.html_guests.failed.retain(|_, failed| failed.generation == generation);
    changed |= pdf_preview::follow_links(app, &engine, tx);
    let background = background_hex(app);
    let repaint = background != app.html_guests.background;
    app.html_guests.background.clone_from(&background);
    for one in wanted {
        let Wanted { owner, src, .. } = &one;
        let (owner, src) = (owner.clone(), src.clone());
        let Some(&(width, height)) = app.html_guests.sizes.get(&owner) else { continue };
        if app.html_guests.failed.contains_key(&owner) {
            continue;
        }
        let scale = app.html_guests.scale;
        let current = app.html_guests.tabs.get(&owner).map(|t| t.src.clone());
        let opening = app.html_guests.pending.get(&owner).map(|(_, s)| s.clone());
        if current.as_deref() != Some(src.as_str()) && opening.as_deref() != Some(src.as_str()) {
            let tab_id = match (app.html_guests.tabs.get(&owner), app.html_guests.pending.get(&owner)) {
                (Some(tab), _) => tab.tab_id.clone(),
                (None, Some((tab_id, _))) => tab_id.clone(),
                (None, None) => {
                    app.html_guests.next_tab += 1;
                    format!("genui-guest-{}", app.html_guests.next_tab)
                }
            };
            let page = one.pdf.as_ref().map(|pdf| Ok(Page::Pdf(pdf.page(&tab_id, (width, height), scale))));
            let page = page.or_else(|| {
                let page = guest_page(&app.html_guests, &one, &tab_id, &background)?;
                Some(page.map(|page| Page::Guest(page.sized(width, height, scale))))
            });
            let page = match page {
                Some(Ok(page)) => page,
                Some(Err(message)) => {
                    app.html_guests.failed.insert(owner, Failed { src, message, generation });
                    changed = true;
                    continue;
                }
                None => continue,
            };
            app.html_guests.pending.insert(owner.clone(), (tab_id.clone(), src.clone()));
            let (job_engine, created, ui) =
                (Arc::clone(&engine), Arc::clone(&app.html_guests.created), app.services.ui.clone());
            let owner_for_job = owner.clone();
            app.html_guests.enqueue(Box::new(move || {
                let result = page.open(job_engine.as_ref());
                let generation = job_engine.process_generation();
                created.lock().unwrap_or_else(|e| e.into_inner()).push(Created {
                    owner: owner_for_job,
                    tab_id,
                    src,
                    size: (width, height),
                    scale,
                    result,
                    generation,
                });
                ui.wake();
            }));
            changed = true;
        }
        let Some(tab) = app.html_guests.tabs.get_mut(&owner) else { continue };
        let resize =
            (tab.size.0 - width).abs() > 0.5 || (tab.size.1 - height).abs() > 0.5 || (tab.scale - scale).abs() > 0.01;
        if resize {
            tab.size = (width, height);
            tab.scale = scale;
        }
        if let Some(frame) = engine.latest_frame_if_changed(&tab.tab_id, Some(tab.frame_id).filter(|id| *id > 0))
            && frame.frame_id > tab.frame_id
            && frame.width > 0
            && frame.height > 0
        {
            let expected = (frame.width as usize) * (frame.height as usize) * 4;
            let (frame_id, mut pixels) = (frame.frame_id, frame.bgra);
            if pixels.len() >= expected {
                pixels.truncate(expected);
                let bytes = ByteFrame {
                    width: frame.width,
                    height: frame.height,
                    format: Format::Bgra,
                    color: ColorInfo::default(),
                    planes: [pixels, Vec::new()],
                };
                if tab.surface.push_bytes(bytes, frame_id).is_ok() {
                    tab.frame_id = frame_id;
                    changed = true;
                }
            }
        }
        let tab_id = tab.tab_id.clone();
        if resize {
            app.html_guests.on_tab(&engine, &owner, move |engine, tab| drop(engine.resize(tab, width, height, scale)));
        }
        if repaint && one.pdf.is_none() {
            let expression = guest_background_expression(&background);
            app.html_guests.on_tab(&engine, &owner, move |engine, tab| {
                drop(engine.interact(tab, "evaluate", serde_json::json!({ "expression": expression })));
            });
        }
        for event in engine.take_guest_events(&tab_id) {
            match (mcp_app_frame::app_id_of_owner(&owner), event) {
                (Some(app_id), GuestPageEvent::Message(data)) => {
                    mcp_app_frame::receive_guest_message(app, app_id, &data, tx);
                }
                // An app speaks first (`ui/initialize`), so its load says nothing.
                (Some(_), GuestPageEvent::Load) => {}
                (None, GuestPageEvent::Load) => html_frame::guest_loaded(app, &owner),
                (None, GuestPageEvent::Message(data)) => html_frame::receive_guest_message(
                    app,
                    &GuestMessageSource::Guest { media_id: owner.clone() },
                    &data,
                ),
            }
            changed = true;
        }
    }
    if !app.html_guests.tabs.is_empty() && running {
        tx.wake_after(std::time::Duration::from_millis(33));
    }
    changed
}

/// Rune's key as the engine's key name and typed text.
pub(crate) fn key_name_and_text(key: &rune::Key) -> (String, Option<String>) {
    use rune::Key;
    let named = |name: &str| (name.to_owned(), None);
    match key {
        Key::Enter => ("Enter".to_owned(), Some("\r".to_owned())),
        Key::Escape => named("Escape"),
        Key::Tab => ("Tab".to_owned(), Some("\t".to_owned())),
        Key::Backspace => named("Backspace"),
        Key::Delete => named("Delete"),
        Key::Up => named("ArrowUp"),
        Key::Down => named("ArrowDown"),
        Key::Left => named("ArrowLeft"),
        Key::Right => named("ArrowRight"),
        Key::Home => named("Home"),
        Key::End => named("End"),
        Key::PageUp => named("PageUp"),
        Key::PageDown => named("PageDown"),
        Key::Text(s) => (s.clone(), Some(s.clone())),
        // A ⌘ chord's letter: the page is told the key, and nothing is typed.
        Key::Command(c) => (c.to_string(), None),
        other => named(&format!("{other:?}")),
    }
}

fn tab_of(app: &App, owner: &str) -> Option<String> {
    app.html_guests.tab_id(owner).map(str::to_owned)
}

/// The guest page for `frame` (`<iframe title sandbox src>`): the guest tab's live surface,
/// laid out at the slot's size, taking pointer, wheel and keys. `None` when the browser engine
/// cannot run here or cannot draw guest pages (the frame then says why).
pub fn surface_view(app: &App, frame: &HtmlGuestFrame) -> Option<El> {
    app.services.browser.engine().availability().ok()?;
    if app.html_guests.error.is_some() {
        return None;
    }
    let is_app = mcp_app_frame::app_id_of_owner(&frame.owner).is_some();
    if let Some(message) = app.html_guests.failure(&frame.owner) {
        // React's preview error, for this guest only.
        let what = if is_app { "app" } else { "visualization" };
        let theme = aiden_feature_transcript::TranscriptHost::markdown_theme(app);
        return Some(
            rune::col()
                .key(format!("html-guest-error-{}", frame.owner))
                .role("status")
                .w_full()
                .h_full()
                .px(aiden_ui::space::S4)
                .items_center()
                .justify_center()
                .child(
                    rune::text(format!("Could not load this {what}. {message}"))
                        .font(theme.ty.small)
                        .color(theme.pal.text2)
                        .wrap(),
                ),
        );
    }
    Some(live_surface(app, &frame.owner, if is_app { "Loading app" } else { "Loading visualization" }))
}

/// `owner`'s tab where it is on screen, or `loading` until it is open.
fn live_surface(app: &App, owner: &str, loading: &'static str) -> El {
    use rune::{Align, Drag, KeyEvent, Phase, PointerEvent, SurfaceFit, WheelEvent};
    let owner = owner.to_owned();
    let mut view = rune::el().key(format!("html-guest-surface-{owner}")).w_full().h_full().min_w(0.0).focusable(true);
    if let Some(tab) = app.html_guests.tabs.get(&owner) {
        view = view.native_surface(&tab.surface, SurfaceFit::Fill).surface_anchor(Align::Start, Align::Start);
    } else {
        // React's loading well while the guest page is still being opened.
        let theme = aiden_feature_transcript::TranscriptHost::markdown_theme(app);
        view = view
            .fill(theme.pal.well)
            .busy(true)
            .items_center()
            .justify_center()
            .child(rune::text(loading).font(theme.ty.small).color(theme.pal.text3));
    }
    let (o_layout, o_move, o_drag, o_wheel, o_key, o_key_up, o_focus) =
        (owner.clone(), owner.clone(), owner.clone(), owner.clone(), owner.clone(), owner.clone(), owner);
    view.on_layout_tx(move |h: &mut App, [_, _, w, h_px], tx| {
        if w >= 1.0 && h_px >= 1.0 {
            h.html_guests.scale = (tx.scale() * h.zoom_factor()).clamp(1.0, 3.0);
            let previous = h.html_guests.sizes.insert(o_layout.clone(), (w, h_px));
            if previous.is_none() {
                tx.wake_after(std::time::Duration::from_millis(1));
            }
        }
        tx.live_only();
    })
    .on_focus_change(move |h: &mut App, focused: bool, _| guest_focus_changed(h, &o_focus, focused))
    .on_pointer_move_local(move |h: &mut App, p: PointerEvent, tx| {
        h.html_guests.on_tab(&h.services.browser.engine(), &o_move, move |engine, tab| {
            drop(engine.post_input(
                tab,
                EngineInput::Mouse { kind: "move", x: p.x, y: p.y, button: "left", modifiers: 0, clicks: 0 },
            ));
        });
        tx.live_only();
    })
    .on_drag(move |h: &mut App, d: &mut Drag, tx| {
        let kind = match d.phase {
            Phase::Down => "down",
            Phase::Move => "move",
            Phase::Up => "up",
        };
        let (x, y, clicks) = (d.x, d.y, d.clicks.clamp(1, 3) as i32);
        if kind == "down" && pdf_preview::is_pdf(&o_drag) {
            pdf_preview::before_click(h, &o_drag);
        }
        h.html_guests.on_tab(&h.services.browser.engine(), &o_drag, move |engine, tab| {
            drop(engine.post_input(tab, EngineInput::Mouse { kind, x, y, button: "left", modifiers: 0, clicks }));
        });
        if kind == "up" && pdf_preview::is_pdf(&o_drag) {
            pdf_preview::after_click(h, &o_drag);
        }
        tx.live_only();
    })
    .on_wheel(move |h: &mut App, w: WheelEvent, tx| {
        let (x, y, dx, dy) = (w.x, w.y, w.dx.round() as i32, w.dy.round() as i32);
        h.html_guests.on_tab(&h.services.browser.engine(), &o_wheel, move |engine, tab| {
            drop(engine.post_input(tab, EngineInput::Wheel { x, y, dx, dy, modifiers: 0 }));
        });
        tx.live_only();
        true
    })
    .on_key(move |h: &mut App, ev: &KeyEvent, tx| {
        if tab_of(h, &o_key).is_none() || pdf_preview::dialog_takes(&o_key, ev) {
            return false;
        }
        let (key, text) = key_name_and_text(&ev.key);
        let mods = crate::design::page_host::modifier_bits(ev.mods);
        h.html_guests.on_tab(&h.services.browser.engine(), &o_key, move |engine, tab| {
            drop(
                engine.post_input(
                    tab,
                    EngineInput::Key { kind: "down", key: &key, text: text.as_deref(), modifiers: mods },
                ),
            );
        });
        tx.live_only();
        true
    })
    .on_key_up(move |h: &mut App, ev: &KeyEvent, tx| {
        if tab_of(h, &o_key_up).is_none() {
            return false;
        }
        let (key, _) = key_name_and_text(&ev.key);
        let mods = crate::design::page_host::modifier_bits(ev.mods);
        h.html_guests.on_tab(&h.services.browser.engine(), &o_key_up, move |engine, tab| {
            drop(engine.post_input(tab, EngineInput::Key { kind: "up", key: &key, text: None, modifiers: mods }));
        });
        tx.live_only();
        true
    })
}
