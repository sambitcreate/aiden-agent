//! Annotate (`renderer/components/browser-panel.tsx` `annotate` / `previewAnnotation` /
//! `submitAnnotation` / `cancelAnnotation`, the service's `annotate`, `annotation_preview`,
//! `annotation_reset` and `annotation_submit` actions, and the composer's annotation `receive`).
//!
//! ⌘. or the Annotate button starts TS's picker in the page; the click it parks opens
//! [`aiden_feature_browser::annotation::AnnotationEditor`] over a fresh snapshot. Style changes
//! preview in the page (debounced, serialized: a cancel resets the page after any preview), and
//! "Add to chat" crops and paints the frame and puts the annotation into the composer.

use aiden_browser::annotation_capture::AnnotationPaintColors;
use aiden_browser::annotation_pick::{
    AnnotationPick, cancel_annotation_picker, poll_annotation_picker, sanitize_picked_annotation,
    start_annotation_picker,
};
use aiden_browser::annotation_preview::{
    BrowserAnnotationPreviewInput, build_browser_annotation_preview_apply_expression,
    build_browser_annotation_preview_reset_expression,
};
use aiden_browser::annotation_raster::capture_browser_annotation;
use aiden_browser::annotations::{
    BrowserAnnotationExtras, BrowserAnnotationPreviewQueue, ElementStyleChange, PreviewTimer, StyleChangeValue,
    browser_annotation_attachments, browser_annotation_context, schedule_browser_annotation_preview,
};
use aiden_browser::grab_runtime::grab_eval;
use aiden_feature_browser::annotation::{ANNOTATION_FIRST_CONTROL_KEY, ANNOTATION_PREVIEW_DELAY_MS, AnnotationEditor};
use rune::Tx;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};

use crate::app::App;

/// The isolated world the service's `evaluate(…, isolated = true)` uses.
pub const ANNOTATION_WORLD: &str = "aiden-browser";
/// How often the picker's parked click is read.
const PICK_POLL_MS: u64 = 60;
/// `BROWSER_ANNOTATION_UNAVAILABLE`.
pub const BROWSER_ANNOTATION_UNAVAILABLE: &str = "The chat composer is not available. Finish the current question or return to a chat, then add this annotation again. Your selection is kept here.";
/// The Annotate button, which takes focus back when the editor closes.
const ANNOTATE_BUTTON_KEY: &str = "browser-annotate-btn";

/// `annotate()`: toggles the picker, or closes an open editor.
pub fn annotate(app: &mut App, tab_id: &str, tx: &mut Tx) {
    if app.browser.grab.session.as_ref().is_some_and(|s| s.tab_id == tab_id) {
        crate::browser_grab::stop(app, crate::browser_grab::GrabEndReason::Cancelled);
    }
    if app.browser.ui.annotation.is_some() {
        cancel(app, tx);
        return;
    }
    if let Some(picking) = app.browser.ui.annotation_picking.take() {
        drop(cancel_annotation_picker(app.services.browser.engine().as_ref(), &picking));
        return;
    }
    let engine = app.services.browser.engine();
    match start_annotation_picker(engine.as_ref(), tab_id) {
        Ok(()) => {
            app.browser.ui.annotation_picking = Some(tab_id.to_owned());
            tx.wake_after(std::time::Duration::from_millis(PICK_POLL_MS));
        }
        Err(err) => app.browser.ui.error = Some(err.to_string()),
    }
}

/// The page-side Escape and ⌘. while picking (the picker's own capture-phase keydown).
pub fn intercept_page_key(app: &mut App, tab_id: &str, kind: &str, key: &str, mods: u32, tx: &mut Tx) -> bool {
    if kind != "down" {
        return false;
    }
    let command = mods & (crate::browser_grab::MOD_CMD | crate::browser_grab::MOD_CTRL) != 0
        && mods & crate::browser_grab::MOD_ALT == 0;
    if command && key == "." {
        annotate(app, tab_id, tx);
        return true;
    }
    if key == "Escape" && app.browser.ui.annotation_picking.as_deref() == Some(tab_id) {
        app.browser.ui.annotation_picking = None;
        drop(cancel_annotation_picker(app.services.browser.engine().as_ref(), tab_id));
        return true;
    }
    false
}

/// `cancelAnnotation`: closes the editor; the queue drops any preview still to settle and resets
/// the page's preview styles after the one in flight (`annotationPreviewQueueRef.reset`).
pub fn cancel(app: &mut App, tx: &mut Tx) {
    if let Some(editor) = app.browser.ui.annotation.take() {
        if let Some(pending) = PREVIEW.with(|p| p.borrow_mut().take()) {
            (pending.cancel)();
        }
        let engine = app.services.browser.engine();
        let queue = PREVIEW_QUEUE.with(Arc::clone);
        block_on_ready(queue.reset(|| async {
            drop(grab_eval(
                engine.as_ref(),
                &editor.tab_id,
                &build_browser_annotation_preview_reset_expression(),
                Some(ANNOTATION_WORLD),
            ));
        }));
        tx.focus(ANNOTATE_BUTTON_KEY, false);
    }
}

/// One step: reads a parked pick, syncs the editor's style fields, and runs a due preview.
/// Returns whether the view changed.
pub fn tick(app: &mut App, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(tab_id) = app.browser.ui.annotation_picking.clone() {
        changed |= poll_pick(app, &tab_id, tx);
    }
    let Some(tab_id) = app.browser.ui.annotation.as_ref().map(|e| e.tab_id.clone()) else {
        return changed;
    };
    // `useEffect(() => cancelAnnotation(), [tab?.id])` and the editor's `surfaceActive` gate.
    let ws = app.active_browser_workspace_id();
    let state = app.services.browser.get_state(&ws);
    let tab = state.tabs.iter().find(|t| t.id == tab_id);
    if tab.is_none() || state.active_tab_id.as_deref() != Some(tab_id.as_str()) {
        cancel(app, tx);
        return true;
    }
    let now = app.now();
    TIMER_NOW.with(|n| n.set(now));
    let Some(editor) = app.browser.ui.annotation.as_mut() else { return changed };
    changed |= editor.apply_style_fields();
    editor.sync_style_fields();
    let key = editor.preview_key();
    if editor.preview_requested.as_deref() != Some(key.as_str()) {
        // The editor's preview effect: a new key (or Retry) cancels the scheduled run and
        // schedules this one (`scheduleBrowserAnnotationPreview`).
        editor.preview_requested = Some(key.clone());
        editor.preview_pending = true;
        editor.preview_error = false;
        changed = true;
        let inputs: Vec<BrowserAnnotationPreviewInput> = editor
            .style_preview()
            .into_iter()
            .map(|p| BrowserAnnotationPreviewInput { ref_id: p.ref_id, selector: p.selector, styles: p.styles })
            .collect();
        if let Some(previous) = PREVIEW.with(|p| p.borrow_mut().take()) {
            (previous.cancel)();
        }
        let engine = app.services.browser.engine();
        let queue = PREVIEW_QUEUE.with(Arc::clone);
        let slot: PreviewSlot = Arc::new(Mutex::new(None));
        let settled_slot = Arc::clone(&slot);
        let preview_tab = tab_id.clone();
        let cancel = schedule_browser_annotation_preview(
            &PREVIEW_TIMER,
            move || -> Result<Option<Vec<ElementStyleChange>>, String> {
                // `annotationPreviewQueueRef.current.run(() => run({ action: "annotation_preview" }))`.
                let ran = block_on_ready(queue.run(|| async {
                    let expression = build_browser_annotation_preview_apply_expression(&inputs)?;
                    grab_eval(engine.as_ref(), &preview_tab, &expression, Some(ANNOTATION_WORLD))
                        .map(|value| element_style_changes(&value))
                        .map_err(|e| e.to_string())
                }))
                .ok_or_else(|| "The style preview is still running.".to_owned())??;
                // Superseded by a cancel: nothing to settle.
                ran.ok_or_else(|| "The annotation was closed.".to_owned())
            },
            move |result| {
                *settled_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
            },
        );
        PREVIEW.with(|p| *p.borrow_mut() = Some(PendingPreview { key, cancel: Box::new(cancel), slot }));
    }
    changed |= run_due_previews(now);
    changed |= settle_preview(app);
    if let Some(due) = TIMER_TASKS.with(|t| t.borrow().iter().map(|task| task.1).min()) {
        tx.wake_after(std::time::Duration::from_millis((due - now).max(1) as u64));
    }
    changed
}

/// The page answered a scheduled preview: record its diffs and re-snapshot the styled page, or
/// show the error with Retry.
fn settle_preview(app: &mut App) -> bool {
    let Some((key, result)) = PREVIEW.with(|p| {
        let mut pending = p.borrow_mut();
        let settled = pending.as_ref()?.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()?;
        let key = pending.take()?.key;
        Some((key, settled))
    }) else {
        return false;
    };
    let Some(tab_id) = app.browser.ui.annotation.as_ref().map(|e| e.tab_id.clone()) else { return false };
    let ws = app.active_browser_workspace_id();
    // `result.snapshot = await this.snapshot(tab, true, …)`: the frame with the styles applied.
    let outcome =
        result.and_then(|changes| app.services.browser.snapshot_tab(&ws, &tab_id, true).ok().map(|s| (changes, s)));
    let image = outcome.as_ref().and_then(|(_, snapshot)| snapshot.image.clone()).and_then(|image| {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .ok()
            .map(|bytes| app.shell_cores.image_cache.load(bytes))
    });
    let Some(editor) = app.browser.ui.annotation.as_mut() else { return false };
    editor.preview_pending = false;
    match outcome {
        Some((changes, snapshot)) => {
            editor.completed_preview = key;
            editor.element_style_changes = changes;
            editor.snapshot = snapshot;
            if image.is_some() {
                editor.image = image;
            }
            editor.preview_error = false;
        }
        None => editor.preview_error = true,
    }
    true
}

type PreviewSlot = Arc<Mutex<Option<Option<Option<Vec<ElementStyleChange>>>>>>;

/// The scheduled preview: its key, how to cancel it, and where it settles.
struct PendingPreview {
    key: String,
    cancel: Box<dyn FnOnce()>,
    slot: PreviewSlot,
}

/// [`PreviewTimer`] on the UI thread's clock: callbacks run from [`tick`] once due.
struct UiPreviewTimer;
static PREVIEW_TIMER: UiPreviewTimer = UiPreviewTimer;

type TimerTask = (u64, i64, Box<dyn FnOnce() + Send>);

thread_local! {
    static TIMER_NOW: Cell<i64> = const { Cell::new(0) };
    static TIMER_NEXT: Cell<u64> = const { Cell::new(0) };
    static TIMER_TASKS: RefCell<Vec<TimerTask>> = const { RefCell::new(Vec::new()) };
    static PREVIEW: RefCell<Option<PendingPreview>> = const { RefCell::new(None) };
    static PREVIEW_QUEUE: Arc<BrowserAnnotationPreviewQueue> = Arc::new(BrowserAnnotationPreviewQueue::new());
}

impl PreviewTimer for UiPreviewTimer {
    type Token = u64;
    fn schedule(&self, callback: Box<dyn FnOnce() + Send + 'static>) -> u64 {
        let token = TIMER_NEXT.with(|n| {
            n.set(n.get() + 1);
            n.get()
        });
        let due = TIMER_NOW.with(Cell::get) + ANNOTATION_PREVIEW_DELAY_MS;
        TIMER_TASKS.with(|t| t.borrow_mut().push((token, due, callback)));
        token
    }
    fn cancel(&self, token: u64) {
        TIMER_TASKS.with(|t| t.borrow_mut().retain(|task| task.0 != token));
    }
}

fn run_due_previews(now: i64) -> bool {
    let due: Vec<TimerTask> = TIMER_TASKS.with(|t| {
        let mut tasks = t.borrow_mut();
        let (ready, waiting): (Vec<_>, Vec<_>) = tasks.drain(..).partition(|task| task.1 <= now);
        *tasks = waiting;
        ready
    });
    let ran = !due.is_empty();
    for (_, _, callback) in due {
        callback();
    }
    ran
}

/// Polls a future whose work is synchronous (an uncontended queue around engine calls).
fn block_on_ready<F: std::future::Future>(future: F) -> Option<F::Output> {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    for _ in 0..1_000 {
        if let std::task::Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return Some(out);
        }
    }
    None
}

fn poll_pick(app: &mut App, tab_id: &str, tx: &mut Tx) -> bool {
    let ws = app.active_browser_workspace_id();
    let state = app.services.browser.get_state(&ws);
    let Some(tab) = state.tabs.iter().find(|t| t.id == tab_id).cloned() else {
        app.browser.ui.annotation_picking = None;
        return true;
    };
    if tab.visible == Some(false) || state.active_tab_id.as_deref() != Some(tab_id) {
        app.browser.ui.annotation_picking = None;
        drop(cancel_annotation_picker(app.services.browser.engine().as_ref(), tab_id));
        return true;
    }
    let engine = app.services.browser.engine();
    let picked = match poll_annotation_picker(engine.as_ref(), tab_id) {
        Ok(AnnotationPick::Waiting) => {
            tx.wake_after(std::time::Duration::from_millis(PICK_POLL_MS));
            return false;
        }
        Ok(AnnotationPick::Done(Some(value))) => value,
        Ok(AnnotationPick::Done(None) | AnnotationPick::Gone) | Err(_) => {
            app.browser.ui.annotation_picking = None;
            return true;
        }
    };
    app.browser.ui.annotation_picking = None;
    let picked = match sanitize_picked_annotation(&tab.url, &picked) {
        Ok(picked) => picked,
        Err(err) => {
            app.browser.ui.error = Some(err);
            return true;
        }
    };
    let snapshot = app.services.browser.snapshot_tab(&ws, tab_id, true).unwrap_or_else(|_| {
        // `snapshot?.snapshot ?? { tab, text: selectedText ?? "", elements, diagnostics: [], image }`.
        let mut fallback = empty_snapshot(&tab);
        fallback.text = picked.selected_text.clone().unwrap_or_default();
        fallback.elements = picked.annotation.elements.clone();
        fallback.image = picked.annotation.image.clone();
        fallback
    });
    if snapshot.image.is_none() {
        app.toast_error_now("Screenshot unavailable. Your selected text and elements were kept.", None);
    }
    let image = snapshot.image.as_ref().and_then(|image| {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .ok()
            .map(|bytes| app.shell_cores.image_cache.load(bytes))
    });
    app.browser.ui.annotation =
        Some(AnnotationEditor::new(tab_id.to_owned(), snapshot, picked.annotation, picked.selected_text, image));
    // `sectionRef.current?.querySelector("button:not([disabled])")?.focus()`.
    tx.focus(ANNOTATION_FIRST_CONTROL_KEY, false);
    true
}

fn empty_snapshot(tab: &aiden_browser::types::BrowserTab) -> aiden_browser::types::BrowserSnapshot {
    // NOTE O-browser12: built directly (clippy: no `expect` on a serde round trip).
    aiden_browser::types::BrowserSnapshot {
        tab: tab.clone(),
        text: String::new(),
        elements: Vec::new(),
        image: None,
        image_note: None,
        diagnostics: Vec::new(),
        accessibility_tree: None,
        console_entries: None,
        network_entries: None,
        action_timeline: None,
    }
}

fn element_style_changes(value: &serde_json::Value) -> Option<Vec<ElementStyleChange>> {
    let list = value.as_array()?;
    Some(
        list.iter()
            .filter_map(|item| {
                let changes = item.get("changes")?.as_object()?;
                Some(ElementStyleChange {
                    ref_id: item.get("ref")?.as_str()?.to_owned(),
                    selector: item.get("selector")?.as_str()?.to_owned(),
                    changes: changes
                        .iter()
                        .filter_map(|(property, change)| {
                            Some((
                                property.clone(),
                                StyleChangeValue {
                                    previous: change.get("previous")?.as_str()?.to_owned(),
                                    current: change.get("current")?.as_str()?.to_owned(),
                                },
                            ))
                        })
                        .collect(),
                })
            })
            .collect(),
    )
}

fn css(color: rune::Color) -> String {
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("rgba({}, {}, {}, {})", channel(color.r), channel(color.g), channel(color.b), color.a.clamp(0.0, 1.0))
}

/// `submitAnnotation` + the composer's `receive`.
pub fn submit(app: &mut App, tx: &mut Tx) {
    let Some(editor) = app.browser.ui.annotation.as_ref() else { return };
    if !editor.can_submit() {
        return;
    }
    let (annotation, element_style_changes) = editor.submission();
    let snapshot = editor.snapshot.clone();
    let selected_text = editor.selected_text.clone();
    // `browserAnnotationDelivery.capture(workspaceId)`: no composer, no submission.
    let workspace_id = app.active_browser_workspace_id();
    show_composer(app);
    let Some(mut recipient) =
        app.browser.composers.capture(&workspace_id, |_| crate::browser_grab::composer_available(app))
    else {
        app.browser.ui.error = Some(BROWSER_ANNOTATION_UNAVAILABLE.to_owned());
        return;
    };
    let (p, _, _) = crate::hosts::kit(app);
    let colors = AnnotationPaintColors { foreground: css(p.text), background: css(p.popover) };
    let prepared = match capture_browser_annotation(&annotation, &snapshot, &colors) {
        Ok(prepared) => prepared,
        Err(_) => {
            app.toast_error_now("Could not capture the selection. Your annotation was kept without an image.", None);
            aiden_browser::types::BrowserAnnotation { image: None, image_bounds: None, ..annotation }
        }
    };
    let extras = BrowserAnnotationExtras { selected_text, element_style_changes, ..Default::default() };
    show_composer(app);
    let composers = std::mem::take(&mut app.browser.composers);
    let available = crate::browser_grab::composer_available(app);
    let delivered = recipient.deliver(&composers, |_| available, || receive(app, &prepared, &extras));
    app.browser.composers = composers;
    if !delivered {
        app.browser.ui.error = Some(BROWSER_ANNOTATION_UNAVAILABLE.to_owned());
        return;
    }
    cancel(app, tx);
    tx.focus(crate::view::COMPOSER_INPUT_KEY, false);
}

/// The window's composer, mounted for the chat it writes to.
fn show_composer(app: &mut App) {
    let composer = aiden_browser::composer_delivery::MountedComposer {
        workspace_id: app.active_browser_workspace_id(),
        chat_id: app.composer_chat_id(),
    };
    app.browser.composers.show_only(composer);
}

/// The composer's `receive`: adds the annotation to its draft.
fn receive(
    app: &mut App,
    prepared: &aiden_browser::types::BrowserAnnotation,
    extras: &BrowserAnnotationExtras,
) -> bool {
    let inline_bytes: usize = app
        .composer
        .attachments
        .iter()
        .map(|a| a.data.as_ref().map_or(0, |d| d.len() * 3 / 4) + a.text.as_ref().map_or(0, |t| t.len()))
        .sum();
    let id = app.env.ids.uuid();
    let result = browser_annotation_attachments(
        prepared,
        extras,
        app.composer.attachments.len(),
        inline_bytes,
        !crate::browser_grab::text_only_model(app),
        &id,
    );
    let comment = prepared.comment.trim().to_owned();
    let fallback = if result.attachments.iter().any(|a| a.kind == "text") {
        String::new()
    } else {
        browser_annotation_context(prepared, extras)
    };
    let addition =
        [if comment.is_empty() { "Use this browser annotation as context.".to_owned() } else { comment }, fallback]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
    let current = app.composer.edit.text.trim_end().to_owned();
    let next = [current, addition].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n");
    app.composer.history = aiden_composer_core::history::detach_composer_history();
    app.composer.edit = rune::TextEdit::new(&next);
    for att in result.attachments {
        let is_image = att.kind == "image";
        app.composer.attachments.push(aiden_protocol::Attachment {
            id: att.id,
            name: aiden_protocol::JsString::from(att.name.as_str()),
            mime_type: att.mime_type,
            kind: if is_image { aiden_protocol::AttachmentKind::Image } else { aiden_protocol::AttachmentKind::Text },
            size: att.size as f64,
            data: att.data,
            sha256: None,
            width: None,
            height: None,
            url: None,
            text: att.text.map(aiden_protocol::JsString::from),
            extra: Default::default(),
        });
    }
    app.composer.grabbed_status = Some(
        if result.image_skipped {
            "Browser context added. The screenshot was skipped because of model support or attachment limits."
        } else {
            "Browser annotation added to this message."
        }
        .to_owned(),
    );
    true
}

/// "Retry" after a failed preview (`setPreviewRetry(n + 1)`).
pub fn retry_preview(app: &mut App) {
    if let Some(editor) = app.browser.ui.annotation.as_mut() {
        editor.preview_requested = None;
    }
}
