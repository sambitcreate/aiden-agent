//! A real git repository for tests (`main/services/git-test-support.ts`). Every command runs with
//! a cleared environment: an isolated `HOME`, no system or global config, fixed author and dates,
//! so the developer's git setup never leaks in.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::TempRoot;

/// The fixed author and committer every fixture commit uses.
pub const AUTHOR_NAME: &str = "Aiden Test";
/// The fixed author email.
pub const AUTHOR_EMAIL: &str = "aiden-test@example.invalid";
/// The fixed commit date.
pub const COMMIT_DATE: &str = "2026-01-01T00:00:00Z";

/// A git repository in a temp folder.
#[derive(Debug)]
pub struct Repo {
    root: TempRoot,
    dir: PathBuf,
}

/// The hardened environment every fixture git command runs with.
pub fn hardened_env(home: &Path) -> Vec<(String, String)> {
    vec![
        ("PATH".into(), "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".into()),
        ("HOME".into(), home.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_AUTHOR_NAME".into(), AUTHOR_NAME.into()),
        ("GIT_AUTHOR_EMAIL".into(), AUTHOR_EMAIL.into()),
        ("GIT_COMMITTER_NAME".into(), AUTHOR_NAME.into()),
        ("GIT_COMMITTER_EMAIL".into(), AUTHOR_EMAIL.into()),
        ("GIT_AUTHOR_DATE".into(), COMMIT_DATE.into()),
        ("GIT_COMMITTER_DATE".into(), COMMIT_DATE.into()),
        ("LC_ALL".into(), "C".into()),
    ]
}

impl Repo {
    /// `git init -b main` in a fresh temp folder.
    pub fn init() -> Self {
        let root = TempRoot::new();
        let dir = root.dir("repo");
        let repo = Self { root, dir };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    /// The working tree.
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// The temp root holding the repo (and the isolated home).
    pub fn root(&self) -> &TempRoot {
        &self.root
    }

    /// Run git with `args`; panics with stderr on failure; returns stdout.
    pub fn git(&self, args: &[&str]) -> String {
        let home = self.root.home();
        let output =
            Command::new("git").current_dir(&self.dir).env_clear().envs(hardened_env(&home)).args(args).output();
        match output {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
            Ok(o) => panic!("git {args:?} failed: {}", String::from_utf8_lossy(&o.stderr)),
            Err(e) => panic!("cannot run git: {e}"),
        }
    }

    /// Write a file relative to the working tree.
    pub fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            panic!("cannot create {}: {e}", parent.display());
        }
        if let Err(e) = std::fs::write(&path, contents) {
            panic!("cannot write {}: {e}", path.display());
        }
        path
    }

    /// `git add -A && git commit -m <message>`; returns the new HEAD sha.
    pub fn commit_all(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--no-gpg-sign", "-m", message]);
        self.git(&["rev-parse", "HEAD"]).trim().to_owned()
    }
}
