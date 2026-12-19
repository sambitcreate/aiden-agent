//! The Adopt file plan (`app-adopt-core.ts`, design mode v2 Phase 5c, S249 as ordered by S347).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::app_server_a::app_page_files::RouteFileWalk;
use crate::app_server_a::app_page_files_core::{
    AppPageRefusal, ImportSourceKind, OwnerFile, OwnerLookup, RewriteLiteralResult, owner_of, relative_imports_moved,
    rewrite_tanstack_literal, tanstack_route_id,
};
use crate::app_server_a::app_routes_core::RouteConvention;
use crate::app_server_a::server_core::{posix_basename, posix_dirname};

/// Why a direction can't be adopted from the canvas (S249).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AdoptRefusal {
    /// Config-based router.
    ConfigRouter,
    /// Dynamic pattern match.
    Dynamic,
    /// Flat layout route.
    Layout,
    /// No file owns the route.
    NoFile,
    /// Multiple files own the route or two pages resolve to the same file.
    SeveralFiles,
    /// Sibling copy would lose special files.
    SpecialFiles,
    /// Moving code would break relative imports.
    RelativeImports,
    /// Cannot rewrite TanStack route literal.
    RouteLiteral,
    /// Too many directions.
    TooMany,
    /// File exceeds size cap.
    TooLarge,
    /// Not a regular file.
    NotRegular,
    /// Walk hit cap.
    Truncated,
    /// Workspace is read-only.
    ReadOnly,
    /// Platform/feature unavailable.
    Unavailable,
    /// Target not found.
    NotFound,
    /// Path is not one of the set's directions.
    NotDirection,
    /// Frame/group is locked.
    Locked,
    /// Adopted direction uses a different route convention than original.
    Convention,
    /// File changed on disk.
    Changed,
    /// I/O error.
    Io,
}

impl From<AppPageRefusal> for AdoptRefusal {
    fn from(value: AppPageRefusal) -> Self {
        match value {
            AppPageRefusal::ConfigRouter => Self::ConfigRouter,
            AppPageRefusal::Dynamic => Self::Dynamic,
            AppPageRefusal::Layout => Self::Layout,
            AppPageRefusal::NoFile => Self::NoFile,
            AppPageRefusal::SeveralFiles => Self::SeveralFiles,
            AppPageRefusal::SpecialFiles => Self::SpecialFiles,
            AppPageRefusal::RelativeImports => Self::RelativeImports,
            AppPageRefusal::RouteLiteral => Self::RouteLiteral,
            AppPageRefusal::TooMany => Self::TooMany,
            AppPageRefusal::TooLarge => Self::TooLarge,
            AppPageRefusal::NotRegular => Self::NotRegular,
            AppPageRefusal::Truncated => Self::Truncated,
            AppPageRefusal::ReadOnly => Self::ReadOnly,
        }
    }
}

/// Limits for one Adopt operation (`ADOPT_LIMITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdoptLimits {
    /// Max total kept bytes for undo (4 MiB).
    pub kept_bytes: usize,
    /// Max directions in a set (`-v2`..`-v9` = 8).
    pub directions: usize,
}

/// Default Adopt limits (`ADOPT_LIMITS`).
pub const ADOPT_LIMITS: AdoptLimits = AdoptLimits { kept_bytes: 4 * 1024 * 1024, directions: 8 };

/// Input direction path + number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectionPathInput {
    /// Page path (e.g. `"/pricing-v2"`).
    pub path: String,
    /// Direction number (`2..=9`).
    pub n: u8,
}

/// Resolved direction owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptDirection {
    /// Page path.
    pub path: String,
    /// Direction number.
    pub n: u8,
    /// Owning route file.
    pub owner: OwnerFile,
}

/// Resolved owners of one Adopt: original, adopted direction, and all directions (adopted first, then by `n`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptOwners {
    /// Original page owner.
    pub original: OwnerFile,
    /// Adopted direction.
    pub adopted: AdoptDirection,
    /// All directions (adopted first, then others sorted by `n`).
    pub directions: Vec<AdoptDirection>,
}

/// Refusal from [`adopt_owners`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptOwnersRefusal {
    /// Why Adopt was refused.
    pub refused: AdoptRefusal,
    /// Page path where the refusal occurred, if applicable.
    pub at: Option<String>,
}

/// Input to [`adopt_owners`].
pub struct AdoptOwnersInput<'a> {
    /// Original page path.
    pub original_path: &'a str,
    /// Adopted direction path.
    pub adopted_path: &'a str,
    /// Direction paths in the set.
    pub direction_paths: &'a [DirectionPathInput],
    /// Override case-folding check (defaults to `cfg!(target_os = "macos")`).
    pub case_insensitive: Option<bool>,
}

/// Resolves the owner file of the original and every direction page in S249's exact refusal order.
pub fn adopt_owners(
    walk: Option<&RouteFileWalk>,
    input: &AdoptOwnersInput<'_>,
) -> Result<AdoptOwners, AdoptOwnersRefusal> {
    let Some(adopted_at) = input.direction_paths.iter().position(|d| d.path == input.adopted_path) else {
        return Err(AdoptOwnersRefusal { refused: AdoptRefusal::NotDirection, at: None });
    };
    if input.direction_paths.len() > ADOPT_LIMITS.directions {
        return Err(AdoptOwnersRefusal { refused: AdoptRefusal::TooMany, at: None });
    }
    let Some(walk) = walk else {
        return Err(AdoptOwnersRefusal { refused: AdoptRefusal::NoFile, at: None });
    };
    if walk.config_router {
        return Err(AdoptOwnersRefusal { refused: AdoptRefusal::ConfigRouter, at: None });
    }
    if walk.truncated {
        return Err(AdoptOwnersRefusal { refused: AdoptRefusal::Truncated, at: None });
    }
    let view = walk.view();
    let original = match owner_of(input.original_path, &view) {
        OwnerLookup::Owner(o) => o,
        OwnerLookup::Refused(r) => {
            return Err(AdoptOwnersRefusal { refused: r.into(), at: Some(input.original_path.to_owned()) });
        }
    };
    let mut owned = Vec::with_capacity(input.direction_paths.len());
    for direction in input.direction_paths {
        match owner_of(&direction.path, &view) {
            OwnerLookup::Owner(owner) => {
                owned.push(AdoptDirection { path: direction.path.clone(), n: direction.n, owner });
            }
            OwnerLookup::Refused(r) => {
                return Err(AdoptOwnersRefusal { refused: r.into(), at: Some(direction.path.clone()) });
            }
        }
    }
    let fold = input.case_insensitive.unwrap_or(cfg!(target_os = "macos"));
    let key = |file: &OwnerFile| if fold { file.app_rel_path.to_lowercase() } else { file.app_rel_path.clone() };
    let mut seen = HashSet::new();
    seen.insert(key(&original));
    for direction in &owned {
        if !seen.insert(key(&direction.owner)) {
            return Err(AdoptOwnersRefusal { refused: AdoptRefusal::SeveralFiles, at: Some(direction.path.clone()) });
        }
    }
    let adopted = owned[adopted_at].clone();
    if adopted.owner.convention != original.convention {
        return Err(AdoptOwnersRefusal { refused: AdoptRefusal::Convention, at: None });
    }
    let mut others: Vec<AdoptDirection> =
        owned.into_iter().enumerate().filter(|(idx, _)| *idx != adopted_at).map(|(_, d)| d).collect();
    others.sort_by_key(|d| d.n);
    let mut directions = Vec::with_capacity(others.len() + 1);
    directions.push(adopted.clone());
    directions.extend(others);
    Ok(AdoptOwners { original, adopted, directions })
}

const NEXT_SPECIAL: &[&str] = &["layout", "template", "loading", "error", "not-found"];
const NEXT_SPECIAL_EXTENSIONS: &[&str] = &["tsx", "jsx", "ts", "js", "mdx"];

/// Whether adopting a Next App Router direction would lose special files in the direction's folder (S249 step 7).
pub fn adopt_special_files_lost(original: &OwnerFile, direction: &OwnerFile, direction_siblings: &[String]) -> bool {
    if original.convention != RouteConvention::NextApp || direction.convention != RouteConvention::NextApp {
        return false;
    }
    if posix_dirname(&direction.app_rel_path) == posix_dirname(&original.app_rel_path) {
        return false;
    }
    direction_siblings.iter().any(|sibling| {
        let name = posix_basename(sibling);
        match name.rfind('.') {
            Some(dot) if dot > 0 => {
                NEXT_SPECIAL.contains(&&name[..dot]) && NEXT_SPECIAL_EXTENSIONS.contains(&&name[dot + 1..])
            }
            _ => false,
        }
    })
}

/// Refusal from [`adopted_bytes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdoptedBytesRefusal {
    /// Relative import target would move.
    RelativeImports,
    /// TanStack `createFileRoute` literal could not be rewritten.
    RouteLiteral,
}

/// Input to [`adopted_bytes`].
pub struct AdoptedBytesInput<'a> {
    /// Original page owner.
    pub original: &'a OwnerFile,
    /// Adopted direction owner.
    pub direction: &'a OwnerFile,
    /// Raw bytes of the direction file.
    pub bytes: &'a [u8],
    /// Decoded text of the direction file.
    pub text: &'a str,
}

/// Computes the original's new bytes from the adopted direction's bytes (S249 step 9).
pub fn adopted_bytes(input: &AdoptedBytesInput<'_>) -> Result<Vec<u8>, AdoptedBytesRefusal> {
    let kind =
        if input.direction.app_rel_path.ends_with(".astro") { ImportSourceKind::Astro } else { ImportSourceKind::Ts };
    if relative_imports_moved(
        input.text,
        posix_dirname(&input.direction.app_rel_path),
        posix_dirname(&input.original.app_rel_path),
        kind,
    ) {
        return Err(AdoptedBytesRefusal::RelativeImports);
    }
    if input.direction.convention != RouteConvention::Tanstack {
        return Ok(input.bytes.to_vec());
    }
    let (Some(from), Some(to)) =
        (tanstack_route_id(&input.direction.app_rel_path), tanstack_route_id(&input.original.app_rel_path))
    else {
        return Err(AdoptedBytesRefusal::RouteLiteral);
    };
    if let RewriteLiteralResult::Bytes(rewritten) = rewrite_tanstack_literal(input.bytes, &from, &to) {
        return Ok(rewritten);
    }
    match rewrite_tanstack_literal(input.bytes, &to, &to) {
        RewriteLiteralResult::Bytes(unchanged) => Ok(unchanged),
        RewriteLiteralResult::Refused => Err(AdoptedBytesRefusal::RouteLiteral),
    }
}
