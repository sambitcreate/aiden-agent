//! port-of: main/services/design-canvas/app-server/app-routes-core.test.ts

use std::collections::HashMap;

use aiden_core::{Clock, SystemClock};
use aiden_design_canvas::app_server_a::app_routes_core::{
    DiscoveredRoutes, MergeRouteListInput, ROUTE_LIMITS, ReactRouterConfig, RouteConvention, RouteListConfig, TsToken,
    TsTokenKind, conventions_for, merge_route_list, parse_react_router_config, parse_tanstack_route_tree,
    route_from_file, routes_from_files, scan_ts_tokens,
};
use aiden_design_core::app_routes::{AppRouteEntry, AppRouteEntrySource, AppRouteListSource};
use aiden_design_core::design_app::FrameworkId;

fn check_rows(convention: RouteConvention, table: &[(&str, Option<&str>)]) {
    for &(path, expected) in table {
        assert_eq!(route_from_file(convention, path).as_deref(), expected, "{convention:?} {path}");
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

/// ts: next-app: page files, groups dropped, private, slots and intercepts skipped
#[test]
fn next_app_page_files_groups_dropped_private_slots_and_intercepts_skipped() {
    check_rows(
        RouteConvention::NextApp,
        &[
            ("app/page.tsx", Some("/")),
            ("app/pricing/page.tsx", Some("/pricing")),
            ("src/app/(shop)/cart/page.tsx", Some("/cart")),
            ("app/blog/[slug]/page.mdx", Some("/blog/[slug]")),
            ("app/docs/[...rest]/page.tsx", Some("/docs/[...rest]")),
            ("app/shop/[[...all]]/page.js", Some("/shop/[[...all]]")),
            ("app/layout.tsx", None),
            ("app/loading.tsx", None),
            ("app/error.tsx", None),
            ("app/api/x/route.ts", None),
            ("app/_components/Card.tsx", None),
            ("app/@modal/page.tsx", None),
            ("app/(.)photo/page.tsx", None),
            ("app/feed/(..)photo/[id]/page.tsx", None),
            ("app/pricing/PriceCard.tsx", None),
            ("pages/index.tsx", None),
        ],
    );
}

/// ts: next-pages: files are routes, index is the folder, special files and api skipped
#[test]
fn next_pages_files_are_routes_index_is_folder_special_and_api_skipped() {
    check_rows(
        RouteConvention::NextPages,
        &[
            ("pages/index.tsx", Some("/")),
            ("pages/about.tsx", Some("/about")),
            ("pages/blog/[id].tsx", Some("/blog/[id]")),
            ("pages/blog/index.tsx", Some("/blog")),
            ("src/pages/post/[...all].js", Some("/post/[...all]")),
            ("pages/_app.tsx", None),
            ("pages/_document.tsx", None),
            ("pages/_error.tsx", None),
            ("pages/404.tsx", None),
            ("pages/500.tsx", None),
            ("pages/api/hello.ts", None),
            ("pages/styles.css", None),
            ("app/page.tsx", None),
        ],
    );
}

/// ts: tanstack (single file): flat dots, index, params, pathless and groups
#[test]
fn tanstack_single_file_flat_dots_index_params_pathless_and_groups() {
    check_rows(
        RouteConvention::Tanstack,
        &[
            ("src/routes/index.tsx", Some("/")),
            ("src/routes/about.tsx", Some("/about")),
            ("src/routes/posts.$postId.tsx", Some("/posts/[postId]")),
            ("src/routes/posts/$postId/edit.tsx", Some("/posts/[postId]/edit")),
            ("src/routes/_auth/settings.tsx", Some("/settings")),
            ("src/routes/(marketing)/pricing.tsx", Some("/pricing")),
            ("src/routes/files/$.tsx", Some("/files/[...splat]")),
            ("src/routes/posts.index.tsx", Some("/posts")),
            ("src/routes/posts.tsx", Some("/posts")),
            ("src/routes/posts_.$postId.deep.tsx", Some("/posts/[postId]/deep")),
            ("src/routes/about.lazy.tsx", Some("/about")),
            ("src/routes/__root.tsx", None),
            ("src/routes/-components/x.tsx", None),
            ("src/routes/posts/-utils.ts", None),
            ("src/routes/_auth.tsx", None),
            ("src/components/Banner.tsx", None),
        ],
    );
}

/// ts: tanstack (whole tree): a layout with children counts once, a leaf route.tsx stays
#[test]
fn tanstack_whole_tree_layout_with_children_counts_once_leaf_route_stays() {
    assert_eq!(
        routes_from_files(
            RouteConvention::Tanstack,
            &strings(&["src/routes/posts.tsx", "src/routes/posts.index.tsx", "src/routes/posts.$postId.tsx"]),
        ),
        vec!["/posts", "/posts/[postId]"]
    );
    assert_eq!(
        routes_from_files(RouteConvention::Tanstack, &strings(&["src/routes/dashboard/route.tsx"])),
        vec!["/dashboard"]
    );
    assert_eq!(
        routes_from_files(
            RouteConvention::Tanstack,
            &strings(&["src/routes/dashboard/route.tsx", "src/routes/dashboard/stats.tsx"]),
        ),
        vec!["/dashboard/stats"]
    );
    assert_eq!(
        routes_from_files(
            RouteConvention::Tanstack,
            &strings(&["src/routes/__root.tsx", "src/routes/index.tsx", "src/routes/about.tsx"]),
        ),
        vec!["/", "/about"]
    );
}

/// ts: react-router-flat: Remix's documented flat route names
#[test]
fn react_router_flat_remix_documented_flat_route_names() {
    check_rows(
        RouteConvention::ReactRouterFlat,
        &[
            ("app/routes/_index.tsx", Some("/")),
            ("app/routes/about.tsx", Some("/about")),
            ("app/routes/concerts.$city.tsx", Some("/concerts/[city]")),
            ("app/routes/concerts._index.tsx", Some("/concerts")),
            ("app/routes/_auth.login.tsx", Some("/login")),
            ("app/routes/concerts_.mine.tsx", Some("/concerts/mine")),
            ("app/routes/sitemap[.]xml.tsx", Some("/sitemap.xml")),
            ("app/routes/files.$.tsx", Some("/files/[...splat]")),
            ("app/routes/dashboard/route.tsx", Some("/dashboard")),
            ("app/routes/($lang).about.tsx", Some("/[[...lang]]/about")),
            ("app/routes/_auth.tsx", None),
            ("app/routes/dashboard/chart.tsx", None),
            ("app/root.tsx", None),
        ],
    );
    assert_eq!(
        routes_from_files(
            RouteConvention::ReactRouterFlat,
            &strings(&["app/routes/concerts.tsx", "app/routes/concerts.$city.tsx", "app/routes/concerts._index.tsx"]),
        ),
        vec!["/concerts/[city]", "/concerts"]
    );
}

/// ts: astro: page files, endpoints and _ files skipped
#[test]
fn astro_page_files_endpoints_and_underscore_files_skipped() {
    check_rows(
        RouteConvention::Astro,
        &[
            ("src/pages/index.astro", Some("/")),
            ("src/pages/blog/[slug].astro", Some("/blog/[slug]")),
            ("src/pages/[...path].astro", Some("/[...path]")),
            ("src/pages/about.md", Some("/about")),
            ("src/pages/docs/index.mdx", Some("/docs")),
            ("src/pages/api/x.ts", None),
            ("src/pages/feed.xml.js", None),
            ("src/pages/_draft.astro", None),
            ("src/pages/_partials/nav.astro", None),
            ("src/components/Nav.astro", None),
        ],
    );
}

/// ts: conventionsFor maps framework ids to conventions, none for the rest
#[test]
fn conventions_for_maps_framework_ids_to_conventions() {
    assert_eq!(conventions_for(Some(FrameworkId::Next)), &[RouteConvention::NextApp, RouteConvention::NextPages]);
    assert_eq!(conventions_for(Some(FrameworkId::Remix)), &[RouteConvention::ReactRouterFlat]);
    assert_eq!(conventions_for(Some(FrameworkId::ReactRouter)), &[RouteConvention::ReactRouterFlat]);
    assert_eq!(conventions_for(Some(FrameworkId::TanstackStart)), &[RouteConvention::Tanstack]);
    assert_eq!(conventions_for(Some(FrameworkId::TanstackRouter)), &[RouteConvention::Tanstack]);
    assert_eq!(conventions_for(Some(FrameworkId::Astro)), &[RouteConvention::Astro]);
    assert_eq!(conventions_for(Some(FrameworkId::Remix3)), &[]);
    assert_eq!(conventions_for(Some(FrameworkId::Vite)), &[]);
    assert_eq!(conventions_for(None), &[]);
}

fn token_values(tokens: Option<Vec<TsToken>>) -> Option<Vec<String>> {
    tokens.map(|v| v.into_iter().map(|t| t.value).collect())
}

/// ts: scanTsTokens skips comments and keeps strings whole
#[test]
fn scan_ts_tokens_skips_comments_and_keeps_strings_whole() {
    assert_eq!(
        token_values(scan_ts_tokens(r#"route("a//b", "x.tsx") // route("evil", "y")"#, None, false)),
        Some(strings(&["route", "(", "a//b", ",", "x.tsx", ")"]))
    );
    assert_eq!(token_values(scan_ts_tokens(r#"/* route("c", "z") */"#, None, false)), Some(Vec::new()));
    assert_eq!(
        scan_ts_tokens(r#""a*/b""#, None, false),
        Some(vec![TsToken { kind: TsTokenKind::Str, value: "a*/b".to_owned(), start: None, end: None }])
    );
    assert_eq!(
        scan_ts_tokens(r"'it\'s'", None, false),
        Some(vec![TsToken { kind: TsTokenKind::Str, value: "it's".to_owned(), start: None, end: None }])
    );
    assert_eq!(
        token_values(scan_ts_tokens("a(`x ${`y ${z}`} w`, b)", None, false)),
        Some(strings(&["a", "(", ",", "b", ")"]))
    );
    assert_eq!(token_values(scan_ts_tokens("...prefix", None, false)), Some(strings(&["...", "prefix"])));
}

/// ts: scanTsTokens: an unterminated string, comment or template is null
#[test]
fn scan_ts_tokens_unterminated_is_null() {
    assert_eq!(scan_ts_tokens(r#"route("a"#, None, false), None);
    assert_eq!(scan_ts_tokens("/* open", None, false), None);
    assert_eq!(scan_ts_tokens("`x ${y", None, false), None);
    assert_eq!(scan_ts_tokens("\"line\nbreak\"", None, false), None);
}

fn fastest_ns(mut run: impl FnMut()) -> f64 {
    let clock = SystemClock::new();
    let mut best = f64::INFINITY;
    for _ in 0..5 {
        let started = clock.monotonic();
        run();
        let elapsed = (clock.monotonic() - started).as_nanos() as f64;
        if elapsed < best {
            best = elapsed;
        }
    }
    best.max(1.0)
}

fn growth(size: usize, make: impl Fn(usize) -> String, read: impl Fn(&str)) -> f64 {
    let small = make(size);
    let large = make(size * 64);
    read(&small);
    read(&large);
    let small_ns = fastest_ns(|| {
        for _ in 0..64 {
            read(&small);
        }
    });
    let large_ns = fastest_ns(|| read(&large));
    (64.0 * large_ns) / small_ns
}

/// ts: scanTsTokens and the readers stay linear on hostile text
#[test]
fn scan_ts_tokens_and_readers_stay_linear_on_hostile_text() {
    const LINEAR: f64 = 1_000.0;
    let parens = |n: usize| "(".repeat(n);
    let r1 = growth(700, parens, |t| {
        let _ = scan_ts_tokens(t, Some(usize::MAX), false);
    });
    assert!(r1 < LINEAR, "scanTsTokens ratio {r1:.1}");
    let r2 = growth(
        700,
        |n| "`${".repeat(n),
        |t| {
            let _ = scan_ts_tokens(t, Some(usize::MAX), false);
        },
    );
    assert!(r2 < LINEAR, "nested templates ratio {r2:.1}");
    let r3 = growth(700, parens, |t| {
        let _ = parse_react_router_config(&format!("export default [{t}"));
    });
    assert!(r3 < LINEAR, "parseReactRouterConfig ratio {r3:.1}");
    let r4 = growth(700, parens, |t| {
        let _ = parse_tanstack_route_tree(&format!("export interface FileRoutesByFullPath {{{t}"));
    });
    assert!(r4 < LINEAR, "parseTanStackRouteTree ratio {r4:.1}");

    let big = parens(256 * 1024);
    assert_eq!(parse_react_router_config(&format!("export default [{big}")), None);
    assert_eq!(parse_tanstack_route_tree(&format!("export interface FileRoutesByFullPath {{{big}")), None);
    assert_eq!(scan_ts_tokens(&big, None, false), None);
    assert_eq!(scan_ts_tokens(&"`${".repeat(20_000), None, false), None);
}

const ROUTE_TREE: &str = "/* eslint-disable */
// This file was automatically generated by TanStack Router.
// '/fake': typeof FakeRoute
import { Route as rootRouteImport } from './routes/__root'
import { Route as AboutRouteImport } from './routes/about'

export interface FileRoutesByFullPath {
  '/': typeof IndexRoute
  '/about': typeof AboutRoute
  '/posts/$postId': typeof PostsPostIdRoute
  '/posts/': typeof PostsIndexRoute
  '/files/$': typeof FilesSplatRoute
}
export interface FileRoutesByTo {
  '/hidden': typeof HiddenRoute
}
";

/// ts: parseTanStackRouteTree reads FileRoutesByFullPath's keys only
#[test]
fn parse_tanstack_route_tree_reads_file_routes_by_full_path_only() {
    assert_eq!(
        parse_tanstack_route_tree(ROUTE_TREE),
        Some(strings(&["/", "/about", "/posts/[postId]", "/posts", "/files/[...splat]"]))
    );
    assert_eq!(
        parse_tanstack_route_tree("/* export interface FileRoutesByFullPath { '/x': 1 } */ export const a = 1"),
        None
    );
    assert_eq!(parse_tanstack_route_tree("export const routeTree = {}"), None);
}

/// ts: parseReactRouterConfig reads a literal routes.ts
#[test]
fn parse_react_router_config_reads_literal_routes_ts() {
    let config = r#"import { type RouteConfig, index, prefix, route } from "@react-router/dev/routes";
export default [
  index("routes/home.tsx"),
  route("about", "routes/about.tsx"),
  ...prefix("blog", [route(":slug", "routes/post.tsx")]),
] satisfies RouteConfig;"#;
    assert_eq!(
        parse_react_router_config(config),
        Some(ReactRouterConfig::Routes(strings(&["/", "/about", "/blog/[slug]"])))
    );
    assert_eq!(
        parse_react_router_config(r#"export default [layout("l.tsx", [prefix("a", [route(":id", "r.tsx")])])];"#),
        Some(ReactRouterConfig::Routes(strings(&["/a/[id]"])))
    );
    assert_eq!(
        parse_react_router_config(
            r#"export default [route("dashboard", "d.tsx", { id: "dash" }, [index("i.tsx"), route("settings/:tab?", "s.tsx")]), route("*", "404.tsx")];"#
        ),
        Some(ReactRouterConfig::Routes(strings(&["/dashboard", "/dashboard/settings/[[...tab]]", "/[...splat]"])))
    );
}

/// ts: parseReactRouterConfig: depth cap, flat routes and code it can't read
#[test]
fn parse_react_router_config_depth_cap_flat_routes_and_unreadable_code() {
    let nested = |levels: usize| {
        format!("export default [{}index(\"i.tsx\"){}];", "layout(\"l.tsx\", [".repeat(levels), "])".repeat(levels))
    };
    assert_eq!(parse_react_router_config(&nested(15)), Some(ReactRouterConfig::Routes(strings(&["/"]))));
    assert_eq!(parse_react_router_config(&nested(17)), None);
    assert_eq!(
        parse_react_router_config(
            "import { flatRoutes } from \"@react-router/fs-routes\";\nexport default flatRoutes() satisfies RouteConfig;"
        ),
        Some(ReactRouterConfig::Flat { mixed: false })
    );
    assert_eq!(
        parse_react_router_config(
            r#"export default [route("/", "home.tsx"), ...(await flatRoutes())] satisfies RouteConfig;"#
        ),
        Some(ReactRouterConfig::Flat { mixed: true })
    );
    assert_eq!(
        parse_react_router_config(
            r#"export default [...prefix("admin", [...(await flatRoutes())])] satisfies RouteConfig;"#
        ),
        Some(ReactRouterConfig::Flat { mixed: true })
    );
    assert_eq!(
        parse_react_router_config("export default [...(await flatRoutes())] satisfies RouteConfig;"),
        Some(ReactRouterConfig::Flat { mixed: false })
    );
    assert_eq!(
        parse_react_router_config(
            "export default pages.map((page) => route(page, `routes/${page}.tsx`)) satisfies RouteConfig;"
        ),
        None
    );
    assert_eq!(parse_react_router_config("const routes = [index('a.tsx')];\nexport default routes;"), None);
    assert_eq!(parse_react_router_config(r#"export default [route(name, "x.tsx")];"#), None);
}

/// ts: parseReactRouterConfig: code after the default export's literal makes it unreadable, so discovery falls back
#[test]
fn parse_react_router_config_trailing_code_rejected() {
    for config in [
        r#"export default [index("routes/home.tsx")].concat(adminRoutes) satisfies RouteConfig;"#,
        r#"export default [index("a.tsx")].map(wrap);"#,
        r#"export default [index("a.tsx")] satisfies RouteConfig ? x : y;"#,
        r#"export default [index("a.tsx")] + other;"#,
        "export default flatRoutes().concat(extraRoutes);",
        r#"export default flatRoutes({ rootDirectory: "pages" });"#,
        r#"export default [...(await flatRoutes({ rootDirectory: "pages" }))] satisfies RouteConfig;"#,
        r#"export default [route("/", "home.tsx"), ...flatRoutes({ ignoredRouteFiles: ["**/*.css"] })];"#,
    ] {
        assert_eq!(parse_react_router_config(config), None, "{config}");
    }
    assert_eq!(
        parse_react_router_config(r#"export default [index("a.tsx")] as RouteConfig"#),
        Some(ReactRouterConfig::Routes(strings(&["/"])))
    );
    assert_eq!(
        parse_react_router_config("export default [index(\"a.tsx\")] satisfies Route.Config[]\nexport const x = 1;"),
        Some(ReactRouterConfig::Routes(strings(&["/"])))
    );
    assert_eq!(
        parse_react_router_config("export default await flatRoutes() satisfies RouteConfig;"),
        Some(ReactRouterConfig::Flat { mixed: false })
    );
}

/// ts: mergeRouteList: / first, then static, then by depth and name
#[test]
fn merge_route_list_order() {
    let list = merge_route_list(&MergeRouteListInput {
        app_root: ".".to_owned(),
        framework: Some(FrameworkId::Next),
        discovered: Some(DiscoveredRoutes {
            patterns: strings(&["/blog/[slug]", "/about", "/", "/a/b"]),
            truncated: false,
        }),
        config: None,
    });
    assert_eq!(list.source, AppRouteListSource::Discovered);
    assert_eq!(list.framework, Some(FrameworkId::Next));
    let pairs: Vec<(&str, Option<&str>)> =
        list.routes.iter().map(|e| (e.route.as_str(), e.pattern.as_deref())).collect();
    assert_eq!(pairs, vec![("/", None), ("/about", None), ("/a/b", None), ("/blog/[slug]", Some("/blog/[slug]"))]);
}

/// ts: mergeRouteList: params fill a single-parameter pattern right after it
#[test]
fn merge_route_list_params_fill_single_param_pattern() {
    let mut params = HashMap::new();
    params.insert("/blog/[slug]".to_owned(), strings(&["hello-world"]));
    params.insert("/[org]/p/[id]".to_owned(), strings(&["x"]));
    let list = merge_route_list(&MergeRouteListInput {
        app_root: ".".to_owned(),
        framework: None,
        discovered: Some(DiscoveredRoutes { patterns: strings(&["/blog/[slug]", "/[org]/p/[id]"]), truncated: false }),
        config: Some(RouteListConfig { routes: None, params }),
    });
    assert_eq!(
        list.routes,
        vec![
            AppRouteEntry { route: "/".to_owned(), pattern: None, source: AppRouteEntrySource::Discovered },
            AppRouteEntry {
                route: "/blog/[slug]".to_owned(),
                pattern: Some("/blog/[slug]".to_owned()),
                source: AppRouteEntrySource::Discovered,
            },
            AppRouteEntry {
                route: "/blog/hello-world".to_owned(),
                pattern: Some("/blog/[slug]".to_owned()),
                source: AppRouteEntrySource::Config,
            },
            AppRouteEntry {
                route: "/[org]/p/[id]".to_owned(),
                pattern: Some("/[org]/p/[id]".to_owned()),
                source: AppRouteEntrySource::Discovered,
            },
        ]
    );
}

/// ts: mergeRouteList: config routes replace discovery
#[test]
fn merge_route_list_config_routes_replace_discovery() {
    let list = merge_route_list(&MergeRouteListInput {
        app_root: "web".to_owned(),
        framework: None,
        discovered: Some(DiscoveredRoutes { patterns: strings(&["/about"]), truncated: true }),
        config: Some(RouteListConfig { routes: Some(strings(&["/", "/pricing"])), params: HashMap::new() }),
    });
    assert_eq!(list.source, AppRouteListSource::Config);
    assert!(!list.truncated);
    let routes: Vec<&str> = list.routes.iter().map(|e| e.route.as_str()).collect();
    assert_eq!(routes, vec!["/", "/pricing"]);
}

/// ts: mergeRouteList: no convention and no config is the fallback /
#[test]
fn merge_route_list_no_convention_no_config_is_fallback_root() {
    let list = merge_route_list(&MergeRouteListInput {
        app_root: ".".to_owned(),
        framework: None,
        discovered: None,
        config: None,
    });
    assert_eq!(list.source, AppRouteListSource::Fallback);
    assert_eq!(list.routes.iter().map(|e| e.route.as_str()).collect::<Vec<_>>(), vec!["/"]);
    assert_eq!(list.framework, None);
}

/// ts: mergeRouteList caps the list at 200 entries
#[test]
fn merge_route_list_caps_at_200_entries() {
    let patterns: Vec<String> = (0..300).map(|i| format!("/p{i:03}")).collect();
    let list = merge_route_list(&MergeRouteListInput {
        app_root: ".".to_owned(),
        framework: None,
        discovered: Some(DiscoveredRoutes { patterns, truncated: false }),
        config: None,
    });
    assert_eq!(list.routes.len(), ROUTE_LIMITS.listed);
    assert!(list.truncated);
}
