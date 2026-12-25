//! Works out which GitHub repository and head a workspace's pull request reads
//! target, from local git configuration only.
//!
//! Port of `main/services/github/github-local-repository.ts`.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock, bounded_output, run_bounded_command};
use url::Url;

use crate::chat_pull_requests::normalize_github_host;
use crate::credentials::github_cli_environment;

const SSH_ALIAS_TTL_MS: i64 = 5 * 60_000;
const REMOTE_PRIORITY: &[&str] = &["upstream", "github", "origin"];
const CONFIG_PATTERN: &str = r"^(remote\..+\.(url|pushurl|gh-resolved)|branch\..+\.(remote|pushremote|merge)|remote\.pushdefault|url\..+\.insteadof)$";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommandResult {
    pub stdout: String,
    pub code: i32,
}

pub type LocalGitRunner = Arc<dyn Fn(&Path, &[&str]) -> Result<GitCommandResult, String> + Send + Sync>;
pub type IsGitHubHostFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type SshHostnameFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRemoteLocation {
    pub host: String,
    pub owner: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalGitHubRepository {
    pub host: String,
    pub owner: String,
    pub name: String,
    pub branch: Option<String>,
    pub head_branch: Option<String>,
    pub head_owner: Option<String>,
    pub head_sha: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalRepositoryAvailability {
    NotRepo,
    NotGithub,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalRepositoryResult {
    Ok(LocalGitHubRepository),
    Err { availability: LocalRepositoryAvailability, message: String },
}

pub trait RepositoryResolver: Send + Sync {
    fn resolve(&self, cwd: &Path) -> LocalRepositoryResult;
}

#[derive(Default)]
pub struct LocalRepositoryResolverOptions {
    pub git: Option<LocalGitRunner>,
    pub is_github_host: Option<IsGitHubHostFn>,
    pub ssh_hostname: Option<SshHostnameFn>,
    pub clock: Option<Arc<dyn Clock>>,
}

pub fn is_well_known_github_host(host: &str) -> bool {
    host == "github.com" || host.ends_with(".ghe.com")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRemoteUrl {
    pub host: String,
    pub owner: String,
    pub name: String,
    pub ssh: bool,
}

fn split_repository_path(path: &str) -> Option<(String, String)> {
    let trimmed = path.trim_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() != 2 {
        return None;
    }
    let owner = parts[0].to_lowercase();
    let mut name = parts[1].to_lowercase();
    if let Some(stripped) = name.strip_suffix(".git") {
        name = stripped.to_owned();
    }
    let owner_ok = !owner.is_empty()
        && owner.len() <= 39
        && (owner.as_bytes()[0].is_ascii_lowercase() || owner.as_bytes()[0].is_ascii_digit())
        && owner.bytes().skip(1).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let name_ok = !name.is_empty()
        && name.len() <= 100
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
    (owner_ok && name_ok).then_some((owner, name))
}

/// Parse a git remote URL (scp-like, ssh, https, git) into `host`/`owner`/`name`.
pub fn parse_git_remote_url(raw: &str) -> Option<ParsedRemoteUrl> {
    let value = raw.trim();
    if !value.contains("://")
        && let Some((lhs, rhs)) = value.split_once(':')
        && !rhs.starts_with('/')
        && !rhs.is_empty()
        && !lhs.contains('/')
        && !lhs.chars().any(char::is_whitespace)
    {
        let raw_host = lhs.rsplit_once('@').map_or(lhs, |(_, h)| h);
        let host = normalize_github_host(raw_host)?;
        let (owner, name) = split_repository_path(rhs)?;
        return Some(ParsedRemoteUrl { host, owner, name, ssh: true });
    }
    let url = Url::parse(value).ok()?;
    let scheme = url.scheme();
    if !matches!(scheme, "https" | "http" | "ssh" | "git" | "git+ssh" | "ssh+git") {
        return None;
    }
    let host = normalize_github_host(url.host_str()?)?;
    let (owner, name) = split_repository_path(url.path())?;
    Some(ParsedRemoteUrl { host, owner, name, ssh: scheme.contains("ssh") })
}

struct GitConfigSnapshot {
    values: HashMap<String, Vec<String>>,
    remote_names: Vec<String>,
}

fn parse_config_dump(stdout: &str) -> GitConfigSnapshot {
    let mut values: HashMap<String, Vec<String>> = HashMap::new();
    let mut remote_names = Vec::new();
    for record in stdout.split('\0') {
        if record.is_empty() {
            continue;
        }
        let (raw_key, value) = match record.split_once('\n') {
            Some((k, v)) => (k, v),
            None => (record, ""),
        };
        let key = match (raw_key.find('.'), raw_key.rfind('.')) {
            (Some(first), Some(last)) if first > 0 && last > first => {
                format!(
                    "{}.{}.{}",
                    raw_key[..first].to_lowercase(),
                    &raw_key[first + 1..last],
                    raw_key[last + 1..].to_lowercase()
                )
            }
            _ => raw_key.to_lowercase(),
        };
        values.entry(key.clone()).or_default().push(value.to_owned());
        if let Some(rest) = key.strip_prefix("remote.")
            && let Some(name) = rest.strip_suffix(".url")
            && !name.is_empty()
            && !remote_names.iter().any(|n| n == name)
        {
            remote_names.push(name.to_owned());
        }
    }
    GitConfigSnapshot { values, remote_names }
}

fn last_value<'a>(config: &'a GitConfigSnapshot, key: &str) -> Option<&'a str> {
    config.values.get(key).and_then(|v| v.last()).map(String::as_str)
}

fn rewrite_url(config: &GitConfigSnapshot, url: &str) -> String {
    let mut best: Option<(&str, &str)> = None;
    for (key, prefixes) in &config.values {
        let Some(base) = key.strip_prefix("url.").and_then(|s| s.strip_suffix(".insteadof")) else {
            continue;
        };
        for prefix in prefixes {
            if !prefix.is_empty()
                && url.starts_with(prefix.as_str())
                && best.is_none_or(|(_, best_p)| prefix.len() > best_p.len())
            {
                best = Some((base, prefix.as_str()));
            }
        }
    }
    match best {
        Some((base, prefix)) => format!("{base}{}", &url[prefix.len()..]),
        None => url.to_owned(),
    }
}

/// `GIT_TIMEOUT_MS`.
const GIT_TIMEOUT: Duration = Duration::from_secs(10);
/// `SSH_CONFIG_TIMEOUT_MS`.
const SSH_CONFIG_TIMEOUT: Duration = Duration::from_secs(3);

fn default_git(cwd: &Path, args: &[&str]) -> Result<GitCommandResult, String> {
    let snap = EnvSnapshot::capture(["PATH", "HOME", "USER", "TMPDIR", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM"]);
    let mut base = HashMap::new();
    for (k, v) in snap.iter() {
        base.insert(k.to_owned(), v.to_owned());
    }
    let mut env = github_cli_environment(&base);
    env.insert("GIT_OPTIONAL_LOCKS".into(), "0".into());
    let mut git = Command::new("git");
    git.args(args).current_dir(cwd).env_clear().envs(&env);
    let output = bounded_output(&mut git, GIT_TIMEOUT, 1024 * 1024).map_err(|e| e.to_string())?;
    let status = output.status.ok_or("Git did not answer in time.")?;
    Ok(GitCommandResult {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        code: status.code().unwrap_or(1),
    })
}

fn default_ssh_hostname(alias: &str) -> Option<String> {
    if alias.is_empty() || !alias.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
        return None;
    }
    let mut ssh = Command::new("/usr/bin/ssh");
    let stdout = run_bounded_command(ssh.args(["-G", "--", alias]), SSH_CONFIG_TIMEOUT, 256 * 1024).ok()?;
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("hostname ") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

struct AliasCacheEntry {
    host: Option<String>,
    at: i64,
}

pub struct LocalRepositoryResolver {
    git: LocalGitRunner,
    is_github_host: IsGitHubHostFn,
    ssh_hostname: SshHostnameFn,
    clock: Arc<dyn Clock>,
    ssh_aliases: Mutex<HashMap<String, AliasCacheEntry>>,
}

impl LocalRepositoryResolver {
    pub fn new(options: LocalRepositoryResolverOptions) -> Self {
        Self {
            git: options.git.unwrap_or_else(|| Arc::new(default_git)),
            is_github_host: options.is_github_host.unwrap_or_else(|| Arc::new(is_well_known_github_host)),
            ssh_hostname: options.ssh_hostname.unwrap_or_else(|| Arc::new(default_ssh_hostname)),
            clock: options.clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            ssh_aliases: Mutex::new(HashMap::new()),
        }
    }

    fn location(&self, config: &GitConfigSnapshot, url: &str) -> Option<GitRemoteLocation> {
        let rewritten = rewrite_url(config, url);
        let parsed = parse_git_remote_url(&rewritten)?;
        let mut host = parsed.host;
        if host == "ssh.github.com" || host == "www.github.com" {
            host = "github.com".to_owned();
        }
        if (self.is_github_host)(&host) {
            return Some(GitRemoteLocation { host, owner: parsed.owner, name: parsed.name });
        }
        if !parsed.ssh {
            return None;
        }
        let real = self.alias_host(&host)?;
        if real != host && (self.is_github_host)(&real) {
            Some(GitRemoteLocation { host: real, owner: parsed.owner, name: parsed.name })
        } else {
            None
        }
    }

    fn alias_host(&self, alias: &str) -> Option<String> {
        let now = self.clock.now_ms();
        {
            let guard = self.ssh_aliases.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = guard.get(alias)
                && now - entry.at < SSH_ALIAS_TTL_MS
            {
                return entry.host.clone();
            }
        }
        let resolved = (self.ssh_hostname)(alias).and_then(|h| normalize_github_host(&h));
        let mut guard = self.ssh_aliases.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(alias.to_owned(), AliasCacheEntry { host: resolved.clone(), at: now });
        resolved
    }

    fn base_remote(
        config: &GitConfigSnapshot,
        remotes: &HashMap<String, GitRemoteLocation>,
        remote_order: &[String],
    ) -> Option<GitRemoteLocation> {
        for name in remote_order {
            let Some(location) = remotes.get(name) else {
                continue;
            };
            let Some(resolved) = last_value(config, &format!("remote.{name}.gh-resolved")).map(str::trim) else {
                continue;
            };
            if resolved.is_empty() {
                continue;
            }
            if resolved == "base" {
                return Some(location.clone());
            }
            if let Some((owner, name)) = split_repository_path(resolved) {
                return Some(GitRemoteLocation { host: location.host.clone(), owner, name });
            }
        }
        let mut ranked: Vec<&String> = remote_order.iter().filter(|n| remotes.contains_key(*n)).collect();
        ranked.sort_by_key(|name| {
            REMOTE_PRIORITY.iter().position(|p| p == &name.as_str()).unwrap_or(REMOTE_PRIORITY.len())
        });
        ranked.first().and_then(|n| remotes.get(*n).cloned())
    }

    fn push_head_branch(
        branch: &str,
        push_remote: Option<&str>,
        branch_remote: Option<&str>,
        merge: Option<&str>,
        push_ref: &str,
    ) -> String {
        if let Some(pr) = push_remote
            && let Some(stripped) = push_ref.strip_prefix(&format!("{pr}/"))
        {
            return stripped.to_owned();
        }
        if let Some((_, rest)) = push_ref.split_once('/') {
            return rest.to_owned();
        }
        if !push_ref.is_empty() {
            return push_ref.to_owned();
        }
        let same_remote = push_remote.is_none() || push_remote == branch_remote;
        if same_remote && let Some(m) = merge.and_then(|s| s.strip_prefix("refs/heads/")) {
            return m.to_owned();
        }
        branch.to_owned()
    }
}

impl RepositoryResolver for LocalRepositoryResolver {
    fn resolve(&self, cwd: &Path) -> LocalRepositoryResult {
        let head = match (self.git)(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"]) {
            Ok(res) => res,
            Err(_) => {
                return LocalRepositoryResult::Err {
                    availability: LocalRepositoryAvailability::NotRepo,
                    message: "This folder is not a git repository.".into(),
                };
            }
        };
        if head.code != 0 && head.code != 1 {
            return LocalRepositoryResult::Err {
                availability: LocalRepositoryAvailability::NotRepo,
                message: "This folder is not a git repository.".into(),
            };
        }
        let branch = (head.code == 0).then(|| head.stdout.trim().to_owned()).filter(|s| !s.is_empty());
        let dump = (self.git)(cwd, &["config", "-z", "--get-regexp", CONFIG_PATTERN])
            .ok()
            .filter(|r| r.code == 0)
            .map(|r| r.stdout)
            .unwrap_or_default();
        let config = parse_config_dump(&dump);

        let mut remotes = HashMap::new();
        for name in &config.remote_names {
            if let Some(url) = last_value(&config, &format!("remote.{name}.url"))
                && let Some(loc) = self.location(&config, url)
            {
                remotes.insert(name.clone(), loc);
            }
        }
        let Some(base) = Self::base_remote(&config, &remotes, &config.remote_names) else {
            return LocalRepositoryResult::Err {
                availability: LocalRepositoryAvailability::NotGithub,
                message: "This repository's remote is not hosted on GitHub.".into(),
            };
        };

        let mut repository = LocalGitHubRepository {
            host: base.host.clone(),
            owner: base.owner,
            name: base.name,
            branch: None,
            head_branch: None,
            head_owner: None,
            head_sha: None,
        };
        let Some(branch_name) = branch else {
            return LocalRepositoryResult::Ok(repository);
        };
        repository.branch = Some(branch_name.clone());
        let branch_remote = last_value(&config, &format!("branch.{branch_name}.remote"));
        let push_remote = last_value(&config, &format!("branch.{branch_name}.pushremote"))
            .or_else(|| last_value(&config, "remote.pushdefault"))
            .or(branch_remote);
        let merge = last_value(&config, &format!("branch.{branch_name}.merge"));
        let push_arg = format!("{branch_name}@{{push}}");
        let push_ref = (self.git)(cwd, &["rev-parse", "--verify", "--quiet", "--abbrev-ref", &push_arg])
            .ok()
            .filter(|r| r.code == 0)
            .map(|r| r.stdout.trim().to_owned())
            .unwrap_or_default();
        let head_branch = Self::push_head_branch(&branch_name, push_remote, branch_remote, merge, &push_ref);
        repository.head_branch = Some(head_branch.clone());

        let mut head_location = None;
        if let Some(pr) = push_remote {
            if let Some(loc) = remotes.get(pr) {
                head_location = Some(loc.clone());
                if let Some(push_url) = last_value(&config, &format!("remote.{pr}.pushurl"))
                    && let Some(push_loc) = self.location(&config, push_url)
                {
                    head_location = Some(push_loc);
                }
            } else if pr.contains(':') || pr.contains('/') {
                head_location = self.location(&config, pr);
            }
        }
        if let Some(loc) = head_location
            && loc.host == base.host
        {
            repository.head_owner = Some(loc.owner);
        }

        let tracking_ref = if !push_ref.is_empty() {
            Some(push_arg)
        } else {
            push_remote.map(|pr| format!("refs/remotes/{pr}/{head_branch}"))
        };
        if let Some(tref) = tracking_ref
            && let Ok(tracking) = (self.git)(cwd, &["rev-parse", "--verify", "--quiet", &tref])
            && tracking.code == 0
        {
            let sha = tracking.stdout.trim().to_lowercase();
            if (40..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                repository.head_sha = Some(sha);
            }
        }
        LocalRepositoryResult::Ok(repository)
    }
}
