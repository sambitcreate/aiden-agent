//! port-of: main/services/design-canvas/app-server/app-adopt-core.test.ts

use std::collections::{HashMap, HashSet};

use aiden_design_canvas::app_server_a::app_adopt_core::{
    ADOPT_LIMITS, AdoptDirection, AdoptOwners, AdoptOwnersInput, AdoptOwnersRefusal, AdoptRefusal, AdoptedBytesInput,
    AdoptedBytesRefusal, DirectionPathInput, adopt_owners, adopt_special_files_lost, adopted_bytes,
};
use aiden_design_canvas::app_server_a::app_page_files::RouteFileWalk;
use aiden_design_canvas::app_server_a::app_page_files_core::OwnerFile;
use aiden_design_canvas::app_server_a::app_routes_core::RouteConvention;

fn tanstack(path: &str) -> OwnerFile {
    OwnerFile { app_rel_path: path.to_owned(), convention: RouteConvention::Tanstack }
}

fn next_app(path: &str) -> OwnerFile {
    OwnerFile { app_rel_path: path.to_owned(), convention: RouteConvention::NextApp }
}

fn next_pages(path: &str) -> OwnerFile {
    OwnerFile { app_rel_path: path.to_owned(), convention: RouteConvention::NextPages }
}

fn dirs(pairs: &[(&str, u8)]) -> Vec<DirectionPathInput> {
    pairs.iter().map(|(p, n)| DirectionPathInput { path: (*p).to_owned(), n: *n }).collect()
}

fn walk_of(
    entries: &[(&str, Vec<OwnerFile>)],
    layouts: &[&str],
    truncated: bool,
    config_router: bool,
) -> RouteFileWalk {
    let mut files = HashMap::new();
    for (pat, owned) in entries {
        files.insert((*pat).to_owned(), owned.clone());
    }
    let layout_set: HashSet<String> = layouts.iter().map(|s| (*s).to_owned()).collect();
    RouteFileWalk::new(files, layout_set, Vec::new(), truncated, config_router)
}

/// ts: TanStack /pricing with pricing-v2.tsx and pricing-v3.tsx gives one owner each, under one convention
#[test]
fn tanstack_pricing_with_v2_and_v3_gives_one_owner_each_under_one_convention() {
    let walk = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")]),
            ("/pricing-v3", vec![tanstack("src/routes/pricing-v3.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let dp = dirs(&[("/pricing-v2", 2), ("/pricing-v3", 3)]);
    let owners = adopt_owners(
        Some(&walk),
        &AdoptOwnersInput {
            original_path: "/pricing",
            adopted_path: "/pricing-v3",
            direction_paths: &dp,
            case_insensitive: None,
        },
    )
    .unwrap();
    assert_eq!(
        owners,
        AdoptOwners {
            original: tanstack("src/routes/pricing.tsx"),
            adopted: AdoptDirection {
                path: "/pricing-v3".to_owned(),
                n: 3,
                owner: tanstack("src/routes/pricing-v3.tsx")
            },
            directions: vec![
                AdoptDirection { path: "/pricing-v3".to_owned(), n: 3, owner: tanstack("src/routes/pricing-v3.tsx") },
                AdoptDirection { path: "/pricing-v2".to_owned(), n: 2, owner: tanstack("src/routes/pricing-v2.tsx") },
            ],
        }
    );
}

/// ts: configRouter and truncated walks refuse config-router and truncated, before any owner lookup
#[test]
fn config_router_and_truncated_walks_refuse_before_any_owner_lookup() {
    let dp = dirs(&[("/pricing-v2", 2)]);
    let input = AdoptOwnersInput {
        original_path: "/pricing",
        adopted_path: "/pricing-v2",
        direction_paths: &dp,
        case_insensitive: None,
    };
    assert_eq!(
        adopt_owners(Some(&walk_of(&[], &[], false, true)), &input),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::ConfigRouter, at: None })
    );
    assert_eq!(
        adopt_owners(Some(&walk_of(&[], &[], true, false)), &input),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::Truncated, at: None })
    );
    assert_eq!(
        adopt_owners(Some(&walk_of(&[], &[], true, true)), &input),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::ConfigRouter, at: None })
    );
    assert_eq!(adopt_owners(None, &input), Err(AdoptOwnersRefusal { refused: AdoptRefusal::NoFile, at: None }));
}

/// ts: a direction page with two owner files refuses several-files; one served by a [slug] pattern refuses dynamic; a layout path refuses layout
#[test]
fn direction_page_refusals_several_files_dynamic_layout() {
    let dp = dirs(&[("/pricing-v2", 2), ("/pricing-v3", 3)]);
    let input = AdoptOwnersInput {
        original_path: "/pricing",
        adopted_path: "/pricing-v2",
        direction_paths: &dp,
        case_insensitive: None,
    };
    let w_sev = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")]),
            ("/pricing-v3", vec![tanstack("src/routes/pricing-v3.tsx"), tanstack("src/routes/pricing-v3.index.tsx")]),
        ],
        &[],
        false,
        false,
    );
    assert_eq!(
        adopt_owners(Some(&w_sev), &input),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::SeveralFiles, at: Some("/pricing-v3".to_owned()) })
    );

    let w_dyn = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")]),
            ("/[slug]", vec![tanstack("src/routes/$slug.tsx")]),
        ],
        &[],
        false,
        false,
    );
    assert_eq!(
        adopt_owners(Some(&w_dyn), &input),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::Dynamic, at: Some("/pricing-v3".to_owned()) })
    );

    let w_lay = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")]),
        ],
        &["/pricing-v3"],
        false,
        false,
    );
    assert_eq!(
        adopt_owners(Some(&w_lay), &input),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::Layout, at: Some("/pricing-v3".to_owned()) })
    );

    let dp_one = dirs(&[("/pricing-v2", 2)]);
    let w_orig_lay =
        walk_of(&[("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")])], &["/pricing"], false, false);
    assert_eq!(
        adopt_owners(
            Some(&w_orig_lay),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &dp_one,
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::Layout, at: Some("/pricing".to_owned()) })
    );
}

/// ts: a direction page with no owner refuses no-file, even when the adopted one has an owner
#[test]
fn a_direction_page_with_no_owner_refuses_no_file() {
    let walk = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let dp = dirs(&[("/pricing-v2", 2), ("/pricing-v4", 4)]);
    assert_eq!(
        adopt_owners(
            Some(&walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &dp,
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::NoFile, at: Some("/pricing-v4".to_owned()) })
    );
}

/// ts: Next app/pricing/page.tsx with a direction at pages/pricing-v2.tsx refuses convention
#[test]
fn next_app_with_direction_in_pages_refuses_convention() {
    let walk = walk_of(
        &[
            ("/pricing", vec![next_app("app/pricing/page.tsx")]),
            ("/pricing-v2", vec![next_pages("pages/pricing-v2.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let dp = dirs(&[("/pricing-v2", 2)]);
    assert_eq!(
        adopt_owners(
            Some(&walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &dp,
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::Convention, at: None })
    );
}

/// ts: a non-adopted direction in another convention doesn't refuse convention; the adopted one does
#[test]
fn a_non_adopted_direction_in_another_convention_does_not_refuse_convention() {
    let walk = walk_of(
        &[
            ("/pricing", vec![next_app("app/pricing/page.tsx")]),
            ("/pricing-v2", vec![next_app("app/pricing-v2/page.tsx")]),
            ("/pricing-v3", vec![next_pages("pages/pricing-v3.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let both = dirs(&[("/pricing-v2", 2), ("/pricing-v3", 3)]);
    let adopting_v2 = adopt_owners(
        Some(&walk),
        &AdoptOwnersInput {
            original_path: "/pricing",
            adopted_path: "/pricing-v2",
            direction_paths: &both,
            case_insensitive: None,
        },
    )
    .unwrap();
    assert_eq!(
        adopting_v2.directions.iter().map(|d| d.owner.clone()).collect::<Vec<_>>(),
        vec![next_app("app/pricing-v2/page.tsx"), next_pages("pages/pricing-v3.tsx")]
    );
    assert_eq!(
        adopt_owners(
            Some(&walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v3",
                direction_paths: &both,
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::Convention, at: None })
    );
}

/// ts: two directions, or a direction and the original, resolving to the same file (case-folded on macOS) refuse several-files
#[test]
fn duplicate_file_owners_refuse_several_files() {
    let same_as_orig = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let dp_one = dirs(&[("/pricing-v2", 2)]);
    assert_eq!(
        adopt_owners(
            Some(&same_as_orig),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &dp_one,
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::SeveralFiles, at: Some("/pricing-v2".to_owned()) })
    );

    let two_dirs = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")]),
            ("/pricing-v3", vec![tanstack("src/routes/pricing-v2.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let dp_two = dirs(&[("/pricing-v2", 2), ("/pricing-v3", 3)]);
    assert_eq!(
        adopt_owners(
            Some(&two_dirs),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &dp_two,
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::SeveralFiles, at: Some("/pricing-v3".to_owned()) })
    );

    let walk = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let dp_dup = dirs(&[("/pricing-v2", 2), ("/pricing-v2", 2)]);
    assert_eq!(
        adopt_owners(
            Some(&walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &dp_dup,
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::SeveralFiles, at: Some("/pricing-v2".to_owned()) })
    );
}

/// ts: with caseInsensitive true, Pricing-v2.tsx and pricing-v2.tsx collide; with false they don't
#[test]
fn case_insensitive_flag_controls_file_collision() {
    let walk = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")]),
            ("/Pricing-v2", vec![tanstack("src/routes/Pricing-v2.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let dp = dirs(&[("/pricing-v2", 2), ("/Pricing-v2", 2)]);
    assert_eq!(
        adopt_owners(
            Some(&walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &dp,
                case_insensitive: Some(true),
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::SeveralFiles, at: Some("/Pricing-v2".to_owned()) })
    );
    let sensitive = adopt_owners(
        Some(&walk),
        &AdoptOwnersInput {
            original_path: "/pricing",
            adopted_path: "/pricing-v2",
            direction_paths: &dp,
            case_insensitive: Some(false),
        },
    )
    .unwrap();
    assert_eq!(
        sensitive.directions.iter().map(|d| d.owner.app_rel_path.as_str()).collect::<Vec<_>>(),
        vec!["src/routes/pricing-v2.tsx", "src/routes/Pricing-v2.tsx"]
    );

    let orig_walk = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/PRICING.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let one = dirs(&[("/pricing-v2", 2)]);
    assert_eq!(
        adopt_owners(
            Some(&orig_walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &one,
                case_insensitive: Some(true),
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::SeveralFiles, at: Some("/pricing-v2".to_owned()) })
    );
    assert!(
        adopt_owners(
            Some(&orig_walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &one,
                case_insensitive: Some(false),
            },
        )
        .is_ok()
    );
}

/// ts: an adopted path outside the set's directions is not-direction, and more than the limit is too-many
#[test]
fn adopted_path_outside_directions_is_not_direction_and_over_limit_is_too_many() {
    let walk = walk_of(
        &[
            ("/pricing", vec![tanstack("src/routes/pricing.tsx")]),
            ("/pricing-v2", vec![tanstack("src/routes/pricing-v2.tsx")]),
        ],
        &[],
        false,
        false,
    );
    let one = dirs(&[("/pricing-v2", 2)]);
    assert_eq!(
        adopt_owners(
            Some(&walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v3",
                direction_paths: &one,
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::NotDirection, at: None })
    );
    assert_eq!(
        adopt_owners(
            Some(&walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &[],
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::NotDirection, at: None })
    );
    let many: Vec<DirectionPathInput> = (0..=ADOPT_LIMITS.directions)
        .map(|i| DirectionPathInput { path: format!("/pricing-v{}", i + 2), n: (i + 2) as u8 })
        .collect();
    assert_eq!(
        adopt_owners(
            Some(&walk),
            &AdoptOwnersInput {
                original_path: "/pricing",
                adopted_path: "/pricing-v2",
                direction_paths: &many,
                case_insensitive: None,
            },
        ),
        Err(AdoptOwnersRefusal { refused: AdoptRefusal::TooMany, at: None })
    );
}

/// ts: adoptedBytes rewrites createFileRoute('/pricing-v2') to createFileRoute('/pricing') and keeps every other byte
#[test]
fn adopted_bytes_rewrites_create_file_route_and_keeps_every_other_byte() {
    let head = "import { createFileRoute } from '@tanstack/react-router'\n\nexport const Route = createFileRoute(";
    let tail = ")({ component: Pricing })\n\nfunction Pricing() {\n  return <h1>Bolder pricing — v2</h1>\n}\n";
    let src = format!("{head}'/pricing-v2'{tail}");
    let out = adopted_bytes(&AdoptedBytesInput {
        original: &tanstack("src/routes/pricing.tsx"),
        direction: &tanstack("src/routes/pricing-v2.tsx"),
        bytes: src.as_bytes(),
        text: &src,
    })
    .unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), format!("{head}'/pricing'{tail}"));

    let dbl_src = format!("{head}\"/pricing-v2\"{tail}");
    let dbl_out = adopted_bytes(&AdoptedBytesInput {
        original: &tanstack("src/routes/pricing.tsx"),
        direction: &tanstack("src/routes/pricing-v2.tsx"),
        bytes: dbl_src.as_bytes(),
        text: &dbl_src,
    })
    .unwrap();
    assert_eq!(String::from_utf8(dbl_out).unwrap(), format!("{head}\"/pricing\"{tail}"));
}

/// ts: a direction that still says createFileRoute('/pricing') is taken unchanged; one that says '/blog' refuses route-literal
#[test]
fn direction_with_original_route_literal_is_unchanged_other_refuses() {
    let same = "export const Route = createFileRoute('/pricing')({ component: P })\nfunction P() { return null }\n";
    let kept = adopted_bytes(&AdoptedBytesInput {
        original: &tanstack("src/routes/pricing.tsx"),
        direction: &tanstack("src/routes/pricing-v2.tsx"),
        bytes: same.as_bytes(),
        text: same,
    })
    .unwrap();
    assert_eq!(kept, same.as_bytes());

    let other = same.replace("/pricing", "/blog");
    assert_eq!(
        adopted_bytes(&AdoptedBytesInput {
            original: &tanstack("src/routes/pricing.tsx"),
            direction: &tanstack("src/routes/pricing-v2.tsx"),
            bytes: other.as_bytes(),
            text: &other,
        }),
        Err(AdoptedBytesRefusal::RouteLiteral)
    );
    assert_eq!(
        adopted_bytes(&AdoptedBytesInput {
            original: &tanstack("routes/pricing.tsx"),
            direction: &tanstack("src/routes/pricing-v2.tsx"),
            bytes: same.as_bytes(),
            text: same,
        }),
        Err(AdoptedBytesRefusal::RouteLiteral)
    );
}

/// ts: a direction in app/pricing-v2/ importing ./Cards refuses relative-imports; the same import from a flat sibling file is fine
#[test]
fn relative_imports_in_moved_folder_refuse_flat_sibling_fine() {
    let source = "import { Cards } from \"./Cards\";\nexport default function Pricing() { return <Cards />; }\n";
    assert_eq!(
        adopted_bytes(&AdoptedBytesInput {
            original: &next_app("app/pricing/page.tsx"),
            direction: &next_app("app/pricing-v2/page.tsx"),
            bytes: source.as_bytes(),
            text: source,
        }),
        Err(AdoptedBytesRefusal::RelativeImports)
    );
    let flat = adopted_bytes(&AdoptedBytesInput {
        original: &OwnerFile {
            app_rel_path: "app/routes/pricing.tsx".to_owned(),
            convention: RouteConvention::ReactRouterFlat,
        },
        direction: &OwnerFile {
            app_rel_path: "app/routes/pricing-v2.tsx".to_owned(),
            convention: RouteConvention::ReactRouterFlat,
        },
        bytes: source.as_bytes(),
        text: source,
    })
    .unwrap();
    assert_eq!(flat, source.as_bytes());

    let pkg =
        "import { Cards } from \"@/components/Cards\";\nexport default function Pricing() { return <Cards />; }\n";
    assert!(
        adopted_bytes(&AdoptedBytesInput {
            original: &next_app("app/pricing/page.tsx"),
            direction: &next_app("app/pricing-v2/page.tsx"),
            bytes: pkg.as_bytes(),
            text: pkg,
        })
        .is_ok()
    );
}

/// ts: a file with no route call is taken as is, even when it doesn't tokenize
#[test]
fn file_with_no_route_call_is_taken_as_is_even_when_unparseable() {
    let source = "export default function Pricing() {\n  return <p>Don't pay yet</p>\n}\n";
    let result = adopted_bytes(&AdoptedBytesInput {
        original: &tanstack("src/routes/pricing.tsx"),
        direction: &tanstack("src/routes/pricing-v2.tsx"),
        bytes: source.as_bytes(),
        text: source,
    })
    .unwrap();
    assert_eq!(result, source.as_bytes());
}

/// ts: adoptSpecialFilesLost: app/pricing-v2/layout.tsx beside the direction is lost; in the original's own folder nothing is; other conventions never
#[test]
fn adopt_special_files_lost_behaviour() {
    let original = next_app("app/pricing/page.tsx");
    let direction = next_app("app/pricing-v2/page.tsx");
    assert!(adopt_special_files_lost(&original, &direction, &["page.tsx".to_owned(), "layout.tsx".to_owned()]));
    for special in ["template.tsx", "loading.jsx", "error.js", "not-found.mdx"] {
        assert!(
            adopt_special_files_lost(&original, &direction, &["page.tsx".to_owned(), special.to_owned()]),
            "{special}"
        );
    }
    assert!(!adopt_special_files_lost(&original, &direction, &["page.tsx".to_owned(), "PriceCard.tsx".to_owned()]));
    assert!(!adopt_special_files_lost(&original, &direction, &["page.tsx".to_owned(), "layout.css".to_owned()]));
    assert!(!adopt_special_files_lost(
        &next_app("app/pricing/page.tsx"),
        &next_app("app/pricing/page.tsx"),
        &["page.tsx".to_owned(), "layout.tsx".to_owned()]
    ));
    assert!(adopt_special_files_lost(
        &next_app("app/page.tsx"),
        &next_app("app/index-v2/page.tsx"),
        &["page.tsx".to_owned(), "layout.tsx".to_owned()]
    ));
    assert!(!adopt_special_files_lost(
        &tanstack("src/routes/pricing.tsx"),
        &tanstack("src/routes/pricing-v2/index.tsx"),
        &["index.tsx".to_owned(), "layout.tsx".to_owned()]
    ));
    assert!(!adopt_special_files_lost(
        &next_pages("pages/pricing.tsx"),
        &next_pages("pages/pricing-v2/index.tsx"),
        &["layout.tsx".to_owned()]
    ));
}
