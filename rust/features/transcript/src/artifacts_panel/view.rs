//! The panel itself: a page's header, its notices and its body (`ArtifactView`, `ArtifactsHeader`,
//! `ArtifactAccessNotice`, `ArtifactSourceErrors`), and what stands there before a page does.

use aiden_artifacts::types::{
    WorkspaceArtifactSourceAccess, WorkspaceArtifactSourceStatus, WorkspaceArtifactView,
    workspace_artifact_command_list,
};
use aiden_artifacts::view::{
    pick_workspace_artifact, workspace_artifact_can_refresh, workspace_artifact_page, workspace_artifact_page_access,
    workspace_artifact_problems,
};
use aiden_icons::lucide;
use aiden_markdown::MarkdownTheme;
use aiden_shared::relative_time::format_relative_time;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::components::text::empty_state;
use aiden_ui::pal::Tone;
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, row, text};

use super::running::REFRESH_FAILED;
use super::{
    ArtifactsPanelHost, ArtifactsPanelUi, ArtifactsWorkspace, HistoryDialog, NewPageDialog, PendingApprovalDialog,
    PendingDeleteDialog, PendingRenameDialog, text_edit,
};
use crate::visuals::{artifact_page_visual_body, strip_ipc_error_prefix};

const SELECT_KEY: &str = "artifacts-panel-select";
/// `max-w-[60%]` of the narrowest panel.
const HEADER_SELECT_MAX: f32 = 216.0;
pub(super) const NEW_PAGE_INPUT: &str = "artifacts-new-page-input";

/// Renders the Artifacts panel (`ArtifactsPanel` in `renderer/components/artifacts-panel.tsx`). Its
/// dialogs are [`super::artifacts_panel_dialogs`].
pub fn artifacts_panel_view<H: ArtifactsPanelHost + 'static>(host: &H, theme: &MarkdownTheme) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let ws = host.artifacts_workspace();
    let state = host.artifacts_state();
    let ui = host.artifacts_ui();
    let root = col().key("artifacts-panel").w_full().min_w(0.0).min_h(0.0).grow(1.0);

    // Another workspace's pages are never shown.
    let current = state.workspace_id.as_deref() == ws.map(|w| w.id.as_str());
    let Some(ws) = ws.filter(|_| current && state.loaded) else {
        return root.child(loading(theme));
    };
    let views = state.views.as_slice();
    let active_id = pick_workspace_artifact(views, host.artifacts_selected_id());
    if let Some(view) = active_id.and_then(|id| views.iter().find(|v| v.artifact.id == id)) {
        return page(root, host, ws, views, view, theme);
    }
    let filled = |state: El| state.w_full().grow(1.0).min_h(0.0).justify_center();
    let mut root = match state.error.as_deref() {
        Some(error) => {
            let retry = retry_button::<H>("artifacts-panel-retry", theme);
            let unavailable =
                empty_state("Artifacts unavailable", Some(error.to_owned()), Some(retry), false, p, t).role("alert");
            root.child(filled(unavailable.key("artifacts-panel-error")))
        }
        None => root.child(filled(no_pages(host, ws, theme).key("artifacts-panel-empty"))),
    };
    if let Some(notice) = notice(ui, theme) {
        root = root.child(col().w_full().px(16.0).py(12.0).child(notice));
    }
    root
}

/// `ArtifactsSkeleton`.
fn loading(theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let bar = |share: f32, h: f32| pulsing(el().w_frac(share).h(h).radius(RADII.pill).fill(p.control));
    let mut rows = col()
        .key("artifacts-panel-loading")
        .role("status")
        .label("Loading artifacts")
        .busy(true)
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .child(bar(1.0 / 3.0, 12.0));
    for share in [0.86, 0.64, 0.78] {
        rows = rows.child(
            row().w_full().h(48.0).items_center().radius(RADII.card).fill(p.well).px(12.0).child(bar(share, 10.0)),
        );
    }
    rows
}

/// `ArtifactsEmptyState`.
fn no_pages<H: ArtifactsPanelHost + 'static>(host: &H, ws: &ArtifactsWorkspace, theme: &MarkdownTheme) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let can_draft = host.artifacts_can_draft_new_page();
    let description = if can_draft {
        "Pages Aiden keeps for this workspace, like its open pull requests or CI on main. Ask in chat, or start one \
         here."
    } else {
        "Ask Aiden to make one, like a page of this repository's open pull requests."
    };
    let mut actions = row().gap(8.0).items_center().justify_center();
    if can_draft {
        actions = actions.child(
            Button::<H>::new("artifacts-new-page-empty", "New page\u{2026}")
                .icon(&lucide::PLUS)
                .variant(Variant::Accent)
                .size(Size::Small)
                .reduced(theme.reduced_motion)
                .on_press(|h, tx| open_new_page(h, "artifacts-new-page-empty", tx))
                .build(p, t),
        );
    }
    let workspace = ws.id.clone();
    let actions = actions.child(
        Button::<H>::new("artifacts-import-empty", "Import page\u{2026}")
            .icon(&lucide::UPLOAD)
            .size(Size::Small)
            .reduced(theme.reduced_motion)
            .on_press(move |h, tx| h.artifacts_start_import(&workspace, Some("artifacts-import-empty".to_owned()), tx))
            .build(p, t),
    );
    empty_state("No artifacts yet", Some(description.to_owned()), Some(actions), false, p, t)
}

fn open_new_page<H: ArtifactsPanelHost>(h: &mut H, opener: &str, tx: &mut Tx) {
    h.artifacts_ui_mut().new_page =
        Some(NewPageDialog { subject: TextEdit::default(), opener_key: Some(opener.to_owned()) });
    tx.focus(NEW_PAGE_INPUT, false);
}

fn retry_button<H: ArtifactsPanelHost + 'static>(key: &str, theme: &MarkdownTheme) -> El {
    Button::<H>::new(key, "Try again")
        .size(Size::Small)
        .reduced(theme.reduced_motion)
        .on_press(|h, tx| h.artifacts_reload(tx))
        .build(&theme.pal, &theme.ty)
}

/// `ArtifactView`: the header over the page, which scrolls.
fn page<H: ArtifactsPanelHost + 'static>(
    root: El,
    host: &H,
    ws: &ArtifactsWorkspace,
    views: &[WorkspaceArtifactView],
    view: &WorkspaceArtifactView,
    theme: &MarkdownTheme,
) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let ui = host.artifacts_ui();
    let mut body = col()
        .key("artifacts-panel-page")
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .grow(1.0)
        .gap(12.0)
        .px(16.0)
        .py(12.0)
        .scroll(ScrollSpec::default());
    if let Some(error) = host.artifacts_state().error.as_deref() {
        let words = format!("Couldn\u{2019}t reload this workspace\u{2019}s artifacts: {error}");
        body = body.child(callout("artifacts-panel-reload-error", true, theme).role("alert").child(beside(
            &words,
            retry_button::<H>("artifacts-panel-reload", theme),
            theme,
        )));
    }
    if let Some(notice) = notice(ui, theme) {
        body = body.child(notice);
    }
    if let Some(problems) = source_errors(view, theme) {
        body = body.child(problems);
    }
    if let Some(description) = view.artifact.description.as_deref().filter(|words| !words.is_empty()) {
        body = body.child(text(description.to_owned()).font(t.small).color(p.text2).wrap());
    }
    if let Some(notice) = access_notice(host, ws, view, theme) {
        body = body.child(notice);
    }
    let visual = workspace_artifact_page(view);
    body = body.child(
        col()
            .key(format!("artifacts-page-{}", view.artifact.id))
            .role("figure")
            .label(view.artifact.visual.title.clone())
            .w_full()
            .min_w(0.0)
            .child(artifact_page_visual_body::<H>(host, &visual, theme)),
    );
    let mut root = root.child(header(host, ws, views, view, theme)).child(body);
    if ui.menu_open {
        root = root.child(actions_menu::<H>(view, &ws.id, ui.menu_highlighted, theme));
    }
    if ui.select_open {
        root = root.child(page_list::<H>(views, view, ui.select_highlighted, theme));
    }
    root
}

/// `Callout`: a well, or the warning surface.
pub(super) fn callout(key: &str, warning: bool, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let fill = if warning { p.status(Tone::Warning).surface } else { p.well };
    col().key(key.to_owned()).w_full().min_w(0.0).gap(4.0).padding(12.0).radius(RADII.card).fill(fill)
}

pub(super) fn small(words: impl Into<String>, theme: &MarkdownTheme) -> El {
    text(words.into()).font(theme.ty.small).color(theme.pal.text).wrap()
}

/// A callout's words with the one step that helps beside them.
fn beside(words: &str, step: El, theme: &MarkdownTheme) -> El {
    row().w_full().items_center().gap(12.0).child(small(words, theme).grow(1.0).min_w(0.0)).child(step)
}

/// What the last thing asked of the panel answered. Why a refresh failed stands in the header.
fn notice(ui: &ArtifactsPanelUi, theme: &MarkdownTheme) -> Option<El> {
    let words = ui.notice.as_deref().filter(|words| !words.starts_with(REFRESH_FAILED))?;
    Some(callout("artifacts-panel-notice", false, theme).role("status").child(small(words, theme)))
}

/// `ArtifactSourceErrors`: why each failed source didn't load. A held one is the access notice's.
fn source_errors(view: &WorkspaceArtifactView, theme: &MarkdownTheme) -> Option<El> {
    let failed: Vec<_> = workspace_artifact_problems(view)
        .into_iter()
        .filter(|problem| problem.status != WorkspaceArtifactSourceStatus::Blocked)
        .collect();
    if failed.is_empty() {
        return None;
    }
    let mut list =
        callout("artifacts-source-problems", true, theme).role("list").label("Sources that didn\u{2019}t load");
    for problem in failed {
        list = list.child(
            row()
                .key(format!("artifacts-problem-{}", problem.name))
                .role("listitem")
                .w_full()
                .child(small(format!("{}: {}", problem.name, problem.message), theme).min_w(0.0)),
        );
    }
    Some(list)
}

/// `ArtifactAccessNotice`: why live data is held back, and the one step that releases it.
fn access_notice<H: ArtifactsPanelHost + 'static>(
    host: &H,
    ws: &ArtifactsWorkspace,
    view: &WorkspaceArtifactView,
    theme: &MarkdownTheme,
) -> Option<El> {
    match workspace_artifact_page_access(view, Some(&ws.as_ref()))? {
        WorkspaceArtifactSourceAccess::Blocked => {
            let words = if ws.folder_path.as_deref().is_none_or(str::is_empty) {
                "This workspace has no folder, so this page can\u{2019}t read live data or run its buttons."
            } else {
                "Workspace access is off, so this page shows the data it last saved and its buttons are off."
            };
            Some(callout("artifacts-access-blocked", false, theme).child(small(words, theme)))
        }
        WorkspaceArtifactSourceAccess::NeedsApproval => {
            let approval = PendingApprovalDialog {
                artifact_id: view.artifact.id.clone(),
                title: view.artifact.visual.title.clone(),
                digest: view.digest.clone(),
                commands: workspace_artifact_command_list(&view.artifact.sources, &view.artifact.actions),
            };
            let review = Button::<H>::new("artifacts-review-btn", "Review\u{2026}")
                .icon(&lucide::SHIELD_CHECK)
                .size(Size::Small)
                .disabled(host.artifacts_ui().work.approving(&view.artifact.id))
                .reduced(theme.reduced_motion)
                .on_press(move |h, _tx| h.artifacts_ui_mut().approve = Some(approval.clone()))
                .build(&theme.pal, &theme.ty);
            let words = "This page runs commands in your workspace. Allow them to load live data.";
            Some(callout("artifacts-access-approval", true, theme).child(beside(words, review, theme)))
        }
        WorkspaceArtifactSourceAccess::Run => None,
    }
}

fn actions_key(view: &WorkspaceArtifactView) -> String {
    format!("artifacts-actions-{}", view.artifact.id)
}

/// `ArtifactsHeader`: which page, New page, how its data stands, Refresh and the page's actions.
fn header<H: ArtifactsPanelHost + 'static>(
    host: &H,
    ws: &ArtifactsWorkspace,
    views: &[WorkspaceArtifactView],
    view: &WorkspaceArtifactView,
    theme: &MarkdownTheme,
) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let ui = host.artifacts_ui();
    let title = view.artifact.visual.title.as_str();
    let icon_button = |key: String, label: &str, glyph| {
        Button::<H>::new(key, label)
            .icon(glyph)
            .icon_only()
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(theme.reduced_motion)
    };
    let mut bar = row().key("artifacts-panel-header").w_full().h(40.0).items_center().gap(8.0).px(12.0);
    bar = if views.len() > 1 {
        let toggle = |h: &mut H| {
            let ui = h.artifacts_ui_mut();
            ui.select_open = !ui.select_open;
            ui.select_highlighted = None;
        };
        let size = (SelectSize::Small, false);
        bar.child(
            select_trigger::<H>(SELECT_KEY, "Artifact", title, ui.select_open, size, toggle, p, t)
                .min_w(0.0)
                .max_w(HEADER_SELECT_MAX)
                .shrink(),
        )
    } else {
        bar.child(
            text(title.to_owned())
                .key("artifacts-panel-title")
                .font(t.small_strong)
                .color(p.text)
                .truncate()
                .min_w(0.0),
        )
    };
    if host.artifacts_can_draft_new_page() {
        bar = bar.child(
            icon_button("artifacts-new-page-btn".to_owned(), "New page\u{2026}", &lucide::PLUS)
                .on_press(|h, tx| open_new_page(h, "artifacts-new-page-btn", tx))
                .build(p, t)
                .help("New page"),
        );
    }
    bar = bar.child(data_state(host, view, theme));
    if workspace_artifact_can_refresh(view, Some(&ws.as_ref())) {
        let (workspace, artifact) = (ws.id.clone(), view.artifact.id.clone());
        bar = bar.child(
            icon_button(format!("artifacts-refresh-{artifact}"), &format!("Refresh {title}"), &lucide::REFRESH_CW)
                .disabled(ui.work.refreshing(&ws.id, &view.artifact.id))
                .on_press(move |h, _tx| h.artifacts_refresh(&workspace, &artifact))
                .build(p, t)
                .help("Refresh"),
        );
    }
    let actions = icon_button(actions_key(view), &format!("Actions for {title}"), &lucide::ELLIPSIS)
        .on_press(|h, _tx| {
            let ui = h.artifacts_ui_mut();
            ui.menu_open = !ui.menu_open;
            ui.menu_highlighted = None;
        })
        .build(p, t);
    let bar = bar.child(aiden_ui::components::overlay::menu_trigger(actions, ui.menu_open));
    col().w_full().child(bar).child(el().w_full().h(1.0).fill(p.separator))
}

/// The header's middle: why the last refresh failed, how many sources did, or when it was read.
fn data_state<H: ArtifactsPanelHost>(host: &H, view: &WorkspaceArtifactView, theme: &MarkdownTheme) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let failed = host.artifacts_ui().notice.clone().filter(|words| words.starts_with(REFRESH_FAILED));
    let problem = failed.or_else(|| match workspace_artifact_problems(view).as_slice() {
        [] => None,
        [only] => Some(format!("{} didn\u{2019}t load", only.name)),
        many => Some(format!("{} sources didn\u{2019}t load", many.len())),
    });
    let line = |words: String| text(words).key("artifacts-panel-state").font(t.small).truncate().grow(1.0).min_w(0.0);
    match (problem, view.snapshot.as_ref()) {
        (Some(words), _) => line(words).role("status").color(p.status(Tone::Warning).ink),
        (None, Some(snapshot)) => {
            let read = format_relative_time(snapshot.refreshed_at as i64, host.now_ms() as i64);
            line(format!("Updated {read}")).color(p.text3)
        }
        (None, None) => el().grow(1.0).min_w(0.0),
    }
}

/// The page picker's list (`SelectContent`).
fn page_list<H: ArtifactsPanelHost + 'static>(
    views: &[WorkspaceArtifactView],
    view: &WorkspaceArtifactView,
    highlighted: Option<usize>,
    theme: &MarkdownTheme,
) -> El {
    use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
    let entries: Vec<MenuEntry> = views
        .iter()
        .map(|entry| MenuEntry::Option {
            item: MenuItem::new(&entry.artifact.id, &entry.artifact.visual.title),
            checked: entry.artifact.id == view.artifact.id,
        })
        .collect();
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(|h: &mut H, id: &str, tx: &mut Tx| {
            h.artifacts_ui_mut().select_open = false;
            h.artifacts_select(id, tx);
            tx.focus(SELECT_KEY, false);
        }),
        highlight: std::rc::Rc::new(|h: &mut H, row: Option<usize>| h.artifacts_ui_mut().select_highlighted = row),
        dismiss: Box::new(|h: &mut H, _tx: &mut Tx| h.artifacts_ui_mut().select_open = false),
    };
    let motion = aiden_ui::Motion::new(theme.reduced_motion);
    menu("artifacts-select", SELECT_KEY, &entries, highlighted, handlers, &motion, &theme.pal, &theme.ty)
        .label("Artifact")
}

/// `Actions for <title>` (`artifacts-panel.tsx` `DropdownMenuContent align="end" className="w-56"`):
/// Ask Aiden to change this, Rename…, Earlier versions… | Export page…, Import page… | Delete….
fn actions_menu<H: ArtifactsPanelHost + 'static>(
    view: &WorkspaceArtifactView,
    ws_id: &str,
    highlighted: Option<usize>,
    theme: &MarkdownTheme,
) -> El {
    use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, MenuTone, menu};
    let entries = vec![
        MenuEntry::item(MenuItem::new("ask", "Ask Aiden to change this").icon(&lucide::MESSAGE_SQUARE_PLUS)),
        MenuEntry::item(MenuItem::new("rename", "Rename\u{2026}").icon(&lucide::PENCIL)),
        MenuEntry::item(MenuItem::new("history", "Earlier versions\u{2026}").icon(&lucide::HISTORY)),
        MenuEntry::Separator,
        MenuEntry::item(MenuItem::new("export", "Export page\u{2026}").icon(&lucide::DOWNLOAD)),
        MenuEntry::item(MenuItem::new("import", "Import page\u{2026}").icon(&lucide::UPLOAD)),
        MenuEntry::Separator,
        MenuEntry::item(MenuItem::new("delete", "Delete\u{2026}").icon(&lucide::TRASH_2).tone(MenuTone::Red)),
    ];
    let label = format!("Actions for {}", view.artifact.visual.title);
    let trigger_key = actions_key(view);
    let view = view.clone();
    let ws_id = ws_id.to_owned();
    let trigger = trigger_key.clone();
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
            {
                let ui = h.artifacts_ui_mut();
                ui.menu_open = false;
                ui.menu_highlighted = None;
            }
            let art_id = view.artifact.id.clone();
            let title = view.artifact.visual.title.clone();
            match id {
                "ask" => {
                    h.artifacts_ask_aiden(&view, tx);
                    // After Ask Aiden, focus follows the request to the message box.
                    if let Some(composer_key) = h.artifacts_composer_focus_key().map(str::to_owned) {
                        tx.focus(&composer_key, false);
                    } else {
                        tx.focus(&trigger, false);
                    }
                }
                "rename" => {
                    h.artifacts_ui_mut().rename =
                        Some(PendingRenameDialog { artifact_id: art_id, value: text_edit(title) });
                    tx.focus(super::dialogs::RENAME_INPUT, false);
                }
                "history" => match h.artifacts_history(&ws_id, &art_id) {
                    Ok(entries) => {
                        h.artifacts_ui_mut().history = Some(HistoryDialog {
                            artifact_id: art_id,
                            title,
                            entries,
                            restoring_revision: None,
                            error: None,
                        });
                    }
                    Err(err) => {
                        h.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&err).to_owned());
                    }
                },
                "export" => h.artifacts_export_page(&ws_id, &art_id, tx),
                "import" => h.artifacts_start_import(&ws_id, Some(trigger.clone()), tx),
                "delete" => {
                    h.artifacts_ui_mut().delete = Some(PendingDeleteDialog { artifact_id: art_id, title });
                }
                _ => {}
            }
        }),
        highlight: std::rc::Rc::new(|h: &mut H, row: Option<usize>| h.artifacts_ui_mut().menu_highlighted = row),
        dismiss: Box::new(|h: &mut H, _tx: &mut Tx| {
            let ui = h.artifacts_ui_mut();
            ui.menu_open = false;
            ui.menu_highlighted = None;
        }),
    };
    let motion = aiden_ui::Motion::new(theme.reduced_motion);
    // Radix labels the content by its trigger; `w-56` is 224 pt.
    menu("artifacts-menu", &trigger_key, &entries, highlighted, handlers, &motion, &theme.pal, &theme.ty)
        .label(label)
        .w(224.0)
        .anchored(trigger_key, rune::Side::Bottom, rune::Align::End, 6.0)
}
