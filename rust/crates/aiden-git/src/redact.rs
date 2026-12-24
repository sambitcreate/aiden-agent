//! `redactUrlCredentials` (`main/shared/redaction.ts`) and `publicGitMessage` (`git.ts`).

use aiden_shared::redaction::redact_command_failure;
pub use aiden_shared::redaction::redact_url_credentials;

/// The default failure message.
pub const DEFAULT_FAILURE: &str = "Git command failed.";

fn truncate_utf16(text: &str, max_units: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in text.chars() {
        units += c.len_utf16();
        if units > max_units {
            break;
        }
        out.push(c);
    }
    out
}

/// `publicGitMessage`: no NULs, the workspace and home folder named instead of shown, URL
/// credentials masked, at most 1,200 UTF-16 units. Unlike main, a token or registered secret that
/// a hook or a remote printed is masked too, with the same `***`.
pub fn public_git_message(value: &str, cwd: &str, home: Option<&str>) -> String {
    let raw = if value.is_empty() { DEFAULT_FAILURE.to_owned() } else { value.replace('\0', "") };
    let raw = raw.trim();
    let without_workspace = if cwd.is_empty() { raw.to_owned() } else { raw.replace(cwd, "the workspace") };
    let without_home = match home {
        Some(home) if !home.is_empty() => without_workspace.replace(home, "~"),
        _ => without_workspace,
    };
    let redacted = redact_command_failure(&without_home);
    let message = if redacted.is_empty() { DEFAULT_FAILURE.to_owned() } else { redacted };
    truncate_utf16(&message, 1_200)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_in_urls_and_queries_are_masked() {
        assert_eq!(
            redact_url_credentials("fatal: 'https://secret-token@example.test/repo?access_token=also-secret&x=1'"),
            "fatal: 'https://***@example.test/repo?access_token=***&x=1'"
        );
        assert_eq!(redact_url_credentials("git@github.com:me/repo.git"), "git@github.com:me/repo.git");
        assert_eq!(redact_url_credentials("ssh://user:pw@host/x?TOKEN=abc"), "ssh://***@host/x?TOKEN=***");
        assert_eq!(redact_url_credentials("1://a@b"), "1://a@b");
        assert_eq!(
            public_git_message("\0 fatal: /work/repo is broken in /home/me \n", "/work/repo", Some("/home/me")),
            "fatal: the workspace is broken in ~"
        );
        assert_eq!(public_git_message("", "/w", None), DEFAULT_FAILURE);
    }

    // rust-only: main masks URLs only.
    #[test]
    fn a_token_a_hook_printed_is_masked() {
        assert_eq!(
            public_git_message("remote: bad ghp_madeupmadeupmadeup12 for https://u:p@ss@host/x", "", None),
            "remote: bad *** for https://***@host/x"
        );
    }
}
