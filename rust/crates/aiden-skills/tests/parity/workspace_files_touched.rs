//! port-of: main/services/workspace-files-touched.test.ts

use std::sync::{Arc, Mutex};

use aiden_skills::core::*;
use aiden_skills::registry::{RegistryWorkspace, SkillRegistry, SkillRegistryDependencies};
use aiden_skills::workspace_files_touched::WorkspaceFilesTouched;
use async_trait::async_trait;

type Timers = Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>;

fn flush(timers: &Timers) {
    let due = std::mem::take(&mut *timers.lock().unwrap());
    for run in due {
        run();
    }
}

fn harness() -> (WorkspaceFilesTouched, Arc<Mutex<Vec<String>>>, Timers) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let timers = Timers::default();
    let (broadcast, scheduled) = (Arc::clone(&sent), Arc::clone(&timers));
    let notifier = WorkspaceFilesTouched::new(
        |_| {},
        move |id| broadcast.lock().unwrap().push(id.to_owned()),
        move |_, run| scheduled.lock().unwrap().push(run),
    );
    (notifier, sent, timers)
}

/// ts: a burst of edits in one workspace sends one notice after the burst
#[test]
fn a_burst_of_edits_in_one_workspace_sends_one_notice_after_the_burst() {
    let (notifier, sent, timers) = harness();
    notifier.notify(Some("ws-a"), "edit_file");
    notifier.notify(Some("ws-a"), "write_file");
    notifier.notify(Some("ws-a"), "run_command");
    assert!(sent.lock().unwrap().is_empty());
    flush(&timers);
    assert_eq!(*sent.lock().unwrap(), ["ws-a"]);
    notifier.notify(Some("ws-a"), "edit_file");
    flush(&timers);
    assert_eq!(*sent.lock().unwrap(), ["ws-a", "ws-a"]);
}

/// ts: each workspace gets its own notice
#[test]
fn each_workspace_gets_its_own_notice() {
    let (notifier, sent, timers) = harness();
    notifier.notify(Some("ws-a"), "edit_file");
    notifier.notify(Some("ws-b"), "codemode");
    flush(&timers);
    assert_eq!(*sent.lock().unwrap(), ["ws-a", "ws-b"]);
}

/// ts: reads and chats without a folder send nothing
#[test]
fn reads_and_chats_without_a_folder_send_nothing() {
    let (notifier, sent, timers) = harness();
    notifier.notify(Some("ws-a"), "read_file");
    notifier.notify(Some("ws-a"), "web_search");
    notifier.notify(None, "write_file");
    flush(&timers);
    assert!(sent.lock().unwrap().is_empty());
}

#[derive(Default)]
struct Skills {
    discovered: Mutex<Vec<DiscoveredSkill>>,
}

#[async_trait]
impl SkillRegistryDependencies for Skills {
    async fn list_builtin(&self) -> Vec<SkillRegistryCandidate> {
        Vec::new()
    }

    async fn get_workspace(&self, id: &str) -> Option<RegistryWorkspace> {
        Some(RegistryWorkspace {
            id: id.to_owned(),
            folder_path: Some("/trusted/ws-a".to_owned()),
            permission: WorkspacePermission::Ask,
            disabled_skills: Vec::new(),
        })
    }

    async fn is_enabled(&self) -> bool {
        true
    }

    async fn list_configured(&self) -> Vec<ConfiguredSkill> {
        Vec::new()
    }

    async fn discover(&self, workspace_root: Option<&str>) -> Vec<DiscoveredSkill> {
        if workspace_root.is_some() { self.discovered.lock().unwrap().clone() } else { Vec::new() }
    }

    fn now(&self) -> f64 {
        100.0
    }

    fn invocation_key(&self) -> &[u8] {
        &[7; 32]
    }

    fn cache_ttl_ms(&self) -> f64 {
        5_000.0
    }

    fn cache_limit(&self) -> usize {
        4
    }
}

/// The names in a workspace's catalog, read on a thread of its own as a window does.
fn catalog_names(registry: &Arc<SkillRegistry>, workspace_id: &str) -> Vec<String> {
    let (registry, workspace_id) = (Arc::clone(registry), workspace_id.to_owned());
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let catalog = runtime.block_on(registry.catalog(&workspace_id)).unwrap();
        catalog.into_iter().map(|entry| entry.name).collect()
    })
    .join()
    .unwrap()
}

/// ts: a skill the agent writes is in the catalog a window reads after the notice
#[test]
fn a_skill_the_agent_writes_is_in_the_catalog_a_window_reads_after_the_notice() {
    let skills = Arc::new(Skills::default());
    let registry = Arc::new(SkillRegistry::new(skills.clone()).unwrap());
    assert!(catalog_names(&registry, "ws-a").is_empty());
    let path = "/trusted/ws-a/.agents/skills/release/SKILL.md";
    *skills.discovered.lock().unwrap() = vec![DiscoveredSkill {
        id: format!("workspace:{path}"),
        name: "Release".to_owned(),
        description: "Cut a release.".to_owned(),
        instructions: "Steps.".to_owned(),
        model_invocable: None,
        user_invocable: None,
        source: SkillSource::Workspace,
        path: path.to_owned(),
    }];
    assert!(catalog_names(&registry, "ws-a").is_empty(), "still inside the cache's lifetime");

    let timers = Timers::default();
    let read = Arc::new(Mutex::new(Vec::new()));
    let notifier = WorkspaceFilesTouched::new(
        {
            let registry = Arc::clone(&registry);
            move |id| registry.invalidate(Some(id))
        },
        {
            let (registry, read) = (Arc::clone(&registry), Arc::clone(&read));
            move |id| read.lock().unwrap().push(catalog_names(&registry, id))
        },
        {
            let timers = Arc::clone(&timers);
            move |_, run| timers.lock().unwrap().push(run)
        },
    );
    notifier.notify(Some("ws-a"), "write_file");
    flush(&timers);
    assert_eq!(*read.lock().unwrap(), [["Release"]]);
}
