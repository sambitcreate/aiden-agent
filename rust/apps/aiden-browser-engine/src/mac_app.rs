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
use objc2_foundation::{
    NSArray, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString, ns_string,
};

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

/// The window `view` is in.
fn window_of(view: *mut c_void) -> Option<Retained<AnyObject>> {
    // SAFETY: CEF's window handle on macOS is its `NSView`, which is alive while the browser is.
    unsafe { view.cast::<AnyObject>().as_ref().and_then(|view| msg_send![view, window]) }
}

/// Whether the person is in Aiden: the frontmost ordinary window is the app's that started this engine,
/// or one of the engine's own.
fn person_is_here() -> bool {
    const ON_SCREEN_NOT_THE_DESKTOP: u32 = 1 | 1 << 4;
    let here = [i64::from(std::process::id()), i64::from(std::os::unix::process::parent_id())];
    let windows = server_windows(ON_SCREEN_NOT_THE_DESKTOP);
    let front = windows.iter().flatten().find(|window| number_of(window, ns_string!("kCGWindowLayer")) == Some(0));
    front.is_some_and(|window| {
        number_of(&window, ns_string!("kCGWindowOwnerPID")).is_some_and(|owner| here.contains(&owner))
    })
}

/// Gives a page's own window its title, size and place, and shows it: in front of Aiden when the person
/// is there, and with the keys after a click (`user_gesture`). It covers no other app the person is in.
pub fn show_popup_window(view: *mut c_void, title: &str, (width, height): (i32, i32), user_gesture: bool) {
    const TABBING_DISALLOWED: isize = 2;
    /// `moveToActiveSpace` and `fullScreenAuxiliary`: with Aiden, also over its full screen.
    const WITH_THE_PERSON: usize = 1 << 1 | 1 << 8;
    let Some(window) = window_of(view) else { return };
    let mtm = MainThreadMarker::new().expect("CEF runs on the main thread");
    let app = NSApp(mtm);
    let nobody: Option<&AnyObject> = None;
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(f64::from(width), f64::from(height)));
    // SAFETY: AppKit's own methods with their argument types, on the main thread.
    unsafe {
        let _: () = msg_send![&window, setTabbingMode: TABBING_DISALLOWED];
        let _: () = msg_send![&window, setTitle: &*NSString::from_str(title)];
        let _: () = msg_send![&window, setCollectionBehavior: WITH_THE_PERSON];
        let _: () = msg_send![&window, setFrame: frame, display: false];
        let _: () = msg_send![&window, center];
        if !person_is_here() {
            let _: () = msg_send![&window, orderFront: nobody];
            return;
        }
        if user_gesture {
            let _: () = msg_send![&app, activateIgnoringOtherApps: true];
            let _: () = msg_send![&window, makeKeyAndOrderFront: nobody];
        }
        // This engine is not the app in front, so asking politely puts the window behind it.
        let _: () = msg_send![&window, orderFrontRegardless];
    }
}

/// Hands the clicks and keys waiting for this process to its windows. AppKit does that in
/// `-[NSApplication run]`, which this engine never enters: Chromium's work is pumped by hand here,
/// and the pages of tabs get their input from the app.
fn dispatch_window_events() {
    if crate::popups::count() + crate::dev_tools::windows() == 0 {
        return;
    }
    let mtm = MainThreadMarker::new().expect("CEF runs on the main thread");
    crate::cef_runtime::with_pool(|| {
        let app = NSApp(mtm);
        let now: Option<&AnyObject> = None;
        for _ in 0..64 {
            // SAFETY: AppKit's own methods with their argument types, on the main thread.
            unsafe {
                let event: Option<Retained<NSEvent>> = msg_send![
                    &app,
                    nextEventMatchingMask: u64::MAX,
                    untilDate: now,
                    inMode: NSDefaultRunLoopMode,
                    dequeue: true,
                ];
                let Some(event) = event else { break };
                let _: () = msg_send![&app, sendEvent: &*event];
            }
        }
    });
}

/// What a test wants to know about the window `view` is in.
pub fn popup_window_facts(view: *mut c_void) -> serde_json::Map<String, serde_json::Value> {
    let mut facts = serde_json::Map::new();
    if let Some(window) = window_of(view) {
        // SAFETY: AppKit's own methods with their return types, on the main thread.
        let (title, frame): (Retained<NSString>, NSRect) =
            unsafe { (msg_send![&window, title], msg_send![&window, frame]) };
        facts.insert("title".to_owned(), title.to_string().into());
        facts.insert("width".to_owned(), frame.size.width.into());
        facts.insert("height".to_owned(), frame.size.height.into());
    }
    facts
}

/// Tells AppKit's windows and Chromium's views that this engine is the active app and `window` has the
/// keyboard, as they would be under a person's hands. The system hears nothing of it.
fn in_front_for_tests(window: &AnyObject) {
    unsafe extern "C-unwind" fn yes(_: &AnyObject, _: Sel) -> Bool {
        Bool::YES
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let method = |class: &'static AnyClass, sel: Sel| class.instance_method(sel).expect("AppKit has it");
        // SAFETY: both methods take nothing and return a `BOOL`.
        unsafe {
            let yes: Imp = std::mem::transmute(yes as unsafe extern "C-unwind" fn(_, _) -> _);
            method(NSApplication::class(), sel!(isActive)).set_implementation(yes);
            let window = AnyClass::get(c"NSWindow").expect("AppKit is loaded");
            method(window, sel!(isKeyWindow)).set_implementation(yes);
        }
        // SAFETY: AppKit's own method with no arguments, on the main thread.
        let _: () = unsafe { msg_send![window, becomeKeyWindow] };
    });
}

/// Puts a key (`key`, with `command`) into this process's own event queue, as if the window server had
/// sent it to the window `view` is in. Only for tests: nothing outside this process sees it. There is
/// no such thing for a click: AppKit gives none to a window that is not on a screen.
pub fn post_key(view: *mut c_void, params: &serde_json::Value) {
    const KEY_DOWN: usize = 10;
    const KEY_UP: usize = 11;
    const COMMAND: usize = 1 << 20;
    let Some(window) = window_of(view) else { return };
    in_front_for_tests(&window);
    let app = NSApp(MainThreadMarker::new().expect("CEF runs on the main thread"));
    let characters = NSString::from_str(params.get("key").and_then(serde_json::Value::as_str).unwrap_or_default());
    let key_code = params.get("keyCode").and_then(serde_json::Value::as_u64).unwrap_or_default() as u16;
    let command = params.get("command").and_then(serde_json::Value::as_bool) == Some(true);
    let nothing: Option<&AnyObject> = None;
    for kind in [KEY_DOWN, KEY_UP] {
        // SAFETY: AppKit's own methods with their argument types, on the main thread.
        unsafe {
            let number: isize = msg_send![&window, windowNumber];
            let event: Option<Retained<NSEvent>> = msg_send![
                NSEvent::class(),
                keyEventWithType: kind,
                location: NSPoint::new(0.0, 0.0),
                modifierFlags: if command { COMMAND } else { 0 },
                timestamp: 0.0_f64,
                windowNumber: number,
                context: nothing,
                characters: &*characters,
                charactersIgnoringModifiers: &*characters,
                isARepeat: false,
                keyCode: key_code,
            ];
            if let Some(event) = event {
                let _: () = msg_send![&app, postEvent: &*event, atStart: false];
            }
        }
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C-unwind" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *mut NSArray<NSDictionary<NSString>>;
}

/// The windows the window server has, front to back.
fn server_windows(option: u32) -> Option<Retained<NSArray<NSDictionary<NSString>>>> {
    // SAFETY: the "Copy" call hands over an array of dictionaries with string keys, which
    // CoreFoundation shares with Foundation, or null.
    unsafe { Retained::from_raw(CGWindowListCopyWindowInfo(option, 0)) }
}

fn number_of(window: &NSDictionary<NSString>, name: &NSString) -> Option<i64> {
    window.objectForKey(name)?.downcast_ref::<NSNumber>().map(NSNumber::as_i64)
}

/// The windows the window server has for this process: all of them, and those on the screen.
pub fn own_windows() -> (usize, usize) {
    const ALL: u32 = 0;
    const ON_SCREEN_ONLY: u32 = 1;
    let me = i64::from(std::process::id());
    let count = |option: u32| {
        let mine =
            |window: &Retained<NSDictionary<NSString>>| number_of(window, ns_string!("kCGWindowOwnerPID")) == Some(me);
        server_windows(option).map_or(0, |windows| windows.iter().filter(mine).count())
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
    crate::cef_runtime::with_pool(|| unsafe {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, 1);
    });
    dispatch_window_events();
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
