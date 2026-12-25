//! Helper version reclamation and pruning (local and remote SSH script).
//! Port of `main/services/devices/device-tool-maintenance.ts`.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use crate::device_toolchain::device_node_environment;

pub const DEVICE_TOOL_MAINTENANCE_SCRIPT: &str = r#"
const maintenanceFs = require('node:fs');
const maintenancePath = require('node:path');
const maintenanceAlive = pid => {
  try { process.kill(pid, 0); return true; }
  catch (error) { return error.code !== 'ESRCH'; }
};
async function withToolMaintenance(root, operation) {
  maintenanceFs.mkdirSync(root, { recursive: true });
  const lock = maintenancePath.join(root, '.maintenance-lock');
  const nonce = require('node:crypto').randomUUID();
  const ownerFile = process.pid + '.' + nonce + '.json';
  const candidate = lock + '.' + nonce;
  const deadline = Date.now() + 30000;
  const removeEmptyLock = () => {
    try { maintenanceFs.rmdirSync(lock); }
    catch (error) { if (!['ENOENT', 'ENOTEMPTY', 'EEXIST', 'EPERM'].includes(error.code)) throw error; }
  };
  maintenanceFs.mkdirSync(candidate);
  try {
    maintenanceFs.writeFileSync(maintenancePath.join(candidate, ownerFile), JSON.stringify({ pid: process.pid }));
    while (true) {
      try {
        maintenanceFs.renameSync(candidate, lock);
        break;
      } catch (error) {
        if (!['EEXIST', 'ENOTEMPTY', 'EPERM', 'EACCES'].includes(error.code)) throw error;
        let files = [];
        try { files = maintenanceFs.readdirSync(lock); } catch (error) { if (error.code !== 'ENOENT') throw error; }
        if (files.length === 1) {
          const previousFile = maintenancePath.join(lock, files[0]);
          let previous;
          try { previous = JSON.parse(maintenanceFs.readFileSync(previousFile, 'utf8')); } catch {}
          if (Number.isSafeInteger(previous?.pid) && previous.pid > 0 && !maintenanceAlive(previous.pid)) {
            try { maintenanceFs.unlinkSync(previousFile); } catch (error) { if (error.code !== 'ENOENT') throw error; }
          }
        }
        removeEmptyLock();
        if (Date.now() >= deadline) throw Error('Device tool maintenance is locked. Try again when the other operation finishes.');
        await new Promise(resolve => setTimeout(resolve, 50));
      }
    }
    try { return await operation(); }
    finally {
      maintenanceFs.unlinkSync(maintenancePath.join(lock, ownerFile));
      removeEmptyLock();
    }
  } finally {
    maintenanceFs.rmSync(candidate, { recursive: true, force: true });
  }
}
function pruneTools(root, specs, flat, keepPrevious) {
  return withToolMaintenance(root, () => {
    const scan = require('node:child_process').spawnSync('ps', ['-ax', '-o', 'command='], { encoding: 'utf8', timeout: 10000 });
    if (scan.status !== 0 || !scan.stdout) throw Error('Could not list running processes, so no helper versions were removed.');
    const removing = '.removing-';
    const removed = [];
    for (const [name, required] of specs) {
      const parent = flat ? root : maintenancePath.join(root, name);
      let names;
      try { names = maintenanceFs.readdirSync(parent); } catch { continue; }
      for (const item of names) {
        if (item.startsWith(removing)) maintenanceFs.rmSync(maintenancePath.join(parent, item), { recursive: true, force: true });
      }
      const completed = [];
      for (const item of names) {
        const version = flat ? (item.startsWith(name + '@') ? item.slice(name.length + 1) : '') : item;
        if (!/^[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9.-]+)?$/.test(version)) continue;
        const directory = maintenancePath.join(parent, item);
        try {
          if (!maintenanceFs.lstatSync(directory).isDirectory()) continue;
          if (maintenanceFs.readFileSync(maintenancePath.join(directory, '.install-complete'), 'utf8').trim() !== version) continue;
          completed.push({ version, directory, modified: maintenanceFs.statSync(maintenancePath.join(directory, '.install-complete')).mtimeMs });
        } catch {}
      }
      if (keepPrevious && !completed.some(value => value.version === required)) continue;
      const previous = keepPrevious
        ? completed.filter(value => value.version !== required).sort((a, b) => b.modified - a.modified || b.version.localeCompare(a.version, 'en', { numeric: true }))[0]?.version
        : undefined;
      for (const { version, directory } of completed) {
        if (version === required || version === previous || scan.stdout.includes(directory + maintenancePath.sep)) continue;
        const aside = maintenancePath.join(parent, removing + maintenancePath.basename(directory));
        maintenanceFs.renameSync(directory, aside);
        maintenanceFs.rmSync(aside, { recursive: true, force: true });
        removed.push(name + '@' + version);
      }
    }
    return removed;
  });
}
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolMaintenancePolicy {
    Prune,
    Reclaim,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolMaintenanceSpec {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolMaintenanceResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", if detail.is_empty() { "Old helper versions could not be removed." } else { detail.as_str() })]
pub struct DeviceToolMaintenanceError {
    pub detail: String,
}

pub fn tool_maintenance_program(
    tools_root: &Path,
    specs: &[ToolMaintenanceSpec],
    policy: ToolMaintenancePolicy,
    flat: bool,
) -> String {
    let pairs: Vec<[&str; 2]> = specs.iter().map(|s| [s.name.as_str(), s.version.as_str()]).collect();
    let root_json = serde_json::to_string(&tools_root.to_string_lossy().as_ref()).unwrap_or_default();
    let pairs_json = serde_json::to_string(&pairs).unwrap_or_default();
    let keep_previous = policy == ToolMaintenancePolicy::Reclaim;
    format!(
        "{DEVICE_TOOL_MAINTENANCE_SCRIPT}\npruneTools({root_json}, {pairs_json}, {flat}, {keep_previous})\n  .then(removed => console.log(JSON.stringify(removed)))\n  .catch(error => {{ console.error(error.message); process.exitCode = 1; }});\n"
    )
}

/// The script removes old helper versions; one that takes longer does not end. Main stops it after 60
/// seconds. Stopped half-way, a version is already out of use under `.removing-`, and the next run
/// deletes the rest of it.
const NODE_SCRIPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

pub fn run_node_script(node_path: &Path, script: &str) -> ToolMaintenanceResult {
    let mut env: HashMap<String, String> = HashMap::new();
    env.insert("PATH".to_string(), "/usr/bin:/bin:/usr/sbin:/sbin".to_string());
    let node_env = device_node_environment(&env, node_path);
    let mut cmd = Command::new(node_path);
    cmd.args(["-e", script]);
    cmd.env_clear();
    cmd.envs(node_env);
    match aiden_core::bounded_output(&mut cmd, NODE_SCRIPT_TIMEOUT, 16 * 1024 * 1024) {
        Ok(out) => ToolMaintenanceResult {
            code: out.status.map_or(124, |status| status.code().unwrap_or(1)),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        },
        Err(e) => ToolMaintenanceResult { code: 127, stdout: String::new(), stderr: e.to_string() },
    }
}

pub fn run_tool_maintenance_with_runner<F>(
    node_path: &Path,
    tools_root: &Path,
    specs: &[ToolMaintenanceSpec],
    policy: ToolMaintenancePolicy,
    mut runner: F,
) -> Result<Vec<String>, DeviceToolMaintenanceError>
where
    F: FnMut(&Path, &str) -> ToolMaintenanceResult,
{
    let program = tool_maintenance_program(tools_root, specs, policy, false);
    let result = runner(node_path, &program);
    if result.code != 0 {
        return Err(DeviceToolMaintenanceError { detail: result.stderr.trim().to_string() });
    }
    let parsed: Vec<String> = serde_json::from_str(result.stdout.trim()).unwrap_or_default();
    Ok(parsed)
}

pub fn run_tool_maintenance(
    node_path: &Path,
    tools_root: &Path,
    specs: &[ToolMaintenanceSpec],
    policy: ToolMaintenancePolicy,
) -> Result<Vec<String>, DeviceToolMaintenanceError> {
    run_tool_maintenance_with_runner(node_path, tools_root, specs, policy, run_node_script)
}
