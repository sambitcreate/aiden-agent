//! Route discovery's disk walk (`main/services/design-canvas/app-server/app-routes.ts`),
//! built directly on canonical `app_server_a::route_fs` and `tokio_util::sync::CancellationToken`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_design_core::app_routes::is_concrete_route;
use aiden_design_core::design_app::FrameworkId;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub use crate::app_server_a::route_fs::{
    Budget, HandleRead, ParsedFileRead, RealRouteFs, RouteDirEntry, RouteFs, RouteFsError, RouteLstatInfo,
    confined_root, convention_files, read_parsed_file, read_route_file,
};

use super::routes_core::{
    DiscoveredRoutes, ROUTE_LIMITS, ReactRouterConfig, RouteApp, RouteConvention, parse_react_router_config,
    parse_tanstack_route_tree, route_conventions_of, route_from_file, routes_from_files,
};

/// Error returned by route discovery when cancelled.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RouteError {
    /// Operation was cancelled via [`CancellationToken`].
    #[error("The route listing was cancelled.")]
    AbortError,
}

/// RouteFs decorator that checks a [`CancellationToken`] on every directory/stat operation so
/// cancellation takes effect mid-walk while reusing `app_server_a::route_fs::convention_files`.
struct CancelCheckRouteFs<'a> {
    inner: &'a dyn RouteFs,
    signal: Option<&'a CancellationToken>,
    cancelled: AtomicBool,
}

impl<'a> CancelCheckRouteFs<'a> {
    fn new(inner: &'a dyn RouteFs, signal: Option<&'a CancellationToken>) -> Self {
        Self { inner, signal, cancelled: AtomicBool::new(false) }
    }

    fn is_cancelled(&self) -> bool {
        if self.signal.is_some_and(CancellationToken::is_cancelled) {
            self.cancelled.store(true, Ordering::Release);
            true
        } else {
            self.cancelled.load(Ordering::Acquire)
        }
    }
}

impl RouteFs for CancelCheckRouteFs<'_> {
    fn readdir(&self, dir: &Path) -> Result<Vec<RouteDirEntry>, RouteFsError> {
        if self.is_cancelled() {
            return Err(RouteFsError { code: Some("ECANCELED") });
        }
        self.inner.readdir(dir)
    }

    fn lstat(&self, target: &Path) -> Result<RouteLstatInfo, RouteFsError> {
        if self.is_cancelled() {
            return Err(RouteFsError { code: Some("ECANCELED") });
        }
        self.inner.lstat(target)
    }

    fn realpath(&self, target: &Path) -> Result<PathBuf, RouteFsError> {
        if self.is_cancelled() {
            return Err(RouteFsError { code: Some("ECANCELED") });
        }
        self.inner.realpath(target)
    }

    fn read_file(&self, file: &Path, cap: usize) -> Option<HandleRead<String>> {
        if self.is_cancelled() {
            return None;
        }
        self.inner.read_file(file, cap)
    }

    fn list_opened(&self, dir: &Path) -> Option<Option<HandleRead<Vec<RouteDirEntry>>>> {
        if self.is_cancelled() {
            return Some(None);
        }
        self.inner.list_opened(dir)
    }
}

/// Discover route patterns declared by an app's files.
pub fn discover_routes(
    workspace_root: &Path,
    app_root: &str,
    app: RouteApp,
    signal: Option<&CancellationToken>,
    fs_ops: Option<&dyn RouteFs>,
) -> Result<Option<DiscoveredRoutes>, RouteError> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(RouteError::AbortError);
    }
    let conventions = route_conventions_of(app);
    if conventions.is_empty() {
        return Ok(None);
    }
    let real_fs = RealRouteFs;
    let checked = CancelCheckRouteFs::new(fs_ops.unwrap_or(&real_fs), signal);
    let Some(root) = confined_root(&checked, workspace_root, app_root) else {
        if checked.is_cancelled() {
            return Err(RouteError::AbortError);
        }
        return Ok(None);
    };
    let mut budget = Budget::default();
    let mut patterns = Vec::new();
    for &convention in conventions {
        if checked.is_cancelled() {
            return Err(RouteError::AbortError);
        }
        if convention == RouteConvention::Tanstack {
            let parsed = match read_parsed_file(&checked, &root, "src/routeTree.gen.ts") {
                ParsedFileRead::Text(text) => parse_tanstack_route_tree(&text),
                ParsedFileRead::Missing | ParsedFileRead::Refused => None,
            };
            if checked.is_cancelled() {
                return Err(RouteError::AbortError);
            }
            if let Some(found) = parsed {
                patterns.extend(found);
            } else {
                let files = convention_files(&checked, &root, convention, &mut budget);
                if checked.is_cancelled() {
                    return Err(RouteError::AbortError);
                }
                patterns.extend(routes_from_files(convention, &files));
            }
            continue;
        }
        if convention == RouteConvention::ReactRouterFlat && app.framework == Some(FrameworkId::ReactRouter) {
            match read_parsed_file(&checked, &root, "app/routes.ts") {
                ParsedFileRead::Refused => {
                    if checked.is_cancelled() {
                        return Err(RouteError::AbortError);
                    }
                    return Ok(None);
                }
                ParsedFileRead::Text(text) => match parse_react_router_config(&text) {
                    None => return Ok(None),
                    Some(ReactRouterConfig::Routes(routes)) => {
                        patterns.extend(routes);
                        continue;
                    }
                    Some(ReactRouterConfig::Flat { .. }) => {}
                },
                ParsedFileRead::Missing => {}
            }
            if checked.is_cancelled() {
                return Err(RouteError::AbortError);
            }
        }
        let files = convention_files(&checked, &root, convention, &mut budget);
        if checked.is_cancelled() {
            return Err(RouteError::AbortError);
        }
        patterns.extend(routes_from_files(convention, &files));
    }

    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for pat in patterns {
        if app.mock && !is_concrete_route(&pat) {
            continue;
        }
        if seen.insert(pat.clone()) {
            unique.push(pat);
        }
    }
    if unique.len() > ROUTE_LIMITS.routes {
        budget.truncated = true;
        unique.truncate(ROUTE_LIMITS.routes);
    }
    Ok(Some(DiscoveredRoutes { patterns: unique, truncated: budget.truncated }))
}

/// The pattern a written workspace file maps to under `app_root`, by its path alone (no disk read).
pub fn route_for_written_file(app_root: &str, app: RouteApp, workspace_rel_path: &str) -> Option<String> {
    let relative = if app_root == "." {
        workspace_rel_path
    } else {
        workspace_rel_path.strip_prefix(app_root)?.strip_prefix('/')?
    };
    for &convention in route_conventions_of(app) {
        if let Some(route) = route_from_file(convention, relative) {
            return Some(route);
        }
    }
    None
}
