//! NSApplication subclass implementing CEF's `CrAppProtocol` / `CefAppProtocol` on macOS,
//! plus the cookie key decision: a lasting profile encrypts its cookies with the Keychain-backed
//! "Aiden Browser Safe Storage" key (as Electron's session does); only a throwaway profile, or a
//! host that asks for it (the tests), uses Chromium's mock key (`--use-mock-keychain`).

use std::cell::Cell;
use std::ffi::c_void;

use cef::application_mac::{CefAppProtocol, CrAppControlProtocol, CrAppProtocol};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, NSObjectProtocol, Sel};
use objc2::{ClassType, DefinedClass, MainThreadMarker, define_class, extern_methods, msg_send, sel};
use objc2_app_kit::{NSApp, NSApplication, NSEvent};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, ns_string};

#[derive(Default)]
pub struct AppIvars {
    handling_send_event: Cell<Bool>,
}

define_class!(
    #[unsafe(super(NSApplication))]
    #[name = "AidenCefApplication"]
    #[ivars = AppIvars]
    pub struct AidenCefApplication;

    impl AidenCefApplication {
        #[unsafe(method(sendEvent:))]
        unsafe fn send_event(&self, event: &NSEvent) {
            let prev = self.ivars().handling_send_event.get();
            self.ivars().handling_send_event.set(Bool::YES);
            // SAFETY: forwarding `sendEvent:` to `NSApplication` superclass on the main thread.
            let _: () = unsafe { msg_send![super(self), sendEvent: event] };
            self.ivars().handling_send_event.set(prev);
        }
    }

    unsafe impl CrAppControlProtocol for AidenCefApplication {
        #[unsafe(method(setHandlingSendEvent:))]
        unsafe fn set_handling_send_event(&self, handling: Bool) {
            self.ivars().handling_send_event.set(handling);
        }
    }

    unsafe impl CrAppProtocol for AidenCefApplication {
        #[unsafe(method(isHandlingSendEvent))]
        unsafe fn is_handling_send_event(&self) -> Bool {
            self.ivars().handling_send_event.get()
        }
    }

    unsafe impl CefAppProtocol for AidenCefApplication {}
);

impl AidenCefApplication {
    extern_methods! {
        #[unsafe(method(sharedApplication))]
        pub fn shared_application() -> Retained<Self>;
    }
}

pub fn ensure_ns_application() {
    let mtm = MainThreadMarker::new().expect("CEF must initialize on the main thread");
    let _ = AidenCefApplication::shared_application();
    assert!(NSApp(mtm).isKindOfClass(AidenCefApplication::class()));
}

/// AppKit's own `orderWindow:relativeTo:`, which still takes windows off the screen.
static ORDER_WINDOW: std::sync::OnceLock<Imp> = std::sync::OnceLock::new();

/// Keeps every window of this process off the screen, for the engines tests start. CEF ignores
/// both a windowless and a hidden request for a DevTools window: Chromium shows it itself. So
/// DevTools opens and closes as it does for a person, and only AppKit's last step, putting the
/// window on the screen (or the engine in front of other apps), does nothing.
pub fn keep_windows_off_screen() {
    unsafe extern "C-unwind" fn nothing(_: &AnyObject, _: Sel) {}
    unsafe extern "C-unwind" fn nothing_from(_: &AnyObject, _: Sel, _sender: *mut AnyObject) {}
    unsafe extern "C-unwind" fn nothing_for(_: &AnyObject, _: Sel, _flag: Bool) {}
    unsafe extern "C-unwind" fn only_order_out(this: &AnyObject, sel: Sel, place: isize, relative_to: isize) {
        const NS_WINDOW_OUT: isize = 0;
        if place == NS_WINDOW_OUT
            && let Some(original) = ORDER_WINDOW.get()
        {
            // SAFETY: `original` is AppKit's implementation of this same method.
            unsafe {
                let original: unsafe extern "C-unwind" fn(&AnyObject, Sel, isize, isize) =
                    std::mem::transmute(*original);
                original(this, sel, place, relative_to);
            }
        }
    }

    let window = AnyClass::get(c"NSWindow").expect("AppKit is loaded");
    let method = |class: &'static AnyClass, sel: Sel| {
        class.instance_method(sel).unwrap_or_else(|| panic!("{} has no {sel:?}", class.name().to_string_lossy()))
    };
    // SAFETY: each replacement has the signature of the AppKit method it stands in for, and this
    // runs on the main thread before Chromium makes a window.
    unsafe {
        let nothing: Imp = std::mem::transmute(nothing as unsafe extern "C-unwind" fn(_, _));
        let nothing_from: Imp = std::mem::transmute(nothing_from as unsafe extern "C-unwind" fn(_, _, _));
        let nothing_for: Imp = std::mem::transmute(nothing_for as unsafe extern "C-unwind" fn(_, _, _));
        let only_order_out: Imp = std::mem::transmute(only_order_out as unsafe extern "C-unwind" fn(_, _, _, _));
        let order_window = method(window, sel!(orderWindow:relativeTo:));
        ORDER_WINDOW.set(order_window.implementation()).ok();
        order_window.set_implementation(only_order_out);
        method(window, sel!(orderFrontRegardless)).set_implementation(nothing);
        for sel in [sel!(makeKeyAndOrderFront:), sel!(orderFront:), sel!(orderBack:), sel!(deminiaturize:)] {
            method(window, sel).set_implementation(nothing_from);
        }
        method(NSApplication::class(), sel!(activateIgnoringOtherApps:)).set_implementation(nothing_for);
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C-unwind" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *mut NSArray<NSDictionary<NSString>>;
}

/// The windows the window server has for this process: all of them, and those on the screen.
pub fn own_windows() -> (usize, usize) {
    const ALL: u32 = 0;
    const ON_SCREEN_ONLY: u32 = 1;
    let me = i64::from(std::process::id());
    let count = |option: u32| {
        // SAFETY: the "Copy" call hands over an array of dictionaries with string keys, which
        // CoreFoundation shares with Foundation, or null.
        let windows = unsafe { Retained::from_raw(CGWindowListCopyWindowInfo(option, 0)) };
        let owner = |window: &NSDictionary<NSString>| {
            window.objectForKey(ns_string!("kCGWindowOwnerPID"))?.downcast_ref::<NSNumber>().map(NSNumber::as_i64)
        };
        windows.map_or(0, |windows| windows.iter().filter(|window| owner(window) == Some(me)).count())
    };
    (count(ALL), count(ON_SCREEN_ONLY))
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source_handled: u8) -> i32;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CookieKey {
    Keychain,
    Mock,
}

static COOKIE_KEY: std::sync::OnceLock<CookieKey> = std::sync::OnceLock::new();

/// Which key encrypts the profile's cookies and site data. A lasting profile uses the macOS
/// Keychain's Safe Storage key, like Electron's default session, so its sign-ins can't be read
/// from the files alone. Chromium's fixed mock key is only for a throwaway profile (deleted on
/// exit, so there is nothing to protect) or when the host asks for it with
/// `AIDEN_BROWSER_MOCK_KEYCHAIN=1` (every engine a test starts: tests never touch the Keychain).
pub fn cookie_key_for(temporary_profile: bool, mock_requested: bool) -> CookieKey {
    if temporary_profile || mock_requested { CookieKey::Mock } else { CookieKey::Keychain }
}

/// Decide the cookie key for the opened profile, before CEF boots.
pub fn decide_cookie_key(temporary_profile: bool) -> CookieKey {
    let mock_requested = std::env::var_os("AIDEN_BROWSER_MOCK_KEYCHAIN").as_deref() == Some(std::ffi::OsStr::new("1"));
    let key = cookie_key_for(temporary_profile, mock_requested);
    COOKIE_KEY.set(key).ok();
    key
}

pub fn cookie_key() -> CookieKey {
    COOKIE_KEY.get().copied().unwrap_or(CookieKey::Mock)
}

pub fn pump_run_loop(seconds: f64) {
    // SAFETY: `kCFRunLoopDefaultMode` is a static CoreFoundation run-loop mode constant and
    // `CFRunLoopRunInMode` is called on the main thread during the CEF external message pump.
    unsafe {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::{CookieKey, cookie_key_for};

    #[test]
    fn a_lasting_profile_uses_the_keychain_unless_the_host_asks_for_the_mock() {
        assert_eq!(cookie_key_for(false, false), CookieKey::Keychain, "the app's own profile");
        assert_eq!(cookie_key_for(false, true), CookieKey::Mock, "a test host's profile");
        assert_eq!(cookie_key_for(true, false), CookieKey::Mock, "a throwaway profile");
        assert_eq!(cookie_key_for(true, true), CookieKey::Mock);
    }
}
