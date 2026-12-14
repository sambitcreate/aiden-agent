//! NSApplication subclass implementing CEF's `CrAppProtocol` / `CefAppProtocol` on macOS,
//! plus the cookie key decision: a lasting profile encrypts its cookies with the Keychain-backed
//! "Aiden Browser Safe Storage" key (as Electron's session does); only a throwaway profile, or a
//! host that asks for it (the tests), uses Chromium's mock key (`--use-mock-keychain`).

use std::cell::Cell;
use std::ffi::c_void;

use cef::application_mac::{CefAppProtocol, CrAppControlProtocol, CrAppProtocol};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::{ClassType, DefinedClass, MainThreadMarker, define_class, extern_methods, msg_send};
use objc2_app_kit::{NSApp, NSApplication, NSEvent};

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
