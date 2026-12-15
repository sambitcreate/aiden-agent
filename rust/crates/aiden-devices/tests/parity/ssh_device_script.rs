//! port-of: main/services/devices/ssh-device-script.test.ts

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aiden_devices::device_toolchain::{AGENT_DEVICE, DEVICE_HUB};
use aiden_devices::ssh_device_script::{
    SSH_MISSING_TOOL_EXIT, SshDeviceScriptMode, quote_remote_arg, remote_device_script, remote_exec_script,
};
use serde_json::Value;
use tempfile::{TempDir, tempdir};

fn find_node() -> PathBuf {
    for cand in ["/opt/homebrew/bin/node", "/usr/local/bin/node", "/usr/bin/node"] {
        if Path::new(cand).exists() {
            return PathBuf::from(cand);
        }
    }
    let out = Command::new("/bin/sh").args(["-lc", "command -v node"]).output().expect("node lookup");
    PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

struct FakeHost {
    _dir: TempDir,
    home: PathBuf,
    bin: PathBuf,
    node: PathBuf,
}

impl FakeHost {
    fn new(with_npm: bool, with_xcrun: bool) -> Self {
        let dir = tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let bin = home.join("bin");
        let node = find_node();
        fs::create_dir_all(&bin).unwrap();
        if with_xcrun {
            write_executable(&bin.join("xcrun"), "#!/bin/sh\nexit 0\n");
        }
        if with_npm {
            let hub_js = r#"import http from "node:http";
const port = Number(process.argv[process.argv.indexOf("--port") + 1]);
http.createServer((req, res) => { res.statusCode = req.url === "/readyz" ? 200 : 404; res.end(); }).listen(port, "127.0.0.1");
"#;
            let npm_script = format!(
                "#!{}\nconst fs = require('node:fs');\nconst path = require('node:path');\nconst args = process.argv.slice(2);\nif (args[0] === '--version') {{ console.log('10.9.0'); process.exit(0); }}\nconst prefix = args[args.indexOf('--prefix') + 1];\nconst spec = args[args.length - 1];\nconst name = spec.slice(0, spec.lastIndexOf('@'));\nconst entry = name === 'expo-device-hub' ? ['dist', 'server', 'cli.mjs'] : ['bin', 'agent-device.mjs'];\nconst file = path.join(prefix, 'node_modules', name, ...entry);\nfs.mkdirSync(path.dirname(file), {{ recursive: true }});\nfs.writeFileSync(file, {});\n",
                node.display(),
                serde_json::to_string(hub_js).unwrap()
            );
            write_executable(&bin.join("npm"), &npm_script);
        }
        Self { _dir: dir, home, bin, node }
    }

    fn run(&self, mode: SshDeviceScriptMode, allow_install: bool, owner: &str) -> (i32, String, String) {
        let script = remote_device_script(owner, mode, allow_install);
        let mut child = Command::new(&self.node)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        (
            output.status.code().unwrap_or(1),
            String::from_utf8_lossy(&output.stdout).to_string(),
            String::from_utf8_lossy(&output.stderr).to_string(),
        )
    }

    fn install_stub(&self, name: &str, version: &str, entry: &[&str]) {
        let dir = self.home.join(".aiden/devices/tools").join(format!("{name}@{version}"));
        let mut file = dir.join("node_modules").join(name);
        for seg in entry {
            file.push(seg);
        }
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "").unwrap();
        fs::write(dir.join(".install-complete"), format!("{version}\n")).unwrap();
    }
}

fn readyz_open(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _res = stream.write_all(b"GET /readyz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    let mut buf = [0u8; 64];
    let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).contains("200")
}

/// ts: the probe reports Node, iOS support, and installed versions without installing anything
#[test]
fn probe_reports_node_ios_and_installed_versions() {
    let host = FakeHost::new(true, true);
    host.install_stub(DEVICE_HUB.name, "0.11.0", &["dist", "server", "cli.mjs"]);
    let (code, stdout, stderr) = host.run(SshDeviceScriptMode::Probe, false, "owner-1");
    assert_eq!(code, 0, "{stderr}");
    let probe: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert!(probe["nodeVersion"].as_str().unwrap().contains('.'));
    assert_eq!(probe["platforms"][0]["platform"], "ios");
    assert_eq!(probe["platforms"][0]["available"], cfg!(target_os = "macos"));
    assert_eq!(probe["tools"]["hub"]["requiredVersion"], DEVICE_HUB.version);
    assert_eq!(probe["tools"]["hub"]["installedVersions"], serde_json::json!(["0.11.0"]));
    assert_eq!(probe["tools"]["agent"]["installedVersions"], serde_json::json!([]));
    let tools: Vec<_> = fs::read_dir(host.home.join(".aiden/devices/tools"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(tools, vec![format!("{}@0.11.0", DEVICE_HUB.name)]);
}

/// ts: a missing npm is a clear, actionable probe failure
#[test]
fn missing_npm_is_clear_probe_failure() {
    let host = FakeHost::new(false, true);
    let (code, _stdout, stderr) = host.run(SshDeviceScriptMode::Probe, false, "owner-1");
    assert_eq!(code, 1);
    assert!(stderr.contains("npm was not found on the host's non-interactive SSH PATH"));
}

/// ts: a start without install approval stops at a missing helper and never runs npm
#[test]
fn start_without_approval_stops_at_missing_helper() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let host = FakeHost::new(true, true);
    let (code, _stdout, stderr) = host.run(SshDeviceScriptMode::Start, false, "owner-1");
    assert_eq!(code, SSH_MISSING_TOOL_EXIT);
    assert!(stderr.contains(&format!("missing-tool:{}", DEVICE_HUB.name)));
    assert!(!host.home.join(".aiden/devices/tools").exists());
}

/// ts: an approved start installs the pinned hub, reclaims old versions, and stop ends it
#[test]
fn approved_start_installs_reclaims_and_stops() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let host = FakeHost::new(true, true);
    host.install_stub(DEVICE_HUB.name, "0.10.0", &["dist", "server", "cli.mjs"]);
    host.install_stub(DEVICE_HUB.name, "0.11.0", &["dist", "server", "cli.mjs"]);
    let (code, stdout, stderr) = host.run(SshDeviceScriptMode::Start, true, "owner-1");
    assert_eq!(code, 0, "{stderr}");
    let value: Value = serde_json::from_str(stdout.trim()).unwrap();
    let port = value["hubPort"].as_u64().unwrap() as u16;
    assert!(readyz_open(port));
    assert_eq!(value["tools"]["hub"]["installedVersions"], serde_json::json!(["0.11.0", DEVICE_HUB.version]));
    assert_eq!(value["tools"]["hub"]["runningVersion"], DEVICE_HUB.version);

    let (code2, stdout2, _) = host.run(SshDeviceScriptMode::Start, false, "owner-1");
    assert_eq!(code2, 0);
    let again: Value = serde_json::from_str(stdout2.trim()).unwrap();
    assert_eq!(again["hubPort"].as_u64().unwrap() as u16, port);

    let (stop_code, _, stop_err) = host.run(SshDeviceScriptMode::Stop, false, "owner-1");
    assert_eq!(stop_code, 0, "{stop_err}");
    let (mu, cv) = (std::sync::Mutex::new(()), std::sync::Condvar::new());
    let _wait = cv.wait_timeout(mu.lock().unwrap(), std::time::Duration::from_millis(200));
    assert!(!readyz_open(port));
}

/// ts: another owner's hub on the same host is left running
#[test]
fn another_owners_hub_is_left_running() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let host = FakeHost::new(true, true);
    let (_, s1, _) = host.run(SshDeviceScriptMode::Start, true, "mine");
    let (_, s2, _) = host.run(SshDeviceScriptMode::Start, false, "theirs");
    let p1 = serde_json::from_str::<Value>(s1.trim()).unwrap()["hubPort"].as_u64().unwrap() as u16;
    let p2 = serde_json::from_str::<Value>(s2.trim()).unwrap()["hubPort"].as_u64().unwrap() as u16;
    assert_ne!(p1, p2);
    host.run(SshDeviceScriptMode::Stop, false, "mine");
    assert!(readyz_open(p2));
    host.run(SshDeviceScriptMode::Stop, false, "theirs");
}

/// ts: the agent-device version a host reports matches the pinned one
#[test]
fn agent_device_version_matches_pinned() {
    let script = remote_device_script("o", SshDeviceScriptMode::Probe, false);
    assert!(script.contains(&format!("\"{}\"", AGENT_DEVICE.version)));
}

/// ts: remote commands survive the remote shell exactly as passed
#[test]
fn remote_commands_survive_shell_verbatim() {
    let args = ["%s|", "it's", "$HOME", "a b", "`id`", "--"];
    let mut env = BTreeMap::new();
    env.insert("AIDEN_X".to_string(), "y'z".to_string());
    let script = remote_exec_script("printf", &args, &env);
    let remote = format!("sh -c {}", quote_remote_arg(&script));
    let out = Command::new("/bin/sh").args(["-c", &remote]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "it's|$HOME|a b|`id`|--|");

    let env_script = remote_exec_script("printenv", &["AIDEN_X"], &env);
    let remote_env = format!("sh -c {}", quote_remote_arg(&env_script));
    let out_env = Command::new("/bin/sh").args(["-c", &remote_env]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out_env.stdout).trim(), "y'z");
}
