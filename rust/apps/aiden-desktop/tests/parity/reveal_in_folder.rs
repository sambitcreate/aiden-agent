//! rust-only (main v0.74 `reveal-in-folder.test.ts`).
//!
//! "non-Linux platforms call showItemInFolder directly" is `SystemOpener`'s own macOS branch,
//! which would open Finder here.
//!
//! port-of: main/services/reveal-in-folder.test.ts

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_core::BoundedCommandError;
use aiden_desktop::core::reveal_in_folder::{BusClient, file_manager_on_the_bus, reveal_item_in_folder};

type Answer = Result<String, BoundedCommandError>;

/// Asks a bus whose clients answer through `answer(program, method)`.
fn probe(answer: impl Fn(&str, &str) -> Answer) -> Option<BusClient> {
    file_manager_on_the_bus(&|program, args, _| answer(program, method(args)))
}

/// The D-Bus method a client's arguments call.
fn method<'a>(args: &[&'a str]) -> &'a str {
    args.iter()
        .find_map(|arg| arg.strip_prefix("org.freedesktop.DBus.").or(arg.strip_prefix("org.freedesktop.FileManager1.")))
        .expect("a method")
}

fn ok(answer: &str) -> Answer {
    Ok(answer.to_owned())
}

/// ts: D-Bus FileManager1 probe detects owned, activatable, and missing services across gdbus and dbus-send
/// rust-only (a main v0.74 title): D-Bus FileManager1 probe detects owned, activatable, and missing services across gdbus and dbus-send
#[test]
fn dbus_file_manager_probe_detects_owned_activatable_and_missing_services_across_both_clients() {
    let owned = probe(|program, method| {
        assert_eq!((program, method), ("gdbus", "NameHasOwner"));
        ok("(true,)\n")
    });
    assert_eq!(owned, Some(BusClient::Gdbus));

    let listing =
        |names: &'static str| probe(move |_, method| ok(if method == "NameHasOwner" { "(false,)\n" } else { names }));
    let activatable = "(['org.freedesktop.portal.Desktop', 'org.freedesktop.FileManager1'],)\n";
    assert_eq!(listing(activatable), Some(BusClient::Gdbus));
    assert_eq!(listing("(['org.freedesktop.portal.Desktop'],)\n"), None);

    let dbus_send = |owned: &'static str, names: &'static str| {
        probe(move |program, method| match (program, method) {
            ("gdbus", _) => Err(BoundedCommandError::NotInstalled),
            (_, "NameHasOwner") => ok(owned),
            _ => ok(names),
        })
    };
    let names = "   array [\n      string \"org.freedesktop.FileManager1\"\n   ]\n";
    assert_eq!(dbus_send("   boolean false\n", names), Some(BusClient::DbusSend));
    assert_eq!(dbus_send("   boolean true\n", ""), Some(BusClient::DbusSend));
    assert_eq!(dbus_send("   boolean false\n", ""), None);

    assert_eq!(probe(|_, _| Err(BoundedCommandError::Failed)), None);
}

const ITEM: &str = "/home/aiden/It's here, now/shot 1.png";

/// Reveals [`ITEM`] where a file manager is running and shows items as `shows` says: what it was
/// asked to show, and the folders opened instead.
fn reveal(program: &str, running: bool, shows: Answer) -> (Vec<Vec<String>>, Vec<PathBuf>) {
    let (shown, opened) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
    let run = |client: &str, args: &[&str], deadline: Duration| {
        if client != program {
            return Err(BoundedCommandError::NotInstalled);
        }
        match (method(args), running) {
            ("ShowItems", _) => {
                assert!(deadline > Duration::from_secs(5), "the file manager may have to start first");
                shown.borrow_mut().push(args.iter().map(|arg| (*arg).to_owned()).collect());
                shows.clone()
            }
            ("NameHasOwner", true) => ok(if client == "gdbus" { "(true,)" } else { "   boolean true" }),
            ("NameHasOwner", false) => ok("(false,)"),
            _ => ok("([],)"),
        }
    };
    let result = reveal_item_in_folder(Path::new(ITEM), &run, &|folder| {
        opened.borrow_mut().push(folder.to_owned());
        Ok(())
    });
    assert_eq!(result, Ok(()));
    (shown.into_inner(), opened.into_inner())
}

/// ts: Linux calls showItemInFolder when org.freedesktop.FileManager1 is available
/// rust-only (a main v0.74 title): Linux calls showItemInFolder when org.freedesktop.FileManager1 is available
#[test]
fn linux_shows_the_item_when_a_file_manager_is_available() {
    // A quote or a comma in a name stays inside the one address.
    const URI: &str = "file:///home/aiden/It%27s%20here%2C%20now/shot%201.png";
    let (shown, opened) = reveal("gdbus", true, ok("()"));
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0][shown[0].len() - 2..], [format!("['{URI}']"), String::new()]);
    assert_eq!(opened, Vec::<PathBuf>::new());

    let (shown, opened) = reveal("dbus-send", true, ok(""));
    assert_eq!(shown[0][shown[0].len() - 2..], [format!("array:string:{URI}"), "string:".to_owned()]);
    assert_eq!(opened, Vec::<PathBuf>::new());
}

/// ts: Linux falls back to openPath on parent folder when FileManager1 is unavailable or showItemInFolder throws
/// rust-only (a main v0.74 title): Linux falls back to openPath on parent folder when FileManager1 is unavailable or showItemInFolder throws
#[test]
fn linux_opens_the_parent_folder_when_no_file_manager_answers_or_it_fails() {
    let folder = [PathBuf::from("/home/aiden/It's here, now")];
    let (shown, opened) = reveal("gdbus", false, ok("()"));
    assert_eq!((shown.len(), opened.as_slice()), (0, folder.as_slice()));
    let (shown, opened) = reveal("gdbus", true, Err(BoundedCommandError::Failed));
    assert_eq!((shown.len(), opened.as_slice()), (1, folder.as_slice()));
}

/// ts: Linux reports a failure when the parent folder cannot be opened either
/// rust-only (a main v0.74 title): Linux reports a failure when the parent folder cannot be opened either
#[test]
fn linux_reports_a_failure_when_the_parent_folder_cannot_be_opened_either() {
    let result = reveal_item_in_folder(Path::new(ITEM), &|_, _, _| Err(BoundedCommandError::NotInstalled), &|folder| {
        Err(format!("No application is registered for {}", folder.display()))
    });
    assert_eq!(result, Err("The folder could not be opened.".to_owned()));
}
