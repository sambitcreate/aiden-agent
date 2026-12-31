//! The changed files and the selected file's diff, shared by Changes, Compare
//! and Turn
//! (`ReviewFileContent`, `review-panel.tsx`).

use super::*;

/// The list never takes more than this (`max-h-48`), so the diff keeps its room.
const LIST_MAX_H: f32 = 192.0;

fn status_letter(status: ReviewFileStatus) -> &'static str {
    match status {
        ReviewFileStatus::Added => "A",
        ReviewFileStatus::Conflicted => "U",
        ReviewFileStatus::Copied => "C",
        ReviewFileStatus::Deleted => "D",
        ReviewFileStatus::Modified => "M",
        ReviewFileStatus::Renamed => "R",
        ReviewFileStatus::Untracked => "?",
    }
}

/// Adds the reply filter's notice, the file list and the diff to `body`.
pub(super) fn view(s: &App, mut body: El, p: &Pal, t: &Type) -> El {
    let (files, matching) = listed_files(s);
    let looking = matching == 0 && s.git_reviewing();
    if let Some(request) = filter(s).filter(|request| request.handled || !looking) {
        body = body.child(filter_notice(request, matching, p, t)).child(line(p));
    }
    let mode = s.environment_ui.review_subtab;
    let mut list = col()
        .key(REVIEW_LIST_KEY)
        .role("list")
        .label(match mode {
            ReviewSubtab::Changes => "Changed files",
            ReviewSubtab::Compare => "Compared files",
            ReviewSubtab::Turn => "Files changed in this turn",
        })
        .w_full()
        .max_h(LIST_MAX_H)
        .padding(6.0)
        .scroll(rune::ScrollSpec::default());
    let mut selected = None;
    for file in files {
        let current = s.git.selected_path.as_deref() == Some(file.path.as_str());
        if current {
            selected = Some(file);
        }
        list = list.child(file_row(file, current, mode, p, t));
    }
    body = body.child(list).child(line(p)).child(diff_header(selected, p, t)).child(line(p));
    match selected {
        Some(_) => body.child(review_diff::diff_pane(s)),
        None => body,
    }
}

fn filter_notice(request: &FocusRequest, matching: usize, p: &Pal, t: &Type) -> El {
    let accent = p.status(Tone::Accent);
    let message = match matching {
        0 => "Changes from this reply are no longer in the working tree".to_owned(),
        count => format!("From this reply ({count})"),
    };
    let mut actions = row().items_center().gap(4.0);
    if let (0, Some(path)) = (matching, request.fallback()) {
        let path = path.to_owned();
        actions = actions.child(
            Button::<App>::new(REVIEW_FILTER_OPEN_KEY, "Open file")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |s: &mut App, tx| open_file(s, &path, tx))
                .build(p, t),
        );
    }
    actions = actions.child(
        Button::<App>::new("git-review-reply-filter-all", "Show all")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .on_press(|s: &mut App, _| {
                if let Some(request) = &mut s.git.panel.request {
                    request.dismissed = true;
                }
                reconcile(s);
            })
            .build(p, t),
    );
    row()
        .key("git-review-reply-filter")
        .role("status")
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(12.0)
        .py(6.0)
        .fill(accent.surface)
        .child(text(message.clone()).font(t.small).color(accent.ink).truncate().min_w(0.0).grow(1.0).help(message))
        .child(actions)
}

/// `path, status, staged…, N additions, M deletions`.
fn row_label(file: &ReviewEntry, mode: ReviewSubtab) -> String {
    let stage = match (mode, file.staged, file.unstaged) {
        (ReviewSubtab::Compare, ..) => "branch comparison",
        (ReviewSubtab::Turn, ..) => "changed in this turn",
        (_, true, true) => "staged and unstaged",
        (_, true, false) => "staged",
        _ => "unstaged",
    };
    let mut label = format!("{}, {}, {stage}", file.path, file.status.as_str());
    if file.additions.is_some() || file.deletions.is_some() {
        let (added, deleted) = (file.additions.unwrap_or(0), file.deletions.unwrap_or(0));
        label.push_str(&format!(", {added} additions, {deleted} deletions"));
    }
    label
}

fn file_row(file: &ReviewEntry, selected: bool, mode: ReviewSubtab, p: &Pal, t: &Type) -> El {
    let [red, green, _] = &p.support;
    let letter_ink = match file.status {
        ReviewFileStatus::Added | ReviewFileStatus::Untracked => green.fill,
        ReviewFileStatus::Deleted | ReviewFileStatus::Conflicted => red.fill,
        _ => p.text,
    };
    let folder = file.path.rsplit_once('/').map_or("Workspace root", |(parent, _)| parent);
    let detail = match &file.previous_path {
        Some(previous) => format!("{previous} \u{2192} {folder}"),
        None => folder.to_owned(),
    };
    let path = file.path.clone();
    let mut out = row()
        .key(format!("{REVIEW_FILE_ROW_PREFIX}{}", file.path))
        .role("button")
        .label(row_label(file, mode))
        .focusable(true)
        .press_on_return()
        .w_full()
        .min_h(40.0)
        .items_center()
        .gap(8.0)
        .px(8.0)
        .button_shape()
        .focus_selected(selected)
        .on_press(move |s: &mut App| s.git_review_select(&path))
        .child(
            el().size(20.0, 20.0)
                .items_center()
                .justify_center()
                .radius(aiden_ui::shape::TAILWIND_RADIUS_MD)
                .fill(p.control)
                .child(text(status_letter(file.status)).font(t.mini).color(letter_ink)),
        )
        .child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .child(text(file_name(&file.path).to_owned()).font(t.small_strong_plain).color(p.text).truncate())
                .child(text(detail).font(t.mini).color(p.text3).truncate()),
        );
    out = if selected { out.fill(p.list_selection) } else { out.hover_fill(p.list_hover) };
    if file.binary {
        out = out.child(rune::icon(&lucide::BINARY, 14.0).color(p.text3).a11y_hidden());
    }
    if file.additions.is_some() || file.deletions.is_some() {
        let count = |sign: char, lines: Option<u64>, ink: rune::Color| {
            text(format!("{sign}{}", lines.unwrap_or(0))).font(t.mini.mono()).color(ink)
        };
        out = out.child(row().gap(4.0).child(count('+', file.additions, green.fill)).child(count(
            '\u{2212}',
            file.deletions,
            red.fill,
        )));
    }
    out
}

/// The selected path and Open file; a deleted or binary file has nothing to open.
fn diff_header(selected: Option<&ReviewEntry>, p: &Pal, t: &Type) -> El {
    let name = selected.map_or("Diff", |file| file.path.as_str()).to_owned();
    let opens = selected.is_some_and(|file| file.status != ReviewFileStatus::Deleted && !file.binary);
    let path = name.clone();
    row()
        .w_full()
        .h(36.0)
        .items_center()
        .gap(8.0)
        .px(12.0)
        .child(rune::icon(&lucide::FILE_CODE_2, 14.0).color(p.text3).a11y_hidden())
        .child(text(name).font(t.small_strong).color(p.text).truncate().min_w(0.0).grow(1.0))
        .child(
            Button::<App>::new("git-review-open-file", "Open file")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(!opens)
                .on_press(move |s: &mut App, tx| open_file(s, &path, tx))
                .build(p, t),
        )
}
