//! Port of `main/desktop-cli-core.ts`: which launch arguments are the person's own.

/// `desktopVersionRequested`: packaged builds start user arguments after `argv[0]`; development
/// launches reserve `argv[1]` for the application path.
pub fn desktop_version_requested<S: AsRef<str>>(argv: &[S], default_app: bool) -> bool {
    argv.iter().skip(if default_app { 2 } else { 1 }).any(|a| a.as_ref() == "--version")
}
