//! The Linux tray icon that stands in for Aiden's window while Aiden Remote keeps the app running
//! with every window closed (`linuxBackgroundTray` in `main/index.ts`). The rules are in
//! `aiden_shell_core::linux_background_tray`; this is Rune's tray behind them.

use aiden_core::Platform;
use aiden_shell_core::linux_background_tray::{
    BackgroundTrayAction, BackgroundTrayHandle, BackgroundTrayMenuItem, LinuxBackgroundTrayController,
};
use rune::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::app::App;

const APP_ICON: &[u8] = include_bytes!("../../../../../resources/app-icon.png");
/// `rawIcon.resize({ width: 22, height: 22 })`.
const ICON_SIZE: u32 = 22;

type CreateTray = Box<dyn FnMut() -> Result<Box<dyn BackgroundTrayHandle>, String>>;

/// The app's background tray icon: shown by the window's close, gone once a window is back.
pub struct BackgroundTray {
    platform: Platform,
    controller: LinuxBackgroundTrayController<Box<dyn BackgroundTrayHandle>, CreateTray, fn(String)>,
}

impl BackgroundTray {
    /// A tray made by `create` (tests pass a recording one).
    pub fn with_factory(
        platform: Platform,
        create: impl FnMut() -> Result<Box<dyn BackgroundTrayHandle>, String> + 'static,
    ) -> Self {
        let report: fn(String) = |error| eprintln!("aiden: the background tray icon could not be updated: {error}");
        Self { platform, controller: LinuxBackgroundTrayController::new(platform, Box::new(create), report) }
    }

    /// No desktop to show an icon on yet ([`Self::attach`] brings one).
    #[must_use]
    pub fn new(platform: Platform) -> Self {
        Self::with_factory(platform, || Err("Aiden has no window host.".to_owned()))
    }

    /// Shows icons on this desktop, and answers them through `handle`.
    pub(crate) fn attach(&mut self, handle: rune::AppHandle<App>) {
        *self = Self::with_factory(self.platform, move || {
            let icon = TrayIcon::from_png_resized(APP_ICON, ICON_SIZE).map_err(|error| error.to_string())?;
            let events = handle.clone();
            let tray =
                Tray::new(TraySpec::new("aiden-agent", "Aiden Agent", icon), move |event| answer(&events, event))
                    .map_err(|error| error.to_string())?;
            Ok(Box::new(RuneTray(Some(tray))) as Box<dyn BackgroundTrayHandle>)
        });
    }

    pub fn show(&mut self) -> bool {
        self.controller.show()
    }

    pub fn hide(&mut self) {
        self.controller.hide();
    }

    #[must_use]
    pub fn active(&self) -> bool {
        self.controller.active()
    }
}

struct RuneTray(Option<Tray>);

impl BackgroundTrayHandle for RuneTray {
    fn set_tool_tip(&mut self, tool_tip: &str) -> Result<(), String> {
        if let Some(tray) = &self.0 {
            tray.set_tooltip(tool_tip);
        }
        Ok(())
    }

    fn set_context_menu(&mut self, items: &[BackgroundTrayMenuItem]) -> Result<(), String> {
        if let Some(tray) = &self.0 {
            tray.set_menu(items.iter().map(menu_item).collect());
        }
        Ok(())
    }

    fn is_destroyed(&self) -> bool {
        self.0.is_none()
    }

    /// Dropping Rune's tray takes the icon away.
    fn destroy(&mut self) -> Result<(), String> {
        self.0 = None;
        Ok(())
    }
}

const fn action_id(action: BackgroundTrayAction) -> &'static str {
    match action {
        BackgroundTrayAction::Open => "open",
        BackgroundTrayAction::Quit => "quit",
    }
}

fn menu_item(item: &BackgroundTrayMenuItem) -> TrayItem {
    match item {
        BackgroundTrayMenuItem::Action { label, action } => {
            TrayItem::Action { id: action_id(*action).to_owned(), label: label.clone(), enabled: true }
        }
        BackgroundTrayMenuItem::Separator => TrayItem::Separator,
    }
}

/// What a tray event asks of the app: the icon itself opens Aiden, like its first menu item.
fn requested(event: &TrayEvent) -> Option<BackgroundTrayAction> {
    match event {
        TrayEvent::Activate { .. } => Some(BackgroundTrayAction::Open),
        TrayEvent::Menu(id) => {
            [BackgroundTrayAction::Open, BackgroundTrayAction::Quit].into_iter().find(|action| action_id(*action) == id)
        }
        _ => None,
    }
}

fn answer(handle: &rune::AppHandle<App>, event: TrayEvent) {
    match requested(&event) {
        Some(BackgroundTrayAction::Open) => {
            handle.update(|app, _| app.show_main_window());
            // A Wayland desktop gives focus only to the window that shows its token.
            if let TrayEvent::Activate { token: Some(token) } = event {
                handle.activate(token);
            }
        }
        Some(BackgroundTrayAction::Quit) => handle.request_quit(),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_shell_core::linux_background_tray::linux_background_tray_menu_template;

    #[test]
    fn every_menu_item_and_the_icon_itself_ask_for_what_they_say() {
        let asked: Vec<_> = linux_background_tray_menu_template()
            .iter()
            .filter_map(|item| match menu_item(item) {
                TrayItem::Action { id, label, .. } => Some((label, requested(&TrayEvent::Menu(id)))),
                _ => None,
            })
            .collect();
        assert_eq!(
            asked,
            [
                ("Open Aiden".to_owned(), Some(BackgroundTrayAction::Open)),
                ("Quit Aiden".to_owned(), Some(BackgroundTrayAction::Quit)),
            ]
        );
        assert_eq!(requested(&TrayEvent::Activate { token: None }), Some(BackgroundTrayAction::Open));
        assert_eq!(requested(&TrayEvent::MenuOpened), None);
    }

    #[test]
    fn the_icon_is_aidens_at_the_trays_size() {
        assert!(TrayIcon::from_png_resized(APP_ICON, ICON_SIZE).is_ok());
    }
}
