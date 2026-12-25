//! `aiden-pty`: keeps terminal shells running while Aiden restarts.
//!
//! - `aiden-pty daemon --runtime-dir <folder> --name <id>` serves one app until it is gone.
//! - `aiden-pty exec -- <program> [args]` makes its standard input the controlling terminal and
//!   becomes `program`. A running helper starts shells through the installed file, which an update
//!   may have replaced: this command's meaning must not change.
#![forbid(unsafe_code)]

use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::time::Duration;

use aiden_terminal::helper::daemon;
use aiden_terminal::helper::protocol::{HANDOFF_TTL_MS, IMPLEMENTATION, PROTOCOL_VERSION, REVISION};

/// What a shell reports for a command it could not run.
const CANNOT_RUN: u8 = 127;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    let rest: Vec<_> = args.collect();
    let failure = match command.as_ref().and_then(|command| command.to_str()) {
        Some("exec") => become_shell(&rest),
        Some("daemon") => match parse_daemon(&rest).map(|options| daemon::run(&options)) {
            Some(Ok(())) => return ExitCode::SUCCESS,
            Some(Err(error)) => error.to_string(),
            None => "usage: aiden-pty daemon --runtime-dir <folder> --name <id>".to_owned(),
        },
        Some("--version") => {
            println!("{IMPLEMENTATION} protocol {PROTOCOL_VERSION} revision {REVISION}");
            return ExitCode::SUCCESS;
        }
        _ => "aiden-pty is started by Aiden.".to_owned(),
    };
    eprintln!("{failure}");
    ExitCode::from(CANNOT_RUN)
}

/// Returns only if `program` could not be started, with the reason.
fn become_shell(args: &[std::ffi::OsString]) -> String {
    let Some((program, args)) = args.strip_prefix(&["--".into()]).and_then(|rest| rest.split_first()) else {
        return "usage: aiden-pty exec -- <program> [args]".to_owned();
    };
    // A new session, so the terminal can be its controlling terminal and Ctrl+C reaches only it.
    let session = rustix::process::setsid().and_then(|_| rustix::process::ioctl_tiocsctty(std::io::stdin()));
    if let Err(error) = session {
        return format!("Could not take the terminal: {error}");
    }
    if let Err(error) = aiden_terminal::signals::restore_for_exec() {
        eprintln!("Ctrl+C may not work here: {error}");
    }
    format!("{}: {}", program.to_string_lossy(), Command::new(program).args(args).exec())
}

fn parse_daemon(args: &[std::ffi::OsString]) -> Option<daemon::Options> {
    let (mut root, mut name, mut ttl) = (None, None, HANDOFF_TTL_MS);
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let value = args.next()?;
        match flag.to_str()? {
            "--runtime-dir" => root = Some(PathBuf::from(value)),
            "--name" => name = Some(value.to_str()?.to_owned()),
            "--handoff-ttl-ms" => ttl = value.to_str()?.parse().ok()?,
            _ => return None,
        }
    }
    let root = root.filter(|root| root.is_absolute())?;
    Some(daemon::Options { root, name: name?, handoff_ttl: Duration::from_millis(ttl) })
}
