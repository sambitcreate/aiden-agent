//! Virtual block representation, cached projects model, and pure group-row helpers for [`super`].

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use crate::roving::RovingItem;
use aiden_shell_core::sidebar::{DropPlacement, SidebarView};
use aiden_theme::generated::RADII;
use rune::{El, el, row, text};

use super::{SidebarModel, chat_key, draft_key};
use crate::host::SidebarHost;
use crate::look::Look;

/// Shared, ready-to-render sidebar model and derived key vectors for `sidebar_body`.
pub(super) struct CachedSidebarView {
    pub(super) model: Rc<SidebarModel>,
    pub(super) rows: Rc<Vec<RovingItem>>,
    pub(super) selectable: Rc<Vec<String>>,
    pub(super) keys: Rc<Vec<String>>,
    pub(super) project_order: Rc<Vec<String>>,
}

struct CachedProjectsEntry {
    stamp: u64,
    open_chat: Option<String>,
    view: CachedSidebarView,
}

thread_local! {
    static PROJECTS_CACHE: RefCell<Option<CachedProjectsEntry>> = {
        rune::register_thread_rest_hook(clear_projects_cache);
        RefCell::new(None)
    };
}

fn clear_projects_cache() {
    PROJECTS_CACHE
        .try_with(|c| {
            if let Ok(mut slot) = c.try_borrow_mut() {
                *slot = None;
            }
        })
        .ok();
}

/// Structural stamp of every `SidebarModel::of` input for the default Projects view EXCEPT
/// `data.open_chat`, so warm chat switches reuse the organized 300-worktree model in O(1).
fn projects_model_stamp<H: SidebarHost>(h: &H) -> u64 {
    let data = h.sidebar();
    let ui = h.ui();
    let mut hasher = DefaultHasher::new();
    std::mem::discriminant(&data.load).hash(&mut hasher);
    std::mem::discriminant(&ui.chat_sort).hash(&mut hasher);
    std::mem::discriminant(&ui.project_sort).hash(&mut hasher);
    ui.project_order.hash(&mut hasher);
    ui.expanded.len().hash(&mut hasher);
    for id in &ui.expanded {
        id.hash(&mut hasher);
    }
    ui.revealed.len().hash(&mut hasher);
    for id in &ui.revealed {
        id.hash(&mut hasher);
    }
    data.workspaces.len().hash(&mut hasher);
    for w in &data.workspaces {
        w.id.hash(&mut hasher);
        w.name.hash(&mut hasher);
        w.folder_path.hash(&mut hasher);
        w.worktree_branch.hash(&mut hasher);
        w.no_workspace.hash(&mut hasher);
        w.created_at.to_bits().hash(&mut hasher);
        w.updated_at.to_bits().hash(&mut hasher);
    }
    data.chats.len().hash(&mut hasher);
    for c in &data.chats {
        c.id.hash(&mut hasher);
        c.workspace_id.hash(&mut hasher);
        c.title.hash(&mut hasher);
        c.created_at.to_bits().hash(&mut hasher);
        c.last_activity_at.to_bits().hash(&mut hasher);
        std::mem::discriminant(&c.state).hash(&mut hasher);
        c.unread.hash(&mut hasher);
        c.failed.hash(&mut hasher);
        c.busy.hash(&mut hasher);
        c.draft.hash(&mut hasher);
        c.started_by_chat.hash(&mut hasher);
        c.forked_from.hash(&mut hasher);
        c.worktree_branch.hash(&mut hasher);
        c.pull_request
            .as_ref()
            .map(|p| {
                (
                    p.number,
                    &p.url,
                    &p.title,
                    std::mem::discriminant(&p.state),
                    p.is_draft,
                    p.checks_state.map(|s| std::mem::discriminant(&s)),
                )
            })
            .hash(&mut hasher);
        c.last_assistant_at.map(f64::to_bits).hash(&mut hasher);
        c.last_assistant_sequence.map(f64::to_bits).hash(&mut hasher);
        c.attention.map(|a| std::mem::discriminant(&a)).hash(&mut hasher);
        c.attention_since.map(f64::to_bits).hash(&mut hasher);
        c.attention_summary.hash(&mut hasher);
        c.run_started_at.map(f64::to_bits).hash(&mut hasher);
        c.triage
            .as_ref()
            .map(|t| {
                (
                    t.revision.to_bits(),
                    t.updated_at.to_bits(),
                    t.pinned_at.map(f64::to_bits),
                    t.done_at.map(f64::to_bits),
                    t.snoozed_until.map(f64::to_bits),
                )
            })
            .hash(&mut hasher);
        c.remote.is_some().hash(&mut hasher);
    }
    hasher.finish()
}

fn build_view(model: SidebarModel) -> CachedSidebarView {
    let selectable = Rc::new(model.selectable.clone());
    let keys = Rc::new(model.row_keys());
    let project_order = Rc::new(model.project_order.clone());
    let rows = Rc::new(model.rows.clone());
    CachedSidebarView { model: Rc::new(model), rows, selectable, keys, project_order }
}

/// Returns the sidebar model and derived key vectors, caching the default `Projects` view across
/// warm chat switches (when only `open_chat` changes) so 300+ worktree groups are not re-sorted
/// and deep-cloned on every switch.
pub(super) fn sidebar_model_cached<H: SidebarHost>(h: &H) -> CachedSidebarView {
    let ui = h.ui();
    let cacheable = ui.view == SidebarView::Projects
        && ui.search.text.trim().is_empty()
        && h.scope_workspace_id().is_none()
        && h.restorable_scope_workspace_id().is_none()
        && h.remote_sidebar().is_none();
    if !cacheable {
        return build_view(SidebarModel::of(h));
    }
    let stamp = projects_model_stamp(h);
    let open = h.sidebar().open_chat.as_deref();
    PROJECTS_CACHE.with_borrow_mut(|slot| {
        if let Some(entry) = slot.as_mut()
            && entry.stamp == stamp
        {
            if entry.open_chat.as_deref() != open {
                let mut rows = (*entry.view.rows).clone();
                if let Some(old) = entry.open_chat.as_deref() {
                    let old_chat = chat_key(old);
                    let old_draft = draft_key(old);
                    for r in &mut rows {
                        if r.key == old_chat || r.key == old_draft {
                            r.current = false;
                        }
                    }
                }
                if let Some(new_id) = open {
                    let new_chat = chat_key(new_id);
                    let new_draft = draft_key(new_id);
                    for r in &mut rows {
                        if r.key == new_chat || r.key == new_draft {
                            r.current = true;
                        }
                    }
                }
                entry.open_chat = open.map(str::to_owned);
                entry.view.rows = Rc::new(rows);
            }
            return CachedSidebarView {
                model: entry.view.model.clone(),
                rows: entry.view.rows.clone(),
                selectable: entry.view.selectable.clone(),
                keys: entry.view.keys.clone(),
                project_order: entry.view.project_order.clone(),
            };
        }
        let view = build_view(SidebarModel::of(h));
        let out = CachedSidebarView {
            model: view.model.clone(),
            rows: view.rows.clone(),
            selectable: view.selectable.clone(),
            keys: view.keys.clone(),
            project_order: view.project_order.clone(),
        };
        *slot = Some(CachedProjectsEntry { stamp, open_chat: open.map(str::to_owned), view });
        out
    })
}

/// One virtual row in the sidebar's scroll list: either pre-built (`Eager`) or built on demand
/// for the mounted viewport window (`ProjectGroup`).
pub(super) enum SidebarBlock {
    Eager(String, El),
    ProjectGroup(String, usize),
}

impl SidebarBlock {
    pub(super) fn key(&self) -> &str {
        match self {
            Self::Eager(k, _) | Self::ProjectGroup(k, _) => k.as_str(),
        }
    }
}

/// TS `MachineBadges`: small pills naming each machine of a cross-machine group, none for one.
pub(super) fn machine_badges(key: &str, labels: &[String], look: &Look) -> Option<El> {
    if labels.len() < 2 {
        return None;
    }
    // `flex min-w-0 flex-wrap items-center gap-1`, named "On a, b"; each pill `h-4 px-1.5
    // rounded-pill bg-control text-mini font-medium text-tertiary`, hidden from assistive tech.
    let mut badges = row()
        .key(format!("{key}-machines"))
        .min_w(0.0)
        .wrap()
        .items_center()
        .gap(4.0)
        .label(format!("On {}", labels.join(", ")));
    for label in labels {
        badges = badges.child(
            el().a11y_hidden().h(16.0).px(6.0).items_center().radius(RADII.pill).fill(look.p.control).child(
                text(label.clone())
                    .font(rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..look.t.mini })
                    .color(look.p.text3)
                    .truncate(),
            ),
        );
    }
    Some(badges)
}

pub(super) fn resolve_drop_target(
    rects: &[(String, [f32; 4])],
    dragged_key: &str,
    pointer_y: f32,
) -> Option<(String, DropPlacement)> {
    if rects.is_empty() {
        return None;
    }
    let hit = rects.iter().find(|(_, r)| pointer_y >= r[1] && pointer_y <= r[1] + r[3]).or_else(|| {
        rects.iter().min_by(|(_, a), (_, b)| {
            let da = (pointer_y - (a[1] + a[3] / 2.0)).abs();
            let db = (pointer_y - (b[1] + b[3] / 2.0)).abs();
            da.total_cmp(&db)
        })
    })?;
    if hit.0 == dragged_key {
        return None;
    }
    let placement = if pointer_y < hit.1[1] + hit.1[3] / 2.0 { DropPlacement::Before } else { DropPlacement::After };
    Some((hit.0.clone(), placement))
}

#[cfg(test)]
mod tests {
    use aiden_rune_test::Harness;
    use aiden_shell_core::sidebar::{SidebarView, SidebarWorkspace};
    use aiden_theme::WorkspacePathFormat;

    use crate::fake::FakeShell;
    use crate::host::{LoadState, SidebarChat};
    use crate::look::Look;
    use crate::sidebar::{SidebarModel, group_key, sidebar};

    #[test]
    fn lazy_project_groups_mount_only_visible_window_with_300_worktrees() {
        let mut shell = FakeShell::new(aiden_ui::platform::Host::MacOs, (1280.0, 800.0));
        shell.ui.view = SidebarView::Projects;
        shell.data.load = LoadState::Ready;
        shell.data.workspaces.push(SidebarWorkspace {
            id: "ws-main".to_owned(),
            name: "Main".to_owned(),
            folder_path: Some("/tmp/main".to_owned()),
            worktree_branch: None,
            no_workspace: false,
            created_at: 1_000.0,
            updated_at: 1_000.0,
        });
        for i in 0..300 {
            shell.data.workspaces.push(SidebarWorkspace {
                id: format!("wt-{i:03}"),
                name: format!("wt-{i:03}"),
                folder_path: Some(format!("/tmp/worktrees/wt-{i:03}")),
                worktree_branch: Some(format!("aiden/wt-{i:03}")),
                no_workspace: false,
                created_at: (2_000 + i) as f64,
                updated_at: (2_000 + i) as f64,
            });
        }
        shell.data.chats.push(SidebarChat::new("c1", "ws-main", "First chat", 10_000.0));
        shell.ui.expanded.insert("ws-main".to_owned());
        shell.workspace_path_format = Some(WorkspacePathFormat::Middle);

        let model = SidebarModel::of(&shell);
        assert_eq!(model.groups.len(), 301, "model still tracks all 301 groups for roving and search");

        let mut h = Harness::mount(
            shell,
            |s, cx| {
                let look = Look::of(None, false, s.ui.host, false, true);
                sidebar(s, cx, &look)
            },
            (272.0, 800.0),
            false,
        );
        h.settle();

        let mounted_groups: usize = h
            .elements()
            .iter()
            .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("ws-") && k.ends_with("-group")))
            .count();
        assert!(mounted_groups > 0 && mounted_groups < 80, "expected lazy viewport subset, got {mounted_groups}");
        let bottom_ws = model.groups.last().map(|g| g.workspace.id.clone()).unwrap_or_default();
        assert!(h.by_key(&group_key("ws-main")).is_some(), "top group is mounted");
        assert!(
            h.by_key(&group_key(&bottom_ws)).is_none(),
            "offscreen bottom group ({bottom_ws}) is not mounted eagerly"
        );
    }

    #[test]
    fn projects_cache_reuses_model_across_open_chat_switches_and_invalidates_on_edit() {
        let mut shell = FakeShell::new(aiden_ui::platform::Host::MacOs, (1280.0, 800.0));
        shell.ui.view = SidebarView::Projects;
        shell.data.load = LoadState::Ready;
        shell.data.workspaces.push(SidebarWorkspace {
            id: "ws-main".to_owned(),
            name: "Main".to_owned(),
            folder_path: Some("/tmp/main".to_owned()),
            worktree_branch: None,
            no_workspace: false,
            created_at: 1_000.0,
            updated_at: 1_000.0,
        });
        shell.data.chats.push(SidebarChat::new("c1", "ws-main", "First", 10_000.0));
        shell.data.chats.push(SidebarChat::new("c2", "ws-main", "Second", 11_000.0));
        shell.ui.expanded.insert("ws-main".to_owned());
        shell.data.open_chat = Some("c1".to_owned());

        let first = super::sidebar_model_cached(&shell);
        assert!(first.rows.iter().any(|r| r.key == "chat-c1" && r.current));
        assert!(first.rows.iter().any(|r| r.key == "chat-c2" && !r.current));

        shell.data.open_chat = Some("c2".to_owned());
        let second = super::sidebar_model_cached(&shell);
        assert!(std::rc::Rc::ptr_eq(&first.model, &second.model), "open_chat-only switch must reuse Rc<SidebarModel>");
        assert!(second.rows.iter().any(|r| r.key == "chat-c1" && !r.current));
        assert!(second.rows.iter().any(|r| r.key == "chat-c2" && r.current));

        shell.data.chats[0].title = "Renamed".to_owned();
        let third = super::sidebar_model_cached(&shell);
        assert!(!std::rc::Rc::ptr_eq(&second.model, &third.model), "title change must invalidate cached SidebarModel");
        assert!(third.rows.iter().any(|r| r.key == "chat-c1" && r.label == "Renamed"));
    }
}
