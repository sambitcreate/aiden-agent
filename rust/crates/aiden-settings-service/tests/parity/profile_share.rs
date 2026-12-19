//! port-of: main/services/profile-share.test.ts
//!
//! The service runs over a desktop double whose slow steps can do what a person could do meanwhile:
//! close the window, or ask for another share.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use aiden_settings_service::profile_share::{
    ProfileShare, ProfileShareError, ProfileShareFile, ProfileSharePort, SHARE_FILE_RETENTION_MS,
};
use pretty_assertions::assert_eq;

type Window = u32;
type Service = ProfileShare<Desktop>;
/// Runs once, in the middle of a slow step.
type Step = Box<dyn FnOnce(&Service)>;

const NOW: i64 = 1_000_000;
const IMAGE: &str = "/synthetic/image.png";

#[derive(Default)]
struct Desktop {
    service: RefCell<std::rc::Weak<Service>>,
    open: RefCell<BTreeSet<Window>>,
    during_cleanup: RefCell<Option<Step>>,
    during_write: RefCell<Option<Step>>,
    write_fails: Cell<bool>,
    decode_fails: Cell<bool>,
    menu_fails: Cell<bool>,
    remove_fails: Cell<bool>,
    writes: Cell<u32>,
    removed: RefCell<Vec<PathBuf>>,
    menus: RefCell<Vec<(Window, u64)>>,
}

impl Desktop {
    fn run(&self, step: &RefCell<Option<Step>>) {
        let step = step.borrow_mut().take();
        if let (Some(step), Some(service)) = (step, self.service.borrow().upgrade()) {
            step(&service);
        }
    }
}

impl ProfileSharePort for Desktop {
    type Window = Window;

    fn window_open(&self, window: &Window) -> bool {
        self.open.borrow().contains(window)
    }
    fn reencode(&self, png: &[u8]) -> Option<Vec<u8>> {
        (!self.decode_fails.get()).then(|| png.to_vec())
    }
    fn open_menu(&self, window: &Window, _file: &Path, session: u64) -> Result<(), String> {
        if self.menu_fails.get() {
            return Err("menu failed".to_owned());
        }
        self.menus.borrow_mut().push((*window, session));
        Ok(())
    }
    fn cleanup_stale(&self, _active: &HashSet<PathBuf>) -> io::Result<usize> {
        self.run(&self.during_cleanup);
        Ok(0)
    }
    fn create_file(&self, _image: &[u8]) -> io::Result<ProfileShareFile> {
        self.writes.set(self.writes.get() + 1);
        self.run(&self.during_write);
        if self.write_fails.get() {
            return Err(io::Error::other("write failed"));
        }
        let directory = PathBuf::from(format!("/synthetic/share-{}", self.writes.get()));
        Ok(ProfileShareFile { directory, file_path: PathBuf::from(IMAGE) })
    }
    fn remove_directory(&self, directory: &Path) -> io::Result<()> {
        self.removed.borrow_mut().push(directory.to_owned());
        if self.remove_fails.get() { Err(io::Error::other("remove failed")) } else { Ok(()) }
    }
    fn warn(&self, _message: &str, _error: &io::Error) {}
}

fn harness() -> std::rc::Rc<Service> {
    let service = std::rc::Rc::new(ProfileShare::new(Desktop::default()));
    service.port().open.borrow_mut().extend([1, 2, 3]);
    *service.port().service.borrow_mut() = std::rc::Rc::downgrade(&service);
    service
}

fn share(service: &Service, window: Window) -> Result<(), ProfileShareError> {
    service.share(&super::profile_share_core::png(1200, 1600), &window, NOW)
}

fn close(service: &Service, window: Window) {
    service.port().open.borrow_mut().remove(&window);
}

fn removed(service: &Service) -> Vec<PathBuf> {
    service.port().removed.borrow().clone()
}

fn menu_windows(service: &Service) -> Vec<Window> {
    service.port().menus.borrow().iter().map(|(window, _)| *window).collect()
}

#[derive(Clone, Copy)]
enum Boundary {
    Cleanup,
    Write,
}

fn during(service: &Service, boundary: Boundary, step: impl FnOnce(&Service) + 'static) {
    let port = service.port();
    let slot = match boundary {
        Boundary::Cleanup => &port.during_cleanup,
        Boundary::Write => &port.during_write,
    };
    *slot.borrow_mut() = Some(Box::new(step));
}

/// Window 1 closes in the middle; `replacement` is what a menu looking for any window would find.
fn closing_the_owner_opens_no_menu_elsewhere(boundary: Boundary, replacement: Window) {
    let service = harness();
    during(&service, boundary, |service| close(service, 1));
    assert!(matches!(share(&service, 1), Err(ProfileShareError::WindowGone)));
    assert_eq!(menu_windows(&service), Vec::<Window>::new());
    let written = match boundary {
        Boundary::Cleanup => vec![],
        Boundary::Write => vec![PathBuf::from("/synthetic/share-1")],
    };
    assert_eq!(removed(&service), written);
    assert_eq!(service.next_removal(), None);
    share(&service, replacement).unwrap();
    assert_eq!(menu_windows(&service), [replacement]);
}

/// ts: closing the owner during ${boundary} cannot use Electron's ${fallback} fallback
#[test]
fn closing_the_owner_during_cleanup_never_moves_the_menu_to_the_focused_window() {
    closing_the_owner_opens_no_menu_elsewhere(Boundary::Cleanup, 3);
}

/// ts: closing the owner during ${boundary} cannot use Electron's ${fallback} fallback
#[test]
fn closing_the_owner_during_cleanup_never_moves_the_menu_to_the_first_window() {
    closing_the_owner_opens_no_menu_elsewhere(Boundary::Cleanup, 2);
}

/// ts: closing the owner during ${boundary} cannot use Electron's ${fallback} fallback
#[test]
fn closing_the_owner_during_write_never_moves_the_menu_to_the_focused_window() {
    closing_the_owner_opens_no_menu_elsewhere(Boundary::Write, 3);
}

/// ts: closing the owner during ${boundary} cannot use Electron's ${fallback} fallback
#[test]
fn closing_the_owner_during_write_never_moves_the_menu_to_the_first_window() {
    closing_the_owner_opens_no_menu_elsewhere(Boundary::Write, 2);
}

fn preparation_reserves_admission(boundary: Boundary) {
    let service = harness();
    let competed = std::rc::Rc::new(Cell::new(false));
    let seen = competed.clone();
    during(&service, boundary, move |service| {
        seen.set(matches!(share(service, 2), Err(ProfileShareError::Busy)));
        close(service, 1);
    });
    assert!(share(&service, 1).is_err());
    assert!(competed.get(), "the competing share was refused");
    share(&service, 2).unwrap();
    assert_eq!(menu_windows(&service), [2]);
}

/// ts: preparation reserves admission during ${boundary} and releases it on failure
#[test]
fn preparation_reserves_admission_during_cleanup_and_releases_it_on_failure() {
    preparation_reserves_admission(Boundary::Cleanup);
}

/// ts: preparation reserves admission during ${boundary} and releases it on failure
#[test]
fn preparation_reserves_admission_during_write_and_releases_it_on_failure() {
    preparation_reserves_admission(Boundary::Write);
}

/// ts: normal menu dismissal permits retry while retaining the first file for its consumer
#[test]
fn menu_dismissal_permits_retry_while_retaining_the_first_file_for_its_consumer() {
    let service = harness();
    let session = |index: usize| service.port().menus.borrow()[index].1;
    share(&service, 1).unwrap();
    assert!(matches!(share(&service, 1), Err(ProfileShareError::Busy)));
    service.menu_closed(session(0), NOW);
    assert_eq!(service.next_removal(), Some(NOW + SHARE_FILE_RETENTION_MS));
    service.remove_expired(NOW + SHARE_FILE_RETENTION_MS - 1);
    assert_eq!(removed(&service), Vec::<PathBuf>::new());
    share(&service, 1).unwrap();
    service.remove_expired(NOW + SHARE_FILE_RETENTION_MS);
    assert_eq!(removed(&service), [PathBuf::from("/synthetic/share-1")]);
    assert!(matches!(share(&service, 1), Err(ProfileShareError::Busy)));
    service.menu_closed(session(1), NOW);
    share(&service, 1).unwrap();
    assert_eq!(service.port().menus.borrow().len(), 3);
}

fn failure_releases_preparation(fails: impl Fn(&Desktop) -> &Cell<bool>, files_removed: usize) {
    let service = harness();
    fails(service.port()).set(true);
    assert!(share(&service, 1).is_err());
    assert_eq!(removed(&service).len(), files_removed);
    assert_eq!(service.next_removal(), None);
    fails(service.port()).set(false);
    share(&service, 2).unwrap();
    assert_eq!(menu_windows(&service), [2]);
}

/// ts: ${failure} releases preparation and cleans any created file
#[test]
fn a_decode_error_releases_preparation() {
    failure_releases_preparation(|desktop| &desktop.decode_fails, 0);
}

/// ts: ${failure} releases preparation and cleans any created file
#[test]
fn a_menu_error_releases_preparation_and_cleans_the_created_file() {
    failure_releases_preparation(|desktop| &desktop.menu_fails, 1);
}

/// ts: a failed file write permits a subsequent share
#[test]
fn a_failed_file_write_permits_a_subsequent_share() {
    failure_releases_preparation(|desktop| &desktop.write_fails, 0);
}

/// ts: cleanup failure does not mask owner loss or retain admission
#[test]
fn a_cleanup_failure_does_not_mask_owner_loss_or_retain_admission() {
    let service = harness();
    service.port().remove_fails.set(true);
    during(&service, Boundary::Write, |service| close(service, 1));
    assert!(matches!(share(&service, 1), Err(ProfileShareError::WindowGone)));
    assert_eq!(removed(&service), [PathBuf::from("/synthetic/share-1")]);
    share(&service, 2).unwrap();
    assert_eq!(menu_windows(&service), [2]);
}
