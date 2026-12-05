//! port-of: renderer/shared/studio-routes.test.ts

use aiden_keymap::{StudioFeature, is_studio_path, studio_feature_for_path};

/// ts: studio routes match their root and nested paths only, and the retired Design Studio path is not one
#[test]
fn studio_routes_match_root_and_nested() {
    assert_eq!(studio_feature_for_path("/images"), Some(StudioFeature::CreateImages));
    assert_eq!(studio_feature_for_path("/images/workflow-1"), Some(StudioFeature::CreateImages));
    for pathname in
        ["/", "/design", "/design/project-1", "/designs", "/imagesx", "/chat/design", "/settings", "/bots/images"]
    {
        assert_eq!(studio_feature_for_path(pathname), None, "{pathname}");
        assert!(!is_studio_path(pathname), "{pathname}");
    }
}
