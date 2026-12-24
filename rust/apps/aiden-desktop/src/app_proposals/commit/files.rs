//! `skill.propose` and `agent.propose`: files an approved card writes, and the trust it gives them.

use std::path::{Path, PathBuf};

use aiden_app_proposals::resolve_safe_aiden_file_path;
use aiden_chat_orchestration::app_tools::automation::{Artifact, check_agent, check_watchdog};
use aiden_chat_orchestration::app_tools::skill::{check_skill, is_file_slug};
use aiden_feature_settings::SettingsHost as _;
use aiden_feature_settings::subagents::{AgentSource, ApproveCustomAgentRequest, ApproveWatchdogRequest};
use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use aiden_subagent_tools::watchdog::trust::compute_watchdog_guidance_digest;
use aiden_subagent_tools::workflow::resources::is_valid_workflow_resource_name;
use aiden_subagent_tools::workflow::script_ast::validate_workflow_script_ast;
use aiden_subagents::custom_agents::parse_custom_subagent_definition;

use super::{Approved, Committed, done, writable_folder};
use crate::app::App;

fn write(base: &Path, segments: &[&str], text: &str) -> Result<PathBuf, String> {
    let target = resolve_safe_aiden_file_path(base, segments)?;
    let options = WriteAtomic { mode: Some(0o644), ..WriteAtomic::default() };
    write_file_atomic(&target, text.as_bytes(), options).map_err(|error| error.to_string())?;
    Ok(target)
}

pub fn skill(s: &mut App, change: &Approved) -> Committed {
    let name = change.need("name")?;
    if !is_file_slug(name) {
        return Err("Invalid skill name.".to_owned());
    }
    let content = change.text("content").unwrap_or_default();
    let parsed = aiden_skills::discovery::parse_skill_md(content)
        .filter(|parsed| parsed.frontmatter.name.as_deref() == Some(name))
        .ok_or("Proposed SKILL.md content is invalid.")?;
    check_skill(name, parsed.frontmatter.description.as_deref().unwrap_or_default(), &parsed.body)?;

    let workspace = match change.text("scope") {
        Some("workspace") => Some(change.text("workspaceId").ok_or("Missing workspaceId for workspace skill.")?),
        _ => None,
    };
    match workspace {
        Some(id) => {
            let (folder, _) = writable_folder(s, id)?;
            write(Path::new(&folder), &[".aiden", "skills", name, "SKILL.md"], content)?;
        }
        None => drop(write(&s.paths.config_dir, &["skills", name, "SKILL.md"], content)?),
    }
    if let Some(skills) = &s.services.skills {
        skills.invalidate(workspace);
    }
    s.sync();
    let scope = if workspace.is_some() { "workspace" } else { "global" };
    done(format!("Saved skill \"{name}\" ({scope}) and reloaded skills live."))
}

pub fn automation(s: &mut App, change: &Approved) -> Committed {
    let artifact = change.text("artifactKind").and_then(Artifact::parse).ok_or("Invalid proposal payload.")?;
    let workspace = change.text("workspaceId").filter(|_| change.text("scope") == Some("workspace"));
    let content = change.text("content").unwrap_or_default();
    let slug = change.text("slug").unwrap_or_default();
    let path = artifact.path(slug);
    let segments: Vec<&str> = path.iter().map(String::as_str).collect();
    match artifact {
        Artifact::Watchdog => {
            let id = workspace.ok_or("WATCHDOG.md is workspace-scoped only.")?;
            let (folder, name) = writable_folder(s, id)?;
            let text = check_watchdog(content)?;
            write(Path::new(&folder), &segments, &text)?;
            s.subagent_watchdog_approve(ApproveWatchdogRequest {
                workspace_id: id.to_owned(),
                relative_path: path.join("/"),
                expected_digest: compute_watchdog_guidance_digest(&text),
            })?;
            done(format!("Saved and trusted .aiden/WATCHDOG.md for workspace \"{name}\"."))
        }
        Artifact::Workflow => {
            let id = workspace.ok_or("Workflow scripts are workspace-scoped only.")?;
            if !is_valid_workflow_resource_name(slug) {
                return Err("Invalid workflow name.".to_owned());
            }
            let text = format!("{}\n", content.trim());
            validate_workflow_script_ast(&text).map_err(|error| error.to_string())?;
            let (folder, _) = writable_folder(s, id)?;
            write(Path::new(&folder), &segments, &text)?;
            done(format!("Saved workflow \"{slug}\" ({}).", path.join("/")))
        }
        Artifact::Agent => {
            if !is_file_slug(slug) {
                return Err("Invalid custom agent slug.".to_owned());
            }
            let text = check_agent(content)?;
            let agent = parse_custom_subagent_definition(&text)?;
            let in_workspace = change.text("scope") == Some("workspace");
            let (base, source) = if in_workspace {
                let (folder, _) = writable_folder(s, workspace.ok_or("Missing workspaceId.")?)?;
                (PathBuf::from(folder), AgentSource::Project)
            } else {
                (s.paths.home.clone(), AgentSource::User)
            };
            write(&base, &segments, &text)?;
            s.subagent_agents_approve(ApproveCustomAgentRequest {
                source,
                relative_path: format!("{slug}.md"),
                expected_digest: agent.digest,
                workspace_id: workspace.map(str::to_owned),
            })?;
            let scope = if in_workspace { "workspace" } else { "global" };
            done(format!("Saved and trusted custom agent \"{}\" ({scope}).", agent.name))
        }
    }
}
