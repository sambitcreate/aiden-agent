//! What the listeners of a workspace's design apps hear, and when.

use super::*;

impl DesignAppServers {
    /// The run serves its address again after a look that missed it. A frame that was refused
    /// meanwhile asks again only when the status moves; with none, there is nothing to tell.
    pub(super) fn serves_again(&self, key: &str) {
        let workspace_id = {
            let mut guard = self.lock_state();
            let Some(entry) = guard.entries.get_mut(key) else { return };
            if !std::mem::take(&mut entry.refused) {
                return;
            }
            entry.status.revision += 1;
            entry.workspace_id.clone()
        };
        self.emit(&workspace_id);
    }

    pub(super) fn snapshot_now(&self, workspace_id: &str) -> DesignAppsSnapshot {
        let available = self.available();
        let guard = self.lock_state();
        let cached = guard.cache.get(workspace_id);
        let known: Vec<&Entry> = guard.entries.values().filter(|e| e.workspace_id == workspace_id).collect();
        let mut apps: Vec<DesignAppStatus> = known.iter().map(|e| e.status.clone()).collect();
        let target = if !available {
            DesignAppsTarget::Unavailable
        } else if let Some(c) = cached {
            match design_target(&c.detection) {
                crate::app_server_b::server_core::DesignTarget::Single(_) => DesignAppsTarget::Single,
                crate::app_server_b::server_core::DesignTarget::Choose(_) => DesignAppsTarget::Choose,
                crate::app_server_b::server_core::DesignTarget::ReactNonweb(_) => DesignAppsTarget::ReactNonweb,
                crate::app_server_b::server_core::DesignTarget::None(_) => DesignAppsTarget::None,
            }
        } else {
            DesignAppsTarget::None
        };
        let mut candidates = Vec::new();
        let mut chosen = Vec::new();
        if let Some(c) = cached {
            for app in &c.detection.apps {
                if app.kind != AppKind::Web {
                    continue;
                }
                candidates.push(DesignAppCandidate {
                    app_root: app.root.clone(),
                    framework: app.framework,
                    framework_label: app_label(app.framework, is_mock_app(app)),
                    script: app.script.clone(),
                    name: app.name.clone(),
                    mock: is_mock_app(app).then_some(true),
                });
            }
            chosen = configured_roots(c.config.as_ref(), &c.detection);
            for root in self.toggle_roots(&c.detection, c.config.as_ref()) {
                if known.iter().any(|e| e.app_root == root) {
                    continue;
                }
                let resolved = self.resolve_app(&c.detection, c.config.as_ref(), &root, None);
                let label =
                    app_label(resolved.as_ref().and_then(|a| a.framework), resolved.as_ref().is_some_and(is_mock_app));
                apps.push(blank_design_app_status(
                    workspace_id,
                    &root,
                    resolved.as_ref(),
                    DesignAppSource::Started,
                    label,
                ));
            }
            for root in attach_roots(c.config.as_ref()) {
                if known.iter().any(|e| e.app_root == root.root) {
                    continue;
                }
                let app = c.detection.apps.iter().find(|cand| cand.root == root.root && cand.kind == AppKind::Web);
                let mut app_no_script = app.cloned();
                if let Some(ref mut a) = app_no_script {
                    a.script = None;
                }
                let label = app_label(
                    app_no_script.as_ref().and_then(|a| a.framework),
                    app_no_script.as_ref().is_some_and(is_mock_app),
                );
                let mut blank = blank_design_app_status(
                    workspace_id,
                    &root.root,
                    app_no_script.as_ref(),
                    DesignAppSource::Attached,
                    label,
                );
                blank.url = root.url;
                if root.refused {
                    blank.problem = Some(DesignAppProblem::AttachUrlInvalid);
                }
                apps.push(blank);
            }
        }
        let offer = if available
            && cached.is_some()
            && matches!(target, DesignAppsTarget::ReactNonweb | DesignAppsTarget::None)
        {
            guard.mock_offers.get(workspace_id).cloned()
        } else {
            None
        };
        let mock = offer.map(|o| DesignMockState { offer: o, problem: guard.mock_problems.get(workspace_id).cloned() });
        DesignAppsSnapshot { workspace_id: workspace_id.to_owned(), target, apps, candidates, chosen, mock }
    }

    pub(super) fn emit(&self, workspace_id: &str) {
        self.inner.statuses.send(
            || self.snapshot_now(workspace_id),
            |snapshot| {
                let listeners: Vec<StatusListener> =
                    self.lock_state().status_listeners.iter().map(|(_, l)| Arc::clone(l)).collect();
                for l in listeners {
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l(snapshot.clone()))).is_err() {
                        self.log_diag("design-app-status-listener-failed", serde_json::json!({ "error": "panic" }));
                    }
                }
            },
        );
    }
}
