//! `$NAME` and `${NAME}` in a configured value: the environment part of Pi's
//! `resolve-config-value.ts`, for the provider keys and headers in `models.json`. A value may mix text and
//! names; `$$` and `$!` write a plain `$` and `!`.

use aiden_core::EnvSnapshot;

/// The configured value with every name replaced, or `None` when a variable it names is not set.
pub(super) fn resolve_config_value(value: &str, env: &EnvSnapshot) -> Option<String> {
    let mut resolved = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('$') {
        resolved.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let (text, used) = reference(after, env)?;
        resolved.push_str(&text);
        rest = &after[used..];
    }
    resolved.push_str(rest);
    Some(resolved)
}

/// The `apiKey` of `provider_id` in `models.json` with its variables filled in, or `None` when there is no key.
/// Only then may the provider's own variable count: its key is not meant for the address in that file.
///
/// # Errors
/// Names the variable that is not set. A key that is a shell command (`!command`) is refused like a
/// header that is one: aiden serve runs none, and the command itself must not be sent as the key.
pub(super) fn filled_in_key(
    provider_id: &str,
    configured: Option<&str>,
    env: &EnvSnapshot,
) -> Option<Result<String, String>> {
    let configured = configured.map(str::trim).filter(|key| !key.is_empty())?;
    if configured.starts_with('!') {
        return Some(Err(format!(
            "The API key of provider \"{provider_id}\" in models.json is a shell command, which aiden serve doesn't run. Use an environment variable ($NAME)."
        )));
    }
    Some(resolve_config_value(configured, env).ok_or_else(|| {
        let missing = missing_variable(configured, env).unwrap_or_default();
        format!("Failed to resolve API key for provider \"{provider_id}\" from environment variable: {missing}")
    }))
}

/// The first variable that `value` names and `env` does not have. Never a value.
pub(super) fn missing_variable(value: &str, env: &EnvSnapshot) -> Option<String> {
    variables(value).into_iter().find(|name| env.get(name).is_none_or(str::is_empty))
}

/// The environment variables that `value` names (`getConfigValueEnvVarNames`).
pub(super) fn variables(value: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = value;
    while let Some(at) = rest.find('$') {
        let after = &rest[at + 1..];
        rest = after;
        if after.starts_with(['$', '!']) {
            rest = &after[1..];
            continue;
        }
        let braced = after.strip_prefix('{').and_then(|text| text.split_once('}')).map(|(name, _)| name);
        let name = braced.unwrap_or(&after[..name_length(after)]);
        if !name.is_empty() && name_length(name) == name.len() {
            names.push(name.to_owned());
        }
    }
    names
}

/// What the text after a `$` stands for, and how many bytes of it that took.
fn reference(after: &str, env: &EnvSnapshot) -> Option<(String, usize)> {
    let variable = |name: &str| env.get(name).filter(|value| !value.is_empty()).map(str::to_owned);
    if let Some(escaped @ ('$' | '!')) = after.chars().next() {
        return Some((escaped.to_string(), 1));
    }
    if let Some(braced) = after.strip_prefix('{')
        && let Some(end) = braced.find('}')
    {
        let name = &braced[..end];
        let used = end + 2;
        let text = if name_length(name) == name.len() && !name.is_empty() {
            variable(name)?
        } else {
            format!("${}", &after[..used])
        };
        return Some((text, used));
    }
    match name_length(after) {
        0 => Some(("$".to_owned(), 0)),
        length => Some((variable(&after[..length])?, length)),
    }
}

/// How much of `text` is one environment variable name (`[A-Za-z_][A-Za-z0-9_]*`).
fn name_length(text: &str) -> usize {
    if !text.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_') {
        return 0;
    }
    text.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(value: &str) -> Option<String> {
        let env = EnvSnapshot::from_pairs([("KEY", "secret"), ("REGION", "eu"), ("EMPTY", "")]);
        resolve_config_value(value, &env)
    }

    #[test]
    fn a_configured_value_reads_the_environment_as_pi_does() {
        for (value, expected) in [
            ("plain", "plain"),
            ("$KEY", "secret"),
            ("${KEY}", "secret"),
            ("${KEY}-$REGION/v1", "secret-eu/v1"),
            ("$$KEY", "$KEY"),
            ("$!KEY", "!KEY"),
            ("cost $5", "cost $5"),
            ("${not a name}", "${not a name}"),
            ("${KEY", "${KEY"),
            ("ends with $", "ends with $"),
        ] {
            assert_eq!(resolved(value).as_deref(), Some(expected), "{value}");
        }
        assert_eq!(variables("${KEY}-$REGION/$$NOT-$!NOR-${not a name}-$5"), ["KEY", "REGION"]);
        let env = EnvSnapshot::from_pairs([("KEY", "secret")]);
        assert_eq!(missing_variable("$KEY and ${GONE}", &env).as_deref(), Some("GONE"));
        assert_eq!(resolved("$MISSING"), None);
        assert_eq!(resolved("${EMPTY}"), None);
    }
}
