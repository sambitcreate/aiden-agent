//! "Show in folder" on Linux (`main/services/reveal-in-folder.ts`): the desktop's file manager
//! selects the item when one answers on the session bus, and otherwise (minimal Wayland desktops)
//! the folder that holds it is opened.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use aiden_core::{BoundedCommandError, run_bounded_command};

const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
/// D-Bus's own answer timeout: the call may have to start the file manager first.
const SHOW_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_ANSWER_BYTES: u64 = 256 * 1024;

/// Runs a D-Bus client: its program, arguments and deadline.
pub type RunBusClient<'a> = &'a dyn Fn(&str, &[&str], Duration) -> Result<String, BoundedCommandError>;

/// The D-Bus client this computer has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusClient {
    Gdbus,
    DbusSend,
}

impl BusClient {
    /// Asks the bus itself.
    fn ask(self, run: RunBusClient<'_>, method: &str, name: Option<&str>) -> Result<String, BoundedCommandError> {
        let method = format!("org.freedesktop.DBus.{method}");
        match self {
            Self::Gdbus => {
                let mut args = vec!["call", "--session", "--dest", "org.freedesktop.DBus"];
                args.extend(["--object-path", "/org/freedesktop/DBus", "--method", &method]);
                args.extend(name);
                run("gdbus", &args, PROBE_TIMEOUT)
            }
            Self::DbusSend => {
                let name = name.map(|name| format!("string:{name}"));
                let mut args = vec!["--session", "--print-reply", "--dest=org.freedesktop.DBus"];
                args.extend(["/org/freedesktop/DBus", &method]);
                args.extend(name.as_deref());
                run("dbus-send", &args, PROBE_TIMEOUT)
            }
        }
    }

    /// Whether the file manager runs or can be started.
    fn has_file_manager(self, run: RunBusClient<'_>) -> Result<bool, BoundedCommandError> {
        let owned = self.ask(run, "NameHasOwner", Some(FILE_MANAGER))?;
        let owned = match self {
            Self::Gdbus => owned.contains("(true,)"),
            Self::DbusSend => owned.split_whitespace().collect::<Vec<_>>().windows(2).any(|w| w == ["boolean", "true"]),
        };
        if owned {
            return Ok(true);
        }
        let startable = self.ask(run, "ListActivatableNames", None)?;
        Ok(startable.contains(&format!("\"{FILE_MANAGER}\""))
            || (self == Self::Gdbus && startable.contains(&format!("'{FILE_MANAGER}'"))))
    }

    /// `org.freedesktop.FileManager1.ShowItems([uri], "")`.
    fn show_item(self, run: RunBusClient<'_>, uri: &str) -> Result<(), BoundedCommandError> {
        const OBJECT: &str = "/org/freedesktop/FileManager1";
        const METHOD: &str = "org.freedesktop.FileManager1.ShowItems";
        match self {
            Self::Gdbus => {
                let uris = format!("['{uri}']");
                let args = ["call", "--session", "--dest", FILE_MANAGER, "--object-path", OBJECT, "--method", METHOD];
                let args: Vec<&str> = args.into_iter().chain([uris.as_str(), ""]).collect();
                run("gdbus", &args, SHOW_TIMEOUT)
            }
            Self::DbusSend => {
                let uris = format!("array:string:{uri}");
                let destination = format!("--dest={FILE_MANAGER}");
                let args = ["--session", "--print-reply", &destination, OBJECT, METHOD, &uris, "string:"];
                run("dbus-send", &args, SHOW_TIMEOUT)
            }
        }
        .map(|_| ())
    }
}

/// `hasLinuxFileManagerDbusService`: the client that reaches a file manager, or `None`.
/// `dbus-send` is asked only where `gdbus` is not installed.
pub fn file_manager_on_the_bus(run: RunBusClient<'_>) -> Option<BusClient> {
    let client = |client: BusClient| client.has_file_manager(run).map(|found| found.then_some(client));
    match client(BusClient::Gdbus) {
        Err(BoundedCommandError::NotInstalled) => client(BusClient::DbusSend).ok().flatten(),
        answer => answer.ok().flatten(),
    }
}

/// `target` as a `file://` URI that both clients read as one plain value: a quote would end
/// `gdbus`'s string and a comma would split `dbus-send`'s list.
fn file_uri(target: &Path) -> Option<String> {
    let uri = url::Url::from_file_path(target).ok()?;
    Some(uri.as_str().replace('\'', "%27").replace(',', "%2C"))
}

/// `revealItemInFolder` on Linux.
///
/// # Errors
/// Neither the file manager nor the containing folder opened.
pub fn reveal_item_in_folder(
    target: &Path,
    run: RunBusClient<'_>,
    open_folder: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<(), String> {
    if let Some(uri) = file_uri(target)
        && let Some(client) = file_manager_on_the_bus(run)
        && client.show_item(run, &uri).is_ok()
    {
        return Ok(());
    }
    open_folder(target.parent().unwrap_or(target)).map_err(|_| "The folder could not be opened.".to_owned())
}

/// Runs a D-Bus client with nothing of Aiden's environment but the local session bus.
#[allow(clippy::disallowed_methods, reason = "process.env: the client needs the session's desktop bus address")]
fn run_bus_client(program: &str, args: &[&str], timeout: Duration) -> Result<String, BoundedCommandError> {
    let environment = std::env::vars().collect();
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(aiden_bots::capability::linux_desktop_bus_environment::linux_desktop_bus_environment(&environment));
    run_bounded_command(&mut command, timeout, MAX_ANSWER_BYTES)
}

/// Shows `target` on this desktop. Waits for D-Bus and the file manager: never on the UI thread.
///
/// # Errors
/// As [`reveal_item_in_folder`].
pub fn reveal_on_this_desktop(target: &Path) -> Result<(), String> {
    reveal_item_in_folder(target, &run_bus_client, &|folder| {
        let mut command = Command::new("xdg-open");
        let mut child = aiden_core::spawn_lock::spawn(command.arg(folder)).map_err(|error| error.to_string())?;
        let status = child.wait().map_err(|error| error.to_string())?;
        if status.success() { Ok(()) } else { Err(format!("xdg-open ended with {status}")) }
    })
}
