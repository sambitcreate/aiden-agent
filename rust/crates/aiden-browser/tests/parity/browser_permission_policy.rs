//! port-of: main/services/browser/permission-policy.test.ts

use aiden_browser::policies::{BrowserPermissionKind, can_grant_browser_permission};

const PAGE: &str = "https://example.com/page";

/// ts: only same-origin main-frame sanitized clipboard writes receive automatic permission
#[test]
fn only_same_origin_main_frame_sanitized_clipboard_writes_receive_automatic_permission() {
    assert!(can_grant_browser_permission(
        BrowserPermissionKind::Request,
        "clipboard-sanitized-write",
        Some(PAGE),
        true,
        Some(PAGE),
    ));
    assert!(can_grant_browser_permission(
        BrowserPermissionKind::Check { requesting_origin: "https://example.com" },
        "clipboard-sanitized-write",
        Some(PAGE),
        true,
        Some(PAGE),
    ));
    assert!(can_grant_browser_permission(
        BrowserPermissionKind::Check { requesting_origin: "https://example.com:443/" },
        "clipboard-sanitized-write",
        Some(PAGE),
        true,
        Some(PAGE),
    ));
    assert!(can_grant_browser_permission(
        BrowserPermissionKind::Request,
        "clipboard-sanitized-write",
        Some("http://127.0.0.1:3000/preview.html"),
        true,
        Some("http://127.0.0.1:3000/preview.html"),
    ));
}

/// ts: sensitive and unknown permissions are denied even for an owned same-origin main frame
#[test]
fn sensitive_and_unknown_permissions_are_denied_even_for_an_owned_same_origin_main_frame() {
    for permission in [
        "clipboard-read",
        "deprecated-sync-clipboard-read",
        "geolocation",
        "notifications",
        "media",
        "display-capture",
        "fileSystem",
        "usb",
        "serial",
        "hid",
        "midi",
        "midiSysex",
        "idle-detection",
        "openExternal",
        "unknown",
        "future-permission",
    ] {
        assert!(!can_grant_browser_permission(
            BrowserPermissionKind::Request,
            permission,
            Some(PAGE),
            true,
            Some(PAGE),
        ));
        assert!(!can_grant_browser_permission(
            BrowserPermissionKind::Check { requesting_origin: "https://example.com" },
            permission,
            Some(PAGE),
            true,
            Some(PAGE),
        ));
    }
}

/// ts: subframes, mismatched origins, opaque URLs and missing ownership cannot receive grants
#[test]
fn subframes_mismatched_origins_opaque_urls_and_missing_ownership_cannot_receive_grants() {
    assert!(!can_grant_browser_permission(
        BrowserPermissionKind::Request,
        "clipboard-sanitized-write",
        Some(PAGE),
        false,
        Some(PAGE),
    ));
    assert!(!can_grant_browser_permission(
        BrowserPermissionKind::Request,
        "clipboard-sanitized-write",
        None,
        true,
        Some(PAGE),
    ));
    assert!(!can_grant_browser_permission(
        BrowserPermissionKind::Request,
        "clipboard-sanitized-write",
        Some(PAGE),
        true,
        None,
    ));
    for bad_req in [
        "https://attacker.example/",
        "https://example.com.attacker.test/",
        "http://example.com/page",
        "https://example.com:444/page",
        "https://user:secret@example.com/page",
    ] {
        assert!(!can_grant_browser_permission(
            BrowserPermissionKind::Request,
            "clipboard-sanitized-write",
            Some(PAGE),
            true,
            Some(bad_req),
        ));
    }
    for opaque in [
        "about:blank",
        "file:///tmp/preview.html",
        "data:text/html,test",
        "blob:https://example.com/uuid",
        "null",
        "not a URL",
    ] {
        assert!(!can_grant_browser_permission(
            BrowserPermissionKind::Request,
            "clipboard-sanitized-write",
            Some(opaque),
            true,
            Some(opaque),
        ));
    }
    for origin in [
        "",
        "null",
        "https://attacker.example",
        "http://example.com",
        "https://example.com:444",
        "blob:https://example.com/uuid",
    ] {
        assert!(!can_grant_browser_permission(
            BrowserPermissionKind::Check { requesting_origin: origin },
            "clipboard-sanitized-write",
            Some(PAGE),
            true,
            Some(PAGE),
        ));
    }
}

/// ts: Electron check and request handlers both deny unknown guests and owner lookup failure
#[test]
fn electron_check_and_request_handlers_both_deny_unknown_guests_and_owner_lookup_failure() {
    let mut closing = false;
    let resolve_guest = |id: Option<&str>, closing: bool| -> Option<&'static str> {
        if closing {
            return None;
        }
        match id {
            Some("owned") => Some(PAGE),
            _ => None,
        }
    };
    assert!(can_grant_browser_permission(
        BrowserPermissionKind::Check { requesting_origin: "https://example.com" },
        "clipboard-sanitized-write",
        resolve_guest(Some("owned"), closing),
        true,
        Some(PAGE),
    ));
    assert!(can_grant_browser_permission(
        BrowserPermissionKind::Request,
        "clipboard-sanitized-write",
        resolve_guest(Some("owned"), closing),
        true,
        Some(PAGE),
    ));
    for permission in ["clipboard-read", "geolocation", "notifications"] {
        assert!(!can_grant_browser_permission(
            BrowserPermissionKind::Check { requesting_origin: "https://example.com" },
            permission,
            resolve_guest(Some("owned"), closing),
            true,
            Some(PAGE),
        ));
        assert!(!can_grant_browser_permission(
            BrowserPermissionKind::Request,
            permission,
            resolve_guest(Some("owned"), closing),
            true,
            Some(PAGE),
        ));
    }
    assert!(!can_grant_browser_permission(
        BrowserPermissionKind::Check { requesting_origin: "https://example.com" },
        "clipboard-sanitized-write",
        resolve_guest(None, closing),
        true,
        Some(PAGE),
    ));
    assert!(!can_grant_browser_permission(
        BrowserPermissionKind::Request,
        "clipboard-sanitized-write",
        resolve_guest(Some("unknown"), closing),
        true,
        Some(PAGE),
    ));
    closing = true;
    assert!(!can_grant_browser_permission(
        BrowserPermissionKind::Check { requesting_origin: "https://example.com" },
        "clipboard-sanitized-write",
        resolve_guest(Some("owned"), closing),
        true,
        Some(PAGE),
    ));
    assert!(!can_grant_browser_permission(
        BrowserPermissionKind::Request,
        "clipboard-sanitized-write",
        resolve_guest(Some("owned"), closing),
        true,
        Some(PAGE),
    ));
}
