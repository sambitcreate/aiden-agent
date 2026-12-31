//! Port of `main/services/linux-background-tray.ts` (`#1080`).
//!
//! Minimal Linux StatusNotifierItem tray policy shown only when Aiden Remote keeps the app alive
//! after all non-auxiliary desktop windows are closed, so users without a macOS Dock can still
//! reopen Aiden or quit cleanly.
//!
//! port-of: main/services/linux-background-tray.test.ts

use aiden_core::Platform;

/// Tooltip shown on the Linux background keep-alive tray icon.
pub const LINUX_BACKGROUND_TRAY_TOOLTIP: &str = "Aiden Agent — Remote Access running";

/// Context menu item for the Linux background keep-alive tray.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundTrayMenuItem {
    Action { label: String, action: BackgroundTrayAction },
    Separator,
}

/// Actions dispatched by the Linux background keep-alive tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundTrayAction {
    Open,
    Quit,
}

/// Inputs to [`should_show_linux_background_tray`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxBackgroundTrayInput {
    pub platform: Platform,
    pub background_service_running: bool,
    pub shutting_down: bool,
    /// `true` for each remaining window that is auxiliary (e.g. dictation pill, Quick Chat).
    pub remaining_windows_auxiliary: Vec<bool>,
}

/// Returns `true` when Linux should surface the minimal background keep-alive tray: Aiden Remote
/// is keeping the app alive, shutdown has not started, and no non-auxiliary desktop windows remain
/// open (hidden auxiliary windows like the dictation pill or Quick Chat may still be alive).
pub fn should_show_linux_background_tray(input: &LinuxBackgroundTrayInput) -> bool {
    input.platform == Platform::Linux
        && input.background_service_running
        && !input.shutting_down
        && input.remaining_windows_auxiliary.iter().all(|auxiliary| *auxiliary)
}

/// The three-item context menu template (`Open Aiden`, separator, `Quit Aiden`).
pub fn linux_background_tray_menu_template() -> Vec<BackgroundTrayMenuItem> {
    vec![
        BackgroundTrayMenuItem::Action { label: "Open Aiden".to_owned(), action: BackgroundTrayAction::Open },
        BackgroundTrayMenuItem::Separator,
        BackgroundTrayMenuItem::Action { label: "Quit Aiden".to_owned(), action: BackgroundTrayAction::Quit },
    ]
}

/// Platform tray handle seam used by [`LinuxBackgroundTrayController`].
pub trait BackgroundTrayHandle {
    fn set_tool_tip(&mut self, tool_tip: &str) -> Result<(), String>;
    fn set_context_menu(&mut self, items: &[BackgroundTrayMenuItem]) -> Result<(), String>;
    fn is_destroyed(&self) -> bool;
    fn destroy(&mut self) -> Result<(), String>;
}

impl BackgroundTrayHandle for Box<dyn BackgroundTrayHandle> {
    fn set_tool_tip(&mut self, tool_tip: &str) -> Result<(), String> {
        (**self).set_tool_tip(tool_tip)
    }
    fn set_context_menu(&mut self, items: &[BackgroundTrayMenuItem]) -> Result<(), String> {
        (**self).set_context_menu(items)
    }
    fn is_destroyed(&self) -> bool {
        (**self).is_destroyed()
    }
    fn destroy(&mut self) -> Result<(), String> {
        (**self).destroy()
    }
}

/// Lifecycle controller for the Linux background keep-alive tray.
pub struct LinuxBackgroundTrayController<H: BackgroundTrayHandle, FCreate, FErr>
where
    FCreate: FnMut() -> Result<H, String>,
    FErr: FnMut(String),
{
    platform: Platform,
    tray: Option<H>,
    create_tray: FCreate,
    on_error: FErr,
}

impl<H, FCreate, FErr> LinuxBackgroundTrayController<H, FCreate, FErr>
where
    H: BackgroundTrayHandle,
    FCreate: FnMut() -> Result<H, String>,
    FErr: FnMut(String),
{
    pub fn new(platform: Platform, create_tray: FCreate, on_error: FErr) -> Self {
        Self { platform, tray: None, create_tray, on_error }
    }

    pub fn active(&self) -> bool {
        self.tray.as_ref().is_some_and(|handle| !handle.is_destroyed())
    }

    pub fn show(&mut self) -> bool {
        if self.platform != Platform::Linux {
            return false;
        }
        if self.active() {
            return true;
        }
        let mut instance = match (self.create_tray)() {
            Ok(instance) => instance,
            Err(err) => {
                (self.on_error)(err);
                return false;
            }
        };
        if let Err(err) = instance.set_tool_tip(LINUX_BACKGROUND_TRAY_TOOLTIP) {
            (self.on_error)(err);
            return false;
        }
        let menu = linux_background_tray_menu_template();
        if let Err(err) = instance.set_context_menu(&menu) {
            (self.on_error)(err);
            return false;
        }
        self.tray = Some(instance);
        true
    }

    pub fn hide(&mut self) {
        self.destroy_current();
    }

    pub fn dispose(&mut self) {
        self.destroy_current();
    }

    fn destroy_current(&mut self) {
        let Some(mut current) = self.tray.take() else {
            return;
        };
        if current.is_destroyed() {
            return;
        }
        if let Err(err) = current.destroy() {
            (self.on_error)(err);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeTray {
        tooltip: Option<String>,
        menu: Vec<BackgroundTrayMenuItem>,
        destroyed: bool,
    }

    impl BackgroundTrayHandle for FakeTray {
        fn set_tool_tip(&mut self, tool_tip: &str) -> Result<(), String> {
            self.tooltip = Some(tool_tip.to_owned());
            Ok(())
        }
        fn set_context_menu(&mut self, items: &[BackgroundTrayMenuItem]) -> Result<(), String> {
            self.menu = items.to_vec();
            Ok(())
        }
        fn is_destroyed(&self) -> bool {
            self.destroyed
        }
        fn destroy(&mut self) -> Result<(), String> {
            self.destroyed = true;
            Ok(())
        }
    }

    /// ts: shouldShowLinuxBackgroundTray handles auxiliary windows and blocks mid-shutdown shows
    #[test]
    fn tray_only_shows_on_linux_when_remote_keeps_app_alive_with_only_auxiliary_windows() {
        assert!(should_show_linux_background_tray(&LinuxBackgroundTrayInput {
            platform: Platform::Linux,
            background_service_running: true,
            shutting_down: false,
            remaining_windows_auxiliary: vec![true, true],
        }));
        assert!(should_show_linux_background_tray(&LinuxBackgroundTrayInput {
            platform: Platform::Linux,
            background_service_running: true,
            shutting_down: false,
            remaining_windows_auxiliary: vec![],
        }));
        assert!(!should_show_linux_background_tray(&LinuxBackgroundTrayInput {
            platform: Platform::Linux,
            background_service_running: true,
            shutting_down: false,
            remaining_windows_auxiliary: vec![false, true],
        }));
        assert!(!should_show_linux_background_tray(&LinuxBackgroundTrayInput {
            platform: Platform::MacOs,
            background_service_running: true,
            shutting_down: false,
            remaining_windows_auxiliary: vec![],
        }));
        assert!(!should_show_linux_background_tray(&LinuxBackgroundTrayInput {
            platform: Platform::Linux,
            background_service_running: true,
            shutting_down: true,
            remaining_windows_auxiliary: vec![],
        }));
        assert!(!should_show_linux_background_tray(&LinuxBackgroundTrayInput {
            platform: Platform::Linux,
            background_service_running: false,
            shutting_down: false,
            remaining_windows_auxiliary: vec![],
        }));
    }

    /// ts: Linux background tray shows once, wires Open Aiden and Quit actions, and destroys on hide/dispose
    #[test]
    fn tray_controller_is_idempotent_sets_tooltip_and_menu_and_cleans_up_on_hide() {
        let created = std::cell::Cell::new(0usize);
        let errors = std::cell::RefCell::new(Vec::<String>::new());
        let mut ctrl = LinuxBackgroundTrayController::new(
            Platform::Linux,
            || {
                created.set(created.get() + 1);
                Ok(FakeTray::default())
            },
            |e| errors.borrow_mut().push(e),
        );
        assert!(!ctrl.active());
        assert!(ctrl.show());
        assert!(ctrl.active());
        assert!(ctrl.show());
        assert_eq!(created.get(), 1);
        assert_eq!(ctrl.tray.as_ref().and_then(|t| t.tooltip.as_deref()), Some(LINUX_BACKGROUND_TRAY_TOOLTIP));
        assert_eq!(ctrl.tray.as_ref().map(|t| t.menu.len()), Some(3));
        ctrl.hide();
        assert!(!ctrl.active());
        assert!(errors.borrow().is_empty());

        let mut mac_ctrl = LinuxBackgroundTrayController::new(Platform::MacOs, || Ok(FakeTray::default()), |_| {});
        assert!(!mac_ctrl.show());
        assert!(!mac_ctrl.active());
    }
}
