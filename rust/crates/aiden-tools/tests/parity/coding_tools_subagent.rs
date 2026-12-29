//! port-of: main/services/coding-tools.test.ts
//!
//! Subagent filesystem tools (`buildSubagentCodingTools`), canonical read fence (`assertReadPath`),
//! credential-path exclusion, linear-time RE2/glob, FIFO safety, bounds, and root/descendant race
//! protections (all 25 v0.4 subagent filesystem cases).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::SystemClock;
use aiden_json::{Value, json};
use aiden_tools::coding::{CodingToolsOptions, build_pinned_coding_tools};
use aiden_tools::seam::{ToolCall, ToolError, ToolResult, ToolSpec};
use aiden_tools::subagent_coding::{SubagentCodingObserver, SubagentToolName, build_subagent_coding_tools};
use base64::Engine as _;
use regex::Regex;
use tempfile::TempDir;

const ALL_SUBAGENT: &[SubagentToolName] =
    &[SubagentToolName::ReadFile, SubagentToolName::ListDir, SubagentToolName::Glob, SubagentToolName::Grep];

fn temp_root() -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    (dir, root)
}

fn find_tool<'a>(tools: &'a [ToolSpec], name: &str) -> &'a ToolSpec {
    tools.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("missing tool {name}"))
}

fn run(tools: &[ToolSpec], name: &str, args: Value) -> Result<ToolResult, ToolError> {
    find_tool(tools, name).call(&ToolCall::new("call", args), None)
}

fn run_sig(tools: &[ToolSpec], name: &str, args: Value, signal: &AbortSignal) -> Result<ToolResult, ToolError> {
    find_tool(tools, name).call(&ToolCall::new("call", args), Some(signal))
}

fn text_of(result: &ToolResult) -> &str {
    result.first_text().unwrap_or("")
}

fn base32(value: &str, alphabet: &[u8]) -> String {
    let mut bits: u32 = 0;
    let mut bit_count: u32 = 0;
    let mut encoded = String::new();
    for &byte in value.as_bytes() {
        bits = (bits << 8) | u32::from(byte);
        bit_count += 8;
        while bit_count >= 5 {
            bit_count -= 5;
            let idx = ((bits >> bit_count) & 31) as usize;
            encoded.push(alphabet[idx] as char);
            bits &= (1u32 << bit_count) - 1;
        }
    }
    if bit_count > 0 {
        let idx = ((bits << (5 - bit_count)) & 31) as usize;
        encoded.push(alphabet[idx] as char);
    }
    while !encoded.len().is_multiple_of(8) {
        encoded.push('=');
    }
    encoded
}

fn base32_std(value: &str) -> String {
    base32(value, b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567")
}

fn irregular_wrap(value: &str, widths: &[usize], separators: &[&str]) -> String {
    let mut chunks = Vec::new();
    let mut offset = 0usize;
    let mut width_index = 0usize;
    while offset < value.len() {
        let width = widths[width_index % widths.len()];
        let end = (offset + width).min(value.len());
        chunks.push(&value[offset..end]);
        offset = end;
        width_index += 1;
    }
    let mut out = String::new();
    for (idx, chunk) in chunks.iter().enumerate() {
        out.push_str(chunk);
        if idx + 1 < chunks.len() {
            out.push_str(separators[idx % separators.len()]);
        }
    }
    out
}

fn frame_wrapped_encoding(value: &str) -> String {
    format!("ALPHA BRAVO CIVIC DELTA HOTEL {value} INDIA JULIET KILO MANGO NOVEL")
}

fn js_unicode_escapes(value: &str) -> String {
    value.chars().map(|ch| format!("\\u{:04x}", ch as u32)).collect()
}

fn js_hex_escapes(value: &str) -> String {
    value.as_bytes().iter().map(|b| format!("\\x{b:02x}")).collect()
}

/// ts: a caller's canonical read fence covers direct reads, aliases and every recursive search entry
#[test]
fn a_callers_canonical_read_fence_covers_direct_reads_aliases_and_every_recursive_search_entry() {
    let (_dir, root) = temp_root();
    let private_root = root.join("private");
    fs::create_dir(&private_root).unwrap();
    fs::write(private_root.join("secret.txt"), "SECRET FENCED CONTENT").unwrap();
    fs::write(root.join("ordinary.txt"), "ORDINARY CONTENT").unwrap();
    std::os::unix::fs::symlink(&private_root, root.join("alias")).unwrap();

    let fenced = private_root.clone();
    let mut opts = CodingToolsOptions::new(Vec::new(), Arc::new(SystemClock::new()));
    opts.assert_read_path = Some(Arc::new(move |canonical: &Path| {
        if canonical == fenced || canonical.starts_with(&fenced) {
            return Err("Private path refused.".to_owned());
        }
        Ok(())
    }));
    let tools = build_pinned_coding_tools(&root, opts, None).unwrap();

    for file in ["private/secret.txt", "alias/secret.txt"] {
        let err = run(&tools, "read_file", json!({ "path": file })).unwrap_err();
        assert!(err.message.contains("Private path refused"), "{file}: {err}");
    }
    let ordinary = run(&tools, "read_file", json!({ "path": "ordinary.txt" })).unwrap();
    assert!(text_of(&ordinary).contains("ORDINARY CONTENT"));

    for (name, args) in
        [("list_dir", json!({})), ("glob", json!({ "pattern": "**/*.txt" })), ("grep", json!({ "pattern": "CONTENT" }))]
    {
        let res = run(&tools, name, args).unwrap();
        let text = text_of(&res);
        assert!(!text.contains("secret.txt"), "{name}: {text}");
        assert!(!text.contains("SECRET FENCED CONTENT"), "{name}: {text}");
        assert!(text.contains("ordinary.txt"), "{name}: {text}");
    }
    let err = run(&tools, "list_dir", json!({ "path": "alias" })).unwrap_err();
    assert!(err.message.contains("Private path refused"), "{err}");
}

/// ts: workspace search and read tools exclude credential paths from model-visible results
#[test]
fn workspace_search_and_read_tools_exclude_credential_paths_from_model_visible_results() {
    let (_dir, root) = temp_root();
    fs::write(root.join(".env"), "SECRET_TOKEN=do-not-expose\n").unwrap();
    fs::write(root.join(".ENV"), "UPPER_SECRET=do-not-expose\n").unwrap();
    fs::write(root.join(".envrc"), "ENVRC_SECRET=do-not-expose\n").unwrap();
    fs::write(root.join(".npmrc"), "//registry/:_authToken=do-not-expose\n").unwrap();
    fs::write(root.join("auth.json"), "{\"http-basic\":{\"repo.example\":{\"password\":\"AUTH_JSON_SECRET\"}}}\n")
        .unwrap();
    fs::write(root.join("id_rsa"), "OPENSSH_PRIVATE_KEY_SECRET\n").unwrap();
    fs::write(root.join("server.key"), "TLS_PRIVATE_KEY_SECRET\n").unwrap();
    fs::write(root.join("id_rsa.pub"), "ssh-rsa PUBLIC_KEY_SAFE\n").unwrap();

    let visible_credential_fixtures: &[(&str, &str)] = &[
        ("client_secret_123.json", "CLIENT_SECRET_JSON"),
        ("client_secret", "CLIENT_SECRET_BARE"),
        ("client_secret.production", "CLIENT_SECRET_PRODUCTION_SECRET"),
        ("client.ppk", "PUTTY_STANDARD_PRIVATE_KEY_SECRET"),
        ("client_secret.pub", "CLIENT_SECRET_PUBLIC_SUFFIX_SECRET"),
        ("credentials.backup.json", "CREDENTIALS_BACKUP_JSON_SECRET"),
        ("credentials.json.bak.2024.copy", "CREDENTIALS_DATED_COPY_SECRET"),
        ("credentials.json.bak.1", "CREDENTIALS_NUMBERED_BACKUP_SECRET"),
        ("credentials.json.txt", "CREDENTIALS_DOUBLE_EXTENSION_SECRET"),
        ("credentials.json.7z", "CREDENTIALS_7Z_ARCHIVE_SECRET"),
        ("credentials.json.rar", "CREDENTIALS_RAR_ARCHIVE_SECRET"),
        ("credentials.json.zst", "CREDENTIALS_ZST_ARCHIVE_SECRET"),
        ("credentials.json~.bak", "CREDENTIALS_TILDE_BACKUP_SECRET"),
        ("credentials_backup.json", "CREDENTIALS_UNDERSCORE_BACKUP_SECRET"),
        ("credentials.toml", "CREDENTIALS_TOML_SECRET"),
        ("credentials.yaml", "CREDENTIALS_YAML_SECRET"),
        ("credentials.production.yaml", "CREDENTIALS_PRODUCTION_SECRET"),
        ("credentials.prod.bak", "CREDENTIALS_PROD_BACKUP_SECRET"),
        ("credentials.pub", "CREDENTIALS_PUBLIC_SUFFIX_SECRET"),
        ("creds.json", "CREDS_JSON_SECRET"),
        ("aws-creds.yaml", "AWS_CREDS_SECRET"),
        ("aws-creds.production.tar.gz", "AWS_CREDS_ARCHIVE_SECRET"),
        ("aws.credentials", "AWS_DOT_CREDENTIALS_SECRET"),
        ("github.token", "GITHUB_DOT_TOKEN_SECRET"),
        ("prod.secrets", "PROD_DOT_SECRETS_SECRET"),
        ("backup.creds", "BACKUP_DOT_CREDS_SECRET"),
        ("db-passwd.txt", "DB_PASSWD_SECRET"),
        ("app-pwd.prod", "APP_PWD_SECRET"),
        ("htpasswd.backup", "HTPASSWD_BACKUP_SECRET"),
        ("shadow", "SHADOW_EXPORT_SECRET"),
        ("keystore", "KEYSTORE_SECRET"),
        ("pw.txt", "PW_TEXT_SECRET"),
        ("azure-sp.json", "AZURE_SP_SECRET"),
        ("adc.json", "ADC_REFRESH_TOKEN_SECRET"),
        ("auth.yml.tar", "AUTH_ARCHIVE_SECRET"),
        ("application_default_credentials.json", "GOOGLE_ADC_REFRESH_TOKEN_SECRET"),
        ("id_rsa.bak", "BACKUP_PRIVATE_KEY_SECRET"),
        ("id_rsa.2024.bak", "DATED_PRIVATE_KEY_SECRET"),
        ("id_rsa.bak.txt", "BACKUP_WRAPPED_PRIVATE_KEY_SECRET"),
        ("id_rsa~.bak", "TILDE_PRIVATE_KEY_SECRET"),
        ("private-key.der", "DER_PRIVATE_KEY_SECRET"),
        ("private-key.pem.bak.copy", "COPIED_PEM_PRIVATE_KEY_SECRET"),
        ("oauth.json", "OAUTH_ACCESS_TOKEN_SECRET"),
        ("github_pat.txt", "GITHUB_PAT_SECRET"),
        ("openai_api_key.txt", "OPENAI_API_KEY_SECRET"),
        ("api key.txt", "API key: SPACED_API_KEY_SECRET"),
        ("api_key.staging.tar.gz", "API_KEY_STAGING_ARCHIVE_SECRET"),
        ("pgp-backup.asc", "PGP_NAMED_PRIVATE_KEY_SECRET"),
        ("secret", "BARE_SECRET"),
        ("secrets.prod.json", "SECRETS_PROD_SECRET"),
        ("secrets.old.yaml", "SECRETS_OLD_YAML_SECRET"),
        ("secrets.json.bak.copy", "SECRETS_COPY_SECRET"),
        ("secrets.json", "SECRETS_JSON_SECRET"),
        ("service-account", "SERVICE_ACCOUNT_BARE"),
        ("service-account.dev.json", "SERVICE_ACCOUNT_DEV_SECRET"),
        ("service-account.live", "SERVICE_ACCOUNT_LIVE_SECRET"),
        ("service-account.json.backup.txt", "SERVICE_ACCOUNT_WRAPPED_SECRET"),
        ("token-backup.txt", "TOKEN_BACKUP_TXT_SECRET"),
        ("client_secret.json.bak.copy", "CLIENT_SECRET_COPY_SECRET"),
        ("client_secret.staging.json", "CLIENT_SECRET_STAGING_SECRET"),
    ];
    for (rel, secret) in visible_credential_fixtures {
        fs::write(root.join(rel), format!("{secret}\n")).unwrap();
    }
    fs::write(root.join("misnamed-key.txt"), "-----BEGIN OPENSSH PRIVATE KEY-----\nMISNAMED_PRIVATE_KEY_SECRET\n")
        .unwrap();
    fs::write(
        root.join("late-key.txt"),
        format!("{}\n-----BEGIN OPENSSH PRIVATE KEY-----\nLATE_PRIVATE_KEY_SECRET\n", "x".repeat(70_000)),
    )
    .unwrap();
    fs::write(
        root.join("generic-putty.txt"),
        "PuTTY-User-Key-File-3: ssh-rsa\nEncryption: aes256-cbc\nGENERIC_PUTTY_SECRET\n",
    )
    .unwrap();
    fs::write(root.join("legacy-putty.txt"), "PuTTY-User-Key-File-1: ssh-rsa\nEncryption: none\nLEGACY_PUTTY_SECRET\n")
        .unwrap();
    fs::write(root.join("generic-ssh2.txt"), "---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----\nGENERIC_SSH2_SECRET\n")
        .unwrap();
    fs::write(root.join("generic-pgp.txt"), "-----BEGIN PGP PRIVATE KEY BLOCK-----\nGENERIC_PGP_SECRET\n").unwrap();
    fs::write(root.join("opaque-settings.json"), "{\"clientSecret\":\"STRUCTURED_CLIENT_SECRET\"}\n").unwrap();
    fs::write(root.join("app.ts"), "export const OPENAI_API_KEY = \"sk-live-1234567890\";\n").unwrap();
    fs::write(
        root.join("notes.txt"),
        "api_key=abcd1234secret\npassword: hunter2secret\napi$key=SYMBOL_API_KEY_SECRET\np$assword=SYMBOL_PASSWORD_SECRET",
    )
    .unwrap();
    fs::write(root.join("symbol-obfuscated.txt"), "api$key=SYMBOL_ONLY_SECRET\n").unwrap();
    fs::write(
        root.join("ordinary.txt"),
        format!(
            "DATABASE_URL=postgres://alice:hunter2@example.test/db\nAuthorization: Basic dXNlcjpodW50ZXIy\nGITHUB_TOKEN=github_pat_{}",
            "a".repeat(40)
        ),
    )
    .unwrap();
    fs::write(
        root.join("namespaced.txt"),
        "MY_SERVICE_API_KEY=supersecretvalue123\nNEXT_PUBLIC_OPENAI_API_KEY=supersecretvalue123\nORG_PROD_CLIENT_SECRET: supersecretvalue123\nX_CUSTOM_AUTH_TOKEN=supersecretvalue123",
    )
    .unwrap();
    fs::write(
        root.join("encoded-base64.txt"),
        base64::engine::general_purpose::STANDARD.encode("OPENAI_API_KEY=encoded-secret-value"),
    )
    .unwrap();
    let hex_str: String = "OPENAI_API_KEY=encoded-secret-value".as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    fs::write(root.join("encoded-hex.txt"), hex_str).unwrap();
    fs::write(root.join("encoded-base32.txt"), base32_std("OPENAI_API_KEY=encoded-secret-value")).unwrap();
    fs::write(
        root.join("session-source.ts"),
        "const session = await createSession();\nconst sessionId = request.session.id;\nconst state = { session: activeSession };",
    )
    .unwrap();
    let unsafe_assignment_name = "api_key=correct-horse-battery-staple.txt";
    let unsafe_token_name = format!("github_pat_{}.txt", "a".repeat(40));
    let unsafe_encoded_dir = base32_std("OPENAI_API_KEY=directory-secret");
    fs::write(root.join(unsafe_assignment_name), "ordinary filename content\n").unwrap();
    fs::write(root.join(&unsafe_token_name), "ordinary token filename content\n").unwrap();
    fs::create_dir(root.join(&unsafe_encoded_dir)).unwrap();
    fs::write(root.join(&unsafe_encoded_dir).join("ordinary.txt"), "ordinary nested content\n").unwrap();
    fs::write(root.join("visible.txt"), "PUBLIC_TOKEN=show-this\n").unwrap();
    fs::write(root.join("auth.ts"), "export const auth = 'ordinary source code';\n").unwrap();
    std::os::unix::fs::symlink("visible.txt", root.join(".env.link")).unwrap();
    fs::create_dir(root.join(".env.production")).unwrap();
    fs::write(root.join(".env.production").join("secret.txt"), "DIRECTORY_TOKEN=do-not-expose\n").unwrap();
    fs::create_dir(root.join(".git")).unwrap();
    fs::write(root.join(".git").join("config"), "url=https://user:GIT_SECRET@example.test/repo.git\n").unwrap();
    fs::create_dir_all(root.join(".config/gcloud")).unwrap();
    fs::write(root.join(".config/gcloud/credentials.db"), "GCLOUD_SECRET\n").unwrap();
    fs::create_dir(root.join(".azure")).unwrap();
    fs::write(root.join(".azure/token"), "AZURE_SECRET\n").unwrap();
    let credential_fixtures: &[(&str, &str)] = &[
        (".cargo/credentials.toml", "CARGO_SECRET"),
        (".m2/settings.xml", "MAVEN_SECRET"),
        (".config/pypoetry/auth.toml", "POETRY_SECRET"),
        (".config/composer/auth.json", "COMPOSER_SECRET"),
        (".config/doctl/config.yaml", "DOCTL_SECRET"),
        (".config/heroku/credentials", "HEROKU_SECRET"),
        (".config/pip/pip.conf", "PIP_SECRET"),
        (".hg/hgrc", "HG_SECRET"),
        (".pulumi/credentials.json", "PULUMI_SECRET"),
        (".subversion/auth/token", "SUBVERSION_SECRET"),
        ("fixture/home/.config/gcloud/credentials.db", "NESTED_GCLOUD_SECRET"),
    ];
    for (rel, secret) in credential_fixtures {
        let full = root.join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, format!("{secret}\n")).unwrap();
    }
    fs::write(root.join(".gitignore"), "node_modules\n").unwrap();
    fs::write(root.join(".eslintrc.json"), "{\"root\":true}\n").unwrap();
    let deceptive_hidden: &[(&str, &str)] = &[
        (".eslintrc-secrets", "ESLINT_PREFIX_SECRET"),
        (".prettierrc.secret", "PRETTIER_PREFIX_SECRET"),
        (".stylelintrc-token", "STYLELINT_PREFIX_SECRET"),
    ];
    for (rel, secret) in deceptive_hidden {
        fs::write(root.join(rel), format!("{secret}\n")).unwrap();
    }
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    fs::write(root.join(".github/workflows/ci.yml"), "name: CI\n").unwrap();
    fs::write(root.join(".github/secrets.json"), "NESTED_SAFE_DIRECTORY_SECRET\n").unwrap();
    let safe_hidden_dirs = [".changeset", ".circleci", ".devcontainer", ".github", ".husky", ".storybook"];
    for dir in safe_hidden_dirs {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("token"), format!("SAFE_HIDDEN_TOKEN_SECRET_{dir}\n")).unwrap();
        fs::write(root.join(dir).join("api_key"), format!("SAFE_HIDDEN_API_KEY_SECRET_{dir}\n")).unwrap();
    }
    fs::create_dir(root.join("deceptive")).unwrap();
    fs::write(root.join("deceptive/.github"), "DECEPTIVE_DIRECTORY_SECRET\n").unwrap();

    let tools = build_subagent_coding_tools(
        &root,
        ALL_SUBAGENT,
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();

    let mut protected_reads: Vec<String> = vec![
        ".env",
        ".ENV",
        ".envrc",
        ".npmrc",
        ".env.link",
        "auth.json",
        "id_rsa",
        "server.key",
        ".github/secrets.json",
        "misnamed-key.txt",
        "late-key.txt",
        "generic-putty.txt",
        "legacy-putty.txt",
        "generic-ssh2.txt",
        "generic-pgp.txt",
        ".git/config",
        ".config/gcloud/credentials.db",
        ".azure/token",
        "deceptive/.github",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    protected_reads.extend(visible_credential_fixtures.iter().map(|(p, _)| (*p).to_owned()));
    protected_reads.extend(safe_hidden_dirs.iter().map(|d| format!("{d}/token")));
    protected_reads.extend(safe_hidden_dirs.iter().map(|d| format!("{d}/api_key")));
    protected_reads.extend(credential_fixtures.iter().map(|(p, _)| (*p).to_owned()));
    protected_reads.extend(deceptive_hidden.iter().map(|(p, _)| (*p).to_owned()));

    for p in &protected_reads {
        let err = run(&tools, "read_file", json!({ "path": p })).unwrap_err();
        assert!(
            err.message.contains("Reading credential files is disabled"),
            "expected credential block for {p}: {err}"
        );
    }

    for readable in [
        "opaque-settings.json",
        "app.ts",
        "notes.txt",
        "symbol-obfuscated.txt",
        "ordinary.txt",
        "namespaced.txt",
        "encoded-base64.txt",
        "encoded-hex.txt",
        "encoded-base32.txt",
    ] {
        let res = run(&tools, "read_file", json!({ "path": readable })).unwrap();
        assert!(!text_of(&res).is_empty(), "{readable}");
    }

    assert_eq!(text_of(&run(&tools, "read_file", json!({ "path": ".gitignore" })).unwrap()), "node_modules\n");
    assert_eq!(text_of(&run(&tools, "read_file", json!({ "path": ".eslintrc.json" })).unwrap()), "{\"root\":true}\n");
    assert_eq!(
        text_of(&run(&tools, "read_file", json!({ "path": "id_rsa.pub" })).unwrap()),
        "ssh-rsa PUBLIC_KEY_SAFE\n"
    );
    assert_eq!(
        text_of(&run(&tools, "read_file", json!({ "path": "auth.ts" })).unwrap()),
        "export const auth = 'ordinary source code';\n"
    );
    assert!(
        text_of(&run(&tools, "read_file", json!({ "path": "session-source.ts" })).unwrap())
            .contains("const session = await createSession();")
    );

    let glob_star = text_of(&run(&tools, "glob", json!({ "pattern": "*" })).unwrap()).to_owned();
    assert!(glob_star.contains("visible.txt"));
    let glob_lines: Vec<&str> = glob_star.lines().collect();
    for p in [".env", ".ENV", ".npmrc", ".git", ".azure"] {
        assert!(!glob_lines.contains(&p), "{p}");
    }

    let rec_glob = text_of(&run(&tools, "glob", json!({ "pattern": "**/*" })).unwrap()).to_owned();
    assert!(rec_glob.contains("search incomplete:"));
    assert!(rec_glob.contains(".github/workflows/ci.yml"));
    assert!(rec_glob.contains(".eslintrc.json"));
    let rec_lines: std::collections::HashSet<&str> = rec_glob.lines().collect();
    assert!(rec_lines.contains("auth.ts"));
    assert!(rec_lines.contains(unsafe_assignment_name));
    assert!(!rec_lines.contains(unsafe_token_name.as_str()));
    assert!(rec_lines.contains(format!("{unsafe_encoded_dir}/ordinary.txt").as_str()));
    for (rel, _) in visible_credential_fixtures {
        assert!(!rec_lines.contains(*rel), "visible credential fixture leaked into glob: {rel}");
    }

    let env_glob = text_of(&run(&tools, "glob", json!({ "pattern": ".env" })).unwrap()).to_owned();
    assert!(env_glob.starts_with("[no matches]\n… [search incomplete:"));

    let token_grep = text_of(&run(&tools, "grep", json!({ "pattern": "TOKEN" })).unwrap()).to_owned();
    assert!(token_grep.contains("visible.txt:1: PUBLIC_TOKEN=show-this"));
    assert!(!token_grep.contains("SECRET_TOKEN"));
    assert!(
        run(&tools, "grep", json!({ "pattern": "TOKEN", "path": ".env.production" }))
            .unwrap_err()
            .message
            .contains("Reading credential files is disabled")
    );
    for enc in ["T1BFTkFJ", "4f50454e"] {
        let g = text_of(&run(&tools, "grep", json!({ "pattern": enc })).unwrap()).to_owned();
        assert!(g.contains(enc), "{enc}");
        assert!(g.contains("search incomplete:"));
    }
    for dir in [".git", ".config/gcloud", ".azure"] {
        assert!(
            run(&tools, "grep", json!({ "pattern": "SECRET", "path": dir }))
                .unwrap_err()
                .message
                .contains("Reading credential files is disabled")
        );
    }
    for (rel, _) in credential_fixtures {
        let dir = Path::new(rel).parent().unwrap().to_str().unwrap();
        assert!(
            run(&tools, "grep", json!({ "pattern": "SECRET", "path": dir }))
                .unwrap_err()
                .message
                .contains("Reading credential files is disabled")
        );
    }
    for (pat, forbidden) in [
        ("PREFIX_SECRET", "PREFIX_SECRET"),
        ("DECEPTIVE_DIRECTORY_SECRET", "DECEPTIVE_DIRECTORY_SECRET"),
        ("AUTH_JSON_SECRET", "AUTH_JSON_SECRET"),
        ("PRIVATE_KEY_SECRET", "PRIVATE_KEY_SECRET"),
        ("MISNAMED_PRIVATE_KEY_SECRET", "MISNAMED_PRIVATE_KEY_SECRET"),
        ("LATE_PRIVATE_KEY_SECRET", "LATE_PRIVATE_KEY_SECRET"),
        ("GENERIC_PGP_SECRET|GENERIC_PUTTY_SECRET|GENERIC_SSH2_SECRET|LEGACY_PUTTY_SECRET", "GENERIC_"),
        ("ordinary token filename content", "ordinary token filename content"),
    ] {
        let g = text_of(&run(&tools, "grep", json!({ "pattern": pat })).unwrap()).to_owned();
        assert!(!g.contains(forbidden), "{pat}: {g}");
        assert!(g.contains("search incomplete:"));
    }

    let list_text = text_of(&run(&tools, "list_dir", json!({ "path": "." })).unwrap()).to_owned();
    let listed: std::collections::HashSet<&str> = list_text
        .lines()
        .filter_map(|line| line.strip_prefix("dir   ").or_else(|| line.strip_prefix("file  ")))
        .collect();
    for (rel, _) in visible_credential_fixtures {
        assert!(!listed.contains(*rel), "leaked into list_dir: {rel}");
    }
    assert!(listed.contains(unsafe_assignment_name));
    assert!(!listed.contains(unsafe_token_name.as_str()));
    assert!(list_text.contains(&unsafe_encoded_dir));
    assert!(list_text.contains("id_rsa.pub"));
    assert!(list_text.contains("auth.ts"));
    assert!(list_text.contains("listing incomplete:"));

    let deceptive_list = text_of(&run(&tools, "list_dir", json!({ "path": "deceptive" })).unwrap()).to_owned();
    assert!(!deceptive_list.contains(".github"));
    assert!(deceptive_list.contains("listing incomplete:"));

    let gh_list = text_of(&run(&tools, "list_dir", json!({ "path": ".github" })).unwrap()).to_owned();
    assert!(gh_list.contains("dir   workflows"));
    assert!(!gh_list.contains("secrets.json"));
    assert!(!gh_list.contains("api_key"));
    assert!(!gh_list.contains("token"));

    for p in [".env.production", ".git", ".config/gcloud", ".azure"] {
        assert!(
            run(&tools, "list_dir", json!({ "path": p }))
                .unwrap_err()
                .message
                .contains("Reading credential files is disabled")
        );
    }
    for (rel, _) in deceptive_hidden {
        assert!(
            run(&tools, "list_dir", json!({ "path": rel }))
                .unwrap_err()
                .message
                .contains("Reading credential files is disabled")
        );
    }
}

/// ts: subagent filesystem failures never expose the canonical workspace path
#[test]
fn subagent_filesystem_failures_never_expose_the_canonical_workspace_path() {
    let (_dir, root) = temp_root();
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::ReadFile],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let err = run(&tools, "read_file", json!({ "path": "missing.txt" })).unwrap_err();
    assert_eq!(err.message, "The requested workspace operation could not be completed safely.");
    assert!(!err.message.contains(root.to_str().unwrap()));
}

/// ts: all subagent filesystem tools preserve JavaScript-escaped source and paths
#[test]
fn all_subagent_filesystem_tools_preserve_javascript_escaped_source_and_paths() {
    let (_dir, root) = temp_root();
    let escaped_secret = js_unicode_escapes("OPENAI_API_KEY=correct-horse-battery-staple");
    let escaped_path = js_hex_escapes("/Users/alice/private.txt");
    let escaped_secret_name = r"api\u005fkey\u003dhidden.txt";
    let escaped_path_name = format!("{escaped_path}.txt");

    fs::write(root.join("encoded-content.txt"), format!("{escaped_secret}\n")).unwrap();
    fs::write(root.join(escaped_secret_name), "ordinary filename payload\n").unwrap();
    fs::write(root.join(&escaped_path_name), "ordinary path payload\n").unwrap();
    fs::write(
        root.join("grep-content.txt"),
        format!("credential {escaped_secret}\npath {escaped_path}\nordinary visible line"),
    )
    .unwrap();

    let tools = build_subagent_coding_tools(
        &root,
        ALL_SUBAGENT,
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    assert!(run(&tools, "read_file", json!({ "path": "encoded-content.txt" })).is_ok());
    for name in [escaped_secret_name, escaped_path_name.as_str()] {
        assert!(run(&tools, "read_file", json!({ "path": name })).is_ok(), "{name}");
    }
    let list_text = text_of(&run(&tools, "list_dir", json!({ "path": "." })).unwrap()).to_owned();
    let glob_text = text_of(&run(&tools, "glob", json!({ "pattern": "**/*" })).unwrap()).to_owned();
    let grep_text =
        text_of(&run(&tools, "grep", json!({ "pattern": "credential|path|ordinary visible" })).unwrap()).to_owned();

    assert!(list_text.contains(escaped_secret_name));
    assert!(list_text.contains(&escaped_path_name));
    assert!(glob_text.contains(escaped_secret_name));
    assert!(glob_text.contains(&escaped_path_name));
    assert!(grep_text.contains(r"credential \u004f"));
    assert!(grep_text.contains(r"path \x2f"));
}

/// ts: all subagent filesystem tools preserve named-control source and filenames
#[test]
fn all_subagent_filesystem_tools_preserve_named_control_source_and_filenames() {
    let (_dir, root) = temp_root();
    let controls = ["t", "n", "r", "b", "f"];
    let mut unsafe_values: Vec<String> =
        controls.iter().map(|c| format!("api\\{c}key=correct-horse-battery-{c}")).collect();
    unsafe_values.push(r"api\u005f\tkey\x3dcorrect-horse-battery-mixed".to_owned());
    unsafe_values.push(r"api\\nkey=correct-horse-battery-doubled".to_owned());
    unsafe_values.push(base64::engine::general_purpose::STANDARD.encode(r"api\rkey=correct-horse-battery-base64"));

    let unsafe_names: Vec<String> = unsafe_values
        .iter()
        .enumerate()
        .map(|(idx, v)| {
            if idx + 1 == unsafe_values.len() {
                format!("{}.txt", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r"api\fkey=hidden-filename"))
            } else {
                format!("{v}.txt")
            }
        })
        .collect();
    let benign_source =
        r#"const escapedControls = ["\t", "\n", "\r", "\b", "\f", "\\n", "\v"]; ordinary named-control source"#;

    fs::write(root.join("encoded-content.txt"), unsafe_values.join("\n")).unwrap();
    let mut grep_lines: Vec<String> = unsafe_values.iter().map(|v| format!("credential {v}")).collect();
    grep_lines.push("ordinary named-control source remains visible".to_owned());
    fs::write(root.join("grep-content.txt"), grep_lines.join("\n")).unwrap();
    fs::write(root.join("benign-source.ts"), format!("{benign_source}\n")).unwrap();
    for name in &unsafe_names {
        fs::write(root.join(name), "ordinary fabricated filename content\n").unwrap();
    }

    let tools = build_subagent_coding_tools(
        &root,
        ALL_SUBAGENT,
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    assert!(run(&tools, "read_file", json!({ "path": "encoded-content.txt" })).is_ok());
    for name in &unsafe_names {
        assert!(run(&tools, "read_file", json!({ "path": name })).is_ok(), "{name}");
    }
    assert_eq!(
        text_of(&run(&tools, "read_file", json!({ "path": "benign-source.ts" })).unwrap()),
        format!("{benign_source}\n")
    );
    let list_text = text_of(&run(&tools, "list_dir", json!({ "path": "." })).unwrap()).to_owned();
    let glob_text = text_of(&run(&tools, "glob", json!({ "pattern": "**/*" })).unwrap()).to_owned();
    let grep_text =
        text_of(&run(&tools, "grep", json!({ "pattern": "credential|ordinary named-control source" })).unwrap())
            .to_owned();

    for visible in [&list_text, &glob_text] {
        for name in &unsafe_names {
            assert!(visible.contains(name), "missing {name}");
        }
    }
    assert!(grep_text.contains("credential"));
    assert!(grep_text.contains("ordinary named-control source"));
}

/// ts: all subagent filesystem tools preserve irregularly wrapped reversible encodings
#[test]
fn all_subagent_filesystem_tools_preserve_irregularly_wrapped_reversible_encodings() {
    let (_dir, root) = temp_root();
    let standard_b64 = base64::engine::general_purpose::STANDARD.encode("OPENAI_API_KEY=correct-horse-standard-base64");
    let url_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("AUTH_TOKEN=correct-horse-url-base64");
    let std_b32 = base32_std("CLIENT_SECRET=correct-horse-standard-base32");
    let hex_b32 =
        base32("DATABASE_URL=postgres://alice:correct-horse@example.test/private", b"0123456789ABCDEFGHIJKLMNOPQRSTUV");
    let nested =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(base32_std("REFRESH_TOKEN=correct-horse-nested"));

    let unsafe_values = [
        frame_wrapped_encoding(&irregular_wrap(&standard_b64, &[5, 11, 7, 13], &[" ", "\t", "\n  "])),
        frame_wrapped_encoding(&irregular_wrap(&url_b64, &[9, 5, 12, 7], &["\t", "  ", "\n"])),
        frame_wrapped_encoding(&irregular_wrap(&std_b32, &[6, 13, 9, 5], &[" \t", "\n", "   "])),
        frame_wrapped_encoding(&irregular_wrap(&hex_b32, &[7, 15, 6, 11], &["\n ", "\t", " "])),
        frame_wrapped_encoding(&irregular_wrap(&nested, &[8, 5, 14, 7], &["  ", "\t", "\n"])),
    ];
    let grep_values = [
        frame_wrapped_encoding(&irregular_wrap(&standard_b64, &[5, 11, 7, 13], &[" ", "\t", "  "])),
        frame_wrapped_encoding(&irregular_wrap(&url_b64, &[9, 5, 12, 7], &["\t", "  ", " "])),
        frame_wrapped_encoding(&irregular_wrap(&std_b32, &[6, 13, 9, 5], &[" \t", " ", "   "])),
        frame_wrapped_encoding(&irregular_wrap(&hex_b32, &[7, 15, 6, 11], &["  ", "\t", " "])),
        frame_wrapped_encoding(&irregular_wrap(&nested, &[8, 5, 14, 7], &["  ", "\t", " "])),
    ];
    let unsafe_names: Vec<String> = [
        frame_wrapped_encoding(&irregular_wrap(&standard_b64, &[5, 11, 7, 13], &[" ", "\t", "\n"])),
        frame_wrapped_encoding(&irregular_wrap(&url_b64, &[9, 5, 12, 7], &["\t", "  ", "\n"])),
        frame_wrapped_encoding(&irregular_wrap(&std_b32, &[6, 13, 9, 5], &[" \t", "\n", "   "])),
        frame_wrapped_encoding(&irregular_wrap(&hex_b32, &[7, 15, 6, 11], &["\n ", "\t", " "])),
        frame_wrapped_encoding(&irregular_wrap(&nested, &[8, 5, 14, 7], &["  ", "\t", "\n"])),
    ]
    .into_iter()
    .map(|v| format!("{v}.txt"))
    .collect();
    let benign_wrapped = frame_wrapped_encoding(&irregular_wrap(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("Hello reversible encoding"),
        &[5, 12, 7],
        &[" ", "\t", "  "],
    ));

    fs::write(root.join("wrapped-content.txt"), unsafe_values.join("\n###\n")).unwrap();
    fs::write(
        root.join("grep-content.txt"),
        grep_values.iter().enumerate().map(|(i, v)| format!("credential-{i} {v}")).collect::<Vec<_>>().join("\n"),
    )
    .unwrap();
    fs::write(root.join("grep-benign.txt"), "ordinary wrapped-encoding source remains visible\n").unwrap();
    fs::write(root.join("benign-wrapped.txt"), format!("{benign_wrapped}\n")).unwrap();
    for name in &unsafe_names {
        fs::write(root.join(name), "ordinary fabricated filename content\n").unwrap();
    }

    let tools = build_subagent_coding_tools(
        &root,
        ALL_SUBAGENT,
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    assert!(run(&tools, "read_file", json!({ "path": "wrapped-content.txt" })).is_ok());
    for name in &unsafe_names {
        assert!(run(&tools, "read_file", json!({ "path": name })).is_ok(), "{name}");
    }
    assert_eq!(
        text_of(&run(&tools, "read_file", json!({ "path": "benign-wrapped.txt" })).unwrap()),
        format!("{benign_wrapped}\n")
    );
    let list_text = text_of(&run(&tools, "list_dir", json!({ "path": "." })).unwrap()).to_owned();
    let glob_text = text_of(&run(&tools, "glob", json!({ "pattern": "**/*" })).unwrap()).to_owned();
    let grep_text =
        text_of(&run(&tools, "grep", json!({ "pattern": "credential-|ordinary wrapped-encoding source" })).unwrap())
            .to_owned();

    for visible in [&list_text, &glob_text] {
        for name in &unsafe_names {
            assert!(visible.contains(name), "missing {name}");
        }
    }
    assert!(Regex::new(r"credential-[0-4]").unwrap().is_match(&grep_text));
    assert!(list_text.contains("benign-wrapped.txt"));
    assert!(glob_text.contains("benign-wrapped.txt"));
    assert!(grep_text.contains("ordinary wrapped-encoding source remains visible"));
}

/// ts: child workspace reads preserve normal semantics and deny explicit credential paths
#[test]
fn child_workspace_reads_preserve_normal_semantics_and_deny_explicit_credential_paths() {
    let (_dir, root) = temp_root();
    fs::create_dir(root.join(".claude")).unwrap();
    fs::create_dir(root.join(".vscode")).unwrap();
    fs::create_dir(root.join(".ssh")).unwrap();
    fs::create_dir(root.join(".aws")).unwrap();
    fs::create_dir_all(root.join(".config/gcloud")).unwrap();
    fs::write(root.join(".claude/settings.json"), "{\"safe\":true}\n").unwrap();
    fs::write(root.join(".vscode/settings.json"), "{\"editor\":\"safe\"}\n").unwrap();
    fs::write(root.join(".env.example"), "OPENAI_API_KEY=replace-me\n").unwrap();
    fs::write(root.join(".env"), "OPENAI_API_KEY=do-not-expose\n").unwrap();
    fs::write(root.join(".ssh/id_rsa"), "SSH_PRIVATE_KEY\n").unwrap();
    fs::write(root.join(".aws/credentials"), "[default]\naws_secret=hidden\n").unwrap();
    fs::write(root.join(".config/gcloud/credentials.db"), "hidden\n").unwrap();
    fs::write(root.join(".npmrc"), "//registry/:_authToken=hidden\n").unwrap();
    fs::write(root.join("auth.json"), "{\"password\":\"hidden\"}\n").unwrap();
    fs::write(root.join("id_rsa"), "SSH_PRIVATE_KEY\n").unwrap();
    fs::write(root.join("id_rsa.pub"), "ssh-rsa PUBLIC_KEY_SAFE\n").unwrap();
    fs::write(root.join("server.key"), "TLS_PRIVATE_KEY\n").unwrap();
    fs::write(root.join("misnamed-key.txt"), "-----BEGIN OPENSSH PRIVATE KEY-----\nprivate material\n").unwrap();

    let tools = build_subagent_coding_tools(
        &root,
        ALL_SUBAGENT,
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    assert_eq!(
        text_of(&run(&tools, "read_file", json!({ "path": ".claude/settings.json" })).unwrap()),
        "{\"safe\":true}\n"
    );
    assert_eq!(
        text_of(&run(&tools, "read_file", json!({ "path": ".vscode/settings.json" })).unwrap()),
        "{\"editor\":\"safe\"}\n"
    );
    assert_eq!(
        text_of(&run(&tools, "read_file", json!({ "path": ".env.example" })).unwrap()),
        "OPENAI_API_KEY=replace-me\n"
    );
    assert_eq!(
        text_of(&run(&tools, "read_file", json!({ "path": "id_rsa.pub" })).unwrap()),
        "ssh-rsa PUBLIC_KEY_SAFE\n"
    );

    for protected in [
        ".env",
        ".ssh",
        ".ssh/id_rsa",
        ".aws",
        ".aws/credentials",
        ".config/gcloud",
        ".config/gcloud/credentials.db",
        ".npmrc",
        "auth.json",
        "id_rsa",
        "server.key",
        "misnamed-key.txt",
    ] {
        let err = run(&tools, "read_file", json!({ "path": protected })).unwrap_err();
        assert!(err.message.contains("Reading credential files is disabled"), "{protected}: {err}");
    }

    let list_text = text_of(&run(&tools, "list_dir", json!({ "path": "." })).unwrap()).to_owned();
    assert!(Regex::new(r"(?m)^dir\s+\.claude$").unwrap().is_match(&list_text));
    assert!(Regex::new(r"(?m)^dir\s+\.vscode$").unwrap().is_match(&list_text));
    assert!(Regex::new(r"(?m)^file  \.env\.example$").unwrap().is_match(&list_text));
    assert!(!Regex::new(r"(?m)^file  \.env$").unwrap().is_match(&list_text));
    assert!(!Regex::new(r"(?m)^dir\s+\.ssh$").unwrap().is_match(&list_text));
    assert!(!Regex::new(r"(?m)^dir\s+\.aws$").unwrap().is_match(&list_text));

    let glob_text = text_of(&run(&tools, "glob", json!({ "pattern": "**/*" })).unwrap()).to_owned();
    assert!(glob_text.contains(".claude/settings.json"));
    assert!(glob_text.contains(".vscode/settings.json"));
    assert!(glob_text.contains(".env.example"));
    assert!(!glob_text.lines().any(|l| l == ".env" || l.starts_with(".ssh") || l.starts_with(".aws")));
}

/// ts: child grep preserves matching lines from ordinary source and docs
#[test]
fn child_grep_preserves_matching_lines_from_ordinary_source_and_docs() {
    let (_dir, root) = temp_root();
    let encoded_secret = base64::engine::general_purpose::STANDARD.encode("OPENAI_API_KEY=encoded-but-visible");
    let encoded_filename =
        format!("{}.txt", base64::engine::general_purpose::STANDARD.encode("OPENAI_API_KEY=encoded-name"));
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(
        root.join("docs/notes.md"),
        format!(
            "OPENAI_API_KEY=example documentation value\nAuthorization: Basic documentation example\nencoded {encoded_secret}\nfile:///Users/alice/private.txt"
        ),
    )
    .unwrap();
    fs::write(root.join(&encoded_filename), "ordinary encoded filename\n").unwrap();
    fs::write(root.join(".env"), "OPENAI_API_KEY=hidden environment value\n").unwrap();

    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::ReadFile, SubagentToolName::Glob, SubagentToolName::Grep],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let notes = text_of(&run(&tools, "read_file", json!({ "path": "docs/notes.md" })).unwrap()).to_owned();
    assert!(notes.contains("OPENAI_API_KEY=example documentation value"));
    assert!(notes.contains(&encoded_secret));
    assert!(notes.contains("Users/alice/private.txt"));

    assert_eq!(
        text_of(&run(&tools, "read_file", json!({ "path": encoded_filename })).unwrap()),
        "ordinary encoded filename\n"
    );
    let glob_text = text_of(&run(&tools, "glob", json!({ "pattern": "**/*" })).unwrap()).to_owned();
    assert!(glob_text.contains(&encoded_filename));

    let grep_text = text_of(
        &run(&tools, "grep", json!({ "pattern": "OPENAI_API_KEY|Authorization|encoded|private\\.txt" })).unwrap(),
    )
    .to_owned();
    assert!(grep_text.contains("docs/notes.md:1: OPENAI_API_KEY=example documentation value"));
    assert!(grep_text.contains("docs/notes.md:2: Authorization: Basic documentation example"));
    assert!(grep_text.contains("docs/notes.md:3: encoded"));
    assert!(grep_text.contains("docs/notes.md:4: file:///Users/alice/private.txt"));
    assert!(!grep_text.contains(".env:1:"));
    assert!(!grep_text.contains("hidden environment value"));
}

/// ts: every permitted subagent filesystem tool observes cancellation
#[test]
fn every_permitted_subagent_filesystem_tool_observes_cancellation() {
    let (_dir, root) = temp_root();
    fs::write(root.join("fixture.txt"), "needle\n").unwrap();
    let tools = build_subagent_coding_tools(
        &root,
        ALL_SUBAGENT,
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    for (name, args) in [
        ("read_file", json!({ "path": "fixture.txt" })),
        ("list_dir", json!({ "path": "." })),
        ("glob", json!({ "pattern": "**/*" })),
        ("grep", json!({ "pattern": "needle" })),
    ] {
        let signal = AbortSignal::new();
        signal.abort();
        let err = run_sig(&tools, name, args, &signal).unwrap_err();
        assert!(err.aborted, "{name} should abort cleanly: {err:?}");
    }
}

/// ts: read/search outputs have explicit collection and text bounds
#[test]
fn read_search_outputs_have_explicit_collection_and_text_bounds() {
    let (_dir, root) = temp_root();
    for idx in 0..520 {
        fs::write(root.join(format!("entry-{idx:03}.txt")), format!("shared-value-{idx}\n")).unwrap();
    }
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::ListDir, SubagentToolName::Glob, SubagentToolName::Grep],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let list_text = text_of(&run(&tools, "list_dir", json!({ "path": "." })).unwrap()).to_owned();
    let glob_text = text_of(&run(&tools, "glob", json!({ "pattern": "*.txt" })).unwrap()).to_owned();
    let grep_text = text_of(&run(&tools, "grep", json!({ "pattern": "shared-value" })).unwrap()).to_owned();

    assert!(list_text.contains("truncated at 500 entries"));
    assert!(glob_text.contains("truncated at 500 matches"));
    assert!(grep_text.contains("truncated at 200 matches"));
    assert!(Regex::new(r"(?m)^file\s+entry-000\.txt").unwrap().is_match(&list_text));
    assert!(Regex::new(r"(?m)^file\s+entry-499\.txt").unwrap().is_match(&list_text));
    assert!(!Regex::new(r"(?m)^file\s+entry-500\.txt").unwrap().is_match(&list_text));
    assert!(Regex::new(r"(?m)^entry-000\.txt").unwrap().is_match(&glob_text));
    assert!(Regex::new(r"(?m)^entry-499\.txt").unwrap().is_match(&glob_text));
    assert!(!Regex::new(r"(?m)^entry-500\.txt").unwrap().is_match(&glob_text));
    assert!(Regex::new(r"(?m)^entry-000\.txt:1:").unwrap().is_match(&grep_text));
    assert!(Regex::new(r"(?m)^entry-199\.txt:1:").unwrap().is_match(&grep_text));
    assert!(!Regex::new(r"(?m)^entry-200\.txt:1:").unwrap().is_match(&grep_text));
    for text in [&list_text, &glob_text, &grep_text] {
        assert!(text.chars().count() <= 20_000);
    }
}

/// ts: read_file reads only its fixed prefix from a larger file
#[test]
fn read_file_reads_only_its_fixed_prefix_from_a_larger_file() {
    let (_dir, root) = temp_root();
    let fixture = root.join("large.txt");
    let mut file = fs::File::create(&fixture).unwrap();
    use std::io::Write as _;
    file.write_all(b"prefix").unwrap();
    file.set_len(32 * 1024 * 1024).unwrap();
    drop(file);

    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::ReadFile],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let text = text_of(&run(&tools, "read_file", json!({ "path": "large.txt" })).unwrap()).to_owned();
    assert!(text.starts_with("prefix"));
    assert!(text.ends_with("\n… [truncated]"));
    assert!(text.len() <= 200_020);
}

/// ts: collection caps report truncation only when an extra result exists
#[test]
fn collection_caps_report_truncation_only_when_an_extra_result_exists() {
    let (_dir, root) = temp_root();
    for idx in 0..500 {
        fs::write(root.join(format!("exact-{idx:03}.txt")), if idx < 200 { "exact-match\n" } else { "other\n" })
            .unwrap();
    }
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::ListDir, SubagentToolName::Glob, SubagentToolName::Grep],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    assert!(!text_of(&run(&tools, "list_dir", json!({ "path": "." })).unwrap()).contains("truncated at 500 entries"));
    assert!(
        !text_of(&run(&tools, "glob", json!({ "pattern": "*.txt" })).unwrap()).contains("truncated at 500 matches")
    );
    assert!(
        !text_of(&run(&tools, "grep", json!({ "pattern": "exact-match" })).unwrap())
            .contains("truncated at 200 matches")
    );
}

/// ts: model-supplied grep patterns use linear-time RE2
#[test]
fn model_supplied_grep_patterns_use_linear_time_re2() {
    let (_dir, root) = temp_root();
    fs::write(root.join("input.txt"), format!("{}!\n", "a".repeat(50_000))).unwrap();
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::Grep],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let res = run(&tools, "grep", json!({ "pattern": "^(a+)+$" })).unwrap();
    assert_eq!(text_of(&res), "[no matches]");
    let err = run(&tools, "grep", json!({ "pattern": "(?=secret)" })).unwrap_err();
    assert!(err.message.contains("Invalid RE2 regular expression"), "{err}");

    let signal = AbortSignal::new();
    signal.abort();
    let cancel_err = run_sig(&tools, "grep", json!({ "pattern": "needle" }), &signal).unwrap_err();
    assert!(cancel_err.aborted);
}

/// rust-only: a brace that starts no repeat is text, as RE2 reads it in main (coding-tools.ts
/// `compileSafeRegex`)
#[test]
fn a_plain_brace_in_a_grep_pattern_is_text() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.rs"), "impl Foo {\n    x{,3} aaa {} \u{3b1}\n").unwrap();
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::Grep],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let hits = |pattern: &str| {
        let found = run(&tools, "grep", json!({ "pattern": pattern })).unwrap_or_else(|e| panic!("{pattern}: {e}"));
        let text = text_of(&found);
        if text == "[no matches]" { 0 } else { text.lines().count() }
    };
    for pattern in [
        "impl Foo {",
        r"^impl \w+ {$",
        "x{,3}",
        "x{,",
        "{}",
        "a{3}",
        "a{2,}",
        "a{1,2} {",
        "[{] ?",
        r"\p{Greek}",
        r"Foo \{",
        r"\x{46}oo",
    ] {
        assert!(hits(pattern) > 0, "{pattern}");
    }
    assert_eq!((hits("a{4}"), hits("Bar {")), (0, 0));
}

/// ts: model-supplied glob patterns use a bounded linear-time matcher
#[test]
fn model_supplied_glob_patterns_use_a_bounded_linear_time_matcher() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a".repeat(255)), "").unwrap();
    fs::create_dir_all(root.join("src/nested")).unwrap();
    fs::write(root.join("src/root.ts"), "").unwrap();
    fs::write(root.join("src/nested/child.ts"), "").unwrap();

    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::Glob],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    assert!(run(&tools, "glob", json!({ "pattern": "a*a*a*a*a*b" })).is_ok());

    let text = text_of(&run(&tools, "glob", json!({ "pattern": "src/**/*.ts" })).unwrap()).to_owned();
    assert!(text.lines().any(|l| l == "src/nested/child.ts"));
    assert!(text.lines().any(|l| l == "src/root.ts"));
}

/// ts: read_file rejects a FIFO without waiting for a writer or hanging cancellation
#[test]
fn read_file_rejects_a_fifo_without_waiting_for_a_writer_or_hanging_cancellation() {
    let (_dir, root) = temp_root();
    let fifo = root.join("pipe");
    let status = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(status.success());

    let tools = build_subagent_coding_tools(
        &root,
        ALL_SUBAGENT,
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    // The read runs on its own thread so a blocking FIFO open shows up as a timeout.
    let (sender, receiver) = std::sync::mpsc::channel();
    let reader_root = root.clone();
    std::thread::spawn(move || {
        let tools = build_subagent_coding_tools(
            &reader_root,
            ALL_SUBAGENT,
            SubagentCodingObserver::default(),
            aiden_tools::foreground::ReadScope::default(),
        )
        .unwrap();
        drop(sender.send(run(&tools, "read_file", json!({ "path": "pipe" })).map(drop)));
    });
    let err = receiver.recv_timeout(Duration::from_millis(500)).expect("FIFO read blocked").unwrap_err();
    assert!(err.message.contains("not a regular file"), "{err}");

    for (name, args) in [
        ("list_dir", json!({ "path": "." })),
        ("glob", json!({ "pattern": "pipe" })),
        ("grep", json!({ "pattern": "anything" })),
    ] {
        let text = text_of(&run(&tools, name, args).unwrap()).to_owned();
        assert!(!text.lines().any(|l| l == "file  pipe" || l == "pipe"), "{name}: {text}");
        assert!(text.contains("incomplete:") && text.contains("non-regular"), "{name}: {text}");
    }
}

/// ts: long directory output never exceeds the advertised character cap
#[test]
fn long_directory_output_never_exceeds_the_advertised_character_cap() {
    let (_dir, root) = temp_root();
    let padding = "x".repeat(180);
    for idx in 0..150 {
        fs::write(root.join(format!("{idx:03}-{padding}")), "").unwrap();
    }
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::ListDir],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let text = text_of(&run(&tools, "list_dir", json!({ "path": "." })).unwrap()).to_owned();
    assert_eq!(text.chars().count(), 20_000);
    assert!(text.ends_with("\n… [truncated]"));
}

/// ts: traversal caps preserve prefix matches and report incomplete empty searches
#[test]
fn traversal_caps_preserve_prefix_matches_and_report_incomplete_empty_searches() {
    let (_dir, root) = temp_root();
    fs::write(root.join("target.ts"), "no searched text\n").unwrap();
    for d in 0..100 {
        let dir = root.join(format!("directory-{d:03}"));
        fs::create_dir(&dir).unwrap();
        for e in 0..100 {
            fs::create_dir(dir.join(format!("entry-{e:03}"))).unwrap();
        }
    }
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::Glob, SubagentToolName::Grep],
        SubagentCodingObserver { max_search_entries: Some(10_000), ..SubagentCodingObserver::default() },
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let glob_match = text_of(&run(&tools, "glob", json!({ "pattern": "target.ts" })).unwrap()).to_owned();
    let glob_empty = text_of(&run(&tools, "glob", json!({ "pattern": "absent.ts" })).unwrap()).to_owned();
    let glob_overflow =
        text_of(&run(&tools, "glob", json!({ "pattern": "directory-098/entry-000" })).unwrap()).to_owned();
    let grep_empty = text_of(&run(&tools, "grep", json!({ "pattern": "absent-text" })).unwrap()).to_owned();

    assert_eq!(glob_match, "target.ts\n… [truncated after 10000 entries]");
    assert_eq!(glob_empty, "[no matches in the part searched]\n… [truncated after 10000 entries]");
    assert_eq!(glob_overflow, "[no matches in the part searched]\n… [truncated after 10000 entries]");
    assert!(
        ["10000 entries", "4500 ms"].iter().any(|limit| grep_empty.starts_with(&format!(
            "[no matches in the part searched]\n… [truncated after {limit}]\n… [not fully searched: "
        ))),
        "unexpected grep_empty: {grep_empty}"
    );

    for (tool_name, args) in [
        (SubagentToolName::Glob, json!({ "pattern": "absent.ts" })),
        (SubagentToolName::Grep, json!({ "pattern": "absent-text" })),
    ] {
        let signal = AbortSignal::new();
        let reached = Arc::new(AtomicBool::new(false));
        let sig_c = signal.clone();
        let reached_c = Arc::clone(&reached);
        let obs = SubagentCodingObserver {
            after_directory_open: Some(Arc::new(move |_| {
                reached_c.store(true, Ordering::SeqCst);
                sig_c.abort();
            })),
            ..SubagentCodingObserver::default()
        };
        let t = build_subagent_coding_tools(&root, &[tool_name], obs, aiden_tools::foreground::ReadScope::default())
            .unwrap();
        let err = t[0].call(&ToolCall::new("mid", args), Some(&signal)).unwrap_err();
        assert!(err.aborted);
        assert!(reached.load(Ordering::SeqCst));
    }
}

/// ts: filesystem tools reject replacement of the authorized workspace root
#[test]
fn filesystem_tools_reject_replacement_of_the_authorized_workspace_root() {
    let (_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let moved = parent.join("workspace-moved");
    let outside = parent.join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(root.join("inside.txt"), "inside\n").unwrap();
    fs::write(outside.join("outside.txt"), "outside\n").unwrap();

    let tools = build_subagent_coding_tools(
        &root,
        ALL_SUBAGENT,
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    fs::rename(&root, &moved).unwrap();
    std::os::unix::fs::symlink(&outside, &root).unwrap();

    for (name, args) in [
        ("read_file", json!({ "path": "outside.txt" })),
        ("list_dir", json!({ "path": "." })),
        ("glob", json!({ "pattern": "**/*" })),
        ("grep", json!({ "pattern": "outside" })),
    ] {
        let err = run(&tools, name, args).unwrap_err();
        assert!(err.message.contains("authorized workspace root changed"), "{name}: {err}");
    }
}

/// ts: recursive searches reject an in-flight replacement of the authorized root
#[test]
fn recursive_searches_reject_an_in_flight_replacement_of_the_authorized_root() {
    let (_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let moved = parent.join("workspace-moved");
    let replacement = parent.join("workspace-replacement");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&replacement).unwrap();
    fs::write(replacement.join("secret.txt"), "NEW_ROOT_SECRET_NEEDLE\n").unwrap();

    for (tool_name, args) in [
        (SubagentToolName::Glob, json!({ "pattern": "**/*secret*" })),
        (SubagentToolName::Grep, json!({ "pattern": "NEW_ROOT_SECRET_NEEDLE" })),
    ] {
        let (opened_tx, opened_rx) = mpsc::channel();
        let (rel_tx, rel_rx) = mpsc::channel();
        let opened_tx = Arc::new(std::sync::Mutex::new(Some(opened_tx)));
        let rel_rx = Arc::new(std::sync::Mutex::new(rel_rx));
        let obs = SubagentCodingObserver {
            after_directory_open: Some(Arc::new(move |_| {
                if let Some(tx) = opened_tx.lock().unwrap().take() {
                    tx.send(()).ok();
                    rel_rx.lock().unwrap().recv().ok();
                }
            })),
            ..SubagentCodingObserver::default()
        };
        let tools =
            build_subagent_coding_tools(&root, &[tool_name], obs, aiden_tools::foreground::ReadScope::default())
                .unwrap();
        let tool = tools[0].clone();
        let handle = std::thread::spawn(move || tool.call(&ToolCall::new("race", args), None));
        opened_rx.recv_timeout(Duration::from_secs(2)).expect("opened");
        fs::rename(&root, &moved).unwrap();
        fs::rename(&replacement, &root).unwrap();
        rel_tx.send(()).ok();
        let err = handle.join().unwrap().unwrap_err();
        assert!(err.message.contains("authorized workspace root changed"), "{err}");
        fs::rename(&root, &replacement).unwrap();
        fs::rename(&moved, &root).unwrap();
    }
}

/// ts: recursive searches propagate root replacement during per-entry access
#[test]
fn recursive_searches_propagate_root_replacement_during_per_entry_access() {
    let (_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let moved = parent.join("workspace-moved");
    let replacement = parent.join("workspace-replacement");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&replacement).unwrap();
    fs::write(root.join("target.txt"), "ORIGINAL_NEEDLE\n").unwrap();
    fs::write(replacement.join("target.txt"), "REPLACEMENT_SECRET\n").unwrap();

    for (tool_name, args) in [
        (SubagentToolName::Glob, json!({ "pattern": "target.txt" })),
        (SubagentToolName::Grep, json!({ "pattern": "ORIGINAL_NEEDLE" })),
    ] {
        let (entry_tx, entry_rx) = mpsc::channel();
        let (rel_tx, rel_rx) = mpsc::channel();
        let entry_tx = Arc::new(std::sync::Mutex::new(Some(entry_tx)));
        let rel_rx = Arc::new(std::sync::Mutex::new(rel_rx));
        let obs = SubagentCodingObserver {
            before_entry_access: Some(Arc::new(move |entry_path: &Path| {
                if entry_path.file_name().and_then(|n| n.to_str()) != Some("target.txt") {
                    return;
                }
                if let Some(tx) = entry_tx.lock().unwrap().take() {
                    tx.send(()).ok();
                    rel_rx.lock().unwrap().recv().ok();
                }
            })),
            ..SubagentCodingObserver::default()
        };
        let tools =
            build_subagent_coding_tools(&root, &[tool_name], obs, aiden_tools::foreground::ReadScope::default())
                .unwrap();
        let tool = tools[0].clone();
        let handle = std::thread::spawn(move || tool.call(&ToolCall::new("entry-race", args), None));
        entry_rx.recv_timeout(Duration::from_secs(2)).expect("entry");
        fs::rename(&root, &moved).unwrap();
        fs::rename(&replacement, &root).unwrap();
        rel_tx.send(()).ok();
        let err = handle.join().unwrap().unwrap_err();
        assert!(err.message.contains("authorized workspace root changed"), "{err}");
        fs::rename(&root, &replacement).unwrap();
        fs::rename(&moved, &root).unwrap();
    }
}

/// ts: recursive searches reject a descendant swapped outside before it is opened
#[test]
fn recursive_searches_reject_a_descendant_swapped_outside_before_it_is_opened() {
    let (_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let victim = root.join("victim");
    let parked = root.join("victim-parked");
    let outside = parent.join("outside");
    fs::create_dir_all(&victim).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(victim.join("safe.txt"), "safe\n").unwrap();
    fs::write(outside.join("TOP_SECRET"), "DESCENDANT_SECRET\n").unwrap();
    let canonical_victim = fs::canonicalize(&victim).unwrap();

    for (tool_name, args) in [
        (SubagentToolName::Glob, json!({ "pattern": "**/*SECRET*" })),
        (SubagentToolName::Grep, json!({ "pattern": "DESCENDANT_SECRET" })),
    ] {
        let (open_tx, open_rx) = mpsc::channel();
        let (rel_tx, rel_rx) = mpsc::channel();
        let open_tx = Arc::new(std::sync::Mutex::new(Some(open_tx)));
        let rel_rx = Arc::new(std::sync::Mutex::new(rel_rx));
        let cv = canonical_victim.clone();
        let obs = SubagentCodingObserver {
            before_directory_open: Some(Arc::new(move |dir_path: &Path| {
                if fs::canonicalize(dir_path).ok().as_ref() != Some(&cv) {
                    return;
                }
                if let Some(tx) = open_tx.lock().unwrap().take() {
                    tx.send(()).ok();
                    rel_rx.lock().unwrap().recv().ok();
                }
            })),
            ..SubagentCodingObserver::default()
        };
        let tools =
            build_subagent_coding_tools(&root, &[tool_name], obs, aiden_tools::foreground::ReadScope::default())
                .unwrap();
        let tool = tools[0].clone();
        let handle = std::thread::spawn(move || tool.call(&ToolCall::new("desc-race", args), None));
        open_rx.recv_timeout(Duration::from_secs(2)).expect("before open");
        fs::rename(&victim, &parked).unwrap();
        std::os::unix::fs::symlink(&outside, &victim).unwrap();
        rel_tx.send(()).ok();
        let res = handle.join().unwrap().unwrap();
        let text = text_of(&res);
        assert!(!text.contains("DESCENDANT_SECRET"));
        assert!(!text.contains("TOP_SECRET"));
        assert!(text.contains("search incomplete:"), "{text}");
        fs::remove_file(&victim).unwrap();
        fs::rename(&parked, &victim).unwrap();
    }
}

/// ts: recursive searches preserve partial results when a descendant vanishes
#[test]
fn recursive_searches_preserve_partial_results_when_a_descendant_vanishes() {
    let (_dir, root) = temp_root();
    fs::write(root.join("safe.txt"), "shared-needle\n").unwrap();

    for (tool_name, args) in [
        (SubagentToolName::Glob, json!({ "pattern": "**/*.txt" })),
        (SubagentToolName::Grep, json!({ "pattern": "shared-needle" })),
    ] {
        let doomed = root.join("doomed");
        fs::create_dir(&doomed).unwrap();
        fs::write(doomed.join("other.txt"), "shared-needle\n").unwrap();
        let canonical_doomed = fs::canonicalize(&doomed).unwrap();
        let removed = Arc::new(AtomicBool::new(false));
        let rem_c = Arc::clone(&removed);
        let obs = SubagentCodingObserver {
            before_directory_open: Some(Arc::new(move |dir_path: &Path| {
                if fs::canonicalize(dir_path).ok().as_ref() == Some(&canonical_doomed) {
                    fs::remove_dir_all(dir_path).unwrap();
                    rem_c.store(true, Ordering::SeqCst);
                }
            })),
            ..SubagentCodingObserver::default()
        };
        let tools =
            build_subagent_coding_tools(&root, &[tool_name], obs, aiden_tools::foreground::ReadScope::default())
                .unwrap();
        let res = tools[0].call(&ToolCall::new("vanished", args), None).unwrap();
        let text = text_of(&res);
        assert!(removed.load(Ordering::SeqCst));
        assert!(text.contains("safe.txt"), "{text}");
        assert!(text.contains("search incomplete:"), "{text}");
    }
}

/// ts: list_dir never returns names from a descendant swapped outside the workspace
#[test]
fn list_dir_never_returns_names_from_a_descendant_swapped_outside_the_workspace() {
    let (_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let victim = root.join("victim");
    let parked = root.join("victim-parked");
    let outside = parent.join("outside");
    fs::create_dir_all(&victim).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(victim.join("safe.txt"), "safe\n").unwrap();
    fs::write(outside.join("TOP_SECRET"), "outside\n").unwrap();

    let (open_tx, open_rx) = mpsc::channel();
    let (rel_tx, rel_rx) = mpsc::channel();
    let open_tx = Arc::new(std::sync::Mutex::new(Some(open_tx)));
    let rel_rx = Arc::new(std::sync::Mutex::new(rel_rx));
    let obs = SubagentCodingObserver {
        before_directory_open: Some(Arc::new(move |_| {
            if let Some(tx) = open_tx.lock().unwrap().take() {
                tx.send(()).ok();
                rel_rx.lock().unwrap().recv().ok();
            }
        })),
        ..SubagentCodingObserver::default()
    };
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::ListDir],
        obs,
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let tool = tools[0].clone();
    let handle = std::thread::spawn(move || tool.call(&ToolCall::new("list-race", json!({ "path": "victim" })), None));
    open_rx.recv_timeout(Duration::from_secs(2)).expect("before open");
    fs::rename(&victim, &parked).unwrap();
    std::os::unix::fs::symlink(&outside, &victim).unwrap();
    rel_tx.send(()).ok();
    let err = handle.join().unwrap().unwrap_err();
    assert!(
        err.message.contains("symbolic link")
            || err.message.contains("outside the workspace")
            || err.message.contains("changed"),
        "{err}"
    );
}

/// ts: glob and grep disclose when ignored or linked inputs were omitted
#[test]
fn glob_and_grep_disclose_when_ignored_or_linked_inputs_were_omitted() {
    let (_dir, root) = temp_root();
    fs::create_dir(root.join("node_modules")).unwrap();
    fs::create_dir(root.join("dist")).unwrap();
    fs::write(root.join("node_modules/only.ts"), "ignored\n").unwrap();
    fs::write(root.join("dist/only.txt"), "only-needle\n").unwrap();
    fs::write(root.join("visible.txt"), "visible\n").unwrap();
    std::os::unix::fs::symlink("visible.txt", root.join("linked.ts")).unwrap();

    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::Glob, SubagentToolName::Grep],
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    for res in [
        run(&tools, "glob", json!({ "pattern": "node_modules/**/*.ts" })).unwrap(),
        run(&tools, "glob", json!({ "pattern": "linked.ts" })).unwrap(),
        run(&tools, "grep", json!({ "pattern": "only-needle" })).unwrap(),
    ] {
        let text = text_of(&res);
        assert!(text.starts_with("[no matches]"), "{text}");
        assert!(text.contains("search incomplete:"), "{text}");
    }
}

/// ts: grep reports protected, oversized, and total-byte incompleteness
#[test]
fn grep_reports_protected_oversized_and_total_byte_incompleteness() {
    let (_dir, root) = temp_root();
    fs::create_dir(root.join(".private")).unwrap();
    fs::write(root.join(".private/secret.txt"), "only-protected-match\n").unwrap();
    for idx in 0..6 {
        let f = fs::File::create(root.join(format!("large-{idx}.txt"))).unwrap();
        f.set_len(2_500_000).unwrap();
    }
    let observer = SubagentCodingObserver { max_grep_bytes: Some(10 * 1024 * 1024), ..Default::default() };
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::Grep],
        observer,
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    let res = run(&tools, "grep", json!({ "pattern": "only-protected-match" })).unwrap();
    let text = text_of(&res);
    assert!(text.starts_with("[no matches in the part searched]"), "{text}");
    assert!(text.contains("truncated after 10485760 bytes"), "{text}");
    assert!(
        text.contains("search incomplete: hidden, linked, oversized, unreadable, or non-regular paths skipped"),
        "{text}"
    );
}
