//! Studio routes (TS `renderer/shared/studio-routes.ts`). Lives here because a studio feature is
//! a [`crate::CommandCapability`]; `aiden-shell-core` re-exports it for routing.

/// TS `StudioFeature`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StudioFeature {
    /// `createImages`.
    CreateImages,
}

impl StudioFeature {
    /// The TS string id.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CreateImages => "createImages",
        }
    }

    /// TS `STUDIO_ROUTE_ROOTS[feature]`.
    #[must_use]
    pub const fn route_root(self) -> &'static str {
        match self {
            Self::CreateImages => "/images",
        }
    }
}

const FEATURES: [StudioFeature; 1] = [StudioFeature::CreateImages];

/// TS `studioFeatureForPath`: a studio root or a path nested under it.
#[must_use]
pub fn studio_feature_for_path(pathname: &str) -> Option<StudioFeature> {
    FEATURES.into_iter().find(|feature| {
        let root = feature.route_root();
        pathname == root || pathname.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
    })
}

/// TS `isStudioPath`.
#[must_use]
pub fn is_studio_path(pathname: &str) -> bool {
    studio_feature_for_path(pathname).is_some()
}
