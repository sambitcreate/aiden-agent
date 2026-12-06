//! External links: only http(s) and mailto leave the app (`external_url_allowed`), through the
//! launch's opener.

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

/// The system opener (`open` on macOS, `xdg-open` on Linux).
#[derive(Debug, Default)]
pub struct SystemOpener;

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
            // Reveal shows the item in the file manager and never launches it: `open -R` on macOS,
            // the containing folder elsewhere.
            aiden_core::OpenRequest::Reveal(path) => {
                let path = absolute(&path)?;
                if macos {
                    command.arg("-R").arg(path);
                } else {
                    command.arg(path.parent().map(std::path::Path::to_path_buf).unwrap_or(path));
                }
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
}

/// Only absolute paths reach the opener, so a name starting with `-` is never read as a flag.
fn absolute(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    if path.is_absolute() { Ok(path.to_path_buf()) } else { Err("Aiden only opens absolute paths.".to_owned()) }
}
