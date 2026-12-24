//! Rust-only: the `aiden` commands that write or show the person's own data, run through the shipped
//! binary. Each one once destroyed work or printed a secret.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::support::{run_real_aiden_binary, temp_dir};

/// A key of an invented provider: nothing about it looks like a credential.
const PLAIN_KEY: &str = "plum-orchard-seventeen-lanterns";

pub(super) struct Cli {
    pub(super) dir: TempDir,
}

impl Cli {
    pub(super) fn new() -> Self {
        let dir = temp_dir();
        for name in ["agent", "project"] {
            fs::create_dir(dir.path().join(name)).unwrap();
            fs::set_permissions(dir.path().join(name), fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self { dir }
    }

    pub(super) fn agent(&self) -> PathBuf {
        self.dir.path().join("agent")
    }

    pub(super) fn project(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    pub(super) fn run(&self, args: &[&str]) -> Output {
        run_real_aiden_binary(&self.agent(), &self.project(), args)
    }

    /// Runs a command that must succeed and reads the JSON it prints.
    pub(super) fn json(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// Runs a command that must fail and returns everything it printed.
    pub(super) fn refused(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {}", String::from_utf8_lossy(&output.stdout));
        printed(&output)
    }

    pub(super) fn write(&self, relative: &str, value: &Value) {
        fs::write(self.dir.path().join(relative), serde_json::to_string_pretty(value).unwrap()).unwrap();
    }

    pub(super) fn read(&self, relative: &str) -> Value {
        serde_json::from_str(&fs::read_to_string(self.dir.path().join(relative)).unwrap()).unwrap()
    }
}

fn printed(output: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

fn provider(base_url: &str, key: &str) -> Value {
    json!({
        "api": "openai-completions",
        "baseUrl": base_url,
        "apiKey": key,
        "models": [{ "id": "test", "name": "Test" }],
    })
}

#[test]
fn a_provider_import_adds_to_the_configured_providers_and_prints_only_their_ids() {
    let cli = Cli::new();
    let kept = provider("http://127.0.0.1:1/kept", "kept-key-of-the-person");
    cli.write(
        "agent/models.json",
        &json!({ "note": "mine", "providers": { "kept": kept, "changed": provider("http://127.0.0.1:1/old", "old") } }),
    );
    let changed = provider("http://127.0.0.1:1/new", PLAIN_KEY);
    let added = provider("http://127.0.0.1:1/added", PLAIN_KEY);
    cli.write("project/import.json", &json!({ "providers": { "changed": changed, "added": added } }));

    let output = cli.run(&["provider", "import", "import.json"]);
    assert!(output.status.success(), "{}", printed(&output));
    assert!(!printed(&output).contains(PLAIN_KEY), "an imported key was printed: {}", printed(&output));
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(answer, json!({ "imported": ["changed", "added"] }));
    assert_eq!(
        cli.read("agent/models.json"),
        json!({ "note": "mine", "providers": { "kept": kept, "changed": changed, "added": added } })
    );
    let listed = cli.json(&["provider", "list"]);
    for id in ["kept", "changed", "added"] {
        assert!(listed.as_array().unwrap().iter().any(|row| row["id"] == json!(id)), "{id} is not configured");
    }
}

#[test]
fn a_provider_import_pi_would_refuse_changes_nothing_and_names_the_field_without_its_value() {
    let cli = Cli::new();
    let before = json!({ "providers": { "kept": provider("http://127.0.0.1:1/kept", "kept-key-of-the-person") } });
    cli.write("agent/models.json", &before);
    let with = |field: &str, value: Value| {
        let mut entry = provider("http://127.0.0.1:1/x", PLAIN_KEY);
        entry[field] = value;
        json!({ "providers": { "broken": entry } })
    };
    let cases = [
        (json!([PLAIN_KEY]), "Expected a models.json object."),
        (json!({ "apiKey": PLAIN_KEY }), "Expected a providers object."),
        (json!({ "providers": { "broken": PLAIN_KEY } }), "providers.broken: must be object"),
        (with("apiKey", json!([PLAIN_KEY])), "providers.broken.apiKey: must be a non-empty string"),
        (with("models", json!(PLAIN_KEY)), "providers.broken.models: must be array"),
        (with("models", json!([{ "name": PLAIN_KEY }])), "providers.broken.models.0.id: is required"),
        (with("models", json!([{ "id": "a", "contextWindow": 0 }])), "contextWindow: must be a number above 0"),
        (with("models", json!([{ "id": "a", "input": ["text", "smell"] }])), "input.1: must be one of text, image"),
        (
            with("headers", json!({ "x-key": { "nested": PLAIN_KEY } })),
            "providers.broken.headers.x-key: must be string",
        ),
        (with("compat", json!({ "supportsStore": PLAIN_KEY })), "compat.supportsStore: must be boolean"),
        (
            json!({ "providers": { "broken": { "apiKey": PLAIN_KEY, "models": [{ "id": "a" }] } } }),
            "Provider broken, model a: no \"api\" specified.",
        ),
        (
            json!({ "providers": { "broken": { "api": "openai-completions", "models": [{ "id": "a" }] } } }),
            "Provider broken: \"baseUrl\" is required",
        ),
        (json!({ "providers": { "broken": { "name": "Nothing" } } }), "Provider broken: must specify"),
    ];
    for (input, expected) in cases {
        cli.write("project/import.json", &input);
        let message = cli.refused(&["provider", "import", "import.json"]);
        assert!(message.contains(expected), "{input}: {message}");
        assert!(!message.contains(PLAIN_KEY), "the refusal shows the value: {message}");
        assert_eq!(cli.read("agent/models.json"), before, "{input}");
    }
    // An entry for a provider Pi ships borrows that provider's api and address.
    cli.write("project/import.json", &json!({ "providers": { "openai": { "models": [{ "id": "own-model" }] } } }));
    assert_eq!(cli.json(&["provider", "import", "import.json"]), json!({ "imported": ["openai"] }));
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(["-c", "user.name=Aiden Test", "-c", "user.email=aiden-test@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

fn cli_with_repository() -> Cli {
    let cli = Cli::new();
    git(&cli.project(), &["init", "--quiet"]);
    fs::write(cli.project().join("notes.txt"), "committed\n").unwrap();
    git(&cli.project(), &["add", "notes.txt"]);
    git(&cli.project(), &["commit", "--quiet", "-m", "Initial"]);
    cli
}

#[test]
fn a_worktree_with_unsaved_work_is_not_removed() {
    let cli = cli_with_repository();
    let created = cli.json(&["worktree", "create", "feature/one"]);
    let path = created["path"].as_str().unwrap().to_owned();
    let checkout = PathBuf::from(&path);

    // The registry entry has the shape the TypeScript CLI reads and writes.
    let entries = cli.read("agent/managed-worktrees.json");
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["created"], created);
    let fields: Vec<&str> = created.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        fields,
        [
            "path",
            "head",
            "branch",
            "bare",
            "detached",
            "current",
            "workspacePath",
            "repositoryPath",
            "worktreeGitDir",
            "ownershipToken",
            "worktreeDevice",
            "worktreeInode",
            "createdFromHead"
        ]
    );
    assert_eq!(cli.json(&["worktree", "list"]), entries);

    // A new file, then a changed one: both would be lost.
    fs::write(checkout.join("draft.txt"), "an afternoon of work\n").unwrap();
    let message = cli.refused(&["worktree", "remove", &path]);
    assert_eq!(fs::read_to_string(checkout.join("draft.txt")).unwrap(), "an afternoon of work\n", "{message}");
    fs::remove_file(checkout.join("draft.txt")).unwrap();
    fs::write(checkout.join("notes.txt"), "changed\n").unwrap();
    let _message = cli.refused(&["worktree", "remove", &path]);
    assert_eq!(fs::read_to_string(checkout.join("notes.txt")).unwrap(), "changed\n");
    assert_eq!(cli.json(&["worktree", "list"]), entries, "a refused removal keeps the entry");

    fs::write(checkout.join("notes.txt"), "committed\n").unwrap();
    assert_eq!(cli.json(&["worktree", "remove", &path]), json!({ "removed": path }));
    assert!(!checkout.exists());
    assert_eq!(cli.json(&["worktree", "list"]), json!([]));
    assert!(!git(&cli.project(), &["worktree", "list"]).contains("feature/one"));
}

#[test]
fn only_the_checkout_the_registry_describes_can_be_removed() {
    let cli = cli_with_repository();
    // A checkout somebody else put in the managed folder.
    let root = cli.agent().join("worktrees");
    fs::create_dir(&root).unwrap();
    let foreign = fs::canonicalize(&root).unwrap().join("foreign");
    let foreign_path = foreign.to_str().unwrap();
    git(&cli.project(), &["worktree", "add", "--quiet", "-b", "foreign", foreign_path]);
    assert!(cli.refused(&["worktree", "remove", foreign_path]).contains("Only CLI-managed worktrees can be removed."));
    assert!(foreign.join("notes.txt").is_file());

    // The registered path, but another folder than the one that was created there.
    let path = cli.json(&["worktree", "create", "feature/two"])["path"].as_str().unwrap().to_owned();
    let moved = foreign.with_file_name("moved");
    fs::rename(&path, &moved).unwrap();
    fs::create_dir(&path).unwrap();
    fs::copy(moved.join(".git"), Path::new(&path).join(".git")).unwrap();
    fs::copy(moved.join("notes.txt"), Path::new(&path).join("notes.txt")).unwrap();
    let _message = cli.refused(&["worktree", "remove", &path]);
    assert!(Path::new(&path).join("notes.txt").is_file());

    // A registry that is not a list is left as it is.
    fs::write(cli.agent().join("managed-worktrees.json"), "{\"mine\":true}").unwrap();
    let _message = cli.refused(&["worktree", "create", "feature/three"]);
    assert_eq!(cli.read("agent/managed-worktrees.json"), json!({ "mine": true }));
    assert!(!git(&cli.project(), &["branch", "--list"]).contains("feature/three"));
}

#[test]
fn an_old_mcp_json_moves_only_when_it_is_valid_and_the_only_list() {
    let cli = Cli::new();
    let server =
        |id: &str| json!({ "id": id, "name": "Old", "enabled": false, "transport": "stdio", "command": "example" });
    let unchanged = |old: &Value| {
        assert_eq!(&cli.read("agent/mcp.json"), old);
        assert!(!cli.agent().join("mcp.pre-pi-1.json").exists());
    };

    // Any command tries the migration. A refused one never keeps it from running.
    let two = json!([server("old"), { "id": "broken", "transport": "stdio" }]);
    cli.write("agent/mcp.json", &two);
    let started = cli.run(&["workspace", "list"]);
    assert!(started.status.success(), "{}", printed(&started));
    assert!(printed(&started).contains("aiden: MCP migration deferred (MCP server needs a non-empty name.)"));
    unchanged(&two);
    assert!(!cli.agent().join("aiden-mcp.json").exists());

    let old = json!([server("old")]);
    cli.write("agent/mcp.json", &old);
    cli.write("agent/aiden-mcp.json", &json!([server("current")]));
    let refused = cli.refused(&["mcp", "list"]);
    assert!(refused.contains("Both mcp.json and aiden-mcp.json contain Aiden servers. Reconcile them"), "{refused}");
    unchanged(&old);
    assert_eq!(cli.read("agent/aiden-mcp.json"), json!([server("current")]));

    fs::remove_file(cli.agent().join("aiden-mcp.json")).unwrap();
    assert_eq!(cli.json(&["mcp", "list"]), old);
    assert_eq!(cli.read("agent/mcp.pre-pi-1.json"), old);
    assert!(!cli.agent().join("mcp.json").exists());
}

#[test]
fn mcp_preset_adds_the_server_and_an_unknown_server_is_an_error() {
    let cli = Cli::new();
    let saved = || cli.read("agent/aiden-mcp.json");
    let linear = json!({
        "id": "preset-linear", "name": "Linear", "transport": "http", "url": "https://mcp.linear.app/mcp",
        "oauth": true, "presetId": "linear", "enabled": true
    });
    assert_eq!(cli.json(&["mcp", "preset", "linear"]), json!({ "saved": "preset-linear" }));
    assert_eq!(saved(), json!([linear]));
    assert_eq!(cli.json(&["mcp", "list"]), json!([linear]));

    // A preset with a key is added from a file, so the key is in no shell history.
    let refused = cli.refused(&["mcp", "preset", "github"]);
    assert!(refused.contains("GitHub personal access token") && refused.contains("aiden mcp add <file>"), "{refused}");
    let mut github: Value = serde_json::from_str(refused[refused.find('{').unwrap()..].trim()).unwrap();
    let header = github["headers"].as_object().unwrap().keys().next().unwrap().clone();
    github["headers"][&header] = json!(PLAIN_KEY);
    cli.write("project/github.json", &github);
    let added = cli.run(&["mcp", "add", "github.json"]);
    assert!(added.status.success() && !printed(&added).contains(PLAIN_KEY), "{}", printed(&added));
    assert_eq!(saved(), json!([linear, github]));
    let before = saved();
    for (args, reason) in [
        (["mcp", "preset", "imcp"], "in Aiden Agent."),
        (["mcp", "preset", "no-such"], "MCP preset not found."),
        (["mcp", "remove", "no-such"], "MCP server not found."),
        (["mcp", "logout", "no-such"], "MCP server not found."),
        (["mcp", "login", "no-such"], "MCP server not found."),
    ] {
        let refused = cli.refused(&args);
        assert!(refused.contains(reason), "{args:?}: {refused}");
    }
    assert_eq!(saved(), before);

    // A file that is no list is somebody's data too.
    cli.write("agent/aiden-mcp.json", &json!({ "mine": true }));
    cli.refused(&["mcp", "preset", "linear"]);
    assert_eq!(saved(), json!({ "mine": true }));
}
