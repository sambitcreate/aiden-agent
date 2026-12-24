//! External links: only http(s) and mailto leave the app (`external_url_allowed`), through the
//! launch's opener.

use std::sync::{Arc, OnceLock};

use crate::app::App;

/// Opens `url` in the person's browser when the link policy allows it. The opener gets the
/// parsed URL's serialization (`url.href` in TS), never the raw text the check looked at.
pub fn open_external(s: &mut App, url: &str) -> Result<(), String> {
    let parsed = parse_external(url).ok_or_else(|| "Aiden only opens web and email links.".to_owned())?;
    s.env.opener.open(aiden_core::OpenRequest::Url(parsed))
}

/// The parsed http(s) or mailto URL, or `None` when the link policy refuses it.
pub fn parse_external(url: &str) -> Option<String> {
    if !aiden_shell_core::links::external_url_allowed(url) {
        return None;
    }
    let parsed = url::Url::parse(url.trim()).ok()?;
    matches!(parsed.scheme(), "http" | "https" | "mailto").then(|| parsed.as_str().to_owned())
}

/// Told when the file manager fails after `open` has already answered.
type LateFailure = Box<dyn Fn(String) + Send + Sync>;

/// The system opener (`open` on macOS, `xdg-open` on Linux).
#[derive(Default)]
pub struct SystemOpener {
    late_failure: Arc<OnceLock<LateFailure>>,
}

impl aiden_core::Opener for SystemOpener {
    fn open(&self, request: aiden_core::OpenRequest) -> Result<(), String> {
        let macos = cfg!(target_os = "macos");
        let program = if macos { "open" } else { "xdg-open" };
        let mut command = std::process::Command::new(program);
        match request {
            aiden_core::OpenRequest::Url(url) => {
                command.arg(parse_external(&url).ok_or_else(|| "Aiden only opens web and email links.".to_owned())?);
            }
            aiden_core::OpenRequest::Path(path) => {
                command.arg(absolute(&path)?);
            }
            // Reveal shows the item in the file manager and never launches it.
            aiden_core::OpenRequest::Reveal(path) => {
                let path = absolute(&path)?;
                if !macos {
                    let late_failure = Arc::clone(&self.late_failure);
                    std::thread::spawn(move || {
                        if let Err(message) = crate::core::reveal_in_folder::reveal_on_this_desktop(&path)
                            && let Some(report) = late_failure.get()
                        {
                            report(message);
                        }
                    });
                    return Ok(());
                }
                command.arg("-R").arg(path);
            }
        }
        let mut child = aiden_core::spawn_lock::spawn(&mut command).map_err(|e| e.to_string())?;
        // Reap the opener so a link click never leaves a zombie behind.
        std::thread::spawn(move || {
            // The exit status says nothing useful: the opener reports its own errors.
            child.wait().ok();
        });
        Ok(())
    }

    fn on_late_failure(&self, report: LateFailure) {
        // One window answers for the launch's opener.
        self.late_failure.set(report).ok();
    }
}

/// Only absolute paths reach the opener, so a name starting with `-` is never read as a flag.
fn absolute(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    if path.is_absolute() { Ok(path.to_path_buf()) } else { Err("Aiden only opens absolute paths.".to_owned()) }
}
