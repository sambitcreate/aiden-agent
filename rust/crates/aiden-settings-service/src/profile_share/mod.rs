//! `main/services/profile-share.ts`: one share of the profile snapshot at a time, its temporary
//! image, and how long that image outlives the menu that offered it.
//!
//! The snapshot is drawn in this process, so it arrives as PNG bytes and not as a data URL.

mod files;
mod png;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub use files::{
    PROFILE_SHARE_DIRECTORY_PREFIX, PROFILE_SHARE_FILE_NAME, PROFILE_SHARE_STALE_AGE, ProfileShareFile,
    cleanup_stale_profile_share_directories, create_profile_share_file, remove_profile_share_directory,
    write_profile_share_export,
};
pub use png::{MAX_SHARE_IMAGE_BYTES, ProfileSharePngError, validate_profile_share_png};

/// How long the image stays after its menu closed, for the app that received it.
pub const SHARE_FILE_RETENTION_MS: i64 = 5 * 60 * 1_000;
/// How long a menu nobody reports as closed may hold the share.
pub const SHARE_SESSION_MAX_AGE_MS: i64 = 60 * 60 * 1_000;

/// Why a share failed.
#[derive(Debug, thiserror::Error)]
pub enum ProfileShareError {
    #[error("The profile window is no longer available for sharing.")]
    WindowGone,
    #[error("Close the current share menu before opening another one.")]
    Busy,
    #[error("Aiden couldn't decode the 3:4 profile snapshot.")]
    Decode,
    #[error(transparent)]
    Png(#[from] ProfileSharePngError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Menu(String),
}

/// What the share needs from the desktop.
pub trait ProfileSharePort {
    /// The window the share belongs to.
    type Window;

    /// Whether `window` is still open.
    fn window_open(&self, window: &Self::Window) -> bool;

    /// Decodes the snapshot and encodes it again, so nothing but pixels leaves the app. `None` when
    /// it does not decode to the share size.
    fn reencode(&self, png: &[u8]) -> Option<Vec<u8>>;

    /// Opens the share menu for `file` on `window`. Report its end with
    /// [`ProfileShare::menu_closed`].
    ///
    /// # Errors
    /// The reason the menu could not open.
    fn open_menu(&self, window: &Self::Window, file: &Path, session: u64) -> Result<(), String>;

    /// See [`cleanup_stale_profile_share_directories`].
    ///
    /// # Errors
    /// The file error.
    fn cleanup_stale(&self, active: &HashSet<PathBuf>) -> std::io::Result<usize> {
        let now = u64::try_from(aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())).unwrap_or_default();
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_millis(now);
        cleanup_stale_profile_share_directories(&std::env::temp_dir(), active, now)
    }

    /// See [`create_profile_share_file`].
    ///
    /// # Errors
    /// The file error.
    fn create_file(&self, image: &[u8]) -> std::io::Result<ProfileShareFile> {
        create_profile_share_file(image, &std::env::temp_dir())
    }

    /// See [`remove_profile_share_directory`].
    ///
    /// # Errors
    /// The file error.
    fn remove_directory(&self, directory: &Path) -> std::io::Result<()> {
        remove_profile_share_directory(directory)
    }

    /// Records a cleanup that failed; the share itself goes on.
    fn warn(&self, message: &str, error: &std::io::Error);
}

#[derive(Debug)]
struct Session {
    id: u64,
    directory: PathBuf,
    menu_open: bool,
    remove_at: i64,
}

#[derive(Debug, Default)]
struct State {
    preparing: bool,
    cleaned_stale: bool,
    next_id: u64,
    sessions: Vec<Session>,
}

/// The share service. Call [`Self::remove_expired`] when [`Self::next_removal`] comes.
#[derive(Debug)]
pub struct ProfileShare<P> {
    port: P,
    state: Mutex<State>,
}

/// Releases the reserved share however preparation ends.
struct Reservation<'a>(&'a Mutex<State>);

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        lock(self.0).preparing = false;
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<P: ProfileSharePort> ProfileShare<P> {
    #[must_use]
    pub fn new(port: P) -> Self {
        Self { port, state: Mutex::default() }
    }

    /// The desktop side.
    pub const fn port(&self) -> &P {
        &self.port
    }

    /// `shareProfilePng`: opens the share menu for `png` on `window`.
    ///
    /// # Errors
    /// A closed window, a share already open, a bad snapshot, or a file or menu failure. Nothing
    /// is left on disk then.
    pub fn share(&self, png: &[u8], window: &P::Window, now: i64) -> Result<(), ProfileShareError> {
        self.require_window(window)?;
        // Reserved before the first slow step, so a second share cannot start behind it.
        let _reservation = {
            let mut state = lock(&self.state);
            if state.preparing || state.sessions.iter().any(|session| session.menu_open) {
                return Err(ProfileShareError::Busy);
            }
            state.preparing = true;
            Reservation(&self.state)
        };
        self.cleanup_stale_once();
        self.require_window(window)?;
        let image = self.snapshot(png)?;
        let file = self.port.create_file(&image)?;
        let id = {
            let mut state = lock(&self.state);
            state.next_id += 1;
            let id = state.next_id;
            state.sessions.push(Session {
                id,
                directory: file.directory,
                menu_open: true,
                remove_at: now + SHARE_SESSION_MAX_AGE_MS,
            });
            id
        };
        // The window may have closed while the file was written.
        let opened = self
            .require_window(window)
            .and_then(|()| self.port.open_menu(window, &file.file_path, id).map_err(ProfileShareError::Menu));
        if opened.is_err() {
            self.remove_where(|session| session.id == id);
        }
        opened
    }

    /// The checked and re-encoded snapshot, for a share or a file the person saves.
    ///
    /// # Errors
    /// The snapshot is not a PNG of the share size.
    pub fn snapshot(&self, png: &[u8]) -> Result<Vec<u8>, ProfileShareError> {
        validate_profile_share_png(png)?;
        let image = self.port.reencode(png).ok_or(ProfileShareError::Decode)?;
        if image.is_empty() || image.len() > MAX_SHARE_IMAGE_BYTES {
            return Err(ProfileSharePngError::Size.into());
        }
        Ok(image)
    }

    /// The menu of `session` closed: another share may open, and the image stays a while for the
    /// app that received it.
    pub fn menu_closed(&self, session: u64, now: i64) {
        if let Some(open) = lock(&self.state).sessions.iter_mut().find(|open| open.id == session && open.menu_open) {
            open.menu_open = false;
            open.remove_at = now + SHARE_FILE_RETENTION_MS;
        }
    }

    /// When the next image is due for removal.
    pub fn next_removal(&self) -> Option<i64> {
        lock(&self.state).sessions.iter().map(|session| session.remove_at).min()
    }

    /// Removes the images whose time is over.
    pub fn remove_expired(&self, now: i64) {
        self.remove_where(|session| session.remove_at <= now);
    }

    fn require_window(&self, window: &P::Window) -> Result<(), ProfileShareError> {
        if self.port.window_open(window) { Ok(()) } else { Err(ProfileShareError::WindowGone) }
    }

    fn cleanup_stale_once(&self) {
        let active = {
            let mut state = lock(&self.state);
            if std::mem::replace(&mut state.cleaned_stale, true) {
                return;
            }
            state.sessions.iter().map(|session| session.directory.clone()).collect()
        };
        if let Err(error) = self.port.cleanup_stale(&active) {
            self.port.warn("Could not clean stale temporary share images", &error);
        }
    }

    fn remove_where(&self, due: impl Fn(&Session) -> bool) {
        let removed: Vec<Session> = lock(&self.state).sessions.extract_if(.., |session| due(session)).collect();
        for session in removed {
            if let Err(error) = self.port.remove_directory(&session.directory) {
                self.port.warn("Could not remove temporary share image", &error);
            }
        }
    }
}
