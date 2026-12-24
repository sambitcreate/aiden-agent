//! The Browser panel's Local servers (`BrowserService.observeTerminalOutput` and
//! `updateServers` in `main/services/browser/service.ts`, `observeTerminalOutputForBrowser` in
//! `main/index.ts`): loopback URLs a workspace terminal printed, merged after design mode's
//! servers. Only printed text is read; no port is scanned or probed.

use std::collections::HashMap;

use aiden_browser::core_helpers::{browser_local_servers, merge_browser_servers};
use aiden_browser::types::BrowserServer;

use crate::app::App;

/// Per-workspace output tails and the servers found in them.
#[derive(Debug, Clone, Default)]
pub struct BrowserServerDiscovery {
    /// `terminalTails`: the last 8 KiB of output per workspace, across its terminals.
    tails: HashMap<String, String>,
    /// `terminalServers`: what each workspace's terminals printed, newest first.
    terminal: HashMap<String, Vec<BrowserServer>>,
    /// `designServers`: design mode's running apps per workspace.
    design: HashMap<String, Vec<BrowserServer>>,
    /// Running output count already read, per terminal pane id.
    seen: HashMap<usize, u64>,
}

const TAIL_CHARS: usize = 8_192;
const MAX_WORKSPACES: usize = 100;

impl BrowserServerDiscovery {
    /// `observeTerminalOutput(workspaceId, data)`: returns the workspace's merged server list when
    /// this output announced a server.
    pub fn observe_terminal_output(&mut self, workspace_id: &str, data: &str) -> Option<Vec<BrowserServer>> {
        let previous = self.tails.remove(workspace_id).unwrap_or_default();
        let tail = last_chars(&format!("{previous}{data}"), TAIL_CHARS);
        self.tails.insert(workspace_id.to_owned(), tail.clone());
        evict_oldest(&mut self.tails, workspace_id);
        // Only output near a URL scheme can announce a server.
        let window = last_chars(&tail, data.chars().count() + 256);
        if !window.contains("://") {
            return None;
        }
        let servers = browser_local_servers(&tail);
        if servers.is_empty() {
            return None;
        }
        let terminal = merge_browser_servers(&servers, self.terminal.get(workspace_id).map_or(&[], Vec::as_slice));
        self.terminal.insert(workspace_id.to_owned(), terminal);
        evict_oldest(&mut self.terminal, workspace_id);
        Some(self.servers(workspace_id))
    }

    /// `setDesignServers`: returns the merged list when it changed.
    pub fn set_design_servers(&mut self, workspace_id: &str, servers: &[BrowserServer]) -> Option<Vec<BrowserServer>> {
        if self.design.get(workspace_id).map_or(servers.is_empty(), |known| known.as_slice() == servers) {
            return None;
        }
        if servers.is_empty() {
            self.design.remove(workspace_id);
        } else {
            self.design.insert(workspace_id.to_owned(), servers.to_vec());
        }
        Some(self.servers(workspace_id))
    }

    /// `mergeBrowserServers(designServers, terminalServers)` for one workspace.
    pub fn servers(&self, workspace_id: &str) -> Vec<BrowserServer> {
        merge_browser_servers(
            self.design.get(workspace_id).map_or(&[], Vec::as_slice),
            self.terminal.get(workspace_id).map_or(&[], Vec::as_slice),
        )
    }
}

fn last_chars(text: &str, count: usize) -> String {
    let total = text.chars().count();
    text.chars().skip(total.saturating_sub(count)).collect()
}

/// Maps keep at most 100 workspaces, dropping an arbitrary other one (TS drops the oldest key).
fn evict_oldest<V>(map: &mut HashMap<String, V>, keep: &str) {
    if map.len() > MAX_WORKSPACES
        && let Some(victim) = map.keys().find(|key| key.as_str() != keep).cloned()
    {
        map.remove(&victim);
    }
}

/// Reads new terminal output from every pane and publishes changed server lists to the browser
/// service, as main's terminal output observer does. Returns whether the visible list changed.
pub fn poll(s: &mut App) -> bool {
    let mut announced: Vec<(String, Vec<BrowserServer>)> = Vec::new();
    let live: Vec<usize> = s.terminal.all_panes().map(|pane| pane.id).collect();
    s.browser.servers.seen.retain(|id, _| live.contains(id));
    for pane in s.terminal.all_panes() {
        let seen = s.browser.servers.seen.get(&pane.id).copied().unwrap_or(0);
        let Some((data, total)) = pane.output_since(seen) else {
            continue;
        };
        s.browser.servers.seen.insert(pane.id, total);
        if let Some(servers) = s.browser.servers.observe_terminal_output(&pane.workspace_id, &data) {
            announced.push((pane.workspace_id.clone(), servers));
        }
    }
    let mut changed = false;
    for (workspace_id, servers) in announced {
        if s.services.browser.get_state(&workspace_id).servers == servers {
            continue;
        }
        let state = s.services.browser.set_servers(&workspace_id, servers);
        if workspace_id == s.active_browser_workspace_id() {
            s.accept_browser_snapshot(state);
            changed = true;
        }
    }
    changed
}
