//! The command line: `serve [--profile-dir <dir>] [--port <n>]`, `pair [...]`, `status [...]` and
//! `revoke <device-id> [--profile-dir <dir>]`.
//! The environment is read once into an [`EnvSnapshot`]; nothing below reads it again.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::{EnvSnapshot, Platform, RandomIds, SystemClock};
use aiden_json::Value;
use aiden_profile::{HostProbe, LeaseError, LockOwner, ProfileLease, RealHost, RuntimeProfileInput};
use aiden_remote_host::lan_hostname::{LanPlatform, lan_hostnames};
use aiden_remote_host::pairing::PairingState;
use aiden_remote_server::server::{BindMode, DRAIN_TIMEOUT};
use tokio_util::sync::CancellationToken;

use crate::guard::{ProfileSnapshot, SINGLETON_POLL, disallowed_writes, watch_singleton};
use crate::host::{Host, HostOptions, log_line};

const USAGE: &str = "usage: aiden-server <serve|pair|status|revoke <device-id>> [--profile-dir <dir>] [--port <n>]";

/// Parsed arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// `serve`, `pair` or `status`.
    pub command: String,
    /// `--profile-dir` (Electron's `--user-data-dir`).
    pub profile_dir: Option<String>,
    /// `--port`.
    pub port: Option<u16>,
    /// `revoke`'s paired device id.
    pub device_id: Option<String>,
}

/// Parses `argv` (without the program name).
pub fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut iter = argv.iter();
    let command = iter.next().cloned().ok_or_else(|| USAGE.to_owned())?;
    if !matches!(command.as_str(), "serve" | "pair" | "status" | "revoke") {
        return Err(USAGE.to_owned());
    }
    let device_id = if command == "revoke" {
        Some(
            iter.next()
                .filter(|id| !id.starts_with("--"))
                .cloned()
                .ok_or_else(|| "Provide a paired device id.".to_owned())?,
        )
    } else {
        None
    };
    let mut args = Args { command, profile_dir: None, port: None, device_id };
    while let Some(flag) = iter.next() {
        let value = iter.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--profile-dir" => args.profile_dir = Some(value.clone()),
            "--port" => {
                let port: u16 = value.parse().map_err(|_| "--port must be 1-65534 and even".to_owned())?;
                if port == 0 || !port.is_multiple_of(2) || port == u16::MAX {
                    return Err("--port must be 1-65534 and even".to_owned());
                }
                args.port = Some(port);
            }
            _ => return Err(USAGE.to_owned()),
        }
    }
    Ok(args)
}

/// The profile folders for `args` under `env`.
pub struct Paths {
    /// Profile id.
    pub profile: aiden_profile::RuntimeProfileId,
    /// userData.
    pub user_data: PathBuf,
    /// Portable root.
    pub config_dir: PathBuf,
    /// Home.
    pub home: PathBuf,
}

/// `resolveRuntimeProfile` for this process.
pub fn resolve_paths(args: &Args, env: &EnvSnapshot) -> Result<Paths, String> {
    let home = aiden_profile::home_dir(env).ok_or_else(|| "HOME is not set.".to_owned())?;
    let app_data = aiden_profile::electron_app_data(Platform::current(), env, &home);
    let profile = aiden_profile::resolve_runtime_profile(&RuntimeProfileInput {
        app_data_path: &app_data,
        explicit_user_data_path: args.profile_dir.as_deref(),
        home_path: &home,
        is_packaged: !cfg!(debug_assertions),
        environment: env,
    })
    .map_err(|e| e.to_string())?;
    Ok(Paths { profile: profile.id, user_data: profile.user_data_path, config_dir: profile.config_dir, home })
}

fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    aiden_json::parse(&text).ok()
}

/// `status`: who holds the profile, the saved port and the paired-device count. No secrets.
pub fn status_text(paths: &Paths, probe: &dyn HostProbe) -> String {
    let electron = match aiden_profile::probe(&paths.user_data, probe) {
        Ok(LockOwner::Live { pid }) => format!("Aiden Agent (pid {pid})"),
        _ => "none".to_owned(),
    };
    let lease = match ProfileLease::acquire(&paths.user_data) {
        Ok(lease) => {
            lease.release().ok();
            "free".to_owned()
        }
        Err(LeaseError::Held) => "held by aiden-desktop or aiden-server".to_owned(),
        Err(LeaseError::Io(_)) => "unreadable".to_owned(),
    };
    let state = read_json(&paths.user_data.join("aiden-remote-v1.json"));
    let port = state.as_ref().and_then(|s| s.get("lanPort")).and_then(Value::as_f64).map_or_else(
        || "not set".to_owned(),
        |port| {
            let committed = state.as_ref().and_then(|s| s.get("lanPortCommitted")) == Some(&Value::Bool(true));
            format!("{port}{}", if committed { " (committed)" } else { "" })
        },
    );
    let paired = state.as_ref().and_then(|s| s.get("devices")).and_then(Value::as_array).map_or(0, |devices| {
        devices
            .iter()
            .filter(|d| {
                d.get("revokedAt").is_none_or(Value::is_null)
                    && matches!(
                        d.get("type").and_then(Value::as_str),
                        Some("iphone" | "ipad" | "android" | "mac" | "linux")
                    )
            })
            .count()
    });
    format!("profile lock: {electron}\nlease: {lease}\nport: {port}\npaired devices: {paired}\n")
}

async fn host_options(paths: &Paths, env: &EnvSnapshot) -> HostOptions {
    let probe = RealHost;
    let unix_name = probe.hostname();
    let platform = if cfg!(target_os = "macos") { LanPlatform::Darwin } else { LanPlatform::Other };
    let reader = |/* no args */| -> aiden_remote_host::util::BoxFut<'static, Result<String, String>> {
        Box::pin(async {
            let output = tokio::process::Command::new("/usr/sbin/scutil")
                .args(["--get", "LocalHostName"])
                .output()
                .await
                .map_err(|e| e.to_string())?;
            String::from_utf8(output.stdout).map_err(|e| e.to_string())
        })
    };
    let names = lan_hostnames(platform, &unix_name, &reader).await;
    HostOptions {
        user_data: paths.user_data.clone(),
        config_dir: paths.config_dir.clone(),
        home: paths.home.clone(),
        profile: paths.profile,
        clock: Arc::new(SystemClock::new()),
        ids: Arc::new(RandomIds),
        random: Arc::new(aiden_remote_crypto::OsRandom),
        state_deps: None,
        host_probe: Arc::new(RealHost),
        endpoint_host: names.endpoint.clone(),
        certificate_hostnames: names.certificate,
        computer_name: unix_name.trim_end_matches(".local").to_owned(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        child_env: aiden_tools::bounded_shell::agent_run_command_env(env),
        sse: aiden_remote_server::sse::SseTiming::default(),
        log: Arc::new(|entry| eprintln!("{}", log_line(entry))),
        identity_clock: None,
        tls_refresh_interval: crate::host::TLS_REFRESH_INTERVAL,
        port_candidates: None,
    }
}

async fn wait_for_stop(watch: tokio::task::JoinHandle<bool>) -> &'static str {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    let term = async {
        match terminate.as_mut() {
            Some(signal) => {
                signal.recv().await;
            }
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => "interrupted",
        () = term => "terminated",
        foreign = watch => if foreign.unwrap_or(false) { "Aiden Agent opened this profile" } else { "stopped" },
    }
}

async fn serve(args: &Args, paths: &Paths, env: &EnvSnapshot) -> Result<(), String> {
    let before = cfg!(debug_assertions).then(|| ProfileSnapshot::take(&paths.user_data, &paths.config_dir));
    let host = Host::open(host_options(paths, env).await).await.map_err(|e| e.to_string())?;
    let running = host.serve(args.port, BindMode::Wildcard).await.map_err(|e| e.to_string())?;
    let port = running.local_addr.port();
    println!("Aiden Remote is serving {}", host.endpoint(port));
    println!("Server pin {}", host.tls.server_spki_sha256);
    let mut discovery = match host.publish_discovery(port).await {
        Ok(discovery) => discovery,
        Err(error) => {
            host.stop(running, Duration::ZERO).await;
            return Err(error.to_string());
        }
    };
    let watch_stop = CancellationToken::new();
    let watch =
        tokio::spawn(watch_singleton(paths.user_data.clone(), Arc::new(RealHost), SINGLETON_POLL, watch_stop.clone()));
    let reason = wait_for_stop(watch).await;
    watch_stop.cancel();
    eprintln!("Stopping: {reason}.");
    if let Some(registration) = discovery.as_mut() {
        registration.stop();
    }
    host.stop(running, DRAIN_TIMEOUT).await;
    drop(host);
    if let Some(before) = before {
        let after = ProfileSnapshot::take(&paths.user_data, &paths.config_dir);
        let refused = disallowed_writes(&after.changed_since(&before), &paths.user_data, &paths.config_dir);
        debug_assert!(refused.is_empty(), "aiden-server wrote outside WriteAllowlist::server(): {refused:?}");
    }
    Ok(())
}

/// Renders `payload` as a terminal QR code.
pub fn terminal_qr(payload: &str) -> Result<String, String> {
    let code = qrcode::QrCode::new(payload.as_bytes()).map_err(|e| e.to_string())?;
    Ok(code.render::<qrcode::render::unicode::Dense1x2>().quiet_zone(true).build())
}

async fn pair(args: &Args, paths: &Paths, env: &EnvSnapshot) -> Result<(), String> {
    let host = Host::open(host_options(paths, env).await).await.map_err(|e| e.to_string())?;
    let running = host.serve(args.port, BindMode::Wildcard).await.map_err(|e| e.to_string())?;
    let port = running.local_addr.port();
    let (_session, payload, manual) = host.begin_pairing(port).map_err(|e| e.to_string())?;
    println!("{}", terminal_qr(&payload)?);
    println!("Scan with Aiden On The Go, or enter the setup code {manual}.");
    println!("This window closes in 5 minutes.");
    let outcome = loop {
        match host.pairing.status().map(|s| (s.state, s.device_id)) {
            Some((PairingState::Finishing, Some(_))) => break Ok("Paired."),
            Some((PairingState::Expired, _)) | None => break Err("The pairing window expired.".to_owned()),
            Some((PairingState::Failed, _)) => break Err("Pairing failed. Try again.".to_owned()),
            _ => {}
        }
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break Err("Pairing cancelled.".to_owned()),
            () = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    };
    host.pairing.close(None);
    host.stop(running, Duration::from_secs(5)).await;
    outcome.map(|message| println!("{message}"))
}

/// `remote revoke <id>`: the runtime revocation transaction (`revokeAidenRemoteRuntimeDevice`)
/// on this profile. The credential stops working at once; pair again to restore access.
async fn revoke(args: &Args, paths: &Paths, env: &EnvSnapshot) -> Result<(), String> {
    let device_id = args.device_id.as_deref().ok_or_else(|| "Provide a paired device id.".to_owned())?;
    let host = Host::open(host_options(paths, env).await).await.map_err(|e| e.to_string())?;
    let revoked = host.revoke_device(device_id).await.map_err(|e| e.to_string())?;
    println!("{}", aiden_json::to_string(&aiden_json::json!({ "revoked": revoked })));
    Ok(())
}

/// The process entry point.
pub fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let env = EnvSnapshot::capture_all();
    let paths = match resolve_paths(&args, &env) {
        Ok(paths) => paths,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if args.command == "status" {
        print!("{}", status_text(&paths, &RealHost));
        return ExitCode::SUCCESS;
    }
    let runtime = aiden_remote_server::server::RemoteRuntime::default();
    let runtime = match runtime.get() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Aiden could not start: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(async {
        match args.command.as_str() {
            "pair" => pair(&args, &paths, &env).await,
            "revoke" => revoke(&args, &paths, &env).await,
            _ => serve(&args, &paths, &env).await,
        }
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn revoke_takes_the_device_id_before_its_flags() {
        let args = parse_args(&argv(&["revoke", "device-1", "--profile-dir", "/tmp/p"])).unwrap();
        assert_eq!(args.device_id.as_deref(), Some("device-1"));
        assert_eq!(args.profile_dir.as_deref(), Some("/tmp/p"));
        assert_eq!(parse_args(&argv(&["revoke"])).unwrap_err(), "Provide a paired device id.");
        assert_eq!(
            parse_args(&argv(&["revoke", "--profile-dir", "/tmp/p"])).unwrap_err(),
            "Provide a paired device id."
        );
        assert_eq!(parse_args(&argv(&["serve"])).unwrap().device_id, None);
    }
}
