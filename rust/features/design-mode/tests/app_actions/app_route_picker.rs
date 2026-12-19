//! port-of: renderer/design/app-route-picker.test.tsx

use aiden_design_core::app_routes::{AppRouteEntry, AppRouteEntrySource, AppRouteList, AppRouteListSource};
use aiden_design_core::design_app::{
    DesignAppCandidate, DesignAppPhase, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
    FrameworkId,
};
use aiden_feature_design_mode::app_actions::app_route_picker::{
    AppRoutePickerState, AppRoutePlaceAnswer, AppRoutePlaceError, AppRouteRootOption, AppRoutesAnswer,
    DesignAddMenuState, RouteLoadSeq, RoutePickerAction, RouteViewSize, app_route_picker, app_route_place,
    design_add_menu,
};
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance, apply};
use aiden_ui::motion::Motion;
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use pretty_assertions::assert_eq;
use rune::{Cx, El, TextEdit, Tx, col};

fn entry(route: &str, pattern: Option<&str>, source: AppRouteEntrySource) -> AppRouteEntry {
    AppRouteEntry { route: route.to_owned(), pattern: pattern.map(str::to_owned), source }
}

fn route_list(routes: Vec<AppRouteEntry>, source: AppRouteListSource) -> AppRouteList {
    AppRouteList { app_root: ".".to_owned(), framework: Some(FrameworkId::Next), source, truncated: false, routes }
}

fn default_routes() -> AppRouteList {
    route_list(
        vec![
            entry("/", None, AppRouteEntrySource::Discovered),
            entry("/pricing", None, AppRouteEntrySource::Discovered),
            entry("/blog/[slug]", Some("/blog/[slug]"), AppRouteEntrySource::Discovered),
            entry("/blog/hello-world", Some("/blog/[slug]"), AppRouteEntrySource::Config),
            entry("/[org]/p/[id]", Some("/[org]/p/[id]"), AppRouteEntrySource::Discovered),
        ],
        AppRouteListSource::Discovered,
    )
}

fn a11y_find<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if node.get("key").and_then(serde_json::Value::as_str) == Some(key) {
        return Some(node);
    }
    for child in node.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
        if let Some(found) = a11y_find(child, key) {
            return Some(found);
        }
    }
    None
}

fn a11y_has_state(node: &serde_json::Value, state: &str) -> bool {
    node.get("states")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|arr| arr.iter().any(|s| s.as_str() == Some(state)))
}

struct PickerHarness {
    state: AppRoutePickerState,
    loads: Vec<Option<String>>,
    places: Vec<(String, String)>,
    closed: usize,
    answer_fn: fn(Option<&str>) -> Option<AppRoutesAnswer>,
    place_answer: AppRoutePlaceAnswer,
    pending_loads: Vec<(RouteLoadSeq, Option<String>)>,
}

fn default_answer(_app_root: Option<&str>) -> Option<AppRoutesAnswer> {
    Some(AppRoutesAnswer::Loaded {
        apps: vec![AppRouteRootOption { app_root: ".".to_owned(), label: "Next.js".to_owned() }],
        app_root: ".".to_owned(),
        list: default_routes(),
    })
}

fn picker_action(s: &mut PickerHarness, action: RoutePickerAction, _tx: &mut Tx) {
    match action {
        RoutePickerAction::Load { seq, app_root } => {
            s.loads.push(app_root.clone());
            if let Some(ans) = (s.answer_fn)(app_root.as_deref()) {
                let _ = s.state.resolve_load(seq, ans);
            } else {
                s.pending_loads.push((seq, app_root));
            }
        }
        RoutePickerAction::Place { app_root, route } => {
            s.places.push((app_root, route));
            let closed = s.state.resolve_place(s.place_answer.clone());
            if closed {
                s.closed += 1;
            }
        }
        RoutePickerAction::Closed => {
            s.closed += 1;
        }
    }
}

fn picker_view(s: &PickerHarness, _cx: &mut Cx<PickerHarness>) -> El {
    let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
    let p = Pal::new(&applied);
    let t = Type::of(&applied);
    let m = Motion::new(true);
    let mut root = col().w_full().h_full().fill(p.window_base);
    if let Some(dlg) = app_route_picker(
        "rp",
        (800.0, 600.0),
        &s.state,
        |st: &mut PickerHarness| &mut st.state,
        picker_action,
        &m,
        &p,
        &t,
    ) {
        root = root.child(dlg);
    }
    root
}

fn mount_picker(
    answer_fn: fn(Option<&str>) -> Option<AppRoutesAnswer>,
    place_answer: AppRoutePlaceAnswer,
) -> Harness<PickerHarness> {
    let mut state = AppRoutePickerState::new();
    let seq = state.open(None);
    let mut harness_state = PickerHarness {
        state,
        loads: vec![None],
        places: Vec::new(),
        closed: 0,
        answer_fn,
        place_answer,
        pending_loads: Vec::new(),
    };
    if let Some(ans) = answer_fn(None) {
        let _ = harness_state.state.resolve_load(seq, ans);
    } else {
        harness_state.pending_loads.push((seq, None));
    }
    let mut h = Harness::mount(harness_state, picker_view, (800.0, 600.0), false);
    h.focus("rp-filter");
    h
}

fn option_texts(h: &Harness<PickerHarness>) -> Vec<String> {
    h.all_by_role("option")
        .into_iter()
        .filter(|n| n.key().starts_with("rp-list-option-"))
        .filter_map(|n| n.name().map(str::to_owned))
        .collect()
}

/// ts: opening lists the app's routes, a filter narrows them, and Enter adds the active one
#[test]
fn opening_lists_routes_filter_narrows_and_enter_adds_active_one() {
    let mut h = mount_picker(
        default_answer,
        AppRoutePlaceAnswer::Placed { frame_id: "frame-1".to_owned(), page_id: "page-1".to_owned() },
    );
    assert_eq!(&option_texts(&h)[..3], &["/", "/pricing", "/blog/[slug]"]);
    assert_eq!(h.state().loads, vec![None]);

    h.update(|s, _| {
        s.state.filter = TextEdit::new("pri");
        s.state.active = 0;
    });
    assert_eq!(option_texts(&h), vec!["/pricing"]);
    h.focus("rp-filter");
    h.press("Enter");
    assert_eq!(h.state().closed, 1);
    assert_eq!(h.state().places, vec![(".".to_owned(), "/pricing".to_owned())]);
}

/// ts: Add waits for the canvas's pending save, then places on the page on screen
#[test]
fn add_waits_for_canvas_pending_save_then_places_on_page_on_screen() {
    let log = std::cell::RefCell::new(Vec::new());
    let res = app_route_place(
        ".",
        "/pricing",
        || {
            log.borrow_mut().push("flush".to_owned());
            Ok(true)
        },
        "page-2",
        Some(RouteViewSize { w: 800, h: 600 }),
        |req| {
            let w = req.view_size.map_or("-".to_owned(), |v| v.w.to_string());
            log.borrow_mut().push(format!("place {} {} {} {w}", req.app_root, req.route, req.page_id));
            AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: req.page_id }
        },
    );
    assert!(matches!(res, AppRoutePlaceAnswer::Placed { .. }));
    assert_eq!(log.into_inner(), vec!["flush", "place . /pricing page-2 800"]);
}

/// ts: Add places nothing while the canvas can't be saved, since main's copy would be older than the screen
#[test]
fn add_places_nothing_while_canvas_cannot_be_saved() {
    for flush_res in [Ok(false), Err(())] {
        let mut requests = Vec::new();
        let ans = app_route_place(
            ".",
            "/pricing",
            || flush_res,
            "page-2",
            None,
            |req| {
                requests.push(req.route);
                AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: req.page_id }
            },
        );
        assert_eq!(ans, AppRoutePlaceAnswer::Error(AppRoutePlaceError::Unsaved));
        assert!(requests.is_empty());
    }
}

/// ts: a dynamic row takes its value, prefilled from canvas.json, and refuses an empty or unsafe one
#[test]
fn dynamic_row_takes_prefilled_value_and_refuses_empty_or_unsafe() {
    let mut h = mount_picker(
        default_answer,
        AppRoutePlaceAnswer::Placed { frame_id: "frame-1".to_owned(), page_id: "page-1".to_owned() },
    );
    let slug_key = "rp-list-option-2-param-slug";
    assert!(h.by_key(slug_key).is_some());
    assert_eq!(
        h.state().state.values.get("/blog/[slug]").and_then(|m| m.get("slug")).map(|e| e.text.as_str()),
        Some("hello-world")
    );
    h.focus(slug_key);
    let a11y = h.a11y();
    assert!(!a11y_has_state(a11y_find(&a11y, "rp-confirm").expect("Add"), "disabled"));

    for bad in ["", ".."] {
        h.update(|s, _| {
            *s.state.param_edit_mut("/blog/[slug]", "slug") = TextEdit::new(bad);
        });
        let a11y = h.a11y();
        assert!(a11y_has_state(a11y_find(&a11y, "rp-confirm").expect("Add"), "disabled"), "{bad}");
    }

    h.update(|s, _| {
        *s.state.param_edit_mut("/blog/[slug]", "slug") = TextEdit::new("hello-world");
    });
    h.focus(slug_key);
    h.press("Enter");
    assert_eq!(h.state().places, vec![(".".to_owned(), "/blog/hello-world".to_owned())]);

    // Reopen and verify two parameters -> two fields (`org`, `id`).
    let h2 = mount_picker(
        default_answer,
        AppRoutePlaceAnswer::Placed { frame_id: "frame-1".to_owned(), page_id: "page-1".to_owned() },
    );
    assert!(h2.by_key("rp-list-option-4-param-org").is_some());
    assert!(h2.by_key("rp-list-option-4-param-id").is_some());
}

/// ts: a typed concrete route that isn't listed can be added; a malformed one can't
#[test]
fn typed_concrete_route_can_be_added_malformed_cannot() {
    let mut h = mount_picker(
        default_answer,
        AppRoutePlaceAnswer::Placed { frame_id: "frame-1".to_owned(), page_id: "page-1".to_owned() },
    );
    h.update(|s, _| {
        s.state.filter = TextEdit::new("/checkout?step=2");
        s.state.active = 0;
    });
    assert_eq!(option_texts(&h), vec!["Go to /checkout?step=2"]);
    h.focus("rp-filter");
    h.press("Enter");
    assert_eq!(h.state().places, vec![(".".to_owned(), "/checkout?step=2".to_owned())]);

    let mut h2 = mount_picker(
        default_answer,
        AppRoutePlaceAnswer::Placed { frame_id: "frame-1".to_owned(), page_id: "page-1".to_owned() },
    );
    h2.update(|s, _| {
        s.state.filter = TextEdit::new("//x");
        s.state.active = 0;
    });
    assert!(option_texts(&h2).is_empty());
}

/// ts: with two apps a root picker shows and switching it reloads the list; the source line says where routes came from
#[test]
fn with_two_apps_root_picker_shows_and_switching_reloads_and_source_line_says_where_routes_came_from() {
    fn two_apps(app_root: Option<&str>) -> Option<AppRoutesAnswer> {
        Some(AppRoutesAnswer::Loaded {
            apps: vec![
                AppRouteRootOption { app_root: "apps/a".to_owned(), label: "a".to_owned() },
                AppRouteRootOption { app_root: "apps/b".to_owned(), label: "b".to_owned() },
            ],
            app_root: app_root.unwrap_or("apps/a").to_owned(),
            list: route_list(vec![entry("/", None, AppRouteEntrySource::Discovered)], AppRouteListSource::Fallback),
        })
    }

    let mut h =
        mount_picker(two_apps, AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() });
    assert!(h.by_role("combobox", "App").is_some());
    assert!(h.by_label("Only / found: list routes in .aiden/canvas.json").is_some());

    h.focus("rp-app-select");
    h.press("Enter");
    let opt_b = h.by_role("menuitemradio", "b").expect("b");
    h.click_node(&opt_b);
    assert_eq!(h.state().loads, vec![None, Some("apps/b".to_owned())]);

    let single =
        mount_picker(default_answer, AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() });
    assert!(single.by_label("From your app's files").is_some());
    assert!(single.by_role("combobox", "App").is_none());
}

/// ts: main's refusals show in the dialog, which stays open
#[test]
fn mains_refusals_show_in_dialog_which_stays_open() {
    for (err, copy) in [
        (AppRoutePlaceError::BadRoute, "That address isn't a page of this app."),
        (AppRoutePlaceError::Full, "This page is full. Remove a frame or use another page."),
        (AppRoutePlaceError::Unsaved, "The canvas couldn't be saved, so the page wasn't added. Try again in a moment."),
    ] {
        let mut h = mount_picker(default_answer, AppRoutePlaceAnswer::Error(err));
        h.focus("rp-filter");
        h.press("Enter");
        assert_eq!(h.by_role("alert", copy).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some(copy));
        assert_eq!(h.state().closed, 0);
        assert!(h.state().state.dialog.open);
    }
}

/// ts: a route from the app's files is shown as text, never as markup
#[test]
fn route_from_apps_files_shown_as_text_never_markup() {
    fn html_route(_: Option<&str>) -> Option<AppRoutesAnswer> {
        Some(AppRoutesAnswer::Loaded {
            apps: vec![AppRouteRootOption { app_root: ".".to_owned(), label: "App".to_owned() }],
            app_root: ".".to_owned(),
            list: route_list(
                vec![entry("/<img src=x>", None, AppRouteEntrySource::Config)],
                AppRouteListSource::Config,
            ),
        })
    }
    let h = mount_picker(html_route, AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() });
    assert_eq!(option_texts(&h), vec!["/<img src=x>"]);
    assert!(h.all_by_role("img").is_empty());
}

/// ts: Escape closes the dialog without placing anything
#[test]
fn escape_closes_dialog_without_placing_anything() {
    let mut h =
        mount_picker(default_answer, AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() });
    h.focus("rp-filter");
    h.press("Escape");
    assert_eq!(h.state().closed, 1);
    assert!(h.state().places.is_empty());
}

/// ts: a list main cut short says so, and points to typing a path or canvas.json
#[test]
fn truncated_list_says_so_and_points_to_typing_path_or_canvas_json() {
    fn truncated_answer(_: Option<&str>) -> Option<AppRoutesAnswer> {
        let mut list =
            route_list(vec![entry("/", None, AppRouteEntrySource::Discovered)], AppRouteListSource::Discovered);
        list.truncated = true;
        Some(AppRoutesAnswer::Loaded {
            apps: vec![AppRouteRootOption { app_root: ".".to_owned(), label: "App".to_owned() }],
            app_root: ".".to_owned(),
            list,
        })
    }
    let h = mount_picker(
        truncated_answer,
        AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() },
    );
    assert!(h.by_label("Not every route is listed: type /path, or list routes in .aiden/canvas.json").is_some());

    let h2 =
        mount_picker(default_answer, AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() });
    assert!(h2.by_label("Not every route is listed: type /path, or list routes in .aiden/canvas.json").is_none());
}

/// ts: a load still reading when the dialog closes never replaces the list of the next opening
#[test]
fn load_still_reading_when_dialog_closes_never_replaces_next_opening() {
    fn deferred_b(app_root: Option<&str>) -> Option<AppRoutesAnswer> {
        let apps = vec![
            AppRouteRootOption { app_root: "apps/a".to_owned(), label: "a".to_owned() },
            AppRouteRootOption { app_root: "apps/b".to_owned(), label: "b".to_owned() },
        ];
        if app_root == Some("apps/b") {
            None
        } else {
            Some(AppRoutesAnswer::Loaded {
                apps,
                app_root: "apps/a".to_owned(),
                list: route_list(
                    vec![entry("/from-a", None, AppRouteEntrySource::Discovered)],
                    AppRouteListSource::Discovered,
                ),
            })
        }
    }
    let mut h =
        mount_picker(deferred_b, AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() });
    h.focus("rp-app-select");
    h.press("Enter");
    let b = h.by_role("menuitemradio", "b").expect("b");
    h.click_node(&b);
    assert_eq!(h.state().pending_loads.len(), 1);
    let (stale_seq, _) = h.state().pending_loads[0];

    // Close and reopen.
    h.update(|s, _| {
        s.state.close();
        let seq = s.state.open(None);
        if let Some(ans) = (s.answer_fn)(None) {
            let _ = s.state.resolve_load(seq, ans);
        }
    });
    assert_eq!(option_texts(&h), vec!["/from-a"]);

    // Stale apps/b reply lands now and is ignored.
    h.update(|s, _| {
        let applied = s.state.resolve_load(
            stale_seq,
            AppRoutesAnswer::Loaded {
                apps: vec![
                    AppRouteRootOption { app_root: "apps/a".to_owned(), label: "a".to_owned() },
                    AppRouteRootOption { app_root: "apps/b".to_owned(), label: "b".to_owned() },
                ],
                app_root: "apps/b".to_owned(),
                list: route_list(
                    vec![entry("/from-b", None, AppRouteEntrySource::Discovered)],
                    AppRouteListSource::Discovered,
                ),
            },
        );
        assert!(!applied);
    });
    assert_eq!(option_texts(&h), vec!["/from-a"]);
    h.focus("rp-filter");
    h.press("Enter");
    assert_eq!(h.state().places, vec![("apps/a".to_owned(), "/from-a".to_owned())]);
}

/// ts: double-clicking inside a value field selects text there and adds nothing
#[test]
fn double_clicking_inside_value_field_adds_nothing() {
    let mut h =
        mount_picker(default_answer, AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() });
    let slug = h.by_key("rp-list-option-2-param-slug").expect("slug");
    let (x, y) = slug.center();
    h.click_at(x, y);
    h.click_at(x, y);
    assert!(h.state().places.is_empty());
    assert_eq!(h.state().closed, 0);
}

/// ts: a catch-all in the middle of a pattern prefills only its own segments
#[test]
fn catch_all_in_middle_of_pattern_prefills_only_its_own_segments() {
    fn catch_all_routes(_: Option<&str>) -> Option<AppRoutesAnswer> {
        Some(AppRoutesAnswer::Loaded {
            apps: vec![AppRouteRootOption { app_root: ".".to_owned(), label: "App".to_owned() }],
            app_root: ".".to_owned(),
            list: route_list(
                vec![
                    entry("/docs/[...rest]/edit", Some("/docs/[...rest]/edit"), AppRouteEntrySource::Config),
                    entry("/docs/guide/intro/edit", Some("/docs/[...rest]/edit"), AppRouteEntrySource::Config),
                ],
                AppRouteListSource::Config,
            ),
        })
    }
    let mut h = mount_picker(
        catch_all_routes,
        AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() },
    );
    assert_eq!(
        h.state().state.values.get("/docs/[...rest]/edit").and_then(|m| m.get("rest")).map(|e| e.text.as_str()),
        Some("guide/intro")
    );
    h.focus("rp-list-option-0-param-rest");
    h.press("Enter");
    assert_eq!(h.state().places, vec![(".".to_owned(), "/docs/guide/intro/edit".to_owned())]);
}

/// ts: arrow keys bring the active row into view, and a pointer passing over another row leaves the row being typed into active
#[test]
fn arrow_keys_bring_active_row_into_view_and_pointer_over_another_row_leaves_typed_row_active() {
    let mut h =
        mount_picker(default_answer, AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() });
    h.focus("rp-filter");
    h.press("ArrowDown");
    assert_eq!(h.state().state.scrolled_into_view.last().map(String::as_str), Some("/pricing"));

    h.focus("rp-list-option-2-param-slug");
    assert_eq!(h.state().state.active, 2);
    assert!(h.hover("rp-list-option-0"));
    assert_eq!(h.state().state.active, 2, "the typed-into row stays active");
    assert!(h.click("rp-confirm"));
    assert_eq!(h.state().places, vec![(".".to_owned(), "/blog/hello-world".to_owned())]);
}

// ── Toolbar Add menu integration ─────────────────────────────────────────────

struct AddMenuHarness {
    design_live: bool,
    snapshot: Option<DesignAppsSnapshot>,
    add: DesignAddMenuState,
    loads: Vec<Option<String>>,
    places: Vec<(String, String)>,
}

fn snapshot_single() -> DesignAppsSnapshot {
    DesignAppsSnapshot {
        workspace_id: "ws".to_owned(),
        target: DesignAppsTarget::Single,
        apps: Vec::new(),
        candidates: vec![DesignAppCandidate {
            app_root: ".".to_owned(),
            framework: Some(FrameworkId::Next),
            framework_label: "Next.js".to_owned(),
            script: None,
            name: None,
            mock: None,
        }],
        chosen: Vec::new(),
    }
}

fn add_menu_view(s: &AddMenuHarness, _cx: &mut Cx<AddMenuHarness>) -> El {
    let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
    let p = Pal::new(&applied);
    let t = Type::of(&applied);
    let m = Motion::new(true);
    col().w_full().h_full().fill(p.window_base).padding(20.0).child(design_add_menu(
        "tb",
        (800.0, 600.0),
        s.design_live,
        true,
        s.snapshot.as_ref(),
        &s.add,
        |st: &mut AddMenuHarness| &mut st.add,
        |st, action, _| match action {
            RoutePickerAction::Load { seq, app_root } => {
                st.loads.push(app_root);
                if let Some(ans) = default_answer(None) {
                    let _ = st.add.picker.resolve_load(seq, ans);
                }
            }
            RoutePickerAction::Place { app_root, route } => {
                st.places.push((app_root, route));
                let _ = st
                    .add
                    .picker
                    .resolve_place(AppRoutePlaceAnswer::Placed { frame_id: "f".to_owned(), page_id: "p".to_owned() });
            }
            RoutePickerAction::Closed => {}
        },
        &m,
        &p,
        &t,
    ))
}

fn mount_add_menu(design_live: bool, snapshot: DesignAppsSnapshot) -> Harness<AddMenuHarness> {
    let mut h = Harness::mount(
        AddMenuHarness {
            design_live,
            snapshot: Some(snapshot),
            add: DesignAddMenuState::new(),
            loads: Vec::new(),
            places: Vec::new(),
        },
        add_menu_view,
        (800.0, 600.0),
        false,
    );
    h.focus("tb-add-trigger");
    h.press("Enter");
    h
}

/// ts: the Add menu offers Page from app… only with live frames, enabled when the workspace has an app
#[test]
fn add_menu_offers_page_from_app_only_with_live_frames_enabled_when_workspace_has_app() {
    let off = mount_add_menu(false, snapshot_single());
    let off_items: Vec<String> =
        off.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(off_items, vec!["Group", "File…", "Image…"]);

    let attached = DesignAppsSnapshot {
        workspace_id: "ws".to_owned(),
        target: DesignAppsTarget::None,
        apps: vec![DesignAppStatus {
            workspace_id: "ws".to_owned(),
            app_root: "web".to_owned(),
            source: DesignAppSource::Attached,
            url: None,
            framework: None,
            framework_label: "App".to_owned(),
            manager: None,
            script: None,
            phase: DesignAppPhase::Running,
            since: 0,
            origin: None,
            port: None,
            started_by: None,
            exit_code: None,
            signal: None,
            tail: None,
            problem: None,
            mock: None,
            revision: 1,
        }],
        candidates: Vec::new(),
        chosen: Vec::new(),
    };
    let no_app = DesignAppsSnapshot {
        workspace_id: "ws".to_owned(),
        target: DesignAppsTarget::None,
        apps: Vec::new(),
        candidates: Vec::new(),
        chosen: Vec::new(),
    };
    let unavailable = DesignAppsSnapshot {
        workspace_id: "ws".to_owned(),
        target: DesignAppsTarget::Unavailable,
        apps: Vec::new(),
        candidates: snapshot_single().candidates,
        chosen: Vec::new(),
    };

    for (name, snap, enabled) in [
        ("single", snapshot_single(), true),
        ("attached only", attached, true),
        ("no app", no_app, false),
        ("unavailable", unavailable, false),
    ] {
        let h = mount_add_menu(true, snap);
        let item = h.by_key("tb-add-page-from-app").expect(name);
        let a11y = h.a11y();
        let node = a11y_find(&a11y, item.key()).expect(name);
        assert_eq!(a11y_has_state(node, "disabled"), !enabled, "{name}");
        if !enabled {
            assert!(item.name().unwrap_or("").contains("No web app in this workspace"), "{name}");
        }
    }
}

/// ts: Page from app… opens the picker, and closing it returns focus to Add
#[test]
fn page_from_app_opens_picker_and_closing_returns_focus_to_add() {
    let mut h = mount_add_menu(true, snapshot_single());
    assert!(h.click("tb-add-page-from-app"));
    let opts: Vec<String> = h
        .all_by_role("option")
        .into_iter()
        .filter(|n| n.key().starts_with("tb-route-picker-list-option-"))
        .filter_map(|n| n.name().map(str::to_owned))
        .collect();
    assert_eq!(&opts[..2], &["/", "/pricing"]);
    assert_eq!(h.state().loads, vec![None]);

    h.focus("tb-route-picker-filter");
    h.press("Escape");
    assert!(h.by_role("dialog", "Add a page from your app").is_none());
    assert_eq!(h.focused().as_deref(), Some("tb-add-trigger"));
    assert!(h.state().places.is_empty());
}
