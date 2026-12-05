//! Pure sidebar ordering and grouping (TS `renderer/lib/sidebar-organization.ts`).
//!
//! Inputs are plain project/chat summaries carrying a caller payload, so local workspaces and
//! later remote host rows share one projection. Nothing here reads state, storage or a clock.
//! Local time is a fixed UTC offset the caller supplies (`utc_offset_ms`), not a zone database.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use aiden_shared::js::locale_compare;

use crate::route::{decode_uri_component, encode_uri_component};

/// Host id for this machine's own workspaces in project keys.
pub const LOCAL_SIDEBAR_HOST_ID: &str = "local";

/// TS `SidebarView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarView {
    /// `projects` (the Workspaces view).
    #[default]
    Projects,
    /// `recent`.
    Recent,
    /// `inbox`.
    Inbox,
}

/// TS `SIDEBAR_VIEWS`.
pub const SIDEBAR_VIEWS: [SidebarView; 3] = [SidebarView::Projects, SidebarView::Recent, SidebarView::Inbox];

impl SidebarView {
    /// TS spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Projects => "projects",
            Self::Recent => "recent",
            Self::Inbox => "inbox",
        }
    }

    /// Parse a TS spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        SIDEBAR_VIEWS.into_iter().find(|view| view.as_str() == value)
    }
}

/// TS `SidebarChatSort`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarChatSort {
    /// `last_activity`.
    #[default]
    LastActivity,
    /// `created`.
    Created,
}

impl SidebarChatSort {
    /// TS spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LastActivity => "last_activity",
            Self::Created => "created",
        }
    }

    /// Parse a TS spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        [Self::LastActivity, Self::Created].into_iter().find(|v| v.as_str() == value)
    }
}

/// TS `SidebarProjectSort`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarProjectSort {
    /// `last_activity`.
    #[default]
    LastActivity,
    /// `created`.
    Created,
    /// `manual`.
    Manual,
}

impl SidebarProjectSort {
    /// TS spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LastActivity => "last_activity",
            Self::Created => "created",
            Self::Manual => "manual",
        }
    }

    /// Parse a TS spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        [Self::LastActivity, Self::Created, Self::Manual].into_iter().find(|v| v.as_str() == value)
    }
}

/// TS `SidebarProjectGrouping`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarProjectGrouping {
    /// `separate`.
    #[default]
    Separate,
    /// `repository`.
    Repository,
    /// `repository_path`.
    RepositoryPath,
}

impl SidebarProjectGrouping {
    /// TS spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Separate => "separate",
            Self::Repository => "repository",
            Self::RepositoryPath => "repository_path",
        }
    }

    /// Parse a TS spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Separate, Self::Repository, Self::RepositoryPath].into_iter().find(|v| v.as_str() == value)
    }
}

/// TS `SidebarMachineFilter`: `all`, `local`, or `host:<id>`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SidebarMachineFilter {
    /// Every machine.
    #[default]
    All,
    /// This machine.
    Local,
    /// One paired host (the full `host:<id>` value).
    Host(String),
}

impl SidebarMachineFilter {
    /// TS spelling.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::All => "all",
            Self::Local => "local",
            Self::Host(value) => value,
        }
    }
}

/// TS `parseSidebarMachineFilter` (`/^host:[A-Za-z0-9._:-]{1,160}$/`).
#[must_use]
pub fn parse_sidebar_machine_filter(value: &str) -> Option<SidebarMachineFilter> {
    match value {
        "all" => return Some(SidebarMachineFilter::All),
        "local" => return Some(SidebarMachineFilter::Local),
        _ => {}
    }
    let host = value.strip_prefix("host:")?;
    let ok = (1..=160).contains(&host.len())
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    ok.then(|| SidebarMachineFilter::Host(value.to_owned()))
}

/// TS `projectOrderKey`.
#[must_use]
pub fn project_order_key(host_id: &str, project_id: &str) -> String {
    format!("{}:{}", encode_uri_component(host_id), encode_uri_component(project_id))
}

/// TS `parseProjectOrderKey`.
#[must_use]
pub fn parse_project_order_key(key: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = key.split(':').collect();
    let [host, project] = parts.as_slice() else { return None };
    if host.is_empty() || project.is_empty() {
        return None;
    }
    Some((decode_uri_component(host)?, decode_uri_component(project)?))
}

/// TS `SidebarProjectSummary` with the caller's payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarProjectSummary<T> {
    /// Host-qualified key from [`project_order_key`].
    pub key: String,
    /// Display name.
    pub name: String,
    /// Text matched by search; defaults to `name`.
    pub search_text: Option<String>,
    /// Creation time (ms).
    pub created_at: Option<f64>,
    /// The project's own activity (ms).
    pub last_activity_at: Option<f64>,
    /// Payload.
    pub data: T,
}

/// TS `SidebarChatSummary` with the caller's payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarChatSummary<T> {
    /// Chat key.
    pub key: String,
    /// Owning project's key; chats whose project is not supplied are dropped.
    pub project_key: String,
    /// Title.
    pub title: String,
    /// Creation time (ms).
    pub created_at: Option<f64>,
    /// Activity time (ms).
    pub last_activity_at: Option<f64>,
    /// Payload.
    pub data: T,
}

/// TS `SidebarProjectGroup`.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarProjectGroup<P, C> {
    /// The project.
    pub project: SidebarProjectSummary<P>,
    /// Its chats in display order.
    pub chats: Vec<SidebarChatSummary<C>>,
    /// Newest of the project's and its chats' activity.
    pub last_activity_at: Option<f64>,
}

/// TS `SidebarChatSection`.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarChatSection<C> {
    /// Section id.
    pub id: String,
    /// Label.
    pub label: String,
    /// Chats.
    pub chats: Vec<SidebarChatSummary<C>>,
}

/// TS `SidebarOrganizeInput`.
#[derive(Debug, Clone)]
pub struct SidebarOrganizeInput<'a, P, C> {
    /// Projects.
    pub projects: &'a [SidebarProjectSummary<P>],
    /// Chats.
    pub chats: &'a [SidebarChatSummary<C>],
    /// Search text.
    pub search: &'a str,
    /// View.
    pub view: SidebarView,
    /// Chat sort.
    pub chat_sort: SidebarChatSort,
    /// Project sort.
    pub project_sort: SidebarProjectSort,
    /// Stored manual order.
    pub project_order: &'a [String],
    /// Clock for the Recent view's day buckets (ms).
    pub now: f64,
    /// Local zone offset from UTC (ms) for day buckets.
    pub utc_offset_ms: i64,
}

/// TS `SidebarOrganization`.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarOrganization<P, C> {
    /// Project groups in display order, filtered by search.
    pub project_groups: Vec<SidebarProjectGroup<P, C>>,
    /// Every supplied project key in display order, ignoring search.
    pub project_order: Vec<String>,
    /// Recent view sections; empty otherwise.
    pub chat_sections: Vec<SidebarChatSection<C>>,
}

fn usable_time(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite())
}

fn compare_newest(left: Option<f64>, right: Option<f64>) -> Ordering {
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(l), Some(r)) => r.partial_cmp(&l).unwrap_or(Ordering::Equal),
    }
}

fn chat_time<C>(chat: &SidebarChatSummary<C>, sort: SidebarChatSort) -> Option<f64> {
    usable_time(match sort {
        SidebarChatSort::Created => chat.created_at,
        SidebarChatSort::LastActivity => chat.last_activity_at,
    })
}

fn chat_order<C>(sort: SidebarChatSort) -> impl Fn(&SidebarChatSummary<C>, &SidebarChatSummary<C>) -> Ordering {
    move |left, right| {
        compare_newest(chat_time(left, sort), chat_time(right, sort))
            .then_with(|| locale_compare(&left.title, &right.title))
            .then_with(|| left.key.cmp(&right.key))
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAY_MS: i64 = 86_400_000;

/// Days since 1970-01-01 to a civil (year, month 1-12, day).
fn civil_from_days(days: i64) -> (i64, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32)
}

fn recent_bucket_label(ts: Option<f64>, now: f64, offset: i64) -> &'static str {
    let Some(ts) = ts else { return "Older" };
    let local_day = |ms: f64| ((ms as i64) + offset).div_euclid(DAY_MS);
    let today = local_day(now);
    let today_start = (today * DAY_MS - offset) as f64;
    if ts >= today_start {
        return "Recent";
    }
    if ts >= today_start - DAY_MS as f64 {
        return "Yesterday";
    }
    let (year, month) = civil_from_days(local_day(ts));
    let (this_year, _) = civil_from_days(today);
    if year == this_year { MONTHS[(month - 1) as usize] } else { "Older" }
}

fn lower(text: &str) -> String {
    text.to_lowercase()
}

/// TS `organizeSidebar`.
#[must_use]
pub fn organize_sidebar<P: Clone, C: Clone>(input: &SidebarOrganizeInput<'_, P, C>) -> SidebarOrganization<P, C> {
    let query = lower(aiden_shared::js::trim(input.search));
    let project_by_key: HashMap<&str, &SidebarProjectSummary<P>> =
        input.projects.iter().map(|p| (p.key.as_str(), p)).collect();
    let project_matches = |project: &SidebarProjectSummary<P>| {
        !query.is_empty() && lower(project.search_text.as_deref().unwrap_or(&project.name)).contains(&query)
    };
    let title_matches = |chat: &SidebarChatSummary<C>| lower(&chat.title).contains(&query);

    let admitted: Vec<&SidebarChatSummary<C>> =
        input.chats.iter().filter(|chat| project_by_key.contains_key(chat.project_key.as_str())).collect();
    let order = chat_order::<C>(input.chat_sort);
    let mut sorted = admitted.clone();
    sorted.sort_by(|a, b| order(a, b));
    let mut chats_by_project: HashMap<&str, Vec<SidebarChatSummary<C>>> = HashMap::new();
    for chat in &sorted {
        chats_by_project.entry(chat.project_key.as_str()).or_default().push((*chat).clone());
    }

    let all_groups: Vec<SidebarProjectGroup<P, C>> = input
        .projects
        .iter()
        .map(|project| {
            let chats = chats_by_project.get(project.key.as_str()).cloned().unwrap_or_default();
            let mut last = usable_time(project.last_activity_at);
            for chat in &chats {
                if let Some(at) = usable_time(chat.last_activity_at)
                    && last.is_none_or(|l| at > l)
                {
                    last = Some(at);
                }
            }
            SidebarProjectGroup { project: project.clone(), chats, last_activity_at: last }
        })
        .collect();
    let by_name = |l: &SidebarProjectGroup<P, C>, r: &SidebarProjectGroup<P, C>| {
        locale_compare(&l.project.name, &r.project.name).then_with(|| l.project.key.cmp(&r.project.key))
    };
    let mut by_activity = all_groups.clone();
    by_activity.sort_by(|l, r| compare_newest(l.last_activity_at, r.last_activity_at).then_with(|| by_name(l, r)));
    let ordered = match input.project_sort {
        SidebarProjectSort::Created => {
            let mut groups = all_groups;
            groups.sort_by(|l, r| {
                compare_newest(usable_time(l.project.created_at), usable_time(r.project.created_at))
                    .then_with(|| by_name(l, r))
            });
            groups
        }
        SidebarProjectSort::Manual => apply_manual_order(by_activity, input.project_order),
        SidebarProjectSort::LastActivity => by_activity,
    };

    let project_groups = if query.is_empty() {
        ordered.clone()
    } else {
        ordered
            .iter()
            .filter_map(|group| {
                if project_matches(&group.project) {
                    return Some(group.clone());
                }
                let chats: Vec<_> = group.chats.iter().filter(|c| title_matches(c)).cloned().collect();
                (!chats.is_empty()).then(|| SidebarProjectGroup { chats, ..group.clone() })
            })
            .collect()
    };

    let mut chat_sections: Vec<SidebarChatSection<C>> = Vec::new();
    if input.view == SidebarView::Recent {
        for chat in sorted.iter().filter(|chat| {
            query.is_empty()
                || title_matches(chat)
                || project_by_key.get(chat.project_key.as_str()).is_some_and(|p| project_matches(p))
        }) {
            let label = recent_bucket_label(chat_time(chat, input.chat_sort), input.now, input.utc_offset_ms);
            match chat_sections.iter_mut().find(|section| section.id == label) {
                Some(section) => section.chats.push((*chat).clone()),
                None => chat_sections.push(SidebarChatSection {
                    id: label.to_owned(),
                    label: label.to_owned(),
                    chats: vec![(*chat).clone()],
                }),
            }
        }
    }

    SidebarOrganization {
        project_order: ordered.iter().map(|g| g.project.key.clone()).collect(),
        project_groups,
        chat_sections,
    }
}

fn apply_manual_order<P, C>(
    groups: Vec<SidebarProjectGroup<P, C>>,
    order: &[String],
) -> Vec<SidebarProjectGroup<P, C>> {
    let mut slots: Vec<Option<SidebarProjectGroup<P, C>>> = groups.into_iter().map(Some).collect();
    let mut result = Vec::with_capacity(slots.len());
    for key in order {
        if let Some(slot) = slots.iter_mut().find(|s| s.as_ref().is_some_and(|g| &g.project.key == key))
            && let Some(group) = slot.take()
        {
            result.push(group);
        }
    }
    result.extend(slots.into_iter().flatten());
    result
}

/// TS `SidebarDisplayOptions`.
pub struct SidebarDisplayOptions<'a, P> {
    /// Search text.
    pub search: &'a str,
    /// Whether a group is expanded.
    pub is_expanded: &'a dyn Fn(&SidebarProjectSummary<P>) -> bool,
    /// True once "Show N more" revealed every chat.
    pub is_fully_revealed: &'a dyn Fn(&SidebarProjectSummary<P>) -> bool,
    /// Preview size (4 in the app).
    pub collapsed_chat_limit: usize,
}

/// The app's collapsed preview size (TS `COLLAPSED_WORKSPACE_CHAT_LIMIT`).
pub const COLLAPSED_WORKSPACE_CHAT_LIMIT: usize = 4;

/// TS `visibleProjectChats`.
#[must_use]
pub fn visible_project_chats<'g, P, C>(
    group: &'g SidebarProjectGroup<P, C>,
    options: &SidebarDisplayOptions<'_, P>,
) -> &'g [SidebarChatSummary<C>] {
    let searching = !aiden_shared::js::trim(options.search).is_empty();
    if !searching && !(options.is_expanded)(&group.project) {
        return &[];
    }
    if searching || (options.is_fully_revealed)(&group.project) {
        &group.chats
    } else {
        &group.chats[..group.chats.len().min(options.collapsed_chat_limit)]
    }
}

/// The "Show {n} more" count under a preview, if any.
#[must_use]
pub fn hidden_chat_count<P, C>(group: &SidebarProjectGroup<P, C>, options: &SidebarDisplayOptions<'_, P>) -> usize {
    let shown = visible_project_chats(group, options).len();
    if shown == 0 { 0 } else { group.chats.len() - shown }
}

/// TS `latestProjectChat`.
#[must_use]
pub fn latest_project_chat<P, C>(group: &SidebarProjectGroup<P, C>) -> Option<&SidebarChatSummary<C>> {
    let order = chat_order::<C>(SidebarChatSort::LastActivity);
    group.chats.iter().fold(None, |latest, chat| match latest {
        None => Some(chat),
        Some(current) if order(chat, current) == Ordering::Less => Some(chat),
        keep => keep,
    })
}

/// TS `displayedSidebarChats`: one entry per displayed section.
#[must_use]
pub fn displayed_sidebar_chats<'o, P, C>(
    organization: &'o SidebarOrganization<P, C>,
    view: SidebarView,
    options: &SidebarDisplayOptions<'_, P>,
) -> Vec<Vec<&'o SidebarChatSummary<C>>> {
    if view != SidebarView::Projects {
        return organization.chat_sections.iter().map(|s| s.chats.iter().collect()).collect();
    }
    vec![organization.project_groups.iter().flat_map(|g| visible_project_chats(g, options)).collect()]
}

/// TS `canMoveProjectKey`.
#[must_use]
pub fn can_move_project_key(order: &[String], key: &str, offset: isize) -> bool {
    order.iter().position(|k| k == key).is_some_and(|index| {
        let target = index as isize + offset;
        target >= 0 && (target as usize) < order.len()
    })
}

/// TS `moveProjectKey`.
#[must_use]
pub fn move_project_key(order: &[String], key: &str, offset: isize) -> Vec<String> {
    let mut next = order.to_vec();
    if let Some(index) = order.iter().position(|k| k == key)
        && can_move_project_key(order, key, offset)
    {
        next.swap(index, (index as isize + offset) as usize);
    }
    next
}

/// Where a drag drops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropPlacement {
    /// Before the target.
    Before,
    /// After the target.
    After,
}

/// TS `moveProjectKeyTo`.
#[must_use]
pub fn move_project_key_to(order: &[String], key: &str, target: &str, placement: DropPlacement) -> Vec<String> {
    if key == target || !order.iter().any(|k| k == key) || !order.iter().any(|k| k == target) {
        return order.to_vec();
    }
    let mut without: Vec<String> = order.iter().filter(|k| *k != key).cloned().collect();
    let target_index = without.iter().position(|k| k == target).unwrap_or(without.len());
    let at = if placement == DropPlacement::Before { target_index } else { target_index + 1 };
    without.insert(at, key.to_owned());
    without
}

/// TS `mergeProjectOrder`.
#[must_use]
pub fn merge_project_order(arranged: &[String], stored: &[String]) -> Vec<String> {
    let listed: HashSet<&String> = arranged.iter().collect();
    arranged.iter().chain(stored.iter().filter(|k| !listed.contains(k))).cloned().collect()
}
