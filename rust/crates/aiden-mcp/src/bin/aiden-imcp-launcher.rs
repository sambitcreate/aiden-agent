//! Port of `native/imcp-launcher/main.swift`: the trusted launcher for the iMCP Mac app connector.
//!
//! The desktop has already approved the path. The launcher verifies the bundle on disk before
//! anything runs:
//!
//! - the path is exactly `…/iMCP.app/Contents/MacOS/imcp-server` and resolves (symlinks included) to
//!   the server inside the resolved Applications folder's `iMCP.app`;
//! - both the bundle (`co.dododo.iMCP`) and the executable (`imcp-server`) satisfy the same code
//!   requirement the Swift launcher checks: Apple-anchored Developer ID signature from the vendor's
//!   team. A replaced executable, an ad-hoc signature or another team's app fails.
//!
//! `aiden-imcp-launcher --check <server>` exits 0 only when those checks pass.
//! `aiden-imcp-launcher <server>` verifies and then `exec`s the server, so the transport's
//! SIGTERM/SIGKILL reaches the server itself and no orphan outlives the launcher.
//!
//! Deviation from Swift: the launcher cannot attach a `LaunchCodeRequirement` to the exec (that
//! needs Foundation), so a replacement between the check and the exec is caught only by the check.

use aiden_core::spawn_lock::SpawnLocked as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SERVER_SUFFIX: &str = "/iMCP.app/Contents/MacOS/imcp-server";
const TEAM: &str = "TTY35UM57S";

fn reject() -> ! {
    eprintln!("Aiden could not verify the signed iMCP app and server. Reinstall iMCP and try again.");
    std::process::exit(1);
}

/// The code requirement `main.swift` builds for `identifier`.
fn requirement(identifier: &str) -> String {
    format!(
        "=anchor apple generic and identifier \"{identifier}\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{TEAM}\""
    )
}

fn satisfies(path: &Path, identifier: &str) -> bool {
    Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "-R"])
        .arg(requirement(identifier))
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status_locked()
        .is_ok_and(|status| status.success())
}

/// The bundle of a server path that has exactly the iMCP layout and does not escape it via links.
fn verified_layout(command: &str) -> Option<(PathBuf, PathBuf)> {
    if !command.ends_with(SERVER_SUFFIX) {
        return None;
    }
    let executable = PathBuf::from(command);
    let bundle = executable.parent()?.parent()?.parent()?.to_path_buf();
    let applications = std::fs::canonicalize(bundle.parent()?).ok()?;
    let resolved = std::fs::canonicalize(&executable).ok()?;
    (resolved == applications.join("iMCP.app/Contents/MacOS/imcp-server")).then_some((executable, bundle))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (check_only, command) = match args.as_slice() {
        [flag, command] if flag == "--check" => (true, command.clone()),
        [command] => (false, command.clone()),
        _ => reject(),
    };
    let Some((executable, bundle)) = verified_layout(&command) else { reject() };
    if !satisfies(&bundle, "co.dododo.iMCP") || !satisfies(&executable, "imcp-server") {
        reject();
    }
    if check_only {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // `exec` only returns on failure.
        drop(Command::new(&executable).exec());
    }
    reject();
}
