//! Linking an existing pull request, resolving a creation GitHub never confirmed, and one row's
//! actions (`PullRequestLinkDialog`, `PendingCreateRow`, `PullRequestRow`,
//! `chat-pull-requests.tsx`). GitHub is asked off the UI thread and answers as [`LinksAnswer`]s.

use aiden_github::chat_pr_service::{ChatPullRequestCandidatesResult, ChatPullRequestLinkResult};
use aiden_github::chat_pull_requests::{ChatPullRequestAvailability, ChatPullRequestCreateCandidate};
use aiden_ui::ShapeExt as _;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, dialog,
    dialog_footer, menu,
};
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::components::text::{BadgeColor, badge_icon, label};
use aiden_ui::focus::FocusExt as _;
use aiden_ui::pal::Tone;
use rune::Tx;

use super::chip_ui::open_link;
use super::*;

const DIALOG_KEY: &str = "chat-pr-link-dialog";
const URL_KEY: &str = "chat-pr-link-url";
const DISMISS_KEY: &str = "chat-pr-dismiss-pending";
const MENU_KEY: &str = "chat-pr-menu";
/// A toast's Undo of an unlink: `{prefix}{source}|{chat}|{pull request url}`.
const RELINK_ACTION_PREFIX: &str = "pull-request-relink:";

/// What the popover's rows and the dialogs hold between frames.
#[derive(Debug, Clone, Default)]
pub struct LinkUi {
    /// The row whose menu is open, by [`ref_key`].
    menu: Option<String>,
    menu_highlight: Option<usize>,
    /// The row being read again from GitHub.
    refreshing: Option<String>,
    /// The pending creation being resolved, by operation id.
    adopting: Option<String>,
    dismiss: DialogState,
    dismissing: String,
    dialog: DialogState,
    url: rune::TextEdit,
    url_focused: bool,
    busy: bool,
    /// The listed pull request being linked.
    linking: Option<String>,
    error: Option<String>,
    candidates: Option<Result<ChatPullRequestCandidatesResult, String>>,
}

impl LinkUi {
    pub(super) fn close_menu(&mut self) {
        (self.menu, self.menu_highlight) = (None, None);
    }
}

/// An answer to one of the actions below.
#[derive(Debug)]
pub enum LinksAnswer {
    /// `chats:pullRequests:pending`.
    Pending(Result<Vec<ChatPullRequestPendingCreate>, String>),
    /// `chats:pullRequests:candidates`.
    Candidates(Result<ChatPullRequestCandidatesResult, String>),
    /// The dialog linked a pull request, or why it could not.
    Linked(Result<ChatPullRequestLinkResult, String>),
    /// Undo linked an unlinked one again.
    Relinked(Result<ChatPullRequestLinkResult, String>),
    /// A row's Refresh.
    RowRefreshed(Result<(), String>),
    /// A pending creation's pull request was picked.
    Adopted { number: u64, result: Result<ChatPullRequestLinkResult, String> },
}

fn ref_key(target: &ChatPullRequestRef) -> String {
    format!("{}/{}#{}", target.host, target.repository, target.number)
}

fn ask(app: &App, chat_id: &str, work: impl FnOnce(&ChatPullRequestService, &str) -> LinksAnswer + Send + 'static) {
    let (service, ui, chat_id) =
        (Arc::clone(&app.services.github.pr_service), app.services.ui.clone(), chat_id.to_owned());
    drop(std::thread::Builder::new().name("aiden-pr-links".into()).spawn(move || {
        let answer = work(&service, &chat_id);
        ui.send(UiEvent::App(AppEvent::GitHub(GitHubEvent::Links { chat_id, answer })));
    }));
}

/// Reads the chat's unsettled creations; GitHub is asked only when there is one.
pub(super) fn request_pending(app: &mut App, chat_id: &str) {
    match app.services.github.pr_service.pending_creates(chat_id) {
        Ok(saved) if saved.is_empty() => app.github_pr.pending.clear(),
        _ => ask(app, chat_id, |service, chat| LinksAnswer::Pending(service.reconcile_pending(chat))),
    }
}

/// Closes this module's dialogs before their state goes with the chat it describes.
pub(super) fn close_dialogs(app: &mut App) {
    app.github_pr.link_ui.dialog.close(&mut app.shell.layers);
    app.github_pr.link_ui.dismiss.close(&mut app.shell.layers);
}

/// Applies an answer; returns `false` when nothing shown changed.
pub(super) fn apply(app: &mut App, chat_id: &str, answer: LinksAnswer) -> bool {
    use aiden_ui::toast::ToastKind::Success;
    let open = app.github_pr.chat_id.as_deref() == Some(chat_id);
    match answer {
        LinksAnswer::Pending(result) => {
            if !open {
                return false;
            }
            // One settled since the question was asked is no longer pending.
            let saved = app.services.github.pr_service.pending_creates(chat_id).unwrap_or_default();
            let pending = match result {
                Ok(mut pending) => {
                    pending.retain(|p| saved.iter().any(|s| s.intent.operation_id == p.intent.operation_id));
                    pending
                }
                Err(_) => saved,
            };
            let moved = app.github_pr.pending != pending;
            app.github_pr.pending = pending;
            return note_chip(app) || moved;
        }
        LinksAnswer::Candidates(result) => {
            if !open {
                return false;
            }
            app.github_pr.link_ui.candidates = Some(result);
        }
        LinksAnswer::Linked(result) => {
            if open {
                let ui = &mut app.github_pr.link_ui;
                (ui.busy, ui.dialog.busy, ui.linking) = (false, false, None);
            }
            match result {
                Ok(ChatPullRequestLinkResult::Ok { .. }) => {
                    if open {
                        app.github_pr.link_ui.dialog.close(&mut app.shell.layers);
                    }
                    chat_links_changed(app);
                    app.toast_now(Success, "Pull request linked to this chat.", None);
                }
                Ok(ChatPullRequestLinkResult::Err { message }) | Err(message) if open => {
                    app.github_pr.link_ui.error = Some(or(message, "The pull request could not be linked."));
                }
                _ => return false,
            }
        }
        LinksAnswer::Relinked(result) => match result {
            Ok(ChatPullRequestLinkResult::Ok { .. }) => chat_links_changed(app),
            Ok(ChatPullRequestLinkResult::Err { message }) | Err(message) => {
                app.toast_error_now(&or(message, "Couldn\u{2019}t link it again."), None);
            }
        },
        LinksAnswer::RowRefreshed(result) => {
            if open {
                app.github_pr.link_ui.refreshing = None;
            }
            match result {
                Ok(()) => chat_links_changed(app),
                Err(message) => app.toast_error_now(&or(message, "Refresh failed."), None),
            }
        }
        LinksAnswer::Adopted { number, result } => {
            if open {
                app.github_pr.link_ui.adopting = None;
            }
            match result {
                Ok(ChatPullRequestLinkResult::Ok { .. }) => {
                    app.toast_now(Success, &format!("Linked pull request #{number}."), None);
                    chat_links_changed(app);
                }
                Ok(ChatPullRequestLinkResult::Err { message }) => {
                    app.toast_error_now(&or(message, "That pull request could not be adopted."), None);
                }
                Err(message) => app.toast_error_now(&or(message, "Could not link the pull request."), None),
            }
        }
    }
    true
}

fn or(message: String, fallback: &str) -> String {
    if message.trim().is_empty() { fallback.to_owned() } else { message }
}

// ── A row's menu ─────────────────────────────────────────────────────────────

fn menu_trigger_key(key: &str) -> String {
    format!("chat-pr-actions:{key}")
}

/// `Actions for pull request #N`: opens the row's menu.
pub(super) fn row_menu_trigger(app: &App, view: &ChatPullRequestView, p: &Pal, t: &Type) -> El {
    let key = ref_key(&pr_ref(view));
    let open = app.github_pr.link_ui.menu.as_ref() == Some(&key);
    Button::<App>::new(menu_trigger_key(&key), format!("Actions for pull request #{}", view.number))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::CHEVRON_DOWN)
        .icon_only()
        .expanded(open)
        .on_press(move |s: &mut App, _| {
            let ui = &mut s.github_pr.link_ui;
            let next = (ui.menu.as_ref() != Some(&key)).then(|| key.clone());
            (ui.menu, ui.menu_highlight) = (next, None);
        })
        .build(p, t)
        .has_popup(rune::HasPopup::Menu)
}

/// The open row's menu: its GitHub pages, Refresh and Unlink. It is drawn beside the list, whose
/// scroll box would clip it.
pub(super) fn row_menu(app: &App, rows: &[ChatPullRequestView], p: &Pal, t: &Type) -> Option<El> {
    let ui = &app.github_pr.link_ui;
    let key = ui.menu.as_ref()?;
    let view = rows.iter().find(|view| ref_key(&pr_ref(view)) == *key)?;
    let refreshing = ui.refreshing.as_ref() == Some(key);
    let refresh_icon = if refreshing { &lucide::LOADER_CIRCLE } else { &lucide::REFRESH_CW };
    let mut entries = vec![
        MenuEntry::item(MenuItem::new("open", "Open on GitHub").icon(&lucide::EXTERNAL_LINK)),
        MenuEntry::item(MenuItem::new("checks", "View checks").icon(&lucide::CIRCLE_CHECK)),
        MenuEntry::Separator,
        MenuEntry::item(MenuItem::new("refresh", "Refresh").icon(refresh_icon).disabled(refreshing)),
    ];
    if view.linked {
        entries.push(MenuEntry::item(
            MenuItem::new("unlink", "Unlink from chat").icon(&lucide::GIT_PULL_REQUEST_CLOSED).disabled(refreshing),
        ));
    }
    let target = view.clone();
    let trigger = menu_trigger_key(key);
    let anchor = trigger.clone();
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(move |s: &mut App, id: &str, tx: &mut Tx| {
            s.github_pr.link_ui.close_menu();
            tx.focus(anchor.clone(), false);
            match id {
                "open" => open_link(s, &target.url, tx),
                "checks" => open_link(s, &format!("{}/checks", target.url), tx),
                "refresh" => refresh_row(s, &target),
                _ => unlink(s, &target),
            }
        }),
        highlight: std::rc::Rc::new(|s: &mut App, row| s.github_pr.link_ui.menu_highlight = row),
        dismiss: Box::new(|s: &mut App, _: &mut Tx| s.github_pr.link_ui.close_menu()),
    };
    let motion = crate::hosts::kit(app).2;
    Some(menu(MENU_KEY, &trigger, &entries, ui.menu_highlight, handlers, &motion, p, t).w(224.0).anchored(
        trigger.clone(),
        rune::Side::Bottom,
        rune::Align::End,
        6.0,
    ))
}

fn refresh_row(app: &mut App, view: &ChatPullRequestView) {
    let Some(chat_id) = app.github_pr.chat_id.clone() else { return };
    let target = pr_ref(view);
    app.github_pr.link_ui.refreshing = Some(ref_key(&target));
    ask(app, &chat_id, move |service, chat| LinksAnswer::RowRefreshed(service.refresh(chat, Some(&target)).map(drop)));
}

fn unlink(app: &mut App, view: &ChatPullRequestView) {
    let Some(chat_id) = app.github_pr.chat_id.clone() else { return };
    if let Err(error) = app.services.github.pr_service.unlink(&chat_id, &pr_ref(view)) {
        app.toast_error_now(&or(error, "Unlink failed."), None);
        return;
    }
    chat_links_changed(app);
    let source = match view.source {
        Some(ChatPullRequestSource::BranchDiscovered) => "branch-discovered",
        _ => "manual",
    };
    let spec = aiden_ui::toast::ToastSpec {
        kind: aiden_ui::toast::ToastKind::Success,
        title: format!("Unlinked PR #{} from this chat.", view.number),
        action: Some(aiden_ui::toast::ToastAction {
            label: "Undo".to_owned(),
            id: format!("{RELINK_ACTION_PREFIX}{source}|{chat_id}|{}", view.url),
        }),
        ..aiden_ui::toast::ToastSpec::default()
    };
    let now = app.now() as f64;
    app.toasts.push(spec, crate::app::toast_height(false), now);
}

/// The unlink toast's Undo: links the pull request again as it was linked before. Returns
/// whether `action` was one.
pub fn toast_action(app: &mut App, action: &str) -> bool {
    let Some(rest) = action.strip_prefix(RELINK_ACTION_PREFIX) else { return false };
    let mut parts = rest.splitn(3, '|');
    if let (Some(source), Some(chat_id), Some(url)) = (parts.next(), parts.next(), parts.next())
        && let Some(target) = parse_github_pull_request_url(url)
    {
        let source = match source {
            "branch-discovered" => ChatPullRequestSource::BranchDiscovered,
            _ => ChatPullRequestSource::Manual,
        };
        ask(app, chat_id, move |service, chat| LinksAnswer::Relinked(service.link_existing(chat, &target, source)));
    }
    true
}

// ── A creation GitHub never confirmed ────────────────────────────────────────

/// `PendingCreateRow`: the pull requests that may be the one Aiden created, and the way out.
pub(super) fn pending_row(app: &App, pending: &ChatPullRequestPendingCreate, p: &Pal, t: &Type) -> El {
    let intent = &pending.intent;
    let busy = app.github_pr.link_ui.adopting.as_ref() == Some(&intent.operation_id);
    let warning = p.status(Tone::Warning);
    let mut out = col()
        .key(format!("chat-pr-pending:{}", intent.operation_id))
        .role("status")
        .w_full()
        .mb(8.0)
        .px(10.0)
        .py(8.0)
        .radius(RADII.control)
        .fill(warning.surface)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icon(&lucide::CIRCLE_ALERT, 14.0).color(warning.ink).a11y_hidden())
                .child(text("PR creation needs review").font(t.small_strong_plain).color(warning.ink)),
        )
        .child(
            text(format!("{} \u{b7} {} \u{2192} {}", intent.title, intent.head_branch, intent.base_branch))
                .font(t.small)
                .color(p.text2)
                .truncate()
                .mt(2.0),
        );
    let candidates = pending.candidates.as_deref().unwrap_or_default();
    if candidates.is_empty() {
        out = out.child(
            text("Aiden is still checking whether GitHub created the pull request.")
                .font(t.small)
                .color(p.text3)
                .wrap()
                .mt(4.0),
        );
    } else {
        let mut list = col().role("list").w_full().mt(8.0).gap(4.0);
        for candidate in candidates {
            let moved = intent.expected_head_sha.as_ref().is_some_and(|sha| candidate.head_sha.as_ref() != Some(sha));
            list = list.child(candidate_row(&intent.operation_id, candidate, moved, busy, p, t));
        }
        out = out.child(list);
    }
    let operation = intent.operation_id.clone();
    let resolve_key = format!("chat-pr-resolve:{operation}");
    let opener = resolve_key.clone();
    out.child(
        row().child(
            Button::<App>::new(resolve_key, "Resolve manually\u{2026}")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(busy)
                .on_press(move |s: &mut App, _| {
                    let ui = &mut s.github_pr.link_ui;
                    ui.dismissing.clone_from(&operation);
                    ui.dismiss.open(&mut s.shell.layers, Some(&opener));
                })
                .build(p, t),
        ),
    )
}

fn candidate_row(
    operation: &str,
    candidate: &ChatPullRequestCreateCandidate,
    moved: bool,
    busy: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let hint = if moved { "Commit needs review" } else { "Use this PR" };
    let title = format!("#{} {}", candidate.pr_ref.number, candidate.title);
    let out = row()
        .key(format!("chat-pr-adopt:{}", ref_key(&candidate.pr_ref)))
        .role("button")
        .label(format!("{title} {hint}"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .px(8.0)
        .py(6.0)
        .button_shape()
        .child(icon(&lucide::GIT_PULL_REQUEST, 14.0).color(p.status(Tone::Green).ink).a11y_hidden())
        .child(text(title).font(t.small).color(p.text).truncate().min_w(0.0).grow(1.0))
        .child(text(hint).font(t.mini).color(p.text3));
    if busy || moved {
        return out.opacity(DISABLED_OPACITY).disabled(true);
    }
    let (operation, target) = (operation.to_owned(), candidate.pr_ref.clone());
    out.focusable(true).focus_default(p).hover_fill(p.list_hover).press_on_return().on_press(move |s: &mut App| {
        let Some(chat_id) = s.github_pr.chat_id.clone() else { return };
        s.github_pr.link_ui.adopting = Some(operation.clone());
        let (operation, target) = (operation.clone(), target.clone());
        ask(s, &chat_id, move |service, chat| LinksAnswer::Adopted {
            number: target.number,
            result: service.adopt_candidate(chat, &operation, &target),
        });
    })
}

fn clear_pending(app: &mut App) {
    let Some(chat_id) = app.github_pr.chat_id.clone() else { return };
    let operation = app.github_pr.link_ui.dismissing.clone();
    match app.services.github.pr_service.dismiss_pending(&chat_id, &operation) {
        Ok(()) => {
            app.github_pr.link_ui.dismiss.close(&mut app.shell.layers);
            chat_links_changed(app);
        }
        Err(error) => app.toast_error_now(&or(error, "Could not clear pending creation."), None),
    }
}

fn dismiss_dialog(app: &App) -> El {
    let (p, t, m) = crate::hosts::kit(app);
    let state = &app.github_pr.link_ui.dismiss;
    let footer = dialog_footer(
        DialogActions {
            key: DISMISS_KEY,
            cancel_label: None,
            confirm_label: Some("I checked GitHub \u{2014} clear pending"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut App, _| s.github_pr.link_ui.dismiss.close(&mut s.shell.layers)),
            on_confirm: Box::new(|s: &mut App, _| clear_pending(s)),
        },
        state,
        &p,
        &t,
    );
    dialog(
        DialogFrame {
            key: DISMISS_KEY,
            title: "Clear pending creation?",
            description: Some(
                "Check GitHub first. If the pull request exists, link its URL from this chat. Clearing this pending \
                 creation allows another attempt, which could create a duplicate if GitHub already accepted the \
                 first one.",
            ),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: app.viewport(),
        },
        state,
        el(),
        Some(footer),
        |s: &mut App, _| s.github_pr.link_ui.dismiss.close(&mut s.shell.layers),
        &m,
        &p,
        &t,
    )
}

// ── Link pull request ────────────────────────────────────────────────────────

/// The popover's `+`: closes the popover and asks for the pull request to link.
pub(super) fn open_dialog(app: &mut App) {
    let Some(chat_id) = app.github_pr.chat_id.clone() else { return };
    app.github_pr.popover_open = false;
    let ui = &mut app.github_pr.link_ui;
    ui.close_menu();
    ui.url = rune::TextEdit::new("");
    (ui.error, ui.busy, ui.linking) = (None, false, None);
    ui.dialog.busy = false;
    ui.dialog.open(&mut app.shell.layers, Some(PR_CHIP_KEY));
    ask(app, &chat_id, |service, chat| LinksAnswer::Candidates(service.candidates(chat, None)));
}

fn begin_link(
    app: &mut App,
    work: impl FnOnce(&ChatPullRequestService, &str) -> Result<ChatPullRequestLinkResult, String> + Send + 'static,
) {
    let Some(chat_id) = app.github_pr.chat_id.clone() else { return };
    let ui = &mut app.github_pr.link_ui;
    (ui.busy, ui.dialog.busy, ui.error) = (true, true, None);
    ask(app, &chat_id, move |service, chat| LinksAnswer::Linked(work(service, chat)));
}

fn link_url(app: &mut App, _tx: &mut Tx) {
    let url = app.github_pr.link_ui.url.text.trim().to_owned();
    if !url.is_empty() && !app.github_pr.link_ui.busy {
        begin_link(app, move |service, chat| service.link(chat, &url));
    }
}

fn link_dialog(app: &App) -> El {
    let (p, t, m) = crate::hosts::kit(app);
    let ui = &app.github_pr.link_ui;
    let field = input_submitting(
        URL_KEY,
        "Pull request URL",
        &ui.url,
        |s: &mut App| &mut s.github_pr.link_ui.url,
        "https://github.com/owner/repo/pull/123",
        (false, ui.busy),
        Focus { focused: ui.url_focused, set: |s: &mut App, on| s.github_pr.link_ui.url_focused = on },
        Some(link_url),
        &p,
        &t,
    );
    let mut body = col()
        .w_full()
        .gap(16.0)
        .child(col().w_full().gap(6.0).child(label("chat-pr-link-label", "Pull request URL", &p, &t)).child(field));
    if let Some(error) = &ui.error {
        body = body.child(
            crate::git_review_ui::status_callout(&lucide::CIRCLE_ALERT, error.clone(), Tone::Red, &p, &t).role("alert"),
        );
    }
    body = body.child(
        col()
            .w_full()
            .gap(6.0)
            .child(text("Open pull requests").font(t.small_strong_plain).color(p.text2))
            .child(candidate_list(app, &p, &t)),
    );
    let footer = dialog_footer(
        DialogActions {
            key: DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(if ui.busy { "Linking\u{2026}" } else { "Link" }),
            confirm_hidden: false,
            confirm_disabled: ui.url.text.trim().is_empty() || ui.busy,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut App, _| s.github_pr.link_ui.dialog.close(&mut s.shell.layers)),
            on_confirm: Box::new(link_url),
        },
        &ui.dialog,
        &p,
        &t,
    );
    dialog(
        DialogFrame {
            key: DIALOG_KEY,
            title: "Link pull request",
            description: Some("Paste a GitHub pull request URL, or choose one from the workspace repository."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: app.viewport(),
        },
        &ui.dialog,
        body.busy(ui.busy),
        Some(footer),
        |s: &mut App, _| s.github_pr.link_ui.dialog.close(&mut s.shell.layers),
        &m,
        &p,
        &t,
    )
}

/// The workspace repository's open pull requests, or why there are none to choose.
fn candidate_list(app: &App, p: &Pal, t: &Type) -> El {
    let ui = &app.github_pr.link_ui;
    let note = |message: String| text(message).font(t.small).color(p.text3).py(4.0).wrap();
    let unavailable = "Pull requests are not available for this workspace.";
    let candidates = match &ui.candidates {
        None => {
            let bar = |w: f32| pulsing(el().h(14.0).w_frac(w).radius(RADII.pill).fill(p.control));
            return col()
                .role("status")
                .label("Loading pull requests")
                .w_full()
                .gap(6.0)
                .py(8.0)
                .child(bar(0.75))
                .child(bar(0.5));
        }
        Some(Err(_)) => return note(unavailable.to_owned()),
        Some(Ok(candidates)) => candidates,
    };
    match (candidates.availability, candidates.retry_at) {
        (ChatPullRequestAvailability::Ready, _) => {}
        (ChatPullRequestAvailability::RateLimited, Some(until)) => {
            return note(format!("{}.", format_github_paused_until(until, app.now())));
        }
        _ => return note(candidates.message.clone().unwrap_or_else(|| unavailable.to_owned())),
    }
    if candidates.pull_requests.is_empty() {
        return note("No open pull requests found.".to_owned());
    }
    let mut list =
        col().key("chat-pr-candidates").role("list").w_full().max_h(256.0).scroll(rune::ScrollSpec::default());
    for view in &candidates.pull_requests {
        let target = pr_ref(view);
        let key = ref_key(&target);
        let linked = app.github_pr.links.iter().any(|link| same_pull_request_ref(&pr_ref(link), &target));
        let title = view.title.as_deref().map(|title| format!(" {title}")).unwrap_or_default();
        let action = if linked {
            badge_icon("Linked", Some(&lucide::CHECK), BadgeColor::Green, true, p, t)
        } else {
            let linking = ui.linking.as_ref() == Some(&key);
            let picked = key.clone();
            Button::<App>::new(
                format!("chat-pr-candidate-link:{key}"),
                if linking { "Linking\u{2026}" } else { "Link" },
            )
            .variant(Variant::Muted)
            .size(Size::Small)
            .aria_label(format!("Link pull request #{}", view.number))
            .disabled(ui.busy)
            .on_press(move |s: &mut App, _| {
                s.github_pr.link_ui.linking = Some(picked.clone());
                let target = target.clone();
                begin_link(s, move |service, chat| service.link_existing(chat, &target, ChatPullRequestSource::Manual));
            })
            .build(p, t)
        };
        list = list.child(
            row()
                .key(format!("chat-pr-candidate:{key}"))
                .role("listitem")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .child(state_icon(view, p))
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .child(
                            text(format!("#{}{title}", view.number))
                                .font(t.small_strong_plain)
                                .color(p.text)
                                .truncate(),
                        )
                        .child(
                            text(format!(
                                "{} \u{b7} {} \u{2192} {}",
                                view.repository,
                                view.head_branch.as_deref().unwrap_or("?"),
                                view.base_branch.as_deref().unwrap_or("?")
                            ))
                            .font(t.small)
                            .color(p.text3)
                            .truncate(),
                        ),
                )
                .child(action),
        );
    }
    list
}

/// This module's open dialogs, mounted with the window's others.
pub fn dialogs(app: &App) -> Vec<El> {
    let ui = &app.github_pr.link_ui;
    let mut out = Vec::new();
    if ui.dialog.open {
        out.push(link_dialog(app));
    }
    if ui.dismiss.open {
        out.push(dismiss_dialog(app));
    }
    out
}
