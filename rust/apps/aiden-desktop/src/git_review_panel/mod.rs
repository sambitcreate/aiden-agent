//! Environment → Review's Changes, Compare and Turn panels (`ReviewPanel`, `WorkingChangesPanel`,
//! `review-panel.tsx`): what is selected, the "From this reply" filter a turn's diff opens
//! with, and the frozen diff that belongs to the selection.

mod changes_read;
mod compare;
mod diff_read;
mod files;
mod tabs;
pub(crate) mod turn;

pub use tabs::review_tab_body;

use aiden_git::{ComparisonDiffInput, DiffInput, ReviewEntry};
use aiden_icons::lucide;
use aiden_shell::host::TopBarToolTab;
use aiden_transcript_core::turn_outcomes::normalize_workspace_relative_path;
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::components::text::empty_state;
use aiden_ui::pal::Tone;

use super::*;
use crate::environment_ui::{EnvironmentTab, ReviewSubtab};

/// What a turn asked Review to show (`EnvironmentReviewRequest`), in normalized paths.
#[derive(Clone, Debug, Default)]
struct FocusRequest {
    focus: Option<String>,
    highlights: Vec<String>,
    /// The file to select was found, or is known to be gone.
    handled: bool,
    /// Show all was pressed.
    dismissed: bool,
}

impl FocusRequest {
    /// The file the notice opens when its change is gone (`fallbackOpenPath`).
    fn fallback(&self) -> Option<&str> {
        self.focus.as_deref().or(self.highlights.first().map(String::as_str))
    }

    fn filters(&self) -> bool {
        !self.highlights.is_empty() && !self.dismissed
    }

    fn highlights(&self, path: &str) -> bool {
        self.highlights.iter().any(|wanted| *wanted == normalized(path))
    }
}

/// Review's state beside the reviewed snapshot itself.
#[derive(Default)]
pub struct ReviewPanel {
    request: Option<FocusRequest>,
    /// The folder and mode the selection belongs to.
    folder: Option<PathBuf>,
    mode: Option<ReviewSubtab>,
    /// The snapshot and file the drawn diff, or its error, was read for.
    diff_id: Option<String>,
    /// The read of that diff, while it runs.
    diff_job: Option<diff_read::DiffJob>,
    changes: changes_read::ChangesReads,
    compare: compare::ComparePanel,
    turn: turn::TurnPanel,
}

impl ReviewPanel {
    /// Forgets the reply Review was narrowed to (`setReviewRequest(null)`): Review was opened
    /// plainly or closed, or another chat is in front.
    pub(crate) fn forget_request(&mut self) {
        self.request = None;
    }
}

fn normalized(path: &str) -> String {
    normalize_workspace_relative_path(Some(path)).unwrap_or_else(|| path.to_owned())
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Why Review reads nothing, or the folder it reads.
enum Access {
    NoFolder,
    Off,
    Folder(PathBuf),
}

fn access(s: &App) -> Access {
    match review_folder(s) {
        None => Access::NoFolder,
        Some((id, _, _)) if s.workspace_permission_for(&id) == "none" => Access::Off,
        Some((_, _, folder)) => Access::Folder(folder),
    }
}

/// Review is the tools panel's shown tab.
pub(crate) fn visible(s: &App) -> bool {
    s.environment_ui.tools_open && s.environment_ui.active_tab == EnvironmentTab::Review
}

/// The workspace has a folder Git may be read in.
pub(super) fn has_access(s: &App) -> bool {
    matches!(access(s), Access::Folder(_))
}

/// Review shows the working tree of a folder it may read.
pub(super) fn reading_changes(s: &App) -> bool {
    visible(s) && s.environment_ui.review_subtab == ReviewSubtab::Changes && has_access(s)
}

/// Reads the base branches of "Create pull request".
pub(super) fn read_base_branches(s: &mut App) {
    if let Access::Folder(folder) = access(s) {
        changes_read::read_base_branches(s, folder);
    }
}

/// `git:changed` for the shown workspace: Compare reads its branches again, and Turn its turns.
pub(crate) fn branches_changed(s: &mut App) {
    s.git.panel.compare.stale = true;
    turn::turns_changed(s);
}

/// Follows the workspace and the mode, and lands and starts Compare's and Turn's reads.
pub(super) fn poll(s: &mut App, review_visible: bool, tx: &mut Tx) -> bool {
    let mut changed = false;
    if review_visible {
        changed |= follow_scope(s);
    }
    changed |= changes_read::poll(s, tx);
    changed |= compare::poll(s, review_visible, tx);
    changed |= turn::poll(s, tx);
    changed |= diff_read::poll(s, tx);
    changed
}

/// Another workspace or mode starts over: neither keeps the other's selection.
fn follow_scope(s: &mut App) -> bool {
    let folder = match access(s) {
        Access::Folder(folder) => Some(folder),
        Access::NoFolder | Access::Off => None,
    };
    let mode = s.environment_ui.review_subtab;
    let moved = s.git.panel.folder != folder;
    if !moved && s.git.panel.mode == Some(mode) {
        return false;
    }
    if moved && s.git.panel.folder.is_some() {
        s.git.review = None;
        s.git.review_error = None;
        s.git.last_review_ms = 0;
        s.git.diff_view.forget_shown();
        s.git.panel.changes = changes_read::ChangesReads::default();
        s.git.panel.forget_request();
    }
    s.git.panel.folder = folder;
    s.git.panel.mode = Some(mode);
    compare::reset(s);
    turn::reset(s);
    deselect(s);
    reconcile(s);
    true
}

fn deselect(s: &mut App) {
    s.git.selected_path = None;
    s.git.diff = None;
    s.git.diff_error = None;
    (s.git.panel.diff_id, s.git.panel.diff_job) = (None, None);
}

/// The mode's files, in the order Git lists them.
fn all_files(s: &App) -> &[ReviewEntry] {
    match s.environment_ui.review_subtab {
        ReviewSubtab::Changes => s.git.review.as_ref().map(|review| review.files.as_slice()),
        ReviewSubtab::Compare => s.git.compare.as_ref().map(|comparison| comparison.files.as_slice()),
        ReviewSubtab::Turn => Some(s.git.panel.turn.files()),
    }
    .unwrap_or_default()
}

/// The reply whose changes the list is narrowed to.
fn filter(s: &App) -> Option<&FocusRequest> {
    let changes = s.environment_ui.review_subtab == ReviewSubtab::Changes;
    s.git.panel.request.as_ref().filter(|request| changes && request.filters())
}

/// The listed files, and how many the filter matched: with no match the list stays whole.
fn listed_files(s: &App) -> (Vec<&ReviewEntry>, usize) {
    let files = all_files(s);
    let Some(request) = filter(s) else { return (files.iter().collect(), files.len()) };
    let matching: Vec<&ReviewEntry> = files.iter().filter(|file| request.highlights(&file.path)).collect();
    let count = matching.len();
    (if matching.is_empty() { files.iter().collect() } else { matching }, count)
}

/// Keeps one listed file selected, the one a turn asked for first, and its diff read
/// (`ReviewFileContent`'s reconciliation effect).
fn reconcile(s: &mut App) {
    if !visible(s) {
        return;
    }
    let (files, _) = listed_files(s);
    if files.is_empty() {
        deselect(s);
        return;
    }
    let changes = s.environment_ui.review_subtab == ReviewSubtab::Changes;
    let request = s.git.panel.request.as_ref().filter(|request| changes && !request.handled);
    let requested = request.and_then(|request| {
        let focus = request.focus.as_deref();
        let focused = files.iter().find(|file| focus == Some(normalized(&file.path).as_str()));
        focused.or_else(|| files.iter().find(|file| request.highlights(&file.path))).map(|file| file.path.clone())
    });
    let kept = s.git.selected_path.as_ref().filter(|path| files.iter().any(|file| file.path == **path));
    let next = requested.or_else(|| kept.cloned()).unwrap_or_else(|| files[0].path.clone());
    if changes && let Some(request) = &mut s.git.panel.request {
        request.handled = true;
    }
    s.git.selected_path = Some(next);
    if s.git.panel.diff_id != diff_id(s) {
        load_diff(s);
    }
}

/// Names the diff the selection asks for; it is read again only when this changes.
fn diff_id(s: &App) -> Option<String> {
    let path = s.git.selected_path.as_deref()?;
    let snapshot = match s.environment_ui.review_subtab {
        ReviewSubtab::Changes => s.git.review.as_ref()?.commit.snapshot.clone().unwrap_or_default(),
        ReviewSubtab::Compare => s.git.compare.as_ref()?.snapshot.clone(),
        ReviewSubtab::Turn => s.git.panel.turn.listed_turn()?.to_owned(),
    };
    Some(format!("{snapshot}\n{path}"))
}

/// Reads the selected file's diff out of the frozen snapshot it is listed from, off the UI thread:
/// Git reads the whole tree or comparison again before it answers for one file. [`poll`] lands it.
/// The same file's last diff stays drawn until then. A recorded turn never changes.
pub(super) fn load_diff(s: &mut App) {
    s.git.panel.diff_id = diff_id(s);
    s.git.panel.diff_job = None;
    if s.git.diff.as_ref().map(|diff| &diff.path) != s.git.selected_path.as_ref() {
        s.git.diff = None;
    }
    s.git.diff_error = None;
    let (Some(path), Some((_, _, folder))) = (s.git.selected_path.clone(), review_folder(s)) else { return };
    if s.environment_ui.review_subtab == ReviewSubtab::Turn {
        return turn::load_file_diff(s, path);
    }
    let service = git_service(s);
    if s.environment_ui.review_subtab == ReviewSubtab::Compare {
        let Some(comparison) = &s.git.compare else { return };
        let input = ComparisonDiffInput {
            expected_head: comparison.expected_head.clone(),
            expected_target: comparison.expected_target.clone(),
            merge_base: comparison.merge_base.clone(),
            path,
            target_ref: comparison.target_ref.clone(),
        };
        return diff_read::start(s, move |cancel| service.comparison_diff(&folder, &input, Some(cancel)));
    }
    let Some(snapshot) = s.git.review.as_ref().and_then(|review| review.commit.snapshot.clone()) else {
        s.git.diff = None;
        s.git.diff_error =
            Some("This review is too large to freeze safely. Refresh changes or open the file directly.".to_owned());
        return;
    };
    let input = DiffInput { expected_snapshot: snapshot, path };
    diff_read::start(s, move |cancel| service.diff(&folder, &input, Some(cancel)));
}

/// Opens a listed file in Environment → Files.
fn open_file(s: &mut App, path: &str, tx: &mut Tx) {
    s.show_environment_tools(TopBarToolTab::Files, None, None, tx);
    s.reveal_workspace_path(path, tx);
}

impl App {
    /// `gitApi.review`: read the workspace review (and the push state when it is absent). A read
    /// that fails keeps the last one.
    pub fn git_review_refresh(&mut self) {
        let Access::Folder(folder) = access(self) else {
            self.git.review = None;
            self.git.review_error = Some("This workspace has no accessible folder.".to_owned());
            return;
        };
        changes_read::read_review(self, folder, changes_read::Then::Nothing);
    }

    /// `gitApi.pushCapability`: reads the push state again.
    pub fn git_refresh_capability(&mut self) {
        self.read_capability(changes_read::Then::Nothing);
    }

    fn read_capability(&mut self, then: changes_read::Then) {
        match access(self) {
            Access::Folder(folder) => changes_read::read_push_state(self, folder, then),
            Access::NoFolder | Access::Off => self.git.capability = None,
        }
    }

    /// Whether a read of the working tree is on its way.
    pub fn git_reviewing(&self) -> bool {
        self.git.panel.changes.reviewing()
    }

    /// Whether a read of the push state is on its way, on its own or with the review.
    pub fn git_reading_push_state(&self) -> bool {
        self.git_reviewing() || self.git.panel.changes.reading_push_state()
    }

    /// Opens the commit dialog on the current review, which is read first if there is none.
    pub fn git_open_commit(&mut self, tx: &mut Tx) {
        if self.git.review.is_none()
            && let Access::Folder(folder) = access(self)
        {
            return changes_read::read_review(self, folder, changes_read::Then::OpenDialog);
        }
        self.git_commit_reviewed(tx);
    }

    /// Opens the push dialog on the push state as it is now.
    pub fn git_open_push(&mut self, tx: &mut Tx) {
        self.read_capability(changes_read::Then::OpenDialog);
        if !self.git.panel.changes.reading_push_state() {
            self.git_push_reviewed(tx);
        }
    }

    /// Selects a listed file and reads its frozen diff.
    pub fn git_review_select(&mut self, path: &str) {
        self.git.selected_path = Some(path.to_owned());
        if self.git.panel.diff_id != diff_id(self) {
            load_diff(self);
        }
    }

    /// Opens Environment → Review on a turn's changes: `focus_path`, or the first of
    /// `highlight_paths`, with the list narrowed to them (`OutcomeShelf`'s diff). A path the last
    /// read does not list may be newer than it, so the review is read once more.
    pub fn git_review_focus(&mut self, focus_path: Option<&str>, highlight_paths: &[String], tx: &mut Tx) {
        self.show_environment_tools(TopBarToolTab::Review, Some(ReviewSubtab::Changes), None, tx);
        follow_scope(self);
        let request = FocusRequest {
            focus: normalize_workspace_relative_path(focus_path),
            highlights: highlight_paths
                .iter()
                .filter_map(|path| normalize_workspace_relative_path(Some(path.as_str())))
                .collect(),
            ..FocusRequest::default()
        };
        let listed = |path: &String| all_files(self).iter().any(|file| normalized(&file.path) == *path);
        let missing = !request.focus.iter().chain(&request.highlights).all(listed);
        self.git.panel.request = Some(request);
        if missing || self.git.review.is_none() {
            self.git_review_refresh();
        } else {
            reconcile(self);
        }
    }
}

// ── Drawing ──────────────────────────────────────────────────────────────────

/// Review under its mode tabs: the panel for the chosen mode.
fn review_body(s: &App) -> El {
    match s.environment_ui.review_subtab {
        ReviewSubtab::Changes => {}
        ReviewSubtab::Compare => return compare::body(s),
        ReviewSubtab::Turn => return turn::body(s),
    }
    let (p, t, _) = kit(s);
    match access(s) {
        Access::NoFolder => notice(
            "No workspace folder",
            "Choose a local workspace to review file changes beside the conversation.",
            None,
            &p,
            &t,
        ),
        Access::Off => notice(
            "File access is off",
            "Change this workspace from No Access before opening Review or Files.",
            None,
            &p,
            &t,
        ),
        Access::Folder(_) => changes_body(s, &p, &t),
    }
}

fn changes_body(s: &App, p: &Pal, t: &Type) -> El {
    let mut body = col()
        .key("environment-review-changes")
        .role("group")
        .label("Changes")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(changes_header(s, p, t))
        .child(line(p));
    let error = s.git.review_error.as_deref();
    // The read on its way may bring the change a reply asked for.
    let looking = s.git_reviewing() && s.git.panel.request.as_ref().is_some_and(|request| !request.handled);
    let Some(review) = s.git.review.as_ref().filter(|review| !looking || !review.files.is_empty()) else {
        return body.child(match error.filter(|_| !looking) {
            Some(error) => failed("Review unavailable", error, |s: &mut App, _| s.git_review_refresh(), p, t),
            None => skeleton("Loading workspace changes", p),
        });
    };
    let fallback = s.git.panel.request.as_ref().and_then(FocusRequest::fallback);
    if !review.is_repo {
        return body.child(notice(
            "Not a Git workspace",
            "Review shows working-tree changes when the selected folder belongs to a Git repository. Files is still \
             available.",
            fallback.map(|path| open_button("Open file".to_owned(), path, p, t)),
            p,
            t,
        ));
    }
    if review.files.is_empty() {
        let (note, open) = match fallback {
            Some(path) => (
                "Changes from this reply have already been committed or cleared.",
                Some(open_button(format!("Open {}", file_name(path)), path, p, t)),
            ),
            None => ("New edits will appear here without moving you away from the conversation.", None),
        };
        return body.child(settled("Working tree is clean", note, open, p, t));
    }
    if error.is_some() {
        body = body.child(warning_strip("Refresh failed. Showing the last review snapshot.", p, t));
    }
    if let Some(reason) = &review.commit.reason {
        body = body.child(text(reason.clone()).font(t.small).color(p.support[2].fill).px(12.0).py(6.0).wrap());
    }
    files::view(s, body, p, t)
}

/// The branch, how much changed, Refresh, and Commit and Push for the reviewed snapshot.
fn changes_header(s: &App, p: &Pal, t: &Type) -> El {
    let review = s.git.review.as_ref();
    let name = review.and_then(|review| review.branch.clone()).or_else(|| review_folder(s).map(|(_, name, _)| name));
    let mut header = row()
        .w_full()
        .min_h(40.0)
        .items_center()
        .gap(8.0)
        .px(12.0)
        .child(rune::icon(&lucide::GIT_BRANCH, 14.0).color(p.text3).a11y_hidden())
        .child(text(name.unwrap_or_default()).font(t.small_strong).color(p.text).truncate().min_w(0.0).grow(1.0));
    if let Some(review) = review.filter(|review| review.is_repo) {
        let count = review.files.len();
        let noun = if count == 1 { "file" } else { "files" };
        header = header.child(text(format!("{count} {noun}")).font(t.small).color(p.text3));
    }
    header = header.child(
        Button::<App>::new(REVIEW_REFRESH_KEY, "Refresh changes")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&lucide::REFRESH_CW)
            .icon_only()
            .on_press(|s: &mut App, _| s.git_review_refresh())
            .build(p, t)
            .help("Refresh changes"),
    );
    let Some(review) = review.filter(|review| review.is_repo) else { return header };
    header
        .child(
            Button::<App>::new(REVIEW_PUSH_KEY, "Push")
                .variant(Variant::Bar)
                .size(Size::Small)
                .disabled(!s.git.capability.as_ref().is_some_and(|capability| capability.allowed))
                .on_press(|s: &mut App, tx| s.git_open_push(tx))
                .build(p, t),
        )
        .child(
            Button::<App>::new(REVIEW_COMMIT_KEY, "Commit")
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(!review.commit.allowed)
                .on_press(|s: &mut App, tx| s.git_open_commit(tx))
                .build(p, t),
        )
}

fn open_button(label: String, path: &str, p: &Pal, t: &Type) -> El {
    let path = path.to_owned();
    Button::<App>::new("git-review-open-fallback", label)
        .size(Size::Small)
        .on_press(move |s: &mut App, tx| open_file(s, &path, tx))
        .build(p, t)
}

/// `border-b border-separator`.
fn line(p: &Pal) -> El {
    el().h(1.0).w_full().fill(p.separator)
}

/// `EmptyState className="h-full"`.
fn notice(title: &str, description: &str, action: Option<El>, p: &Pal, t: &Type) -> El {
    empty_state(title, Some(description.to_owned()), action, false, p, t).w_full().grow(1.0).justify_center()
}

/// A green check, a strong title and what it means.
fn settled(title: &str, note: &str, action: Option<El>, p: &Pal, t: &Type) -> El {
    let green = p.status(Tone::Green);
    let mut out = col()
        .key("git-review-clean")
        .w_full()
        .grow(1.0)
        .items_center()
        .justify_center()
        .gap(8.0)
        .px(24.0)
        .py(24.0)
        .child(
            el().size(36.0, 36.0)
                .radius(RADII.pill)
                .fill(green.surface)
                .items_center()
                .justify_center()
                .child(rune::icon(&lucide::CHECK, 18.0).color(green.ink).a11y_hidden()),
        )
        .child(text(title.to_owned()).font(t.strong).color(p.text))
        .child(text(note.to_owned()).font(t.small).color(p.text2).max_w(384.0).align(rune::Align::Center).wrap());
    if let Some(action) = action {
        out = out.child(action.mt(4.0));
    }
    out
}

/// A read that failed with nothing older to show, and Try again.
fn failed(title: &str, error: &str, retry: fn(&mut App, &mut Tx), p: &Pal, t: &Type) -> El {
    col()
        .role("alert")
        .w_full()
        .grow(1.0)
        .items_center()
        .justify_center()
        .gap(12.0)
        .px(24.0)
        .py(24.0)
        .child(rune::icon(&lucide::CIRCLE_ALERT, 20.0).color(p.status(Tone::Red).ink).a11y_hidden())
        .child(
            col().items_center().gap(4.0).child(text(title.to_owned()).font(t.strong).color(p.text)).child(
                text(error.to_owned()).font(t.small).color(p.text2).max_w(384.0).align(rune::Align::Center).wrap(),
            ),
        )
        .child(
            Button::<App>::new("git-review-retry", "Try again")
                .size(Size::Small)
                .on_press(move |s: &mut App, tx| retry(s, tx))
                .build(p, t),
        )
}

fn warning_strip(message: &str, p: &Pal, t: &Type) -> El {
    let warning = p.status(Tone::Warning);
    row()
        .role("status")
        .w_full()
        .px(12.0)
        .py(8.0)
        .fill(warning.surface)
        .child(text(message.to_owned()).font(t.small).color(warning.ink).wrap())
}

/// `ReviewSkeleton`.
fn skeleton(label: &str, p: &Pal) -> El {
    let mut out = col().role("status").label(label.to_owned()).w_full().gap(8.0).padding(12.0);
    for width in [0.72, 0.86, 0.64, 0.78] {
        out = out.child(
            row()
                .w_full()
                .h(40.0)
                .items_center()
                .gap(12.0)
                .px(12.0)
                .radius(RADII.control)
                .fill(p.well)
                .child(pulsing(el().size(20.0, 20.0).radius(4.0).fill(p.control)))
                .child(pulsing(el().h(10.0).w_frac(width).shrink().radius(RADII.pill).fill(p.control))),
        );
    }
    out
}
