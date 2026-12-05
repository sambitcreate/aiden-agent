//! Stored sidebar preferences (TS `SidebarPreferences`, `parseSidebarPreferences`,
//! `serializeSidebarPreferences` in `renderer/lib/sidebar-organization.ts`).

use std::collections::HashSet;

use aiden_json::{Object, Value};

use super::organize::{
    LOCAL_SIDEBAR_HOST_ID, SIDEBAR_VIEWS, SidebarChatSort, SidebarMachineFilter, SidebarProjectGrouping,
    SidebarProjectSort, SidebarView, parse_project_order_key, parse_sidebar_machine_filter,
};

/// TS `SidebarPreferences`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarPreferences {
    /// View.
    pub view: SidebarView,
    /// Chat sort.
    pub chat_sort: SidebarChatSort,
    /// Project sort.
    pub project_sort: SidebarProjectSort,
    /// Host-qualified project keys in manual order.
    pub project_order: Vec<String>,
    /// Local workspace ids whose groups are expanded.
    pub expanded_workspace_ids: Vec<String>,
    /// Machine filter.
    pub machine_filter: SidebarMachineFilter,
    /// Cross-machine grouping.
    pub project_grouping: SidebarProjectGrouping,
    /// Whether the Inbox's Working shelf is collapsed.
    pub working_shelf_collapsed: bool,
    /// Whether the app icon shows the Inbox's Needs you count.
    pub dock_badge: bool,
}

impl Default for SidebarPreferences {
    /// TS `DEFAULT_SIDEBAR_PREFERENCES`.
    fn default() -> Self {
        Self {
            view: SidebarView::Projects,
            chat_sort: SidebarChatSort::LastActivity,
            project_sort: SidebarProjectSort::LastActivity,
            project_order: Vec::new(),
            expanded_workspace_ids: Vec::new(),
            machine_filter: SidebarMachineFilter::All,
            project_grouping: SidebarProjectGrouping::Separate,
            working_shelf_collapsed: false,
            dock_badge: true,
        }
    }
}

/// A per-field patch (TS `Partial<SidebarPreferences>`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarPreferencesPatch {
    /// View.
    pub view: Option<SidebarView>,
    /// Chat sort.
    pub chat_sort: Option<SidebarChatSort>,
    /// Project sort.
    pub project_sort: Option<SidebarProjectSort>,
    /// Manual order.
    pub project_order: Option<Vec<String>>,
    /// Expanded groups.
    pub expanded_workspace_ids: Option<Vec<String>>,
    /// Machine filter.
    pub machine_filter: Option<SidebarMachineFilter>,
    /// Grouping.
    pub project_grouping: Option<SidebarProjectGrouping>,
    /// Working shelf.
    pub working_shelf_collapsed: Option<bool>,
    /// Dock badge.
    pub dock_badge: Option<bool>,
}

impl SidebarPreferences {
    /// `{ ...self, ...patch }`.
    #[must_use]
    pub fn merged(&self, patch: &SidebarPreferencesPatch) -> Self {
        Self {
            view: patch.view.unwrap_or(self.view),
            chat_sort: patch.chat_sort.unwrap_or(self.chat_sort),
            project_sort: patch.project_sort.unwrap_or(self.project_sort),
            project_order: patch.project_order.clone().unwrap_or_else(|| self.project_order.clone()),
            expanded_workspace_ids: patch
                .expanded_workspace_ids
                .clone()
                .unwrap_or_else(|| self.expanded_workspace_ids.clone()),
            machine_filter: patch.machine_filter.clone().unwrap_or_else(|| self.machine_filter.clone()),
            project_grouping: patch.project_grouping.unwrap_or(self.project_grouping),
            working_shelf_collapsed: patch.working_shelf_collapsed.unwrap_or(self.working_shelf_collapsed),
            dock_badge: patch.dock_badge.unwrap_or(self.dock_badge),
        }
    }
}

/// TS `MAX_SIDEBAR_PROJECT_ORDER`.
pub const MAX_SIDEBAR_PROJECT_ORDER: usize = 500;
const MAX_PERSISTED_EXPANSIONS: usize = 200;
const MAX_PROJECT_ORDER_KEY_LENGTH: usize = 512;

/// `/^[A-Za-z0-9_-]{1,128}$/`.
#[must_use]
pub fn is_safe_workspace_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn unique_strings(value: Option<&Value>, keep: impl Fn(&str) -> bool, cap: usize) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else { return Vec::new() };
    let mut seen = HashSet::new();
    items
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| keep(s))
        .filter(|s| seen.insert(s.to_string()))
        .take(cap)
        .map(str::to_owned)
        .collect()
}

/// TS `parseSidebarPreferences`.
#[must_use]
pub fn parse_sidebar_preferences(
    value: Option<&str>,
    valid_local_project_ids: Option<&[String]>,
    known_views: &[SidebarView],
) -> SidebarPreferences {
    let valid: Option<HashSet<&str>> = valid_local_project_ids.map(|ids| ids.iter().map(String::as_str).collect());
    let is_local_project = |id: &str| is_safe_workspace_id(id) && valid.as_ref().is_none_or(|v| v.contains(id));
    let parsed = value.filter(|v| !v.is_empty()).and_then(|v| aiden_json::parse(v).ok());
    let Some(record) = parsed.as_ref().and_then(Value::as_object) else {
        return SidebarPreferences::default();
    };
    let field = |name: &str| record.get(name);
    let text = |name: &str| field(name).and_then(Value::as_str);

    let stored_view = match text("view") {
        Some("attention") => Some("inbox"),
        other => other,
    };
    let view = stored_view
        .and_then(SidebarView::parse)
        .filter(|v| known_views.contains(v))
        .unwrap_or(if text("organization") == Some("recent") { SidebarView::Recent } else { SidebarView::Projects });
    let expanded_workspace_ids =
        unique_strings(field("expandedWorkspaceIds"), is_local_project, MAX_PERSISTED_EXPANSIONS);
    let project_order = unique_strings(
        field("projectOrder"),
        |key| {
            if key.encode_utf16().count() > MAX_PROJECT_ORDER_KEY_LENGTH {
                return false;
            }
            parse_project_order_key(key)
                .is_some_and(|(host, project)| host != LOCAL_SIDEBAR_HOST_ID || is_local_project(&project))
        },
        MAX_SIDEBAR_PROJECT_ORDER,
    );
    let defaults = SidebarPreferences::default();
    SidebarPreferences {
        view,
        chat_sort: text("chatSort").and_then(SidebarChatSort::parse).unwrap_or(defaults.chat_sort),
        project_sort: text("projectSort").and_then(SidebarProjectSort::parse).unwrap_or(defaults.project_sort),
        project_order,
        expanded_workspace_ids,
        machine_filter: text("machineFilter").and_then(parse_sidebar_machine_filter).unwrap_or(defaults.machine_filter),
        project_grouping: text("projectGrouping")
            .and_then(SidebarProjectGrouping::parse)
            .unwrap_or(defaults.project_grouping),
        working_shelf_collapsed: field("workingShelfCollapsed")
            .and_then(Value::as_bool)
            .unwrap_or(defaults.working_shelf_collapsed),
        dock_badge: field("dockBadge").and_then(Value::as_bool).unwrap_or(defaults.dock_badge),
    }
}

/// [`parse_sidebar_preferences`] with every view this build knows.
#[must_use]
pub fn parse_sidebar_preferences_default(
    value: Option<&str>,
    valid_local_project_ids: Option<&[String]>,
) -> SidebarPreferences {
    parse_sidebar_preferences(value, valid_local_project_ids, &SIDEBAR_VIEWS)
}

fn strings(values: &[String]) -> Value {
    Value::Array(values.iter().map(|s| Value::from(s.as_str())).collect())
}

/// TS `serializeSidebarPreferences`, keeping the legacy `organization` for older builds.
#[must_use]
pub fn serialize_sidebar_preferences(preferences: &SidebarPreferences) -> String {
    let mut record = Object::new();
    record.insert("view", Value::from(preferences.view.as_str()));
    record.insert("chatSort", Value::from(preferences.chat_sort.as_str()));
    record.insert("projectSort", Value::from(preferences.project_sort.as_str()));
    record.insert("projectOrder", strings(&preferences.project_order));
    record.insert("expandedWorkspaceIds", strings(&preferences.expanded_workspace_ids));
    record.insert("machineFilter", Value::from(preferences.machine_filter.as_str()));
    record.insert("projectGrouping", Value::from(preferences.project_grouping.as_str()));
    record.insert("workingShelfCollapsed", Value::Bool(preferences.working_shelf_collapsed));
    record.insert("dockBadge", Value::Bool(preferences.dock_badge));
    let organization = if preferences.view == SidebarView::Recent { "recent" } else { "workspace" };
    record.insert("organization", Value::from(organization));
    aiden_json::to_string(&Value::Object(record))
}
