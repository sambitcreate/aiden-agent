//! port-of: renderer/lib/sidebar-organization.test.ts

use aiden_shell_core::sidebar::{
    DropPlacement, LOCAL_SIDEBAR_HOST_ID, SIDEBAR_VIEWS, SidebarChatSort, SidebarChatSummary, SidebarDisplayOptions,
    SidebarMachineFilter, SidebarOrganization, SidebarOrganizeInput, SidebarPreferences, SidebarProjectGrouping,
    SidebarProjectSort, SidebarProjectSummary, SidebarView, can_move_project_key, displayed_sidebar_chats,
    latest_project_chat, merge_project_order, move_project_key, move_project_key_to, organize_sidebar,
    parse_project_order_key, parse_sidebar_preferences, parse_sidebar_preferences_default, project_order_key,
    serialize_sidebar_preferences, visible_project_chats,
};

const HOUR: f64 = 3_600_000.0;
const DAY: i64 = 86_400_000;

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `new Date(y, monthIndex, d, h).getTime()` in a UTC "local" zone (offset 0).
fn local(y: i64, month_index: i64, d: i64, h: i64) -> f64 {
    (days_from_civil(y, month_index + 1, d) * DAY + h * 3_600_000) as f64
}

fn now() -> f64 {
    local(2026, 5, 15, 12)
}

type Project = SidebarProjectSummary<()>;
type Chat = SidebarChatSummary<()>;

fn project(key: &str, name: &str, created: Option<f64>, last: Option<f64>) -> Project {
    SidebarProjectSummary {
        key: key.into(),
        name: name.into(),
        search_text: None,
        created_at: created,
        last_activity_at: last,
        data: (),
    }
}

fn projects() -> Vec<Project> {
    let mut alpha = project("local:alpha", "Alpha", Some(10.0), Some(now() - 50.0 * HOUR));
    alpha.search_text = Some("Alpha /code/alpha".into());
    vec![
        alpha,
        project("local:beta", "Beta", Some(30.0), Some(now() - 60.0 * HOUR)),
        project("local:gamma", "Gamma", Some(20.0), Some(now() - 70.0 * HOUR)),
    ]
}

fn chat(key: &str, project_key: &str) -> Chat {
    SidebarChatSummary {
        key: key.into(),
        project_key: project_key.into(),
        title: key.into(),
        created_at: None,
        last_activity_at: None,
        data: (),
    }
}

fn at(mut c: Chat, last: Option<f64>) -> Chat {
    c.last_activity_at = last;
    c
}

fn created(mut c: Chat, at: Option<f64>) -> Chat {
    c.created_at = at;
    c
}

fn titled(mut c: Chat, title: &str) -> Chat {
    c.title = title.into();
    c
}

struct Input {
    projects: Vec<Project>,
    chats: Vec<Chat>,
    search: String,
    view: SidebarView,
    chat_sort: SidebarChatSort,
    project_sort: SidebarProjectSort,
    project_order: Vec<String>,
}

fn input() -> Input {
    Input {
        projects: projects(),
        chats: Vec::new(),
        search: String::new(),
        view: SidebarView::Projects,
        chat_sort: SidebarChatSort::LastActivity,
        project_sort: SidebarProjectSort::LastActivity,
        project_order: Vec::new(),
    }
}

fn organize(i: &Input) -> SidebarOrganization<(), ()> {
    organize_sidebar(&SidebarOrganizeInput {
        projects: &i.projects,
        chats: &i.chats,
        search: &i.search,
        view: i.view,
        chat_sort: i.chat_sort,
        project_sort: i.project_sort,
        project_order: &i.project_order,
        now: now(),
        utc_offset_ms: 0,
    })
}

fn keys(items: &[Chat]) -> Vec<&str> {
    items.iter().map(|c| c.key.as_str()).collect()
}

fn group_keys(result: &SidebarOrganization<(), ()>) -> Vec<&str> {
    result.project_groups.iter().map(|g| g.project.key.as_str()).collect()
}

fn group<'a>(
    result: &'a SidebarOrganization<(), ()>,
    key: &str,
) -> &'a aiden_shell_core::sidebar::SidebarProjectGroup<(), ()> {
    result.project_groups.iter().find(|g| g.project.key == key).unwrap()
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| (*s).to_owned()).collect()
}

/// ts: workspace activity includes its newest chat and missing timestamps sort last
#[test]
fn activity_includes_newest_chat() {
    let mut i = input();
    i.chats = vec![
        at(chat("gamma-hot", "local:gamma"), Some(now() - HOUR)),
        at(chat("alpha-undated", "local:alpha"), None),
        at(chat("alpha-dated", "local:alpha"), Some(now() - 2.0 * HOUR)),
        at(chat("alpha-nan", "local:alpha"), Some(f64::NAN)),
    ];
    let result = organize(&i);
    assert_eq!(group_keys(&result), ["local:gamma", "local:alpha", "local:beta"]);
    assert_eq!(result.project_groups[0].last_activity_at, Some(now() - HOUR));
    assert_eq!(keys(&result.project_groups[1].chats), ["alpha-dated", "alpha-nan", "alpha-undated"]);
}

/// ts: chats sort by creation time when chosen, with title and key breaking ties
#[test]
fn chats_sort_by_creation() {
    let mut i = input();
    i.chat_sort = SidebarChatSort::Created;
    i.chats = vec![
        at(created(titled(chat("b-key", "local:alpha"), "Same"), Some(5.0)), Some(now())),
        at(created(titled(chat("a-key", "local:alpha"), "Same"), Some(5.0)), Some(1.0)),
        at(created(titled(chat("newest", "local:alpha"), "Zed"), Some(9.0)), Some(2.0)),
        created(titled(chat("aardvark", "local:alpha"), "Aardvark"), Some(5.0)),
    ];
    let result = organize(&i);
    assert_eq!(keys(&group(&result, "local:alpha").chats), ["newest", "aardvark", "a-key", "b-key"]);
}

/// ts: the latest chat is the most recently active one under either chat sort
#[test]
fn latest_chat_is_most_recently_active() {
    let chats = vec![
        at(created(chat("newer", "local:alpha"), Some(20.0)), Some(20.0)),
        at(created(chat("ongoing", "local:alpha"), Some(10.0)), Some(100.0)),
        created(chat("undated", "local:alpha"), Some(30.0)),
    ];
    for sort in [SidebarChatSort::LastActivity, SidebarChatSort::Created] {
        let mut i = input();
        i.chat_sort = sort;
        i.chats = chats.clone();
        let result = organize(&i);
        assert_eq!(
            latest_project_chat(group(&result, "local:alpha")).map(|c| c.key.as_str()),
            Some("ongoing"),
            "{sort:?}"
        );
    }
    let mut i = input();
    i.chats = chats;
    let result = organize(&i);
    assert!(latest_project_chat(group(&result, "local:beta")).is_none());
}

/// ts: workspaces sort by creation time or by identical names deterministically
#[test]
fn workspaces_sort_by_creation() {
    let mut i = input();
    i.project_sort = SidebarProjectSort::Created;
    assert_eq!(group_keys(&organize(&i)), ["local:beta", "local:gamma", "local:alpha"]);
    i.projects = vec![
        project("local:twin-b", "Twin", None, None),
        project("local:twin-a", "Twin", None, None),
        project("local:dated", "Zulu", Some(1.0), None),
    ];
    assert_eq!(group_keys(&organize(&i)), ["local:dated", "local:twin-a", "local:twin-b"]);
}

/// ts: manual order keeps stored keys first, ignores stale keys, and appends new workspaces
#[test]
fn manual_order() {
    let mut i = input();
    i.project_sort = SidebarProjectSort::Manual;
    i.project_order = strings(&["local:gamma", "local:removed", "remote%3Ahost:other", "local:beta"]);
    i.chats = vec![at(chat("alpha-hot", "local:alpha"), Some(now()))];
    let result = organize(&i);
    assert_eq!(group_keys(&result), ["local:gamma", "local:beta", "local:alpha"]);
    assert_eq!(result.project_order, ["local:gamma", "local:beta", "local:alpha"]);
}

/// ts: search keeps every chat of a matching workspace and only matching chats elsewhere
#[test]
fn search_keeps_matching_workspace() {
    let chats = vec![
        titled(chat("alpha-1", "local:alpha"), "Plan"),
        titled(chat("alpha-2", "local:alpha"), "Ship"),
        titled(chat("beta-1", "local:beta"), "Ship release"),
        titled(chat("orphan", "local:removed"), "Ship orphan"),
    ];
    let mut i = input();
    i.chats = chats.clone();
    i.search = "  CODE/ALPHA ".into();
    let by_workspace = organize(&i);
    assert_eq!(group_keys(&by_workspace), ["local:alpha"]);
    assert_eq!(by_workspace.project_groups[0].chats.len(), 2);
    assert_eq!(by_workspace.project_order, ["local:alpha", "local:beta", "local:gamma"]);

    i.search = "ship".into();
    i.view = SidebarView::Recent;
    let by_title = organize(&i);
    assert_eq!(group_keys(&by_title), ["local:alpha", "local:beta"]);
    assert_eq!(keys(&by_title.project_groups[0].chats), ["alpha-2"]);
    let mut section_keys: Vec<&str> = by_title.chat_sections.iter().flat_map(|s| keys(&s.chats)).collect();
    section_keys.sort_unstable();
    assert_eq!(section_keys, ["alpha-2", "beta-1"]);
}

/// ts: recent view buckets by the chosen timestamp and puts undated chats in Older
#[test]
fn recent_view_buckets() {
    let chats = vec![
        created(at(chat("today", "local:alpha"), Some(now() - HOUR)), Some(now() - 400.0 * 24.0 * HOUR)),
        created(at(chat("yesterday", "local:beta"), Some(now() - 24.0 * HOUR)), Some(now() - 2.0 * HOUR)),
        chat("undated", "local:beta"),
        at(chat("earlier-month", "local:gamma"), Some(local(2026, 2, 3, 0))),
        at(chat("last-year", "local:gamma"), Some(local(2025, 2, 3, 0))),
        at(chat("orphan", "local:removed"), Some(now())),
    ];
    let mut i = input();
    i.chats = chats;
    i.view = SidebarView::Recent;
    let sections = |r: &SidebarOrganization<(), ()>| -> Vec<(String, Vec<String>)> {
        r.chat_sections.iter().map(|s| (s.label.clone(), s.chats.iter().map(|c| c.key.clone()).collect())).collect()
    };
    let by_activity = organize(&i);
    assert_eq!(
        sections(&by_activity),
        vec![
            ("Recent".to_owned(), strings(&["today"])),
            ("Yesterday".to_owned(), strings(&["yesterday"])),
            ("March".to_owned(), strings(&["earlier-month"])),
            ("Older".to_owned(), strings(&["last-year", "undated"])),
        ]
    );
    i.chat_sort = SidebarChatSort::Created;
    let by_creation = organize(&i);
    assert_eq!(
        sections(&by_creation),
        vec![
            ("Recent".to_owned(), strings(&["yesterday"])),
            ("Older".to_owned(), strings(&["today", "earlier-month", "last-year", "undated"])),
        ]
    );
}

/// ts: displayed chats follow the visible rows: collapsed groups, previews, and search
#[test]
fn displayed_chats_follow_visible_rows() {
    let chats = vec![
        at(chat("alpha-1", "local:alpha"), Some(now() - 1.0)),
        at(chat("alpha-2", "local:alpha"), Some(now() - 2.0)),
        at(chat("alpha-3", "local:alpha"), Some(now() - 3.0)),
        titled(at(chat("beta-1", "local:beta"), Some(now() - 30.0 * HOUR)), "Release"),
        at(chat("beta-2", "local:beta"), Some(now() - 31.0 * HOUR)),
        at(chat("gamma-1", "local:gamma"), Some(now() - 4.0)),
    ];
    let mut i = input();
    i.chats = chats.clone();
    i.project_sort = SidebarProjectSort::Manual;
    i.project_order = strings(&["local:beta", "local:alpha", "local:gamma"]);
    let organized = organize(&i);
    let expanded = |p: &Project| p.key != "local:gamma";
    let revealed = |p: &Project| p.key == "local:beta";
    let options = SidebarDisplayOptions {
        search: "",
        is_expanded: &expanded,
        is_fully_revealed: &revealed,
        collapsed_chat_limit: 2,
    };
    let flat = |sections: Vec<Vec<&Chat>>| -> Vec<Vec<String>> {
        sections.into_iter().map(|s| s.into_iter().map(|c| c.key.clone()).collect()).collect()
    };
    assert_eq!(
        flat(displayed_sidebar_chats(&organized, SidebarView::Projects, &options)),
        vec![strings(&["beta-1", "beta-2", "alpha-1", "alpha-2"])]
    );
    assert!(visible_project_chats(&organized.project_groups[2], &options).is_empty());

    let mut s = input();
    s.chats = chats.clone();
    s.search = "alpha".into();
    let searched = organize(&s);
    let search_options = SidebarDisplayOptions { search: "alpha", ..options };
    assert_eq!(
        flat(displayed_sidebar_chats(&searched, SidebarView::Projects, &search_options)),
        vec![strings(&["alpha-1", "alpha-2", "alpha-3"])]
    );

    let mut r = input();
    r.chats = chats;
    r.view = SidebarView::Recent;
    let recent = organize(&r);
    let options = SidebarDisplayOptions {
        search: "",
        is_expanded: &expanded,
        is_fully_revealed: &revealed,
        collapsed_chat_limit: 2,
    };
    assert_eq!(
        flat(displayed_sidebar_chats(&recent, SidebarView::Recent, &options)),
        vec![strings(&["alpha-1", "alpha-2", "alpha-3", "gamma-1"]), strings(&["beta-1", "beta-2"])]
    );
}

/// ts: project order keys qualify hosts unambiguously
#[test]
fn project_order_keys() {
    let key = project_order_key("studio:mac", "ws:1");
    assert_ne!(key, project_order_key("studio", "mac:ws:1"));
    assert_eq!(parse_project_order_key(&key), Some(("studio:mac".to_owned(), "ws:1".to_owned())));
    assert_eq!(project_order_key(LOCAL_SIDEBAR_HOST_ID, "alpha"), "local:alpha");
    assert_eq!(parse_project_order_key("no-separator"), None);
    assert_eq!(parse_project_order_key(":alpha"), None);
    assert_eq!(parse_project_order_key("local:%E0%A4%A"), None);
}

/// ts: move helpers shift one workspace without losing or duplicating keys
#[test]
fn move_helpers() {
    let order = strings(&["a", "b", "c", "d"]);
    assert_eq!(move_project_key(&order, "b", -1), ["b", "a", "c", "d"]);
    assert_eq!(move_project_key(&order, "b", 1), ["a", "c", "b", "d"]);
    assert_eq!(move_project_key(&order, "a", -1), order);
    assert_eq!(move_project_key(&order, "missing", 1), order);
    assert!(!can_move_project_key(&order, "a", -1));
    assert!(can_move_project_key(&order, "a", 1));
    assert!(!can_move_project_key(&order, "d", 1));
    assert_eq!(move_project_key_to(&order, "a", "d", DropPlacement::After), ["b", "c", "d", "a"]);
    assert_eq!(move_project_key_to(&order, "d", "b", DropPlacement::Before), ["a", "d", "b", "c"]);
    assert_eq!(move_project_key_to(&order, "c", "c", DropPlacement::Before), order);
    assert_eq!(move_project_key_to(&order, "c", "missing", DropPlacement::Before), order);
    assert_eq!(order, ["a", "b", "c", "d"]);
}

/// ts: a reordered list keeps stored keys for workspaces that are not currently listed
#[test]
fn merge_keeps_unlisted_keys() {
    assert_eq!(
        merge_project_order(
            &strings(&["local:b", "local:a"]),
            &strings(&["local:a", "offline:x", "local:b", "offline:y"])
        ),
        ["local:b", "local:a", "offline:x", "offline:y"]
    );
    assert_eq!(merge_project_order(&strings(&["local:a"]), &[]), ["local:a"]);
}

fn parse(value: &str) -> SidebarPreferences {
    parse_sidebar_preferences_default(Some(value), None)
}

/// ts: legacy preferences migrate and invalid input falls back to defaults
#[test]
fn legacy_preferences_migrate() {
    let defaults = SidebarPreferences::default();
    assert_eq!(defaults.view, SidebarView::Projects);
    assert!(defaults.dock_badge && !defaults.working_shelf_collapsed);
    assert_eq!(defaults.machine_filter, SidebarMachineFilter::All);
    assert_eq!(defaults.project_grouping, SidebarProjectGrouping::Separate);
    assert_eq!(parse_sidebar_preferences_default(None, None), defaults);
    assert_eq!(parse("{"), defaults);
    assert_eq!(parse("[]"), defaults);
    let valid = strings(&["alpha", "beta"]);
    assert_eq!(
        parse_sidebar_preferences_default(
            Some(r#"{"organization":"recent","expandedWorkspaceIds":["alpha","removed","alpha","bad/id"]}"#),
            Some(&valid),
        ),
        SidebarPreferences {
            view: SidebarView::Recent,
            expanded_workspace_ids: strings(&["alpha"]),
            ..defaults.clone()
        }
    );
    assert_eq!(parse(r#"{"organization":"workspace"}"#).view, SidebarView::Projects);
    assert_eq!(
        parse(r#"{"view":"nonsense","chatSort":"alphabetical","projectSort":3,"organization":"recent"}"#),
        SidebarPreferences { view: SidebarView::Recent, ..defaults }
    );
}

/// ts: the machine filter and cross-machine grouping tolerate older and malformed stored values
#[test]
fn machine_filter_tolerates_malformed() {
    let older = parse(r#"{"view":"recent","chatSort":"created","projectSort":"manual","projectOrder":[]}"#);
    assert_eq!(older.machine_filter, SidebarMachineFilter::All);
    assert_eq!(older.project_grouping, SidebarProjectGrouping::Separate);
    assert_eq!(older.view, SidebarView::Recent);
    for machine_filter in
        [r#""host:""#, r#""host:../escape""#, r#""remote:studio""#, r#""LOCAL""#, "7", "null", r#"["local"]"#]
    {
        assert_eq!(
            parse(&format!(r#"{{"machineFilter":{machine_filter}}}"#)).machine_filter,
            SidebarMachineFilter::All,
            "{machine_filter}"
        );
    }
    assert_eq!(parse(r#"{"machineFilter":"local"}"#).machine_filter, SidebarMachineFilter::Local);
    assert_eq!(
        parse(r#"{"machineFilter":"host:studio.mac-1"}"#).machine_filter,
        SidebarMachineFilter::Host("host:studio.mac-1".into())
    );
    assert_eq!(parse(r#"{"projectGrouping":"machine"}"#).project_grouping, SidebarProjectGrouping::Separate);
    assert_eq!(parse(r#"{"projectGrouping":"repository"}"#).project_grouping, SidebarProjectGrouping::Repository);
}

fn field(serialized: &str, name: &str) -> aiden_json::Value {
    aiden_json::parse(serialized).unwrap().get(name).cloned().unwrap()
}

/// ts: the Inbox view and its shelf state are stored, and a downgrade falls back to workspaces
#[test]
fn inbox_view_and_shelf() {
    let stored = serialize_sidebar_preferences(&SidebarPreferences { view: SidebarView::Inbox, ..Default::default() });
    assert_eq!(parse(&stored).view, SidebarView::Inbox);
    let older: Vec<SidebarView> = SIDEBAR_VIEWS.into_iter().filter(|v| *v != SidebarView::Inbox).collect();
    assert_eq!(parse_sidebar_preferences(Some(&stored), None, &older).view, SidebarView::Projects);
    let stored_recent =
        serialize_sidebar_preferences(&SidebarPreferences { view: SidebarView::Recent, ..Default::default() });
    assert_eq!(parse_sidebar_preferences(Some(&stored_recent), None, &older).view, SidebarView::Recent);
    assert_eq!(parse(r#"{"view":"attention"}"#).view, SidebarView::Inbox);
    assert_eq!(parse(r#"{"view":"attention","organization":"recent"}"#).view, SidebarView::Inbox);
    let migrated = serialize_sidebar_preferences(&parse(r#"{"view":"attention"}"#));
    assert_eq!(field(&migrated, "view").as_str(), Some("inbox"));
    assert_eq!(field(&migrated, "organization").as_str(), Some("workspace"));
    for value in [r#""true""#, "1", "null", "{}"] {
        assert!(!parse(&format!(r#"{{"workingShelfCollapsed":{value}}}"#)).working_shelf_collapsed, "{value}");
    }
    assert!(parse(r#"{"workingShelfCollapsed":true}"#).working_shelf_collapsed);
    for value in [r#""false""#, "0", "null", "{}"] {
        assert!(parse(&format!(r#"{{"dockBadge":{value}}}"#)).dock_badge, "{value}");
    }
    assert!(!parse(r#"{"dockBadge":false}"#).dock_badge);
}

/// ts: stored preferences round-trip, keep a downgrade-safe organization, and prune only local keys
#[test]
fn preferences_round_trip() {
    let stored = serialize_sidebar_preferences(&SidebarPreferences {
        view: SidebarView::Inbox,
        chat_sort: SidebarChatSort::Created,
        project_sort: SidebarProjectSort::Manual,
        project_order: strings(&[
            "local:beta",
            "local:removed",
            "studio:proj",
            "local:beta",
            "garbage",
            "local:bad%2Fid",
        ]),
        expanded_workspace_ids: strings(&["beta"]),
        machine_filter: SidebarMachineFilter::Host("host:studio".into()),
        project_grouping: SidebarProjectGrouping::RepositoryPath,
        working_shelf_collapsed: true,
        dock_badge: false,
    });
    assert_eq!(field(&stored, "organization").as_str(), Some("workspace"));
    let valid = strings(&["alpha", "beta"]);
    assert_eq!(
        parse_sidebar_preferences_default(Some(&stored), Some(&valid)),
        SidebarPreferences {
            view: SidebarView::Inbox,
            chat_sort: SidebarChatSort::Created,
            project_sort: SidebarProjectSort::Manual,
            project_order: strings(&["local:beta", "studio:proj"]),
            expanded_workspace_ids: strings(&["beta"]),
            machine_filter: SidebarMachineFilter::Host("host:studio".into()),
            project_grouping: SidebarProjectGrouping::RepositoryPath,
            working_shelf_collapsed: true,
            dock_badge: false,
        }
    );
    let recent = serialize_sidebar_preferences(&SidebarPreferences { view: SidebarView::Recent, ..Default::default() });
    assert_eq!(field(&recent, "organization").as_str(), Some("recent"));
    let many: Vec<String> = (0..700).map(|i| format!("\"host:project-{i}\"")).collect();
    assert_eq!(parse(&format!(r#"{{"projectOrder":[{}]}}"#, many.join(","))).project_order.len(), 500);
    let expanded: Vec<String> = (0..250).map(|i| format!("\"workspace-{i}\"")).collect();
    assert_eq!(
        parse(&format!(r#"{{"expandedWorkspaceIds":[{}]}}"#, expanded.join(","))).expanded_workspace_ids.len(),
        200
    );
}
