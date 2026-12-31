//! port-of: main/services/design-canvas/app-server/design-app-template.test.ts

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use aiden_design_canvas::app_server_b::mock_app_core::{DesignMockKind, MockConfigInput, exposed_globals, mock_config};
use aiden_design_canvas::app_server_b::routes_core::scan_ts_tokens;
use aiden_design_canvas::app_server_b::server_core::DesktopShell;
use aiden_design_canvas::design_md::linter::DesignMdExportFormat;
use aiden_design_canvas::design_md::reader::{
    DesignMdContentExportState, DesignMdContentState, DesignMdReader, DesignMdReaderDeps,
};
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use rquickjs::{Context, Function, Runtime};
use serde_json::{Value, json};
use tempfile::TempDir;

const SECRET: &str = "the-secret-value-9f2c";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn template_dir() -> PathBuf {
    repo_root().join("resources/design-app-template")
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn parse_npmrc(raw: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            out.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    out
}

/// Evaluates the REAL `resources/design-app-template/vite.config.js` in `rquickjs`
/// with host-backed `std::fs` bindings and a POSIX `path` shim (zero `node_modules` needed).
struct TemplateJsEnv {
    _runtime: Runtime,
    context: Context,
}

impl TemplateJsEnv {
    fn new(vite_config_path: &Path) -> Self {
        let runtime = Runtime::new().expect("rquickjs runtime");
        let context = Context::full(&runtime).expect("rquickjs context");
        let raw_js = fs::read_to_string(vite_config_path).expect("read template vite.config.js");
        let transformed = transform_vite_config_for_quickjs(&raw_js, vite_config_path);

        context.with(|ctx| {
            let globals = ctx.globals();
            globals
                .set(
                    "__host_realpath",
                    Function::new(ctx.clone(), |p: String| -> String {
                        match fs::canonicalize(&p) {
                            Ok(real) => json!({ "ok": real.to_string_lossy() }).to_string(),
                            Err(e) => {
                                let code = if e.kind() == std::io::ErrorKind::NotFound { "ENOENT" } else { "EIO" };
                                json!({ "err": e.to_string(), "code": code }).to_string()
                            }
                        }
                    })
                    .unwrap(),
                )
                .unwrap();
            globals
                .set(
                    "__host_lstat",
                    Function::new(ctx.clone(), |p: String| -> String {
                        match fs::symlink_metadata(&p) {
                            Ok(meta) => {
                                let ft = meta.file_type();
                                json!({
                                    "ok": {
                                        "isFile": ft.is_file(),
                                        "isDirectory": ft.is_dir(),
                                        "isSymlink": ft.is_symlink(),
                                        "size": meta.len(),
                                    }
                                })
                                .to_string()
                            }
                            Err(e) => {
                                let code = if e.kind() == std::io::ErrorKind::NotFound { "ENOENT" } else { "EIO" };
                                json!({ "err": e.to_string(), "code": code }).to_string()
                            }
                        }
                    })
                    .unwrap(),
                )
                .unwrap();
            globals
                .set(
                    "__host_stat",
                    Function::new(ctx.clone(), |p: String| -> String {
                        match fs::metadata(&p) {
                            Ok(meta) => json!({
                                "ok": {
                                    "isFile": meta.is_file(),
                                    "isDirectory": meta.is_dir(),
                                    "size": meta.len(),
                                }
                            })
                            .to_string(),
                            Err(e) => {
                                let code = if e.kind() == std::io::ErrorKind::NotFound { "ENOENT" } else { "EIO" };
                                json!({ "err": e.to_string(), "code": code }).to_string()
                            }
                        }
                    })
                    .unwrap(),
                )
                .unwrap();
            globals
                .set(
                    "__host_read_file",
                    Function::new(ctx.clone(), |p: String| -> String {
                        match fs::read_to_string(&p) {
                            Ok(text) => json!({ "ok": text }).to_string(),
                            Err(e) => json!({ "err": e.to_string() }).to_string(),
                        }
                    })
                    .unwrap(),
                )
                .unwrap();
            globals
                .set(
                    "__host_exists",
                    Function::new(ctx.clone(), |p: String| -> bool { fs::metadata(&p).is_ok() }).unwrap(),
                )
                .unwrap();

            let prelude = r#"
function __unwrapHost(raw) {
  const parsed = JSON.parse(raw);
  if ("err" in parsed) {
    const e = new Error(parsed.err);
    if (parsed.code) e.code = parsed.code;
    throw e;
  }
  return parsed.ok;
}
const fs = {
  realpathSync(p) { return __unwrapHost(__host_realpath(String(p))); },
  lstatSync(p) {
    const s = __unwrapHost(__host_lstat(String(p)));
    return { size: s.size, isFile: () => s.isFile, isDirectory: () => s.isDirectory, isSymbolicLink: () => s.isSymlink };
  },
  statSync(p) {
    const s = __unwrapHost(__host_stat(String(p)));
    return { size: s.size, isFile: () => s.isFile, isDirectory: () => s.isDirectory };
  },
  readFileSync(p) { return __unwrapHost(__host_read_file(String(p))); },
  existsSync(p) { return Boolean(__host_exists(String(p))); },
};
function __normPosix(p) {
  const abs = p.startsWith("/");
  const parts = p.split("/");
  const out = [];
  for (const part of parts) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (out.length > 0 && out[out.length - 1] !== "..") out.pop();
      else if (!abs) out.push("..");
    } else {
      out.push(part);
    }
  }
  const joined = (abs ? "/" : "") + out.join("/");
  return joined || (abs ? "/" : ".");
}
const path = {
  isAbsolute(p) { return String(p).startsWith("/"); },
  dirname(p) {
    const s = String(p).replace(/\/+$/u, "");
    if (!s) return ".";
    const idx = s.lastIndexOf("/");
    if (idx < 0) return ".";
    if (idx === 0) return "/";
    return s.slice(0, idx);
  },
  extname(p) {
    const s = String(p);
    const slash = s.lastIndexOf("/");
    const base = slash >= 0 ? s.slice(slash + 1) : s;
    const dot = base.lastIndexOf(".");
    return dot > 0 ? base.slice(dot) : "";
  },
  join(...args) {
    return __normPosix(args.filter((a) => a !== "").join("/"));
  },
  resolve(...args) {
    let acc = "";
    for (const a of args) {
      const s = String(a);
      if (s.startsWith("/")) acc = s;
      else acc = acc ? `${acc}/${s}` : s;
    }
    return __normPosix(acc || "/");
  },
  relative(from, to) {
    const a = __normPosix(String(from)).split("/").filter(Boolean);
    const b = __normPosix(String(to)).split("/").filter(Boolean);
    let i = 0;
    while (i < a.length && i < b.length && a[i] === b[i]) i++;
    const up = new Array(a.length - i).fill("..");
    return [...up, ...b.slice(i)].join("/");
  },
};
function fileURLToPath(u) {
  return decodeURIComponent(String(u).replace(/^file:\/\//u, ""));
}
function react() { return { name: "react" }; }
function defineConfig(fn) { return fn; }
"#;
            ctx.eval::<(), _>(prelude).expect("prelude eval");
            if let Err(err) = ctx.eval::<(), _>(transformed.as_str()) {
                let exc = ctx.catch();
                panic!("vite.config.js eval failed: {err:?}; exc={exc:?}");
            }
        });
        Self { _runtime: runtime, context }
    }

    fn eval_json(&self, expr: &str) -> Result<Value, String> {
        self.context.with(|ctx| {
            let wrapped = format!(
                "(function() {{ try {{ return JSON.stringify({{ ok: ({expr}) }}); }} catch (e) {{ return JSON.stringify({{ err: String(e && e.message ? e.message : e) }}); }} }})()"
            );
            let raw: String = ctx.eval(wrapped.as_str()).map_err(|e| format!("{e:?}"))?;
            let parsed: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            if let Some(err) = parsed.get("err").and_then(Value::as_str) {
                Err(err.to_owned())
            } else {
                Ok(parsed.get("ok").cloned().unwrap_or(Value::Null))
            }
        })
    }
}

fn transform_vite_config_for_quickjs(raw: &str, path_on_disk: &Path) -> String {
    let mut out = String::new();
    let file_url = format!("file://{}", path_on_disk.to_string_lossy());
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("import ") {
            continue;
        }
        if trimmed.starts_with("export default ") {
            continue;
        }
        let rewritten = line
            .replace("import.meta.url", &serde_json::to_string(&file_url).unwrap())
            .replace("export const ", "const ")
            .replace("export function ", "function ");
        out.push_str(&rewritten);
        out.push('\n');
    }
    // Expose module exports on globalThis for test assertions.
    out.push_str(
        "globalThis.__tpl = { CREDENTIAL_RULE, CREDENTIAL_DENY, isProtectedCredentialPath, aliasPathRefused, readMockConfig, servedFileGuard, designAppConfig };\n",
    );
    out
}

/// Evaluates the REAL `resources/design-app-template/src/aiden/jsx-dev-runtime.ts` in `rquickjs`.
fn eval_jsx_runtime(roots: &[&str], expr: &str) -> Value {
    let runtime = Runtime::new().expect("rquickjs runtime");
    let context = Context::full(&runtime).expect("rquickjs context");
    let raw_ts =
        fs::read_to_string(template_dir().join("src/aiden/jsx-dev-runtime.ts")).expect("read jsx-dev-runtime.ts");
    let js = transform_jsx_runtime_for_quickjs(&raw_ts, roots);
    context.with(|ctx| {
        if let Err(err) = ctx.eval::<(), _>(js.as_str()) {
            let exc = ctx.catch();
            panic!("jsx-dev-runtime.ts eval failed: {err:?}; exc={exc:?}");
        }
        let wrapped = format!("JSON.stringify(({expr}))");
        let raw: String = ctx.eval(wrapped.as_str()).expect("jsx expr eval");
        serde_json::from_str(&raw).unwrap()
    })
}

fn transform_jsx_runtime_for_quickjs(raw_ts: &str, roots: &[&str]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "const __AIDEN_WORKSPACE_ROOTS__ = {};\nconst Fragment = Symbol.for('react.fragment');\nfunction reactJsxDEV(type, props, key) {{ return {{ type: typeof type === 'string' ? type : 'component', props: props || {{}}, key: key ?? null }}; }}\n",
        serde_json::to_string(roots).unwrap()
    ));
    let signature = "export function jsxDEV(\n  type: unknown,\n  props: Record<string, unknown>,\n  key: unknown,\n  isStaticChildren: unknown,\n  source: Source,\n  self: unknown,\n) {";
    assert!(raw_ts.contains(signature), "jsxDEV's signature changed");
    let script = raw_ts.replace(signature, "function jsxDEV(type, props, key, isStaticChildren, source, self) {");
    for line in script.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("import ")
            || trimmed.starts_with("export {")
            || trimmed.starts_with("declare const ")
            || trimmed.starts_with("type Source =")
        {
            continue;
        }
        let rewritten = line
            .replace(
                "export function aidenSourceStamp(source: Source, roots: readonly string[]): string | null {",
                "function aidenSourceStamp(source, roots) {",
            )
            .replace(".split(\"?\")[0]!", ".split(\"?\")[0]")
            .replace("(reactJsxDEV as (...args: unknown[]) => unknown)", "reactJsxDEV");
        out.push_str(&rewritten);
        out.push('\n');
    }
    out.push_str("globalThis.__jsx = { aidenSourceStamp, jsxDEV };\n");
    out
}

struct Workspace {
    _dir: TempDir,
    root: PathBuf,
    mock: PathBuf,
}

fn make_workspace(mock_json_val: Option<&Value>, raw_mock_str: Option<&str>, files: &[(&str, &str)]) -> Workspace {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let mock = root.join("design-app");
    let tpl = template_dir();
    for rel in [
        "vite.config.js",
        "package.json",
        "index.html",
        "src/stubs/preload.ts",
        "src/stubs/electron.ts",
        "src/stubs/tauri.ts",
        "src/aiden/jsx-dev-runtime.ts",
    ] {
        let dst = mock.join(rel);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::copy(tpl.join(rel), dst).unwrap();
    }
    let repo_nm = repo_root().join("node_modules");
    if repo_nm.exists() {
        symlink(&repo_nm, mock.join("node_modules")).unwrap();
    } else {
        fs::create_dir_all(mock.join("node_modules")).unwrap();
    }
    if let Some(raw) = raw_mock_str {
        fs::write(mock.join("aiden.mock.json"), raw).unwrap();
    } else if let Some(val) = mock_json_val {
        fs::write(mock.join("aiden.mock.json"), val.to_string()).unwrap();
    }
    for &(rel, text) in files {
        let dst = root.join(rel);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::write(dst, text).unwrap();
    }
    Workspace { _dir: dir, root, mock }
}

fn mock_json(extra: Value) -> Value {
    let mut base = json!({
        "version": 1,
        "kind": "react-nonweb",
        "source": ".",
        "aliases": {},
        "stubs": {},
        "globals": [],
    });
    if let (Value::Object(b), Value::Object(e)) = (&mut base, extra) {
        for (k, v) in e {
            b.insert(k, v);
        }
    }
    base
}

fn load_config(ws: &Workspace) -> Value {
    let env = TemplateJsEnv::new(&ws.mock.join("vite.config.js"));
    let mock_str = serde_json::to_string(&ws.mock.to_string_lossy()).unwrap();
    env.eval_json(&format!(
        "(() => {{ const c = __tpl.designAppConfig({mock_str}); return {{ root: c.root, fsAllow: c.server.fs.allow, fsStrict: c.server.fs.strict, defineMockGlobals: c.define.__AIDEN_MOCK_GLOBALS__, defineRoots: c.define.__AIDEN_WORKSPACE_ROOTS__, postcssKeys: Object.keys(c.css.postcss), aliases: c.resolve.alias.map((a) => ({{ find: a.find.source, flags: a.find.flags, replacement: a.replacement }})) }}; }})()"
    ))
    .unwrap()
}

fn refuses(ws: &Workspace, substr: &[&str]) {
    let env = TemplateJsEnv::new(&ws.mock.join("vite.config.js"));
    let mock_str = serde_json::to_string(&ws.mock.to_string_lossy()).unwrap();
    let err = env.eval_json(&format!("__tpl.designAppConfig({mock_str})")).unwrap_err();
    assert!(substr.iter().any(|s| err.contains(s)), "expected error containing one of {substr:?}, got: {err}");
}

/// Runs a request through the REAL `aidenServeGuard` middleware + Vite `fs.allow` check
/// returned by `resources/design-app-template/vite.config.js`.
fn simulate_request(env: &TemplateJsEnv, mock_dir: &Path, url: &str) -> (u16, String) {
    let mock_s = serde_json::to_string(&mock_dir.to_string_lossy()).unwrap();
    let url_s = serde_json::to_string(url).unwrap();
    let res = env
        .eval_json(&format!(
            r#"(() => {{
  const cfg = __tpl.designAppConfig({mock_s});
  const guard = cfg.plugins.find((p) => p && p.name === "aiden-serve-guard");
  let middleware = null;
  guard.configureServer({{ middlewares: {{ use(fn) {{ middleware = fn; }} }} }});
  let status = 200;
  let body = "";
  let passed = false;
  middleware(
    {{ url: {url_s} }},
    {{
      set statusCode(v) {{ status = v; }},
      setHeader() {{}},
      end(chunk) {{ if (chunk) body += String(chunk); }},
    }},
    () => {{ passed = true; }}
  );
  if (!passed) return {{ status, body }};
  const pathname = decodeURIComponent({url_s}.split(/[?#]/u)[0]);
  const target = pathname.startsWith("/@fs/")
    ? path.resolve("/", pathname.slice("/@fs/".length))
    : path.join(cfg.root, pathname);
  // Also enforce Vite's server.fs.strict allow list, matching real Vite dev server.
  const allowed = cfg.server.fs.allow.some((dir) => {{
    const rel = path.relative(dir, target);
    return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
  }});
  if (!allowed) return {{ status: 403, body: "Outside fs.allow" }};
  if (!fs.existsSync(target)) return {{ status: 404, body: "Not found" }};
  return {{ status: 200, body: fs.readFileSync(target) }};
}})()"#
        ))
        .unwrap();
    (res["status"].as_u64().unwrap() as u16, res["body"].as_str().unwrap_or("").to_owned())
}

/// Runs an import specifier through the REAL alias resolver + `aidenServeGuard.load(id)` hook
/// returned by `resources/design-app-template/vite.config.js`.
fn simulate_load_specifier(env: &TemplateJsEnv, mock_dir: &Path, specifier: &str) -> Result<String, String> {
    let mock_s = serde_json::to_string(&mock_dir.to_string_lossy()).unwrap();
    let spec_s = serde_json::to_string(specifier).unwrap();
    let res = env.eval_json(&format!(
        r#"(() => {{
  const cfg = __tpl.designAppConfig({mock_s});
  const guard = cfg.plugins.find((p) => p && p.name === "aiden-serve-guard");
  let resolved = {spec_s};
  for (const rule of cfg.resolve.alias) {{
    if (rule.find.test(resolved)) {{
      resolved = resolved.replace(rule.find, rule.replacement);
      break;
    }}
  }}
  guard.load(resolved);
  const file = resolved.split("?")[0];
  return fs.readFileSync(file);
}})()"#
    ))?;
    Ok(res.as_str().unwrap_or("").to_owned())
}

/// ts: the template's direct dependencies are the versions Aiden's lockfile resolves
#[test]
fn templates_direct_dependencies_match_aidens_lockfile() {
    let tpl = template_dir();
    let pkg = read_json(&tpl.join("package.json"));
    let root = read_json(&repo_root().join("package-lock.json"));
    let lock = read_json(&tpl.join("package-lock.json"));

    let mut direct = HashMap::new();
    for field in ["dependencies", "devDependencies"] {
        if let Some(Value::Object(map)) = pkg.get(field) {
            for (k, v) in map {
                direct.insert(k.clone(), v.as_str().unwrap().to_owned());
            }
        }
    }
    let mut keys: Vec<String> = direct.keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["@vitejs/plugin-react", "react", "react-dom", "vite"]);
    for (name, version) in &direct {
        let parts: Vec<&str> = version.split('.').collect();
        assert_eq!(parts.len(), 3, "{name} exact semver");
        assert!(parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())));
        let root_ver = root["packages"][format!("node_modules/{name}")]["version"].as_str().unwrap();
        assert_eq!(version, root_ver, "{name} matches Aiden's lockfile");
        let lock_ver = lock["packages"][format!("node_modules/{name}")]["version"].as_str().unwrap();
        assert_eq!(version, lock_ver, "{name} matches template lockfile");
    }
    assert_eq!(lock["packages"][""]["dependencies"], pkg["dependencies"]);
    assert_eq!(lock["packages"][""]["devDependencies"], pkg["devDependencies"]);
}

/// ts: every package in the template lockfile comes from the registry with sha512 integrity
#[test]
fn every_package_in_template_lockfile_comes_from_registry_with_sha512() {
    let lock = read_json(&template_dir().join("package-lock.json"));
    assert_eq!(lock["lockfileVersion"].as_u64(), Some(3));
    let packages = lock["packages"].as_object().unwrap();
    let entries: Vec<(&String, &Value)> = packages.iter().filter(|(k, _)| k.as_str() != "").collect();
    assert!(entries.len() > 10);
    for (key, entry) in entries {
        assert!(entry.get("link").is_none(), "{key} is no link");
        let resolved = entry.get("resolved").and_then(Value::as_str).unwrap_or("");
        assert!(resolved.starts_with("https://registry.npmjs.org/"), "{key} resolved: {resolved}");
        assert!(resolved.ends_with(".tgz"), "{key} is a tarball");
        let integrity = entry.get("integrity").and_then(Value::as_str).unwrap_or("");
        assert!(integrity.starts_with("sha512-"), "{key} has sha512 integrity");
        let b64 = &integrity["sha512-".len()..];
        let trimmed = b64.trim_end_matches('=');
        assert!(!trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/'));
    }
    for key in [
        "node_modules/@rolldown/binding-linux-arm64-gnu",
        "node_modules/@rolldown/binding-linux-x64-gnu",
        "node_modules/@rolldown/binding-darwin-arm64",
        "node_modules/lightningcss-linux-arm64-gnu",
        "node_modules/lightningcss-darwin-arm64",
    ] {
        assert!(packages.contains_key(key), "{key}");
    }
}

/// ts: only the allowlisted optional darwin package has an install script
#[test]
fn only_allowlisted_optional_darwin_package_has_install_script() {
    let lock = read_json(&template_dir().join("package-lock.json"));
    let packages = lock["packages"].as_object().unwrap();
    let scripted: Vec<&str> = packages
        .iter()
        .filter(|(_, entry)| entry.get("hasInstallScript").and_then(Value::as_bool) == Some(true))
        .map(|(k, _)| k.as_str())
        .collect();
    assert_eq!(scripted, vec!["node_modules/fsevents"]);
    assert_eq!(packages["node_modules/fsevents"]["optional"].as_bool(), Some(true));
    assert_eq!(packages["node_modules/fsevents"]["os"], json!(["darwin"]));
}

/// ts: the template's .npmrc turns off install scripts, audit, fund and the update check, logs each fetch, and sets no registry
#[test]
fn templates_npmrc_turns_off_scripts_audit_fund_update_check_and_sets_no_registry() {
    let raw = fs::read_to_string(template_dir().join(".npmrc")).unwrap();
    let settings = parse_npmrc(&raw);
    let mut expected = HashMap::new();
    expected.insert("ignore-scripts".to_owned(), "true".to_owned());
    expected.insert("audit".to_owned(), "false".to_owned());
    expected.insert("fund".to_owned(), "false".to_owned());
    expected.insert("update-notifier".to_owned(), "false".to_owned());
    expected.insert("loglevel".to_owned(), "http".to_owned());
    assert_eq!(settings, expected);
    assert!(
        !raw.lines()
            .filter(|l| !l.trim().starts_with('#') && !l.trim().starts_with(';'))
            .any(|l| l.contains("registry"))
    );
}

/// ts: the starter DESIGN.md lints clean
#[tokio::test]
async fn starter_design_md_lints_clean() {
    let content = fs::read_to_string(template_dir().join("DESIGN.md")).unwrap();
    let reader = DesignMdReader::new(DesignMdReaderDeps::default());
    let state = reader.lint_content(&content, None).await.unwrap();
    match state {
        DesignMdContentState::Ok(payload) => {
            assert_eq!(payload.summary.errors, 0);
            assert_eq!(payload.summary.warnings, 0);
        }
        other => panic!("expected clean starter DESIGN.md lint, got {other:?}"),
    }
}

/// ts: theme.css is the css-vars export of the starter DESIGN.md
#[tokio::test]
async fn theme_css_is_css_vars_export_of_starter_design_md() {
    let content = fs::read_to_string(template_dir().join("DESIGN.md")).unwrap();
    let expected = fs::read_to_string(template_dir().join("src/theme.css")).unwrap();
    let reader = DesignMdReader::new(DesignMdReaderDeps::default());
    let exported = reader.export_content(&content, DesignMdExportFormat::CssVars, None).await.unwrap();
    assert_eq!(exported, DesignMdContentExportState::Ok { text: expected });
}

/// ts: a missing aiden.mock.json is the starter
#[test]
fn missing_aiden_mock_json_is_the_starter() {
    let ws = make_workspace(None, None, &[]);
    let cfg = load_config(&ws);
    assert_eq!(cfg["defineMockGlobals"].as_str(), Some("[]"));
    let nm_real = fs::canonicalize(ws.mock.join("node_modules")).unwrap();
    assert_eq!(cfg["fsAllow"], json!([ws.mock.to_string_lossy(), nm_real.to_string_lossy()]));
}

/// ts: the template's own aiden.mock.json is the starter
#[test]
fn templates_own_aiden_mock_json_is_the_starter() {
    let data = read_json(&template_dir().join("aiden.mock.json"));
    assert_eq!(
        data,
        json!({ "version": 1, "kind": "starter", "source": null, "aliases": {}, "stubs": {}, "globals": [] })
    );
    let ws = make_workspace(Some(&data), None, &[]);
    let cfg = load_config(&ws);
    let nm_real = fs::canonicalize(ws.mock.join("node_modules")).unwrap();
    assert_eq!(cfg["fsAllow"], json!([ws.mock.to_string_lossy(), nm_real.to_string_lossy()]));
}

/// ts: an alias inside the workspace resolves
#[test]
fn an_alias_inside_the_workspace_resolves() {
    let mj = mock_json(json!({ "aliases": { "@app": "src/renderer" } }));
    let ws = make_workspace(
        Some(&mj),
        None,
        &[("src/renderer/components/Button.tsx", "export const Button = () => null;\n")],
    );
    let env = TemplateJsEnv::new(&ws.mock.join("vite.config.js"));
    let mock_s = serde_json::to_string(&ws.mock.to_string_lossy()).unwrap();
    let res = env
        .eval_json(&format!(
            r#"(() => {{
  const c = __tpl.designAppConfig({mock_s});
  const app = c.resolve.alias.find((a) => a.find.test("@app/components/Button"));
  return {{
    replacement: app ? app.replacement : null,
    resolved: app ? "@app/components/Button".replace(app.find, app.replacement) : null,
    unrelated: app ? app.find.test("@application") : null,
  }};
}})()"#
        ))
        .unwrap();
    assert_eq!(res["replacement"].as_str(), Some(ws.root.join("src/renderer").to_string_lossy().as_ref()));
    assert_eq!(
        res["resolved"].as_str(),
        Some(ws.root.join("src/renderer/components/Button").to_string_lossy().as_ref())
    );
    assert_eq!(res["unrelated"].as_bool(), Some(false));
}

/// ts: an alias to /etc, to .git or through a link out of the workspace refuses
#[test]
fn alias_to_etc_git_or_link_outside_workspace_refuses() {
    refuses(
        &make_workspace(Some(&mock_json(json!({ "aliases": { "@app": "/etc" } }))), None, &[]),
        &["workspace-relative"],
    );
    refuses(
        &make_workspace(Some(&mock_json(json!({ "aliases": { "@app": "../outside" } }))), None, &[]),
        &["workspace-relative"],
    );
    refuses(
        &make_workspace(
            Some(&mock_json(json!({ "aliases": { "@app": ".git" } }))),
            None,
            &[(".git/HEAD", "ref: refs/heads/main\n")],
        ),
        &["hidden"],
    );

    let outside = TempDir::new().unwrap();
    let linked = make_workspace(Some(&mock_json(json!({ "aliases": { "@app": "ui" } }))), None, &[]);
    symlink(outside.path(), linked.root.join("ui")).unwrap();
    refuses(&linked, &["inside the workspace"]);

    let sneaky =
        make_workspace(Some(&mock_json(json!({ "aliases": { "@app": "ui" } }))), None, &[(".ssh/config", "Host x\n")]);
    symlink(sneaky.root.join(".ssh"), sneaky.root.join("ui")).unwrap();
    refuses(&sneaky, &["leads to"]);
}

/// ts: an alias to .aiden, node_modules, a hidden folder or the mock itself refuses
#[test]
fn alias_to_aiden_node_modules_hidden_or_mock_itself_refuses() {
    refuses(
        &make_workspace(
            Some(&mock_json(json!({ "aliases": { "@app": ".aiden" } }))),
            None,
            &[(".aiden/canvas.json", "{}")],
        ),
        &["hidden"],
    );
    refuses(
        &make_workspace(
            Some(&mock_json(json!({ "aliases": { "@app": "node_modules" } }))),
            None,
            &[("node_modules/x/index.js", "")],
        ),
        &["node_modules"],
    );
    refuses(
        &make_workspace(
            Some(&mock_json(json!({ "aliases": { "@app": "src/.private" } }))),
            None,
            &[("src/.private/a.tsx", "")],
        ),
        &["hidden"],
    );
    refuses(
        &make_workspace(Some(&mock_json(json!({ "aliases": { "@app": "design-app" } }))), None, &[]),
        &["design app's own folder"],
    );
    refuses(
        &make_workspace(Some(&mock_json(json!({ "aliases": { "@app": "design-app/src" } }))), None, &[]),
        &["design app's own folder"],
    );
    refuses(
        &make_workspace(Some(&mock_json(json!({ "aliases": { "@app": "." } }))), None, &[]),
        &["hidden", "workspace"],
    );
    refuses(
        &make_workspace(Some(&mock_json(json!({ "aliases": { "@app": "missing" } }))), None, &[]),
        &["doesn't exist"],
    );
}

/// ts: an alias to a protected credential path refuses
#[test]
fn alias_to_protected_credential_path_refuses() {
    for target in [".ssh", ".aws", "config/.env.d", "secrets", "deploy/credentials", "app/keystore", "tokens"] {
        let file = format!("{target}/x.txt");
        let mj = mock_json(json!({ "aliases": { "@app": target } }));
        let ws = make_workspace(Some(&mj), None, &[(&file, "x")]);
        refuses(&ws, &["hidden", "credential"]);
    }
}

/// ts: the config's credential rule agrees with isProtectedCredentialPath
#[test]
fn configs_credential_rule_agrees_with_is_protected_credential_path() {
    let env = TemplateJsEnv::new(&template_dir().join("vite.config.js"));
    let table = [
        ".ssh",
        ".aws",
        ".gnupg",
        ".git",
        ".aiden",
        ".config/gcloud",
        ".docker",
        ".kube",
        "src/.env",
        "config/.env.local",
        ".envrc",
        "secrets",
        "secret",
        "src/secrets",
        "tokens",
        "auth",
        "oauth",
        "creds",
        "credentials",
        "config/credentials",
        "keys",
        "api-keys",
        "app/keystore",
        "keychain",
        "vault",
        "wallet",
        "passwords",
        "id_rsa",
        "id_ed25519",
        "kubeconfig",
        "service-account",
        "client_secret",
        "certs/server.pem",
        "deploy/key.p12",
        "backup.bak",
        "private_key",
        "pgp",
        "logins",
        "src",
        "src/renderer",
        "src/ui",
        "app/components",
        "renderer",
        "src/web",
        "lib/widgets",
        "packages/ui/src",
        "src/renderer/settings",
        "docs",
        "design-system",
        "src/author",
        "src/keyboard",
        "src/tokenizer-ui",
    ];
    let js_res = env
        .eval_json(&format!(
            "({}).map((rel) => __tpl.aliasPathRefused(rel))",
            serde_json::to_string(&table[..]).unwrap()
        ))
        .unwrap();
    let refused_flags = js_res.as_array().unwrap();
    let mut allowed_ordinary = 0usize;
    for (rel, flag) in table.iter().zip(refused_flags.iter()) {
        let refused = flag.as_bool().unwrap();
        if is_protected_credential_path(rel, ProtectedPathFinalKind::Directory) {
            assert!(refused, "{rel} is protected, so an alias refuses it");
        } else if !refused {
            allowed_ordinary += 1;
        }
    }
    assert!(allowed_ordinary >= 8);
    for ordinary in ["src/renderer", "src/ui", "app/components", "packages/ui/src"] {
        let r =
            env.eval_json(&format!("__tpl.aliasPathRefused({})", serde_json::to_string(ordinary).unwrap())).unwrap();
        assert_eq!(r.as_bool(), Some(false), "{ordinary}");
    }
}

/// ts: server.fs.allow is the mock, its node_modules and the alias folders only
#[test]
fn server_fs_allow_is_mock_node_modules_and_alias_folders_only() {
    let starter = make_workspace(
        Some(&json!({ "version": 1, "kind": "starter", "source": null, "aliases": {}, "stubs": {}, "globals": [] })),
        None,
        &[],
    );
    let nm = fs::canonicalize(starter.mock.join("node_modules")).unwrap();
    assert_eq!(load_config(&starter)["fsAllow"], json!([starter.mock.to_string_lossy(), nm.to_string_lossy()]));

    let electron = make_workspace(
        Some(&mock_json(json!({
            "aliases": { "@app": "src/renderer", "@shared": "src/shared" },
            "stubs": { "electron": "src/stubs/electron.ts" },
            "globals": ["api"]
        }))),
        None,
        &[("src/renderer/App.tsx", ""), ("src/shared/x.ts", "")],
    );
    let cfg = load_config(&electron);
    let nm2 = fs::canonicalize(electron.mock.join("node_modules")).unwrap();
    assert_eq!(
        cfg["fsAllow"],
        json!([
            electron.mock.to_string_lossy(),
            nm2.to_string_lossy(),
            electron.root.join("src/renderer").to_string_lossy(),
            electron.root.join("src/shared").to_string_lossy(),
        ])
    );
    assert!(!cfg["fsAllow"].as_array().unwrap().contains(&json!(electron.root.to_string_lossy())));
    assert_eq!(cfg["defineMockGlobals"].as_str(), Some("[\"api\"]"));
    assert_eq!(cfg["postcssKeys"], json!([]));

    let env = TemplateJsEnv::new(&electron.mock.join("vite.config.js"));
    let mock_s = serde_json::to_string(&electron.mock.to_string_lossy()).unwrap();
    let stub_check = env
        .eval_json(&format!(
            r#"(() => {{
  const c = __tpl.designAppConfig({mock_s});
  const stub = c.resolve.alias.find((a) => a.find.test("electron"));
  return {{
    file: stub ? stub.replacement : null,
    subpath: stub ? stub.find.test("electron/renderer") : false,
    other: stub ? stub.find.test("electron-store") : false,
  }};
}})()"#
        ))
        .unwrap();
    assert_eq!(
        stub_check["file"].as_str(),
        Some(electron.mock.join("src/stubs/electron.ts").to_string_lossy().as_ref())
    );
    assert_eq!(stub_check["subpath"].as_bool(), Some(true));
    assert_eq!(stub_check["other"].as_bool(), Some(false));
}

/// ts: the dev server serves the alias's files and never a credential file, by name or by Aiden's whole rule
#[test]
fn dev_server_serves_alias_files_and_never_a_credential_file() {
    let ws = make_workspace(
        Some(&mock_json(json!({ "aliases": { "@app": "src/renderer" } }))),
        None,
        &[
            ("src/renderer/components/Button.tsx", "export function Button() { return <button>Save</button>; }\n"),
            ("src/renderer/.npmrc", &format!("//registry.npmjs.org/:_authToken={SECRET}\n")),
            ("src/renderer/.env", &format!("TOKEN={SECRET}\n")),
            ("src/renderer/server.key", &format!("{SECRET}\n")),
            ("src/renderer/auth.json", &format!("{{\"token\":\"{SECRET}\"}}\n")),
            ("src/renderer/service-account.json", &format!("{{\"private_key\":\"{SECRET}\"}}\n")),
            ("src/renderer/config/client_secret.json", &format!("{{\"s\":\"{SECRET}\"}}\n")),
            ("src/renderer/.docker/config.json", &format!("{{\"auths\":\"{SECRET}\"}}\n")),
            ("src/other/Thing.tsx", "export const Thing = 1;\n"),
        ],
    );
    let env = TemplateJsEnv::new(&ws.mock.join("vite.config.js"));
    let alias = ws.root.join("src/renderer");
    let alias_s = alias.to_string_lossy();
    let (status, _) = simulate_request(&env, &ws.mock, &format!("/@fs{alias_s}/components/Button.tsx"));
    assert_eq!(status, 200);
    for rel in [
        ".npmrc",
        ".env",
        "server.key",
        "auth.json",
        "service-account.json",
        "config/client_secret.json",
        ".docker/config.json",
    ] {
        for query in ["", "?import", "?raw"] {
            let (st, text) = simulate_request(&env, &ws.mock, &format!("/@fs{alias_s}/{rel}{query}"));
            assert_eq!(st, 403, "{rel}{query}");
            assert!(!text.contains(SECRET), "{rel}{query}");
        }
    }
    let (other_st, _) = simulate_request(&env, &ws.mock, &format!("/@fs{}/src/other/Thing.tsx", ws.root.display()));
    assert_eq!(other_st, 403);
}

/// ts: a link inside an alias or the design app is served only when its real path stays in a served folder and isn't a credential
#[test]
fn link_inside_alias_or_design_app_served_only_when_confined_and_not_credential() {
    let outside_dir = TempDir::new().unwrap();
    let outside = fs::canonicalize(outside_dir.path()).unwrap();
    fs::write(outside.join("secret.txt"), format!("{SECRET}\n")).unwrap();
    fs::create_dir(outside.join("dir")).unwrap();
    fs::write(outside.join("dir/notes.ts"), format!("export const leak = \"{SECRET}\";\n")).unwrap();

    let ws = make_workspace(
        Some(&mock_json(json!({ "aliases": { "@app": "src/renderer", "@shared": "src/shared" } }))),
        None,
        &[
            ("src/renderer/components/Button.tsx", "export const Button = 1;\n"),
            ("src/shared/format.ts", "export const format = 1;\n"),
            ("src/other/Thing.tsx", &format!("export const Thing = \"{SECRET}\";\n")),
            ("config/.env", &format!("TOKEN={SECRET}\n")),
            ("config/notes.txt", &format!("{SECRET}\n")),
        ],
    );
    let alias = ws.root.join("src/renderer");
    let link = |rel: &str, target: PathBuf| symlink(target, ws.root.join(rel)).unwrap();
    link("src/renderer/outside.txt", outside.join("secret.txt"));
    link("src/renderer/linked-dir", outside.join("dir"));
    link("src/renderer/env.txt", ws.root.join("config/.env"));
    link("src/renderer/other.tsx", ws.root.join("src/other/Thing.tsx"));
    link("src/renderer/config-dir", ws.root.join("config"));
    link("src/renderer/again.tsx", alias.join("components/Button.tsx"));
    link("src/renderer/shared-format.ts", ws.root.join("src/shared/format.ts"));
    link("design-app/src/leak.txt", outside.join("secret.txt"));

    let env = TemplateJsEnv::new(&ws.mock.join("vite.config.js"));
    let alias_s = alias.to_string_lossy();
    for url in [
        format!("/@fs{alias_s}/outside.txt"),
        format!("/@fs{alias_s}/linked-dir/notes.ts"),
        format!("/@fs{alias_s}/env.txt"),
        format!("/@fs{alias_s}/other.tsx"),
        format!("/@fs{alias_s}/config-dir/notes.txt"),
        "/src/leak.txt".to_owned(),
    ] {
        for query in ["", "?import", "?raw", "?url"] {
            let (st, text) = simulate_request(&env, &ws.mock, &format!("{url}{query}"));
            assert_eq!(st, 403, "{url}{query}");
            assert!(!text.contains(SECRET), "{url}{query}");
        }
    }
    for specifier in [
        "@app/outside.txt?raw",
        "@app/outside.txt?import&raw",
        "@app/linked-dir/notes.ts",
        "@app/linked-dir/notes.ts?import",
        "@app/env.txt?import&raw",
        "@app/other.tsx",
    ] {
        let res = simulate_load_specifier(&env, &ws.mock, specifier);
        assert!(res.is_err(), "{specifier} must be refused by aiden-serve-guard.load");
        if let Ok(text) = res {
            assert!(!text.contains(SECRET), "{specifier}");
        }
    }
    link("src/renderer/later.txt", outside.join("secret.txt"));
    link("src/renderer/later-dir", outside.join("dir"));
    for url in [format!("/@fs{alias_s}/later.txt"), format!("/@fs{alias_s}/later-dir/notes.ts?import")] {
        let (st, text) = simulate_request(&env, &ws.mock, &url);
        assert_eq!(st, 403, "{url}");
        assert!(!text.contains(SECRET), "{url}");
    }
    assert_eq!(simulate_request(&env, &ws.mock, &format!("/@fs{alias_s}/again.tsx")).0, 200);
    assert_eq!(simulate_request(&env, &ws.mock, &format!("/@fs{alias_s}/shared-format.ts")).0, 200);
    assert_eq!(simulate_request(&env, &ws.mock, "/index.html").0, 200);
}

/// ts: the template's credential rule data is Aiden's (regenerate it with npm run design-app:credential-rule)
#[test]
fn templates_credential_rule_data_is_aidens() {
    let env = TemplateJsEnv::new(&template_dir().join("vite.config.js"));
    let rule = env.eval_json("__tpl.CREDENTIAL_RULE").unwrap();
    let file_names: Vec<&str> = rule["fileNames"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let dir_names: Vec<&str> = rule["directoryNames"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let prefixes: Vec<&str> = rule["pathPrefixes"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(file_names.contains(&".npmrc"));
    assert!(file_names.contains(&"credentials.json"));
    assert!(dir_names.contains(&".ssh"));
    assert!(dir_names.contains(&".aws"));
    assert!(prefixes.contains(&".config/gcloud"));
    for name in &file_names {
        assert!(is_protected_credential_path(name, ProtectedPathFinalKind::File), "{name}");
    }
    for dir in &dir_names {
        assert!(is_protected_credential_path(dir, ProtectedPathFinalKind::Directory), "{dir}");
    }
    for prefix in &prefixes {
        assert!(is_protected_credential_path(&format!("{prefix}/x.json"), ProtectedPathFinalKind::File), "{prefix}");
    }
}

/// ts: the template's isProtectedCredentialPath agrees with Aiden's over the whole table, for files, folders and unknowns
#[test]
fn templates_is_protected_credential_path_agrees_with_aidens_over_table() {
    let env = TemplateJsEnv::new(&template_dir().join("vite.config.js"));
    let rule = env.eval_json("__tpl.CREDENTIAL_RULE").unwrap();
    let str_list = |key: &str| -> Vec<String> {
        rule[key].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
    };
    let mut names = HashSet::new();
    let stems = [
        "server",
        "secrets",
        "secret",
        "api_key",
        "api-keys",
        "token",
        "tokens",
        "client-secret",
        "service account",
        "my\u{00b7}token",
        "readme",
        "index",
        "id_rsa",
        "id_ed25519_sk",
        "keystore",
        "pgp-public",
        "Auth",
        "TOKENS",
        "author",
        "keyboard",
        "tokenizer",
        "login",
        "passwd",
        "kubeconfig",
        "pat",
        "adc",
        "credentials",
    ];
    let mut extensions: HashSet<String> = ["", ".pub", ".css", ".png", ".html", ".1", ".20261129", ".123456789012345"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    for key in ["fileExtensions", "dataExtensions", "safeFamilySourceExtensions", "wrapperExtensions"] {
        extensions.extend(str_list(key));
    }
    for stem in stems {
        for ext in &extensions {
            names.insert(format!("{stem}{ext}"));
        }
    }
    for name in str_list("fileNames") {
        for extra in ["", ".bak", "~", ".1", ".json", ".ts", "-old", ".tar.gz"] {
            names.insert(format!("{name}{extra}"));
        }
    }
    for key in ["directoryNames", "safeHiddenDirectoryNames", "safeHiddenFileNames", "safeEnvironmentFileNames"] {
        names.extend(str_list(key));
    }
    for base in str_list("safeHiddenConfigBases") {
        for ext in str_list("safeHiddenConfigExtensions").into_iter().chain([".toml".to_owned(), String::new()]) {
            names.insert(format!("{base}{ext}"));
        }
    }
    for name in [
        ".env",
        ".env.local",
        ".env.example",
        ".ENV.EXAMPLE",
        ".envrc",
        ".envrc.local",
        ".vite",
        ".cache",
        ".hidden.ts",
        "node_modules",
        "src",
        "Button.tsx",
        "theme.css",
        "DESIGN.md",
    ] {
        names.insert(name.to_owned());
    }
    let mut paths: Vec<String> = {
        let mut set = HashSet::new();
        for name in &names {
            for shape in [
                name.clone(),
                format!("src/{name}"),
                format!("{name}/inner.ts"),
                format!("a/{name}/b.tsx"),
                format!("./x/../{name}"),
            ] {
                set.insert(shape);
            }
        }
        for prefix in str_list("pathPrefixes") {
            for shape in
                [prefix.clone(), format!("{prefix}/x.json"), format!("home/{prefix}/y"), format!("{prefix}x/y")]
            {
                set.insert(shape);
            }
        }
        for shape in ["", ".", "src\\.env", "src//auth.json", "/abs/.ssh/id_rsa"] {
            set.insert(shape.to_owned());
        }
        set.into_iter().collect()
    };
    paths.sort();
    assert!(paths.len() > 2000);

    // Compare the REAL template vite.config.js isProtectedCredentialPath against Rust's canonical rule
    // across every path and all three finalKind values in chunks.
    let kinds = [
        ("file", ProtectedPathFinalKind::File),
        ("directory", ProtectedPathFinalKind::Directory),
        ("unknown", ProtectedPathFinalKind::Unknown),
    ];
    for chunk in paths.chunks(400) {
        let chunk_json = serde_json::to_string(chunk).unwrap();
        let js_table = env
            .eval_json(&format!(
                "({chunk_json}).map((p) => [__tpl.isProtectedCredentialPath(p, 'file'), __tpl.isProtectedCredentialPath(p, 'directory'), __tpl.isProtectedCredentialPath(p, 'unknown')])"
            ))
            .unwrap();
        for (rel, row) in chunk.iter().zip(js_table.as_array().unwrap().iter()) {
            let flags = row.as_array().unwrap();
            for (idx, (kind_name, kind_enum)) in kinds.iter().enumerate() {
                let js_val = flags[idx].as_bool().unwrap();
                let rust_val = is_protected_credential_path(rel, *kind_enum);
                assert_eq!(js_val, rust_val, "mismatch for path={rel:?} kind={kind_name}");
            }
        }
    }
}

/// ts: the globals main writes from a preload always load: a name the template refuses (window, location, constructor…) is left out
#[test]
fn globals_main_writes_from_preload_always_load_and_reserved_names_omitted() {
    let preload = [
        "api",
        "window",
        "document",
        "globalThis",
        "self",
        "location",
        "history",
        "navigator",
        "__proto__",
        "constructor",
        "prototype",
        "eval",
        "electron",
    ]
    .iter()
    .map(|name| format!("contextBridge.exposeInMainWorld({name:?}, {{}});"))
    .collect::<Vec<_>>()
    .join("\n");
    let globals = exposed_globals(&scan_ts_tokens(&preload, None, false).unwrap());
    let written = mock_config(MockConfigInput {
        kind: DesignMockKind::ReactNonweb,
        source: Some("."),
        ui_root: None,
        shell: Some(DesktopShell::Electron),
        globals: &globals,
    });
    let mut v = serde_json::to_value(&written).unwrap();
    v["stubs"] = json!({});
    let ws = make_workspace(Some(&v), None, &[]);
    let cfg = load_config(&ws);
    assert_eq!(cfg["defineMockGlobals"].as_str(), Some("[\"api\",\"electron\"]"));
    assert_eq!(
        mock_config(MockConfigInput {
            kind: DesignMockKind::Starter,
            source: None,
            ui_root: None,
            shell: None,
            globals: &["navigator".to_owned(), "api".to_owned()],
        })
        .globals,
        vec!["api"]
    );
}

/// ts: a stub outside src/stubs refuses
#[test]
fn stub_outside_src_stubs_refuses() {
    refuses(
        &make_workspace(Some(&mock_json(json!({ "stubs": { "electron": "src/main.tsx" } }))), None, &[]),
        &["src/stubs"],
    );
    refuses(
        &make_workspace(
            Some(&mock_json(json!({ "stubs": { "electron": "src/stubs/../../vite.config.js" } }))),
            None,
            &[],
        ),
        &["src/stubs"],
    );
    refuses(
        &make_workspace(Some(&mock_json(json!({ "stubs": { "electron": "src/stubs/missing.ts" } }))), None, &[]),
        &["doesn't exist"],
    );
    let linked = make_workspace(
        Some(&mock_json(json!({ "stubs": { "electron": "src/stubs/link.ts" } }))),
        None,
        &[("secret.ts", "export {}")],
    );
    symlink(linked.root.join("secret.ts"), linked.mock.join("src/stubs/link.ts")).unwrap();
    refuses(&linked, &["src/stubs"]);
}

/// ts: a bad alias name or a non-identifier global refuses
#[test]
fn bad_alias_name_or_non_identifier_global_refuses() {
    refuses(
        &make_workspace(Some(&mock_json(json!({ "aliases": { "../x": "src" } }))), None, &[("src/a.tsx", "")]),
        &["alias name"],
    );
    refuses(
        &make_workspace(Some(&mock_json(json!({ "aliases": { "@App": "src" } }))), None, &[("src/a.tsx", "")]),
        &["alias name"],
    );
    refuses(&make_workspace(Some(&mock_json(json!({ "globals": ["not an identifier"] }))), None, &[]), &["global"]);
    refuses(&make_workspace(Some(&mock_json(json!({ "globals": ["window"] }))), None, &[]), &["global"]);
    let too_many: Vec<String> = (0..21).map(|i| format!("g{i}")).collect();
    refuses(&make_workspace(Some(&mock_json(json!({ "globals": too_many }))), None, &[]), &["at most 20 globals"]);
    refuses(
        &make_workspace(Some(&mock_json(json!({ "stubs": { "Not A Package": "src/stubs/electron.ts" } }))), None, &[]),
        &["package name"],
    );
    refuses(&make_workspace(Some(&mock_json(json!({ "version": 2 }))), None, &[]), &["version"]);
    refuses(&make_workspace(None, Some("{not json"), &[]), &["valid JSON"]);
    let linked_file = make_workspace(None, None, &[]);
    fs::write(linked_file.root.join("real.json"), mock_json(json!({})).to_string()).unwrap();
    symlink(linked_file.root.join("real.json"), linked_file.mock.join("aiden.mock.json")).unwrap();
    refuses(&linked_file, &["regular file"]);
}

/// ts: a host element gets data-aiden-src with ws:, the workspace path and line
#[test]
fn host_element_gets_data_aiden_src_with_ws_path_and_line() {
    let el = eval_jsx_runtime(
        &["/Users/person/site"],
        r#"__jsx.jsxDEV("h1", { children: "Hello" }, undefined, false, { fileName: "/Users/person/site/design-app/src/routes/index.tsx", lineNumber: 9 }, undefined)"#,
    );
    assert_eq!(el["props"]["data-aiden-src"], json!("ws:design-app/src/routes/index.tsx:9"));
    assert_eq!(el["props"]["children"], json!("Hello"));

    let aliased = eval_jsx_runtime(
        &["/Users/person/site"],
        r#"__jsx.jsxDEV("button", {}, undefined, false, { fileName: "/Users/person/site/src/renderer/components/Button.tsx?v=3", lineNumber: 14 }, undefined)"#,
    );
    assert_eq!(aliased["props"]["data-aiden-src"], json!("ws:src/renderer/components/Button.tsx:14"));
}

/// ts: a workspace under a linked folder still matches
#[test]
fn workspace_under_a_linked_folder_still_matches() {
    let roots = ["/private/var/folders/ab/site", "/var/folders/ab/site"];
    for file_name in
        ["/private/var/folders/ab/site/design-app/src/App.tsx", "/var/folders/ab/site/design-app/src/App.tsx"]
    {
        let el = eval_jsx_runtime(
            &roots,
            &format!(
                r#"__jsx.jsxDEV("main", {{}}, undefined, false, {{ fileName: {}, lineNumber: 3 }}, undefined)"#,
                serde_json::to_string(file_name).unwrap()
            ),
        );
        assert_eq!(el["props"]["data-aiden-src"], json!("ws:design-app/src/App.tsx:3"), "{file_name}");
    }
}

/// ts: a component element, an element that has one already, and a source outside the workspace are left alone
#[test]
fn component_existing_stamp_and_outside_source_are_left_alone() {
    let roots = ["/Users/person/site"];
    let comp = eval_jsx_runtime(
        &roots,
        r#"__jsx.jsxDEV(() => null, {}, undefined, false, { fileName: "/Users/person/site/design-app/src/routes/index.tsx", lineNumber: 4 }, undefined)"#,
    );
    assert!(comp["props"].get("data-aiden-src").is_none());

    let kept = eval_jsx_runtime(
        &roots,
        r#"__jsx.jsxDEV("div", { "data-aiden-src": "mine" }, undefined, false, { fileName: "/Users/person/site/design-app/src/routes/index.tsx", lineNumber: 4 }, undefined)"#,
    );
    assert_eq!(kept["props"]["data-aiden-src"], json!("mine"));

    for src_expr in [
        r#"{ fileName: "/Users/person/other/src/App.tsx", lineNumber: 1 }"#,
        r#"{ fileName: "/Users/person/site-two/src/App.tsx", lineNumber: 1 }"#,
        r#"{ fileName: "/Users/person/site/node_modules/../secret.tsx", lineNumber: 1 }"#,
        r#"{ fileName: "/Users/person/site/design-app/src/App.tsx", lineNumber: 0 }"#,
        "undefined",
    ] {
        let el =
            eval_jsx_runtime(&roots, &format!(r#"__jsx.jsxDEV("div", {{}}, undefined, false, {src_expr}, undefined)"#));
        assert!(el["props"].get("data-aiden-src").is_none(), "{src_expr}");
    }
}

/// ts: the value is capped at 256 characters and never absolute or with ..
#[test]
fn stamp_value_capped_at_256_chars_and_never_absolute_or_with_dotdot() {
    let root = "/Users/person/site";
    let roots = [root];
    let long = format!("{root}/design-app/src/{}.tsx", "a".repeat(240));
    assert_eq!(
        eval_jsx_runtime(
            &roots,
            &format!(
                "__jsx.aidenSourceStamp({{ fileName: {}, lineNumber: 1 }}, [{}])",
                serde_json::to_string(&long).unwrap(),
                serde_json::to_string(root).unwrap()
            )
        ),
        Value::Null
    );
    let fits = format!("{root}/design-app/src/{}.tsx", "a".repeat(220));
    let stamp = eval_jsx_runtime(
        &roots,
        &format!(
            "__jsx.aidenSourceStamp({{ fileName: {}, lineNumber: 12 }}, [{}])",
            serde_json::to_string(&fits).unwrap(),
            serde_json::to_string(root).unwrap()
        ),
    );
    assert!(stamp.as_str().unwrap().len() <= 256);
    for file_name in [
        format!("{root}/design-app/../x.tsx"),
        format!("{root}//x.tsx"),
        format!("{root}/./x.tsx"),
        "/etc/passwd".to_owned(),
    ] {
        assert_eq!(
            eval_jsx_runtime(
                &roots,
                &format!(
                    "__jsx.aidenSourceStamp({{ fileName: {}, lineNumber: 1 }}, [{}])",
                    serde_json::to_string(&file_name).unwrap(),
                    serde_json::to_string(root).unwrap()
                )
            ),
            Value::Null,
            "{file_name}"
        );
    }
    let ok = eval_jsx_runtime(
        &roots,
        &format!(
            "__jsx.aidenSourceStamp({{ fileName: {}, lineNumber: 1 }}, [{}])",
            serde_json::to_string(&format!("{root}/design-app/x.tsx")).unwrap(),
            serde_json::to_string(root).unwrap()
        ),
    );
    let ok_s = ok.as_str().unwrap();
    assert!(ok_s.starts_with("ws:") && !ok_s[3..].starts_with('/') && !ok_s.contains(".."));
}
