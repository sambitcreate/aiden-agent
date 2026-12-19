//! port-of: main/services/design-canvas/app-server/app-page-files-core.test.ts

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use aiden_design_canvas::app_server_a::app_page_files_core::{
    AppPageRefusal, ImportSourceKind, OwnerFile, OwnerLookup, OwnerWalkView, RewriteLiteralResult,
    VariantPathCandidate, owner_of, page_path, relative_imports_moved, rewrite_tanstack_literal, special_files_lost,
    tanstack_route_id, variant_base, variant_path_candidates, workspace_rel_path,
};
use aiden_design_canvas::app_server_a::app_routes_core::{
    RouteConvention, TsToken, TsTokenKind, route_from_file, scan_ts_tokens,
};

fn owner(path: &str, convention: RouteConvention) -> OwnerFile {
    OwnerFile { app_rel_path: path.to_owned(), convention }
}

fn accepted(own: &OwnerFile, n: u8, wanted: &str) -> Option<VariantPathCandidate> {
    variant_path_candidates(own, n)
        .into_iter()
        .find(|c| route_from_file(own.convention, &c.app_rel_path).as_deref() == Some(wanted))
}

/// ts: workspace paths
#[test]
fn workspace_paths() {
    assert_eq!(workspace_rel_path(".", "src/routes/a.tsx"), "src/routes/a.tsx");
    assert_eq!(workspace_rel_path("apps/web", "src/routes/a.tsx"), "apps/web/src/routes/a.tsx");
}

/// ts: page paths
#[test]
fn page_paths() {
    assert_eq!(page_path("/pricing/"), ("/pricing".to_owned(), String::new()));
    assert_eq!(page_path("/pricing?tab=a"), ("/pricing".to_owned(), "?tab=a".to_owned()));
    assert_eq!(page_path("/pricing/?tab=a"), ("/pricing".to_owned(), "?tab=a".to_owned()));
    assert_eq!(page_path("/"), ("/".to_owned(), String::new()));
    assert_eq!(page_path("/?plan=pro"), ("/".to_owned(), "?plan=pro".to_owned()));
    assert_eq!(page_path("/docs#intro"), ("/docs".to_owned(), "#intro".to_owned()));
}

/// ts: variant bases
#[test]
fn variant_bases() {
    assert_eq!(variant_base("/pricing-v2"), "/pricing");
    assert_eq!(variant_base("/pricing-v9"), "/pricing");
    assert_eq!(variant_base("/"), "/index");
    assert_eq!(variant_base("/index-v3"), "/index");
    assert_eq!(variant_base("/pricing-v10"), "/pricing-v10");
    assert_eq!(variant_base("/pricing"), "/pricing");
    assert_eq!(variant_base("/blog/post-v2"), "/blog/post");
    assert_eq!(variant_base("/v2-pricing"), "/v2-pricing");
}

/// ts: candidate paths per framework
#[test]
fn candidate_paths_per_framework() {
    let rows: Vec<(OwnerFile, u8, &str, VariantPathCandidate)> = vec![
        (
            owner("app/pricing/page.tsx", RouteConvention::NextApp),
            2,
            "/pricing-v2",
            VariantPathCandidate {
                app_rel_path: "app/pricing-v2/page.tsx".to_owned(),
                new_folder: Some("app/pricing-v2".to_owned()),
            },
        ),
        (
            owner("app/page.tsx", RouteConvention::NextApp),
            2,
            "/index-v2",
            VariantPathCandidate {
                app_rel_path: "app/index-v2/page.tsx".to_owned(),
                new_folder: Some("app/index-v2".to_owned()),
            },
        ),
        (
            owner("src/app/(shop)/cart/page.tsx", RouteConvention::NextApp),
            4,
            "/cart-v4",
            VariantPathCandidate {
                app_rel_path: "src/app/(shop)/cart-v4/page.tsx".to_owned(),
                new_folder: Some("src/app/(shop)/cart-v4".to_owned()),
            },
        ),
        (
            owner("pages/pricing.tsx", RouteConvention::NextPages),
            2,
            "/pricing-v2",
            VariantPathCandidate { app_rel_path: "pages/pricing-v2.tsx".to_owned(), new_folder: None },
        ),
        (
            owner("pages/pricing-v2.tsx", RouteConvention::NextPages),
            3,
            "/pricing-v3",
            VariantPathCandidate { app_rel_path: "pages/pricing-v3.tsx".to_owned(), new_folder: None },
        ),
        (
            owner("pages/blog/index.tsx", RouteConvention::NextPages),
            2,
            "/blog-v2",
            VariantPathCandidate {
                app_rel_path: "pages/blog-v2/index.tsx".to_owned(),
                new_folder: Some("pages/blog-v2".to_owned()),
            },
        ),
        (
            owner("src/routes/pricing.tsx", RouteConvention::Tanstack),
            2,
            "/pricing-v2",
            VariantPathCandidate { app_rel_path: "src/routes/pricing-v2.tsx".to_owned(), new_folder: None },
        ),
        (
            owner("src/routes/blog.index.tsx", RouteConvention::Tanstack),
            2,
            "/blog-v2",
            VariantPathCandidate { app_rel_path: "src/routes/blog-v2.index.tsx".to_owned(), new_folder: None },
        ),
        (
            owner("src/routes/pricing/route.tsx", RouteConvention::Tanstack),
            2,
            "/pricing-v2",
            VariantPathCandidate {
                app_rel_path: "src/routes/pricing-v2/route.tsx".to_owned(),
                new_folder: Some("src/routes/pricing-v2".to_owned()),
            },
        ),
        (
            owner("src/routes/about.lazy.tsx", RouteConvention::Tanstack),
            2,
            "/about-v2",
            VariantPathCandidate { app_rel_path: "src/routes/about-v2.lazy.tsx".to_owned(), new_folder: None },
        ),
        (
            owner("src/routes/index.tsx", RouteConvention::Tanstack),
            2,
            "/index-v2",
            VariantPathCandidate { app_rel_path: "src/routes/index-v2.tsx".to_owned(), new_folder: None },
        ),
        (
            owner("app/routes/pricing.tsx", RouteConvention::ReactRouterFlat),
            2,
            "/pricing-v2",
            VariantPathCandidate { app_rel_path: "app/routes/pricing-v2.tsx".to_owned(), new_folder: None },
        ),
        (
            owner("app/routes/blog._index.tsx", RouteConvention::ReactRouterFlat),
            2,
            "/blog-v2",
            VariantPathCandidate { app_rel_path: "app/routes/blog-v2._index.tsx".to_owned(), new_folder: None },
        ),
        (
            owner("app/routes/_index.tsx", RouteConvention::ReactRouterFlat),
            2,
            "/index-v2",
            VariantPathCandidate { app_rel_path: "app/routes/index-v2.tsx".to_owned(), new_folder: None },
        ),
        (
            owner("src/pages/index.astro", RouteConvention::Astro),
            2,
            "/index-v2",
            VariantPathCandidate { app_rel_path: "src/pages/index-v2.astro".to_owned(), new_folder: None },
        ),
        (
            owner("src/pages/about.md", RouteConvention::Astro),
            5,
            "/about-v5",
            VariantPathCandidate { app_rel_path: "src/pages/about-v5.md".to_owned(), new_folder: None },
        ),
    ];
    for (own, n, wanted, expected) in rows {
        let found = accepted(&own, n, wanted);
        assert_eq!(found.as_ref(), Some(&expected), "{} -> {wanted}", own.app_rel_path);
        assert_eq!(route_from_file(own.convention, &found.unwrap().app_rel_path).as_deref(), Some(wanted));
    }
}

/// ts: owners
#[test]
fn owners() {
    let mut files = HashMap::new();
    files.insert("/pricing".to_owned(), vec![owner("src/routes/pricing.tsx", RouteConvention::Tanstack)]);
    files.insert("/posts".to_owned(), vec![owner("src/routes/posts.index.tsx", RouteConvention::Tanstack)]);
    files.insert("/blog/[slug]".to_owned(), vec![owner("src/routes/blog.$slug.tsx", RouteConvention::Tanstack)]);
    files.insert("/docs/[...rest]".to_owned(), vec![owner("src/routes/docs.$.tsx", RouteConvention::Tanstack)]);
    files.insert(
        "/about".to_owned(),
        vec![
            owner("pages/about.tsx", RouteConvention::NextPages),
            owner("pages/about/index.tsx", RouteConvention::NextPages),
        ],
    );
    let layouts: HashSet<String> = ["/blog", "/posts"].into_iter().map(str::to_owned).collect();
    let walk = OwnerWalkView { files: &files, layouts: &layouts };

    assert_eq!(
        owner_of("/pricing", &walk),
        OwnerLookup::Owner(owner("src/routes/pricing.tsx", RouteConvention::Tanstack))
    );
    assert_eq!(
        owner_of("/posts", &walk),
        OwnerLookup::Owner(owner("src/routes/posts.index.tsx", RouteConvention::Tanstack))
    );
    assert_eq!(owner_of("/blog/hello", &walk), OwnerLookup::Refused(AppPageRefusal::Dynamic));
    assert_eq!(owner_of("/docs/a/b", &walk), OwnerLookup::Refused(AppPageRefusal::Dynamic));
    assert_eq!(owner_of("/blog", &walk), OwnerLookup::Refused(AppPageRefusal::Layout));
    assert_eq!(owner_of("/about", &walk), OwnerLookup::Refused(AppPageRefusal::SeveralFiles));
    assert_eq!(owner_of("/contact", &walk), OwnerLookup::Refused(AppPageRefusal::NoFile));
    assert_eq!(owner_of("/docs", &walk), OwnerLookup::Refused(AppPageRefusal::NoFile));

    let mut opt_files = HashMap::new();
    opt_files
        .insert("/shop/[[...all]]".to_owned(), vec![owner("app/shop/[[...all]]/page.tsx", RouteConvention::NextApp)]);
    let empty_layouts = HashSet::new();
    let opt_walk = OwnerWalkView { files: &opt_files, layouts: &empty_layouts };
    assert_eq!(owner_of("/shop", &opt_walk), OwnerLookup::Refused(AppPageRefusal::Dynamic));
}

/// ts: special files are lost only by a sibling folder copy
#[test]
fn special_files_are_lost_only_by_a_sibling_folder_copy() {
    let pricing = owner("app/pricing/page.tsx", RouteConvention::NextApp);
    assert!(special_files_lost(&pricing, Some("app/pricing-v2"), &["page.tsx".to_owned(), "layout.tsx".to_owned()]));
    for special in ["template.tsx", "loading.js", "error.tsx", "not-found.jsx"] {
        assert!(
            special_files_lost(&pricing, Some("app/pricing-v2"), &["page.tsx".to_owned(), special.to_owned()]),
            "{special}"
        );
    }
    assert!(!special_files_lost(
        &pricing,
        Some("app/pricing-v2"),
        &["page.tsx".to_owned(), "PriceCard.tsx".to_owned(), "layout.css".to_owned()]
    ));
    let root = owner("app/page.tsx", RouteConvention::NextApp);
    assert!(!special_files_lost(&root, Some("app/index-v2"), &["page.tsx".to_owned(), "layout.tsx".to_owned()]));
    assert!(!special_files_lost(
        &owner("pages/pricing.tsx", RouteConvention::NextPages),
        None,
        &["layout.tsx".to_owned()]
    ));
    assert!(!special_files_lost(
        &owner("src/routes/pricing/route.tsx", RouteConvention::Tanstack),
        Some("src/routes/pricing-v2"),
        &["layout.tsx".to_owned()]
    ));
}

/// ts: relative imports
#[test]
fn relative_imports() {
    assert!(!relative_imports_moved("import x from \"./x", "src/routes", "src/routes", ImportSourceKind::Ts));
    let sibling = |s: &str| relative_imports_moved(s, "app/pricing", "app/pricing-v2", ImportSourceKind::Ts);
    assert!(!sibling("import { cn } from \"../lib/x\";\n"));
    assert!(sibling("import Hero from \"./Hero\";\n"));
    assert!(sibling("import \"./pricing.css\";\n"));
    assert!(relative_imports_moved("import x from \"../x\";\n", "app", "app/index-v2", ImportSourceKind::Ts));
    assert!(sibling("const x = require(\"./x\");\n"));
    assert!(sibling("const m = await import(\"./m\");\n"));
    assert!(sibling("export { a } from \"./a\";\n"));
    assert!(sibling("export * from \"./b\";\n"));
    assert!(sibling("import type { T } from \"./types\";\n"));
    assert!(!sibling("import React from \"react\";\nimport x from \"@/x\";\nimport y from \"~/y\";\n"));
    assert!(!sibling("// import \"./x\";\n/* require(\"./y\") */\nconst label = \"./not-an-import\";\n"));
    assert!(sibling("const a = `x ${"));

    let astro = |s: &str| relative_imports_moved(s, "src/pages/blog", "src/pages/blog-v2", ImportSourceKind::Astro);
    assert!(!astro("---\nimport Layout from \"../../layouts/Base.astro\";\n---\n<h1>It's here</h1>\n"));
    assert!(astro("---\nimport Hero from \"./Hero.astro\";\n---\n<Hero />\n"));
    assert!(!astro("<h1>No frontmatter</h1>\n"));
}

/// ts: TanStack route ids
#[test]
fn tanstack_route_ids() {
    assert_eq!(tanstack_route_id("src/routes/pricing.tsx").as_deref(), Some("/pricing"));
    assert_eq!(tanstack_route_id("src/routes/blog.index.tsx").as_deref(), Some("/blog/"));
    assert_eq!(tanstack_route_id("src/routes/blog/index.tsx").as_deref(), Some("/blog/"));
    assert_eq!(tanstack_route_id("src/routes/index.tsx").as_deref(), Some("/"));
    assert_eq!(tanstack_route_id("src/routes/pricing/route.tsx").as_deref(), Some("/pricing"));
    assert_eq!(tanstack_route_id("src/routes/posts.$postId.tsx").as_deref(), Some("/posts/$postId"));
    assert_eq!(tanstack_route_id("src/routes/about.lazy.tsx").as_deref(), Some("/about"));
    assert_eq!(tanstack_route_id("src/routes/_auth.dashboard.tsx").as_deref(), Some("/_auth/dashboard"));
    assert_eq!(tanstack_route_id("src/routes/pricing-v2.tsx").as_deref(), Some("/pricing-v2"));
    assert_eq!(tanstack_route_id("src/routes/blog-v2.index.tsx").as_deref(), Some("/blog-v2/"));
    assert_eq!(tanstack_route_id("src/routes/index-v2.tsx").as_deref(), Some("/index-v2"));
    assert_eq!(tanstack_route_id("app/routes/pricing.tsx"), None);
}

/// ts: the TanStack literal is rewritten at its call site, or refused
#[test]
fn tanstack_literal_rewritten_at_call_site_or_refused() {
    let pricing = [
        r#"import { createFileRoute, Link } from "@tanstack/react-router""#,
        "",
        "export const Route = createFileRoute('/pricing')({ component: Pricing })",
        "",
        "function Pricing() {",
        r#"  return <Link to="/pricing">Pricing</Link>"#,
        "}",
        "",
    ]
    .join("\n");
    let pricing_copy = pricing.replace("createFileRoute('/pricing')", "createFileRoute('/pricing-v2')");
    assert_eq!(
        rewrite_tanstack_literal(pricing.as_bytes(), "/pricing", "/pricing-v2"),
        RewriteLiteralResult::Bytes(pricing_copy.into_bytes())
    );

    let about = "import { createLazyFileRoute } from \"@tanstack/react-router\"\n\nexport const Route = createLazyFileRoute(\"/about\")({\n  component: About,\n})\n";
    let about_copy = about.replace("\"/about\"", "\"/about-v2\"");
    assert_eq!(
        rewrite_tanstack_literal(about.as_bytes(), "/about", "/about-v2"),
        RewriteLiteralResult::Bytes(about_copy.into_bytes())
    );

    let blog = "export const Route = createFileRoute('/blog/')({ component: Blog })\n";
    assert_eq!(
        rewrite_tanstack_literal(blog.as_bytes(), "/blog/", "/blog-v2/"),
        RewriteLiteralResult::Bytes(
            b"export const Route = createFileRoute('/blog-v2/')({ component: Blog })\n".to_vec()
        )
    );

    let member =
        "export const Route = createFileRoute('/pricing')({})\nconst other = api.createFileRoute('/pricing')\n";
    assert_eq!(
        rewrite_tanstack_literal(member.as_bytes(), "/pricing", "/pricing-v2"),
        RewriteLiteralResult::Bytes(
            b"export const Route = createFileRoute('/pricing-v2')({})\nconst other = api.createFileRoute('/pricing')\n"
                .to_vec()
        )
    );

    let mut bom = vec![0xef, 0xbb, 0xbf];
    bom.extend_from_slice(b"export const Route = createFileRoute('/pricing')({})\n");
    let mut bom_copy = vec![0xef, 0xbb, 0xbf];
    bom_copy.extend_from_slice(b"export const Route = createFileRoute('/pricing-v2')({})\n");
    assert_eq!(rewrite_tanstack_literal(&bom, "/pricing", "/pricing-v2"), RewriteLiteralResult::Bytes(bom_copy));

    let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../main/services/design-canvas/app-server/fixtures/tanstack-route.tsx");
    let doc = std::fs::read(&fixture_path).unwrap();
    let doc_text = String::from_utf8(doc.clone()).unwrap();
    let doc_copy = doc_text.replace("createFileRoute('/posts')(", "createFileRoute('/posts-v2')(").into_bytes();
    assert_ne!(doc_copy, doc);
    assert_eq!(rewrite_tanstack_literal(&doc, "/posts", "/posts-v2"), RewriteLiteralResult::Bytes(doc_copy));

    for plain in [
        "export default function Pricing() {\n  return <h1>Pricing</h1>\n}\n",
        "export default function Pricing() {\n  return <p>We're hiring</p>\n}\n",
        "import { createFileRoute } from \"@tanstack/react-router\"\nexport default function Pricing() {}\n",
    ] {
        assert_eq!(
            rewrite_tanstack_literal(plain.as_bytes(), "/pricing", "/pricing-v2"),
            RewriteLiteralResult::Bytes(plain.as_bytes().to_vec())
        );
    }

    let mut invalid_utf8 = b"export const Route = createFileRoute('/pricing')({}) // ".to_vec();
    invalid_utf8.extend_from_slice(&[0xff, 0xfe, 0x0a]);
    let refused_cases: Vec<(&str, Vec<u8>)> = vec![
        ("two call sites", b"export const Route = createFileRoute('/pricing')({})\nexport const Other = createFileRoute('/pricing')({})\n".to_vec()),
        ("an aliased import", b"import { createFileRoute as route } from '@tanstack/react-router'\nexport const Route = route('/pricing')({})\n".to_vec()),
        ("an aliased lazy import", b"import { createLazyFileRoute as lazy } from '@tanstack/react-router'\nexport const Route = createLazyFileRoute('/pricing')({})\n".to_vec()),
        ("a namespace import", b"import * as Router from '@tanstack/react-router'\nexport const Route = Router.createFileRoute('/pricing')({})\n".to_vec()),
        ("a template literal", b"export const Route = createFileRoute(`/pricing`)({})\n".to_vec()),
        ("a non-string argument", b"const path = '/pricing'\nexport const Route = createFileRoute(path)({})\n".to_vec()),
        ("no argument", b"export const Route = createFileRoute()({})\n".to_vec()),
        ("a joined string", b"export const Route = createFileRoute('/pricing' + '')({})\n".to_vec()),
        ("an escaped literal", b"export const Route = createFileRoute('\\/pricing')({})\n".to_vec()),
        ("a different path", b"export const Route = createFileRoute('/other')({})\n".to_vec()),
        ("text that doesn't scan", b"export const Route = createFileRoute('/pricing')({})\nconst open = 'never closed\n".to_vec()),
        ("invalid UTF-8", invalid_utf8),
    ];
    for (label, bytes) in refused_cases {
        assert_eq!(
            rewrite_tanstack_literal(&bytes, "/pricing", "/pricing-v2"),
            RewriteLiteralResult::Refused,
            "{label}"
        );
    }
}

/// ts: scanTsTokens offsets don't change the default output
#[test]
fn scan_ts_tokens_offsets_do_not_change_default_output() {
    let text = "export const Route = createFileRoute('/a')({ x: \"b\\\"c\" }) // 'skipped'";
    let today = vec![
        TsToken { kind: TsTokenKind::Id, value: "export".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Id, value: "const".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Id, value: "Route".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Punct, value: "=".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Id, value: "createFileRoute".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Punct, value: "(".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Str, value: "/a".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Punct, value: ")".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Punct, value: "(".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Punct, value: "{".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Id, value: "x".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Punct, value: ":".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Str, value: "b\"c".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Punct, value: "}".to_owned(), start: None, end: None },
        TsToken { kind: TsTokenKind::Punct, value: ")".to_owned(), start: None, end: None },
    ];
    assert_eq!(scan_ts_tokens(text, None, false), Some(today.clone()));
    let with_offsets = scan_ts_tokens(text, None, true).unwrap();
    let raw_strings: Vec<&str> = with_offsets
        .iter()
        .filter(|t| t.kind == TsTokenKind::Str)
        .map(|t| &text[t.start.unwrap()..t.end.unwrap()])
        .collect();
    assert_eq!(raw_strings, vec!["'/a'", r#""b\"c""#]);
    let stripped: Vec<TsToken> =
        with_offsets.into_iter().map(|t| TsToken { kind: t.kind, value: t.value, start: None, end: None }).collect();
    assert_eq!(stripped, today);
    assert_eq!(scan_ts_tokens("'open", None, true), None);
}
