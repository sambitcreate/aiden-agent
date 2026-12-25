//! Review → Compare: the current branch against another local branch or a last-fetched one
//! (`CompareBranchPanel`, `review-panel.tsx`). Aiden never fetches; both reads run off the UI
//! thread and [`poll`] lands their answer.

use aiden_git::service::GitBranches;

use super::*;

/// `GIT_SAFETY_POLL_MS`: branches moved outside Aiden are noticed this often.
const SAFETY_POLL_MS: i64 = 60_000;

/// The branch list, the branch menu and the read in flight.
#[derive(Default)]
pub(super) struct ComparePanel {
    branches: Option<GitBranches>,
    branches_error: Option<String>,
    menu_open: bool,
    menu_highlight: Option<usize>,
    job: Option<mpsc::Receiver<Answer>>,
    read_at: Option<i64>,
    /// Git changed since the last read.
    pub(super) stale: bool,
}

/// One read: the branches, then the comparison with `target`.
struct Answer {
    branches: Result<GitBranches, GitError>,
    target: Option<String>,
    comparison: Option<Result<Comparison, GitError>>,
}

/// A branch Compare offers, by its full ref.
struct Target {
    label: String,
    value: String,
    remote: bool,
}

impl Target {
    /// What the menu shows.
    fn shown(&self) -> String {
        if self.remote { format!("Last fetched \u{b7} {}", self.label) } else { self.label.clone() }
    }
}

/// Every local branch but the current one, then the fetched ones (`comparisonTargets`).
fn targets(branches: &GitBranches) -> Vec<Target> {
    if !branches.info.is_repo {
        return Vec::new();
    }
    let local = branches
        .branches
        .iter()
        .filter(|branch| Some(*branch) != branches.current.as_ref())
        .map(|branch| Target { label: branch.clone(), value: format!("refs/heads/{branch}"), remote: false });
    let remote = branches.remote_branches.iter().map(|branch| Target {
        label: branch.clone(),
        value: format!("refs/remotes/{branch}"),
        remote: true,
    });
    local.chain(remote).collect()
}

/// The upstream, else the default branch, else its fetched copy, else the first
/// (`suggestedComparisonTarget`).
fn suggested(targets: &[Target], branches: &GitBranches) -> Option<String> {
    let upstream = branches.info.upstream.as_ref().map(|upstream| format!("refs/remotes/{upstream}"));
    let default = branches.info.default_branch.as_deref();
    let fetched_default = format!("/{}", default.unwrap_or_default());
    targets
        .iter()
        .find(|target| Some(&target.value) == upstream.as_ref())
        .or_else(|| targets.iter().find(|target| !target.remote && Some(target.label.as_str()) == default))
        .or_else(|| targets.iter().find(|target| target.remote && target.label.ends_with(&fetched_default)))
        .or(targets.first())
        .map(|target| target.value.clone())
}

/// Forgets the branches and the chosen one: Compare opened afresh.
pub(super) fn reset(s: &mut App) {
    s.git.panel.compare = ComparePanel::default();
    s.git.compare = None;
    s.git.compare_error = None;
    s.git.compare_target.clear();
}

/// Reads the branches and the comparison again; the last answers stay up until then. A read
/// already running is dropped.
fn read(s: &mut App) {
    let Access::Folder(folder) = access(s) else { return };
    let service = git_service(s);
    let wanted = Some(s.git.compare_target.clone()).filter(|target| !target.is_empty());
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("aiden-git-compare".into()).spawn(move || {
        let branches = service.branches(&folder, None);
        let target = match &branches {
            Ok(branches) => {
                let targets = targets(branches);
                wanted
                    .filter(|wanted| targets.iter().any(|target| target.value == *wanted))
                    .or_else(|| suggested(&targets, branches))
            }
            Err(_) => wanted,
        };
        let comparison = target.as_ref().map(|target| service.compare(&folder, target, None));
        // Nobody is left to show an answer Compare no longer waits for.
        drop(tx.send(Answer { branches, target, comparison }));
    });
    let now = s.now();
    let panel = &mut s.git.panel.compare;
    (panel.read_at, panel.stale) = (Some(now), false);
    panel.job = spawned.is_ok().then_some(rx);
}

fn land(s: &mut App, answer: Answer) {
    let panel = &mut s.git.panel.compare;
    panel.branches_error = answer.branches.as_ref().err().map(|error| error.message.clone());
    if let Ok(branches) = answer.branches {
        panel.branches = Some(branches);
    }
    let target = answer.target.unwrap_or_default();
    if s.git.compare_target != target {
        s.git.compare_target = target;
        s.git.compare = None;
        deselect(s);
    }
    s.git.compare_error = None;
    match answer.comparison {
        Some(Ok(comparison)) => s.git.compare = Some(comparison),
        Some(Err(error)) => s.git.compare_error = Some(error.message),
        None => s.git.compare = None,
    }
    reconcile(s);
}

/// Compares with `target` instead.
fn choose(s: &mut App, target: &str) {
    s.git.compare_target = target.to_owned();
    s.git.compare = None;
    s.git.compare_error = None;
    deselect(s);
    read(s);
}

/// Lands a finished read, and starts one when Compare opens, Git changed or the last is old.
pub(super) fn poll(s: &mut App, review_visible: bool, tx: &mut Tx) -> bool {
    let mut changed = false;
    match s.git.panel.compare.job.as_ref().map(mpsc::Receiver::try_recv) {
        Some(Ok(answer)) => {
            s.git.panel.compare.job = None;
            land(s, answer);
            changed = true;
        }
        Some(Err(mpsc::TryRecvError::Disconnected)) => s.git.panel.compare.job = None,
        _ => {}
    }
    let shown = review_visible && s.environment_ui.review_subtab == ReviewSubtab::Compare;
    let panel = &s.git.panel.compare;
    let due = panel.stale || panel.read_at.is_none_or(|at| s.now().saturating_sub(at) >= SAFETY_POLL_MS);
    if shown && due && panel.job.is_none() && matches!(access(s), Access::Folder(_)) {
        read(s);
        changed = true;
    }
    if s.git.panel.compare.job.is_some() {
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    changed
}

pub(super) fn body(s: &App) -> El {
    let (p, t, _) = kit(s);
    match access(s) {
        Access::NoFolder => {
            return notice("No workspace folder", "Choose a local workspace to compare branches.", None, &p, &t);
        }
        Access::Off => {
            return notice("File access is off", "Enable workspace access before comparing branches.", None, &p, &t);
        }
        Access::Folder(_) => {}
    }
    let panel = &s.git.panel.compare;
    let targets = panel.branches.as_ref().map(targets).unwrap_or_default();
    let mut body = col()
        .key("environment-review-compare")
        .role("group")
        .label("Compare")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(header(s, &targets, &p, &t))
        .child(line(&p));
    if let Some(comparison) = &s.git.compare {
        let (ahead, behind) = (comparison.ahead, comparison.behind);
        let base = row()
            .w_full()
            .h(32.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .px(12.0)
            .fill(p.well.alpha(p.well.a * 0.5))
            .child(text("Compared from merge base \u{b7} no fetch").font(t.small).color(p.text2).truncate())
            .child(
                text(format!("\u{2191}{ahead} \u{2193}{behind}"))
                    .label(format!("{ahead} commits ahead, {behind} commits behind"))
                    .font(t.small)
                    .color(p.text2),
            );
        body = body.child(base).child(line(&p));
    }
    let failed_branches = panel.branches_error.as_deref();
    if failed_branches.is_some() && !targets.is_empty() {
        body = body.child(warning_strip("Branch refresh failed. Showing the last local branch list.", &p, &t));
    }
    let retry = |s: &mut App, _: &mut Tx| read(s);
    let loading = || skeleton("Loading comparison", &p);
    if let Some(error) = failed_branches.filter(|_| targets.is_empty()) {
        return body.child(failed("Branch list unavailable", error, retry, &p, &t));
    }
    let Some(branches) = &panel.branches else { return body.child(loading()) };
    if !branches.info.is_repo {
        let note = "Branch comparison is available for Git workspaces. Files remains usable.";
        return body.child(notice("Not a Git workspace", note, None, &p, &t));
    }
    if targets.is_empty() {
        let note = "Create another local branch or fetch one outside Aiden, then refresh. Aiden never fetches \
                    implicitly.";
        return body.child(notice("No branch to compare", note, None, &p, &t));
    }
    let Some(comparison) = &s.git.compare else {
        return body.child(match &s.git.compare_error {
            Some(error) => failed("Comparison unavailable", error, retry, &p, &t),
            None => loading(),
        });
    };
    if comparison.files.is_empty() {
        let (title, note) = if comparison.ahead == 0 && comparison.behind == 0 {
            ("Branches are identical", "Both references point to the same history.")
        } else {
            (
                "No file differences",
                "The histories differ, but the current branch has the same tree as their merge base.",
            )
        };
        return body.child(settled(title, note, None, &p, &t));
    }
    if s.git.compare_error.is_some() {
        body = body.child(warning_strip("Refresh failed. Showing the last comparison snapshot.", &p, &t));
    }
    files::view(s, body, &p, &t)
}

/// `{current} with [Comparison branch]` and Refresh.
fn header(s: &App, targets: &[Target], p: &Pal, t: &Type) -> El {
    let panel = &s.git.panel.compare;
    let current = match (&s.git.compare, &panel.branches) {
        (Some(comparison), _) => comparison.current_branch.clone().unwrap_or_else(|| "Detached HEAD".to_owned()),
        (None, Some(GitBranches { current: Some(current), .. })) => current.clone(),
        _ => review_folder(s).map(|(_, name, _)| name).unwrap_or_default(),
    };
    let chosen = targets.iter().find(|target| target.value == s.git.compare_target);
    let open = panel.menu_open && !targets.is_empty();
    let mut select = el().min_w(0.0).grow(1.0).child(
        select_trigger(
            COMPARE_TARGET_KEY,
            "Comparison branch",
            &chosen.map_or_else(|| "Choose branch".to_owned(), Target::shown),
            open,
            (SelectSize::Small, targets.is_empty()),
            |s: &mut App| {
                let panel = &mut s.git.panel.compare;
                (panel.menu_open, panel.menu_highlight) = (!panel.menu_open, None);
            },
            p,
            t,
        )
        .w_full(),
    );
    if open {
        select = select.child(target_menu(s, targets, p, t));
    }
    let reading = panel.job.is_some();
    row()
        .w_full()
        .min_h(44.0)
        .items_center()
        .gap(8.0)
        .px(12.0)
        .child(rune::icon(&lucide::GIT_BRANCH, 14.0).color(p.text3).a11y_hidden())
        .child(text(current).font(t.small_strong).color(p.text).truncate().max_w(140.0))
        .child(text("with").font(t.small).color(p.text3).a11y_hidden())
        .child(select)
        .child(
            Button::<App>::new(COMPARE_REFRESH_KEY, "Refresh branch comparison")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::REFRESH_CW)
                .icon_only()
                .disabled(reading)
                .on_press(|s: &mut App, _| read(s))
                .build(p, t)
                .help("Refresh local branch references"),
        )
}

fn target_menu(s: &App, targets: &[Target], p: &Pal, t: &Type) -> El {
    let motion = kit(s).2;
    let entries: Vec<MenuEntry> = targets
        .iter()
        .map(|target| MenuEntry::Option {
            item: MenuItem::new(&target.value, &target.shown()),
            checked: target.value == s.git.compare_target,
        })
        .collect();
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(|s: &mut App, value: &str, tx: &mut Tx| {
            s.git.panel.compare.menu_open = false;
            choose(s, value);
            tx.focus(COMPARE_TARGET_KEY, false);
        }),
        highlight: std::rc::Rc::new(|s: &mut App, row| s.git.panel.compare.menu_highlight = row),
        dismiss: Box::new(|s: &mut App, _: &mut Tx| s.git.panel.compare.menu_open = false),
    };
    let key = format!("{COMPARE_TARGET_KEY}-menu");
    menu(&key, COMPARE_TARGET_KEY, &entries, s.git.panel.compare.menu_highlight, handlers, &motion, p, t)
        .max_h(320.0)
        .scroll(rune::ScrollSpec::default())
}
