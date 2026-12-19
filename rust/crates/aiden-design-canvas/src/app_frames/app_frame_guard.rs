//! Navigation and redirect decisions for every main-window subframe
//! (`main/services/design-canvas/app-frames/app-frame-guard.ts`).

use std::collections::HashSet;
use std::sync::LazyLock;

use url::Url;

use crate::app_frames::app_frame_ref::NamedFrameRef;
use crate::app_frames::app_frame_registry::{
    AdmitFrameInfo, AdmitInitiator, AdmitNavigation, AdmitOutcome, AppFrameRegistry,
};
use crate::app_frames::app_network_policy::{AppContextKind, is_app_loopback, is_loopback_http_origin};
use crate::app_frames::support::V1DesignGuard;
use crate::canvas_tools::frame_navigation::{FrameNavigation as V1FrameNavigation, GuardedFrame};

const MAIN_WINDOW_FRAME_SRC_JSON: &str =
    include_str!("../../../../../renderer/shared/design-canvas/main-window-frame-src.json");

/// Main window CSP `frame-src` list (`renderer/shared/design-canvas/main-window-frame-src.json`).
pub static MAIN_WINDOW_FRAME_SRC: LazyLock<Vec<String>> =
    LazyLock::new(|| serde_json::from_str::<Vec<String>>(MAIN_WINDOW_FRAME_SRC_JSON).unwrap_or_default());

fn is_frame_src_loopback_host(host: &str) -> bool {
    MAIN_WINDOW_FRAME_SRC
        .iter()
        .filter_map(|src| src.strip_prefix("http://").and_then(|s| s.strip_suffix(":*")))
        .any(|allowed| allowed == host)
}

/// Chromium's net error for a load refused by CSP.
pub const ERR_BLOCKED_BY_CSP: i32 = -30;

/// Navigation details passed to [`decide_frame_navigation`].
pub struct GuardNavigation<'a> {
    /// Target URL.
    pub url: &'a str,
    /// Whether this navigation targets the main frame.
    pub is_main_frame: bool,
    /// Target frame, if Electron could still name it.
    pub frame: Option<&'a dyn NamedFrameRef>,
    /// Navigation initiator.
    pub initiator: AdmitInitiator,
}

/// Context passed to guard decision functions.
pub struct GuardContext<'a> {
    /// Whether live app frames are enabled.
    pub design_live: bool,
    /// Registry bound to this window, or `None` before install / when disabled.
    pub registry: Option<&'a AppFrameRegistry>,
    /// V1 design frame navigation guard.
    pub v1: &'a dyn V1DesignGuard,
    /// Renderer's own origin (`"file://"` or dev origin).
    pub renderer_origin: &'a str,
    /// Aiden's own loopback ports.
    pub own_ports: &'a HashSet<u16>,
}

/// Verdict returned by [`decide_frame_navigation`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardVerdict {
    /// Whether the navigation is allowed.
    pub allow: bool,
    /// Blocked host or scheme to count for a registered app frame.
    pub blocked: Option<String>,
    /// Web URL to offer in `navigation-refused` for the app frame itself.
    pub refused_url: Option<String>,
    /// Whether this navigation admitted the frame as an app frame.
    pub admitted: bool,
}

/// Redirect action returned by [`decide_redirect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectAction {
    /// Allow the redirect.
    Proceed,
    /// Prevent the redirect silently.
    Prevent,
    /// Prevent and open externally (main frame or `AIDEN_DESIGN_LIVE=0`).
    PreventAndOpen,
}

/// Verdict returned by [`decide_redirect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectVerdict {
    /// Redirect action.
    pub action: RedirectAction,
    /// Blocked host or scheme to count.
    pub blocked: Option<String>,
    /// Web URL to offer in `navigation-refused`.
    pub refused_url: Option<String>,
}

/// Verdict returned by [`decide_blocked_load`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedLoadVerdict {
    /// Blocked host or scheme.
    pub blocked: String,
    /// Web URL to offer in the external browser, if outside loopback.
    pub refused_url: Option<String>,
}

fn is_known_frame_null_scheme(scheme: &str) -> bool {
    matches!(scheme, "aiden-design" | "aiden-genui" | "about" | "data" | "blob")
}

fn host_or_scheme(parsed: Option<&Url>) -> String {
    let Some(parsed) = parsed else {
        return "unknown".to_owned();
    };
    if matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
        parsed.host_str().unwrap_or("").to_owned()
    } else {
        parsed.scheme().to_owned()
    }
}

fn is_web(parsed: Option<&Url>) -> bool {
    parsed.is_some_and(|u| u.scheme() == "http" || u.scheme() == "https")
}

fn is_loopback_http(parsed: Option<&Url>) -> bool {
    parsed.is_some_and(|u| u.scheme() == "http" && is_loopback_http_origin(&u.origin().ascii_serialization()))
}

fn app_target_allowed(parsed: Option<&Url>, own_ports: &HashSet<u16>) -> bool {
    let Some(parsed) = parsed else {
        return false;
    };
    if parsed.as_str() == "about:blank" || parsed.as_str() == "about:srcdoc" {
        return true;
    }
    if parsed.scheme() == "data" {
        return true;
    }
    if parsed.scheme() == "blob" {
        let Ok(inner) = Url::parse(parsed.path()) else {
            return false;
        };
        return inner.scheme() == "http" && is_app_loopback(inner.as_str(), own_ports);
    }
    parsed.scheme() == "http" && is_app_loopback(parsed.as_str(), own_ports)
}

fn v1_frame(frame: Option<&dyn NamedFrameRef>) -> Option<GuardedFrame> {
    let f = frame?;
    let id = f.frame_tree_node_id().ok()?;
    let url = f.url().unwrap_or_default();
    Some(GuardedFrame { frame_tree_node_id: id, url })
}

fn on_design_host(frame: &dyn NamedFrameRef) -> bool {
    frame.url().is_ok_and(|u| u.to_ascii_lowercase().starts_with("aiden-design:"))
}

/// `will-frame-navigate` decision for the main window (D9).
pub fn decide_frame_navigation(navigation: &GuardNavigation<'_>, context: &GuardContext<'_>) -> GuardVerdict {
    let parsed = Url::parse(navigation.url).ok();
    if navigation.is_main_frame {
        let allow = context.v1.allows(&V1FrameNavigation {
            url: navigation.url.to_owned(),
            is_main_frame: true,
            frame: v1_frame(navigation.frame),
        });
        return GuardVerdict { allow, blocked: None, refused_url: None, admitted: false };
    }

    // 1. A subframe Electron can't name any more.
    let Some(frame) = navigation.frame else {
        if !parsed.as_ref().is_some_and(|u| is_known_frame_null_scheme(u.scheme())) {
            return GuardVerdict { allow: false, blocked: None, refused_url: None, admitted: false };
        }
        let allow =
            context.v1.allows(&V1FrameNavigation { url: navigation.url.to_owned(), is_main_frame: false, frame: None });
        return GuardVerdict { allow, blocked: None, refused_url: None, admitted: false };
    };

    let Ok(id) = frame.frame_tree_node_id() else {
        return GuardVerdict { allow: false, blocked: None, refused_url: None, admitted: false };
    };

    // 2. The v1 pin decides for a frame that has shown a design page.
    if context.v1.has(id) || on_design_host(frame) {
        let allow = context.v1.allows(&V1FrameNavigation {
            url: navigation.url.to_owned(),
            is_main_frame: false,
            frame: v1_frame(Some(frame)),
        });
        return GuardVerdict { allow, blocked: None, refused_url: None, admitted: false };
    }

    if context.design_live
        && let Some(registry) = context.registry
    {
        let kind = registry.app_context(Some(frame), true);
        // 4. A frame in app context stays on loopback.
        if let Some(kind) = kind {
            if app_target_allowed(parsed.as_ref(), context.own_ports) {
                return GuardVerdict { allow: true, blocked: None, refused_url: None, admitted: false };
            }
            let is_app = registry.is_app_frame(id);
            return GuardVerdict {
                allow: false,
                blocked: (kind == AppContextKind::Registered).then(|| host_or_scheme(parsed.as_ref())),
                refused_url: (is_app && is_web(parsed.as_ref())).then(|| navigation.url.to_owned()),
                admitted: false,
            };
        }
        // 3. Admission.
        let is_direct_child = frame.parent().ok().flatten().and_then(|p| p.is_main_frame().ok()).unwrap_or(false);
        let frame_info = AdmitFrameInfo {
            frame_tree_node_id: id,
            name: frame.name().unwrap_or_default(),
            url: frame.url().unwrap_or_else(|_| "unreadable".to_owned()),
        };
        let admitted = registry.admit(&AdmitNavigation {
            frame: &frame_info,
            target_url: navigation.url,
            is_direct_child,
            initiator: navigation.initiator,
            design_frame: false,
        });
        match admitted {
            AdmitOutcome::App => {
                return GuardVerdict { allow: true, blocked: None, refused_url: None, admitted: true };
            }
            AdmitOutcome::Refused => {
                return GuardVerdict { allow: false, blocked: None, refused_url: None, admitted: false };
            }
            AdmitOutcome::NotCandidate => {}
        }
    }

    // 5. Loopback for anything that isn't an admitted app frame.
    if is_loopback_http(parsed.as_ref()) {
        let registry_missing = context.design_live && context.registry.is_none();
        let origin_matches =
            parsed.as_ref().is_some_and(|u| u.origin().ascii_serialization() == context.renderer_origin);
        if registry_missing || !origin_matches {
            return GuardVerdict { allow: false, blocked: None, refused_url: None, admitted: false };
        }
    }

    // 6. Today's v1 guard.
    let allow = context.v1.allows(&V1FrameNavigation {
        url: navigation.url.to_owned(),
        is_main_frame: false,
        frame: v1_frame(Some(frame)),
    });
    GuardVerdict { allow, blocked: None, refused_url: None, admitted: false }
}

/// `will-redirect` decision for the main window (S1).
pub fn decide_redirect(
    url: &str,
    is_main_frame: bool,
    frame: Option<&dyn NamedFrameRef>,
    context: &GuardContext<'_>,
) -> RedirectVerdict {
    if is_main_frame || !context.design_live {
        return RedirectVerdict { action: RedirectAction::PreventAndOpen, blocked: None, refused_url: None };
    }
    let (Some(frame), Some(registry)) = (frame, context.registry) else {
        return RedirectVerdict { action: RedirectAction::Prevent, blocked: None, refused_url: None };
    };
    let Some(kind) = registry.app_context(Some(frame), true) else {
        return RedirectVerdict { action: RedirectAction::Prevent, blocked: None, refused_url: None };
    };
    let parsed = Url::parse(url).ok();
    if let Some(ref u) = parsed
        && u.scheme() == "http"
        && is_app_loopback(u.as_str(), context.own_ports)
    {
        return RedirectVerdict { action: RedirectAction::Proceed, blocked: None, refused_url: None };
    }
    let is_app = frame.frame_tree_node_id().ok().is_some_and(|id| registry.is_app_frame(id));
    RedirectVerdict {
        action: RedirectAction::Prevent,
        blocked: (kind == AppContextKind::Registered).then(|| host_or_scheme(parsed.as_ref())),
        refused_url: (is_app && is_web(parsed.as_ref())).then(|| url.to_owned()),
    }
}

/// Subframe load failure decision for CSP-blocked loads on admitted app frames (S1, D1).
pub fn decide_blocked_load(
    url: &str,
    error_code: i32,
    is_main_frame: bool,
    frame: Option<&dyn NamedFrameRef>,
    context: &GuardContext<'_>,
) -> Option<BlockedLoadVerdict> {
    if is_main_frame || error_code != ERR_BLOCKED_BY_CSP || !context.design_live {
        return None;
    }
    let registry = context.registry?;
    let frame = frame?;
    let id = frame.frame_tree_node_id().ok()?;
    if !registry.is_app_frame(id) {
        return None;
    }
    let parsed = Url::parse(url).ok();
    let framable = parsed.as_ref().is_some_and(|u| {
        u.as_str() == "about:blank"
            || u.as_str() == "about:srcdoc"
            || (u.scheme() == "http"
                && u.host_str().is_some_and(is_frame_src_loopback_host)
                && is_app_loopback(u.as_str(), context.own_ports))
    });
    if framable {
        return None;
    }
    let offered =
        parsed.as_ref().is_some_and(|u| is_web(Some(u)) && !is_loopback_http_origin(&u.origin().ascii_serialization()));
    Some(BlockedLoadVerdict { blocked: host_or_scheme(parsed.as_ref()), refused_url: offered.then(|| url.to_owned()) })
}
