//! port-of: renderer/shared/design-canvas/app-routes.test.ts

use std::collections::HashMap;

use aiden_design_core::app_routes::{
    RouteParam, fill_route, is_concrete_route, is_param_value, is_route_pattern, pattern_params,
};
use url::Url;

fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

/// ts: a pattern is a route only once every bracket is filled
#[test]
fn a_pattern_is_a_route_only_once_every_bracket_is_filled() {
    assert!(!is_concrete_route("/blog/[slug]"));
    assert!(is_concrete_route("/blog/x"));
    assert!(is_concrete_route("/checkout?step=2"));
    assert!(!is_concrete_route("//x"));
}

/// ts: a concrete route has no dot or empty segments, which would name another page's URL
#[test]
fn a_concrete_route_has_no_dot_or_empty_segments() {
    for route in ["/a/../b", "/..", "/.", "/a/./b", "/a//b", "/../?x=1"] {
        assert!(!is_concrete_route(route), "{route}");
    }
    for route in ["/pricing/", "/v1.2/notes", "/files?path=../x", "/a?b=//c"] {
        assert!(is_concrete_route(route), "{route}");
    }
}

/// ts: a percent-encoded dot segment is a dot segment: the URL parser resolves it to another page
#[test]
fn a_percent_encoded_dot_segment_is_a_dot_segment() {
    let base = Url::parse("http://x.invalid").unwrap();
    for route in ["/a/%2e%2e/admin", "/a/%2E%2e/admin", "/%2e/x", "/a/.%2E/b", "/a/%2e./b", "/a/%2E"] {
        assert!(!is_concrete_route(route), "{route}");
        let parsed = base.join(route).unwrap();
        assert_ne!(parsed.path(), route.split('?').next().unwrap(), "{route}");
    }
    for route in ["/v%2e1", "/%2e%2e%2e", "/caf\u{00e9}"] {
        assert!(is_concrete_route(route), "{route}");
    }
    assert!(!is_route_pattern("/a/%2e%2e/[id]"));
}

/// ts: pattern shapes: whole-segment brackets only, rooted, no empty segments
#[test]
fn pattern_shapes_whole_segment_brackets_only_rooted_no_empty_segments() {
    assert!(is_route_pattern("/"));
    assert!(is_route_pattern("/blog/[slug]"));
    assert!(is_route_pattern("/docs/[...rest]"));
    assert!(is_route_pattern("/shop/[[...all]]"));
    assert!(!is_route_pattern("/a/[b"));
    assert!(!is_route_pattern("//x"));
    assert!(!is_route_pattern("blog/[slug]"));
    assert!(!is_route_pattern("/a//b"));
    assert!(!is_route_pattern("/a/[b]c"));
    assert!(!is_route_pattern("/a/[]"));
    assert!(!is_route_pattern("/a/../b"));
    assert!(!is_route_pattern("/a?x=[y]"));
}

/// ts: patternParams names each parameter and its kind
#[test]
fn pattern_params_names_each_parameter_and_its_kind() {
    assert_eq!(
        pattern_params("/[org]/p/[id]"),
        vec![
            RouteParam { name: "org".to_owned(), catch_all: false, optional: false },
            RouteParam { name: "id".to_owned(), catch_all: false, optional: false },
        ]
    );
    assert_eq!(
        pattern_params("/docs/[...rest]"),
        vec![RouteParam { name: "rest".to_owned(), catch_all: true, optional: false }]
    );
    assert_eq!(
        pattern_params("/shop/[[...all]]"),
        vec![RouteParam { name: "all".to_owned(), catch_all: true, optional: true }]
    );
    assert!(pattern_params("/about").is_empty());
}

/// ts: fillRoute percent-encodes one segment and refuses unsafe values
#[test]
fn fill_route_percent_encodes_one_segment_and_refuses_unsafe_values() {
    assert_eq!(fill_route("/blog/[slug]", &map(&[("slug", "a b")])).as_deref(), Some("/blog/a%20b"));
    assert_eq!(fill_route("/blog/[slug]", &map(&[("slug", "hello-world")])).as_deref(), Some("/blog/hello-world"));
    for slug in ["a/b", ".", "..", "", "a\u{200b}b", "a\u{202e}b"] {
        assert_eq!(fill_route("/blog/[slug]", &map(&[("slug", slug)])), None, "{slug:?}");
    }
    assert_eq!(fill_route("/blog/[slug]", &map(&[])), None);
}

/// ts: fillRoute joins a catch-all's segments and drops an empty optional one
#[test]
fn fill_route_joins_catch_all_segments_and_drops_empty_optional() {
    assert_eq!(fill_route("/docs/[...rest]", &map(&[("rest", "a/b")])).as_deref(), Some("/docs/a/b"));
    assert_eq!(fill_route("/docs/[...rest]", &map(&[("rest", "a//b")])), None);
    assert_eq!(fill_route("/docs/[...rest]", &map(&[("rest", "a/../b")])), None);
    assert_eq!(fill_route("/docs/[...rest]", &map(&[("rest", "")])), None);
    assert_eq!(fill_route("/shop/[[...all]]", &map(&[])).as_deref(), Some("/shop"));
    assert_eq!(fill_route("/shop/[[...all]]", &map(&[("all", "")])).as_deref(), Some("/shop"));
    assert_eq!(fill_route("/[[...all]]", &map(&[])).as_deref(), Some("/"));
    assert_eq!(fill_route("/shop/[[...all]]", &map(&[("all", "x/y")])).as_deref(), Some("/shop/x/y"));
}

/// ts: fillRoute fills several parameters
#[test]
fn fill_route_fills_several_parameters() {
    assert_eq!(fill_route("/[org]/p/[id]", &map(&[("org", "o"), ("id", "1")])).as_deref(), Some("/o/p/1"));
    assert_eq!(fill_route("/[org]/p/[id]", &map(&[("org", "o")])), None);
}

/// ts: isParamValue: segment rules, with / only inside a catch-all
#[test]
fn is_param_value_segment_rules_with_slash_only_inside_catch_all() {
    assert!(is_param_value("hello", false));
    assert!(!is_param_value("a/b", false));
    assert!(is_param_value("a/b", true));
    assert!(is_param_value(&"x".repeat(200), false));
    assert!(!is_param_value(&"x".repeat(201), false));
    assert!(!is_param_value("a/./b", true));
    assert!(!is_param_value("tab\tx", false));
}
