//! Model-visible credential path and private-key content policy
//! (port of `main/services/model-file-policy.ts` + `containsPrivateKeyMaterial`).

use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;

const PROTECTED_CREDENTIAL_FILE_NAMES: &[&str] = &[
    "auth.json",
    "credentials",
    "credentials.json",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "id_rsa",
    "identity",
    "service-account.json",
    "service_account.json",
    ".git-credentials",
    ".gitconfig",
    ".bunfig.toml",
    ".netrc",
    ".npmrc",
    ".pnpmrc",
    ".pypirc",
    ".sentryclirc",
    ".terraformrc",
    ".vault-token",
    ".yarnrc",
    ".yarnrc.yml",
    "_netrc",
];

const PROTECTED_CREDENTIAL_FILE_EXTENSIONS: &[&str] =
    &[".asc", ".der", ".jks", ".kdbx", ".key", ".keystore", ".p12", ".pem", ".pfx", ".ppk"];

const PROTECTED_CREDENTIAL_DATA_EXTENSIONS: &[&str] =
    &[".conf", ".config", ".ini", ".json", ".toml", ".txt", ".xml", ".yaml", ".yml"];

const SAFE_CREDENTIAL_FAMILY_SOURCE_EXTENSIONS: &[&str] = &[
    ".c", ".cjs", ".cpp", ".cs", ".go", ".h", ".hpp", ".java", ".js", ".jsx", ".kt", ".kts", ".md", ".mjs", ".php",
    ".py", ".rb", ".rs", ".swift", ".ts", ".tsx",
];

const CREDENTIAL_WRAPPER_EXTENSIONS: &[&str] = &[
    ".conf",
    ".config",
    ".ini",
    ".json",
    ".toml",
    ".txt",
    ".xml",
    ".yaml",
    ".yml",
    ".backup",
    ".bak",
    ".bz2",
    ".copy",
    ".gz",
    ".old",
    ".orig",
    ".original",
    ".save",
    ".saved",
    ".swp",
    ".temp",
    ".tar",
    ".tgz",
    ".tmp",
    ".7z",
    ".rar",
    ".xz",
    ".zip",
    ".zst",
];

const PROTECTED_CREDENTIAL_DIRECTORY_NAMES: &[&str] = &[
    ".aws",
    ".azure",
    ".bundle",
    ".cargo",
    ".dbt",
    ".docker",
    ".gem",
    ".git",
    ".gnupg",
    ".gradle",
    ".hex",
    ".kube",
    ".m2",
    ".nuget",
    ".password-store",
    ".ssh",
    ".terraform",
    ".terraform.d",
];

const PROTECTED_CREDENTIAL_PATH_PREFIXES: &[&str] = &[
    ".config/gcloud",
    ".config/composer",
    ".config/doctl",
    ".config/gh",
    ".config/heroku",
    ".config/hub",
    ".config/op",
    ".config/pypoetry",
    ".config/rclone",
    ".config/containers",
    ".local/share/keyrings",
];

const SAFE_HIDDEN_DIRECTORY_NAMES: &[&str] =
    &[".changeset", ".circleci", ".claude", ".devcontainer", ".github", ".husky", ".storybook", ".vscode"];

const SAFE_ENVIRONMENT_FILE_NAMES: &[&str] = &[".env.example"];

const SAFE_HIDDEN_FILE_NAMES: &[&str] = &[
    ".browserslistrc",
    ".commitlintrc",
    ".dockerignore",
    ".editorconfig",
    ".env.example",
    ".eslintignore",
    ".eslintrc",
    ".gitattributes",
    ".gitignore",
    ".lintstagedrc",
    ".markdownlint",
    ".markdownlintignore",
    ".node-version",
    ".npmignore",
    ".nvmrc",
    ".prettierignore",
    ".prettierrc",
    ".python-version",
    ".ruby-version",
    ".swiftlint.yml",
    ".stylelintrc",
    ".tool-versions",
    ".watchmanconfig",
];

const SAFE_HIDDEN_CONFIG_EXTENSIONS: &[&str] = &[".cjs", ".js", ".json", ".mjs", ".yaml", ".yml"];

const SAFE_HIDDEN_CONFIG_BASES: &[&str] =
    &[".commitlintrc", ".eslintrc", ".lintstagedrc", ".markdownlint", ".prettierrc", ".stylelintrc"];

/// `ProtectedPathFinalKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectedPathFinalKind {
    Directory,
    File,
    Unknown,
}

static CREDENTIAL_SEPARATORS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\p{Z}\p{Pd}\p{Pc}\u{00b7}\u{2022}\u{2219}]+").ok());

static CREDENTIAL_FAMILY_PATTERNS: LazyLock<Vec<Option<Regex>>> = LazyLock::new(|| {
    [
        r"(?:^|[._-])(?:auth|oauth|credentials?|creds?|passwords?|secrets?|tokens?)(?:[._-]|$)",
        r"(?:^|[._-])(?:htpasswd|passwd|pw|pwd|shadow)(?:[._-]|$)",
        r"(?:^|[._-])(?:(?:key|trust)[._-]?store|keychain|keyring|vault|wallet|logins?|kubeconfig|dockerconfigjson)(?:[._-]|$)",
        r"(?:^|[._-])client[._-]?secret(?:[._-]|$)",
        r"(?:^|[._-])service[._-]?account(?:[._-]|$)",
        r"(?:^|[._-])(?:adc|sp|service[._-]?principal)(?:[._-]|$)",
        r"(?:^|[._-])(?:pat|personal[._-]?access[._-]?tokens?)(?:[._-]|$)",
        r"(?:^|[-_])(?:gpg|pgp|putty)(?:[-_]|$)",
        r"(?:^|[._-])(?:(?:api|access|auth|bearer|consumer|private|refresh|secret)[._-]?)?(?:keys?|tokens?)(?:[._-]|$)",
    ]
    .into_iter()
    .map(|pat| Regex::new(pat).ok())
    .collect()
});

static CREDENTIAL_BACKUP_SUFFIX: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(r"[._-](?:backup|bak|copy|old|orig|original|save|saved|swp|temp|tmp)(?=[._-]|$)").ok()
});

static PUBLIC_SSH_KEY: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^id_(?:dsa|ecdsa|ed25519|rsa)(?:_sk)?\.pub$").ok());

static NUMBERED_EXTENSION: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\.\d{1,14}$").ok());

fn is_safe_environment_example(segment: &str) -> bool {
    SAFE_ENVIRONMENT_FILE_NAMES.contains(&segment.to_lowercase().as_str())
}

fn is_safe_hidden_file_name(segment: &str) -> bool {
    if SAFE_HIDDEN_FILE_NAMES.contains(&segment) {
        return true;
    }
    SAFE_HIDDEN_CONFIG_BASES
        .iter()
        .any(|base| SAFE_HIDDEN_CONFIG_EXTENSIONS.iter().any(|ext| segment.strip_prefix(base) == Some(*ext)))
}

fn contains_credential_family(value: &str) -> bool {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(value);
    let candidate = match CREDENTIAL_SEPARATORS.as_ref() {
        Some(re) => re.replace_all(&normalized, "_").into_owned(),
        None => normalized.into_owned(),
    };
    CREDENTIAL_FAMILY_PATTERNS.iter().any(|pat| pat.as_ref().is_none_or(|re| re.is_match(&candidate)))
}

/// Node's `path.extname` semantics for a single path segment.
fn node_extname(segment: &str) -> &str {
    match segment.rfind('.') {
        Some(idx) if idx > 0 => &segment[idx..],
        _ => "",
    }
}

fn is_protected_credential_file_name(segment: &str) -> bool {
    let no_tilde = segment.replace('~', "");
    let mut candidate = match CREDENTIAL_BACKUP_SUFFIX.as_ref() {
        Some(re) => re.replace_all(&no_tilde, "").into_owned(),
        None => return true,
    };
    loop {
        if PROTECTED_CREDENTIAL_FILE_NAMES.contains(&candidate.as_str()) {
            return true;
        }
        let extension = node_extname(&candidate).to_owned();
        let stem =
            if extension.is_empty() { candidate.as_str() } else { &candidate[..candidate.len() - extension.len()] };
        let credential_family = contains_credential_family(&candidate) || contains_credential_family(stem);
        if credential_family
            && (extension.is_empty()
                || extension == ".pub"
                || PROTECTED_CREDENTIAL_DATA_EXTENSIONS.contains(&extension.as_str())
                || !SAFE_CREDENTIAL_FAMILY_SOURCE_EXTENSIONS.contains(&extension.as_str()))
        {
            return true;
        }
        if PUBLIC_SSH_KEY.as_ref().is_some_and(|re| re.is_match(&candidate)) {
            return false;
        }
        if PROTECTED_CREDENTIAL_FILE_EXTENSIONS.contains(&extension.as_str()) {
            return true;
        }
        if extension.is_empty()
            || (!CREDENTIAL_WRAPPER_EXTENSIONS.contains(&extension.as_str())
                && !NUMBERED_EXTENSION.as_ref().is_some_and(|re| re.is_match(&extension)))
        {
            return false;
        }
        candidate = stem.to_owned();
    }
}

/// `isProtectedCredentialPath(relativePath, finalKind)`.
pub fn is_protected_credential_path(relative_path: &str, final_kind: ProtectedPathFinalKind) -> bool {
    let segments: Vec<String> = relative_path
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .map(str::to_lowercase)
        .collect();
    if segments.iter().any(|segment| {
        segment == ".env"
            || (segment.starts_with(".env.") && !is_safe_environment_example(segment))
            || segment == ".envrc"
            || segment.starts_with(".envrc.")
            || is_protected_credential_file_name(segment)
            || PROTECTED_CREDENTIAL_DIRECTORY_NAMES.contains(&segment.as_str())
    }) {
        return true;
    }
    for (index, segment) in segments.iter().enumerate() {
        if !segment.starts_with('.') {
            continue;
        }
        let is_final = index + 1 == segments.len();
        if SAFE_HIDDEN_DIRECTORY_NAMES.contains(&segment.as_str())
            && (!is_final || final_kind == ProtectedPathFinalKind::Directory)
        {
            continue;
        }
        if is_final && final_kind == ProtectedPathFinalKind::File && is_safe_hidden_file_name(segment) {
            continue;
        }
        return true;
    }
    let normalized = format!("/{}/", segments.join("/"));
    PROTECTED_CREDENTIAL_PATH_PREFIXES.iter().any(|prefix| normalized.contains(&format!("/{prefix}/")))
}

static PEM_PRIVATE_KEY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----").ok());
static JSON_PRIVATE_KEY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#""private_key"\s*:\s*"-----BEGIN"#).ok());
static PGP_PRIVATE_KEY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"-----BEGIN PGP PRIVATE KEY BLOCK-----").ok());
static PUTTY_PRIVATE_KEY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^PuTTY-User-Key-File-[123]:").ok());
static SSH2_PRIVATE_KEY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"---- BEGIN SSH2 (?:ENCRYPTED )?PRIVATE KEY ----").ok());

/// `PRIVATE_KEY_MARKERS`: every encoding below contains one of these, so testing the bytes avoids
/// decoding ordinary files.
static PRIVATE_KEY_MARKERS: LazyLock<Option<regex::bytes::Regex>> =
    LazyLock::new(|| regex::bytes::Regex::new(r#"PRIVATE KEY|"private_key"|PuTTY-User-Key-File"#).ok());

/// `containsPrivateKeyMaterial(buffer)`: unambiguous private key headers only.
pub fn contains_private_key_material(bytes: &[u8]) -> bool {
    if PRIVATE_KEY_MARKERS.as_ref().is_some_and(|markers| !markers.is_match(bytes)) {
        return false;
    }
    let sample = String::from_utf8_lossy(bytes);
    PEM_PRIVATE_KEY_RE.as_ref().is_none_or(|re| re.is_match(&sample))
        || JSON_PRIVATE_KEY_RE.as_ref().is_none_or(|re| re.is_match(&sample))
        || PGP_PRIVATE_KEY_RE.as_ref().is_none_or(|re| re.is_match(&sample))
        || PUTTY_PRIVATE_KEY_RE.as_ref().is_none_or(|re| re.is_match(&sample))
        || SSH2_PRIVATE_KEY_RE.as_ref().is_none_or(|re| re.is_match(&sample))
}
