//! `redactUrlCredentials` (`main/shared/redaction.ts`) and `publicGitMessage` (`git.ts`).

const SECRET_QUERY_NAMES: &[&str] = &["access_token", "auth", "key", "password", "private_token", "signature", "token"];

fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')
}

/// `/([a-z][a-z0-9+.-]*:\/\/)([^/@\s]+)@/giu` → `$1***@`.
fn redact_userinfo(text: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i + 2 < text.len() {
        if !(text[i] == ':' && text[i + 1] == '/' && text[i + 2] == '/') {
            i += 1;
            continue;
        }
        // The leftmost scheme start: the furthest run of scheme characters, from its first letter.
        let mut start = i;
        while start > copied && is_scheme_char(text[start - 1]) {
            start -= 1;
        }
        while start < i && !text[start].is_ascii_alphabetic() {
            start += 1;
        }
        let after = i + 3;
        let mut end = after;
        while end < text.len() && !matches!(text[end], '/' | '@') && !is_space(text[end]) {
            end += 1;
        }
        if start < i && end > after && end < text.len() && text[end] == '@' {
            out.extend_from_slice(&text[copied..after]);
            out.extend("***@".chars());
            copied = end + 1;
            i = end + 1;
        } else {
            i += 1;
        }
    }
    out.extend_from_slice(&text[copied..]);
    out
}

/// `/([?&](?:access_token|auth|key|password|private_token|signature|token)=)[^&\s]+/giu` → `$1***`.
fn redact_query(text: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        out.push(c);
        i += 1;
        if c != '?' && c != '&' {
            continue;
        }
        let matched = SECRET_QUERY_NAMES.iter().find_map(|name| {
            let len = name.chars().count();
            let candidate = text.get(i..i + len + 1)?;
            let (word, eq) = candidate.split_at(len);
            let same = word.iter().zip(name.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b));
            (same && eq == ['=']).then_some(len + 1)
        });
        let Some(prefix) = matched else { continue };
        let mut end = i + prefix;
        while end < text.len() && text[end] != '&' && !is_space(text[end]) {
            end += 1;
        }
        if end > i + prefix {
            out.extend_from_slice(&text[i..i + prefix]);
            out.extend("***".chars());
            i = end;
        }
    }
    out
}

/// Mask URL userinfo and secret-bearing query values, keeping the URL shape.
pub fn redact_url_credentials(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    redact_query(&redact_userinfo(&chars)).into_iter().collect()
}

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
/// credentials masked, at most 1,200 UTF-16 units.
pub fn public_git_message(value: &str, cwd: &str, home: Option<&str>) -> String {
    let raw = if value.is_empty() { DEFAULT_FAILURE.to_owned() } else { value.replace('\0', "") };
    let raw = raw.trim();
    let without_workspace = if cwd.is_empty() { raw.to_owned() } else { raw.replace(cwd, "the workspace") };
    let without_home = match home {
        Some(home) if !home.is_empty() => without_workspace.replace(home, "~"),
        _ => without_workspace,
    };
    let redacted = redact_url_credentials(&without_home);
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
}
