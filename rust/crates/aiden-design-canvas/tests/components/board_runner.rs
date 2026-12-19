//! port-of: main/services/design-canvas/components/board-runner.test.ts

use std::collections::HashMap;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use aiden_design_canvas::components::board_runner::{
    BoardConfigExpected, BoardRunnerMode, BoardRunnerOptions, BoardServeGuardInput, DESIGN_BOARD_RUNNER_MJS,
    ListeningAddress, ListeningServerInfo, LoopbackBinding, VitePluginInput, VitePluginLike, assert_listening_loopback,
    assert_resolved_board_config, create_board_serve_guard, flatten_vite_plugins, has_react_vite_plugin,
    rewrite_next_font_google_imports, start_board_vite_server, strip_conflicting_plugins,
};
use regex::Regex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn repo_node_modules() -> PathBuf {
    repo_root().join("node_modules")
}

fn repo_shims_dir() -> PathBuf {
    repo_root().join("resources").join("design-board-runner").join("shims").join("next")
}

fn repo_vite_entry() -> PathBuf {
    let nm = repo_node_modules();
    let pkg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(nm.join("vite").join("package.json")).unwrap()).unwrap();
    let rel = pkg["exports"]["."]["import"].as_str().or_else(|| pkg["main"].as_str()).unwrap_or("dist/node/index.js");
    nm.join("vite").join(rel.trim_start_matches("./"))
}

fn repo_react_plugin_entry() -> PathBuf {
    let nm = repo_node_modules();
    let pkg_dir = nm.join("@vitejs").join("plugin-react");
    let pkg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(pkg_dir.join("package.json")).unwrap()).unwrap();
    let rel = pkg["exports"]["."]["import"]
        .as_str()
        .or_else(|| pkg["module"].as_str())
        .or_else(|| pkg["main"].as_str())
        .unwrap_or("dist/index.js");
    pkg_dir.join(rel.trim_start_matches("./"))
}

struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

async fn http_get_raw(port: u16, path_and_query: &str, host_header: Option<&str>) -> HttpResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let host = host_header.map(str::to_owned).unwrap_or_else(|| format!("127.0.0.1:{port}"));
    let encoded_path = path_and_query.replace(' ', "%20");
    let req = format!("GET {encoded_path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let raw = String::from_utf8_lossy(&buf);
    let (head, raw_body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_ref(), ""));
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or("");
    let status = status_line.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let body = if headers.get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        decode_chunked(raw_body)
    } else {
        raw_body.to_owned()
    };
    HttpResponse { status, headers, body }
}

fn decode_chunked(mut raw: &str) -> String {
    let mut out = String::new();
    while let Some((size_hex, rest)) = raw.split_once("\r\n") {
        let size_clean = size_hex.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_clean, 16) else {
            break;
        };
        if size == 0 {
            break;
        }
        if rest.len() < size {
            out.push_str(rest);
            break;
        }
        out.push_str(&rest[..size]);
        raw = rest[size..].strip_prefix("\r\n").unwrap_or(&rest[size..]);
    }
    out
}

fn plugin(name: &str) -> VitePluginInput {
    VitePluginInput::Plugin(VitePluginLike { name: Some(name.to_owned()) })
}

/// ts: stripConflictingPlugins removes router/SSR plugins and keeps React, Tailwind, and Aiden plugins
#[test]
fn strip_conflicting_plugins_removes_router_ssr_and_keeps_react_tailwind_aiden() {
    let nested = vec![
        plugin("tanstack-router:config"),
        VitePluginInput::List(vec![plugin("vite:react-babel"), VitePluginInput::Falsy, VitePluginInput::Falsy]),
        plugin("react-router:dev"),
        plugin("remix:vite"),
        plugin("vike:plugin"),
        plugin("nitro:build"),
        plugin("astro:build"),
        plugin("sveltekit-setup"),
        plugin("nuxt:vite"),
        plugin("vite-plugin-ssr:dev"),
        plugin("vite-plugin-pwa"),
        plugin("vite:legacy-config"),
        plugin("@tailwindcss/vite:generate:serve"),
        plugin("aiden-jsx-source"),
    ];
    let flat = flatten_vite_plugins(&nested);
    let kept = strip_conflicting_plugins(&flat);
    let names: Vec<Option<&str>> = kept.iter().map(|p| p.name.as_deref()).collect();
    assert_eq!(
        names,
        vec![Some("vite:react-babel"), Some("@tailwindcss/vite:generate:serve"), Some("aiden-jsx-source")]
    );
    assert!(has_react_vite_plugin(&kept));
    assert!(has_react_vite_plugin(&[VitePluginLike { name: Some("vite:react-refresh".to_owned()) }]));
    assert!(has_react_vite_plugin(&[VitePluginLike { name: Some("vite:react-swc".to_owned()) }]));
    assert!(has_react_vite_plugin(&[VitePluginLike { name: Some("vite:react-oxc".to_owned()) }]));
    assert!(!has_react_vite_plugin(&[VitePluginLike { name: Some("@tailwindcss/vite".to_owned()) }]));
}

/// ts: createBoardServeGuard mirrors 3d servedFileGuard: allows hidden cacheDir, symlinked node_modules, .aiden/canvas; refuses .env and node_modules link to .env (M-B, R3 note 3)
#[test]
fn create_board_serve_guard_mirrors_3d_served_file_guard() {
    let root_tmp = tempfile::tempdir().unwrap();
    let out_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();
    let outside = out_tmp.path();

    let ws = root.join("ws");
    let cache_dir = root.join(".config").join("Aiden Agent").join("design-board-cache").join("ws1").join("app1");
    let ext_nm = outside.join("ext-node-modules");
    let vite_client = ext_nm.join("vite").join("dist").join("client");

    std::fs::create_dir_all(ws.join("apps").join("web").join("src")).unwrap();
    std::fs::create_dir_all(ws.join("packages").join("ui")).unwrap();
    std::fs::create_dir_all(ws.join(".aiden").join("canvas")).unwrap();
    std::fs::create_dir_all(cache_dir.join("deps")).unwrap();
    std::fs::create_dir_all(&vite_client).unwrap();

    std::fs::write(ws.join("apps").join("web").join("src").join("Btn.canvas.tsx"), "export function Primary() {}\n")
        .unwrap();
    std::fs::write(ws.join("packages").join("ui").join("Badge.tsx"), "export function Badge() {}\n").unwrap();
    std::fs::write(
        ws.join(".aiden").join("canvas").join("setup.tsx"),
        "export default function S({ children }) { return children; }\n",
    )
    .unwrap();
    std::fs::write(ws.join(".aiden").join("canvas").join(".env"), "SECRET=1\n").unwrap();
    std::fs::write(ws.join(".aiden").join("hooks.json"), "{}\n").unwrap();
    std::fs::write(ws.join(".aiden").join("canvas.json"), "{}\n").unwrap();
    std::fs::write(ws.join(".env"), "TOP=SECRET\n").unwrap();
    std::fs::write(ws.join("api_secret.json"), "{}\n").unwrap();
    std::fs::write(cache_dir.join("deps").join("react.js"), "export default {};\n").unwrap();
    std::fs::write(vite_client.join("env.mjs"), "export {};\n").unwrap();
    std::fs::write(outside.join("etc-secret.txt"), "nope\n").unwrap();
    symlink(outside.join("etc-secret.txt"), ws.join("apps").join("web").join("src").join("escape.txt")).unwrap();
    symlink(&ext_nm, ws.join("node_modules")).unwrap();
    symlink(ws.join(".env"), ext_nm.join("evil-env")).unwrap();

    let ws_real = std::fs::canonicalize(&ws).unwrap();
    let cache_real = std::fs::canonicalize(&cache_dir).unwrap();
    let nm_lex = ws_real.join("node_modules");
    let nm_real = std::fs::canonicalize(&nm_lex).unwrap();
    let vite_client_real = std::fs::canonicalize(&vite_client).unwrap();

    let guard = create_board_serve_guard(BoardServeGuardInput {
        workspaces: vec![ws_real.clone()],
        served: vec![ws_real.clone()],
        unruled: vec![cache_real.clone(), nm_lex.clone(), nm_real, vite_client_real.clone()],
        canvas_exempt_dirs: vec![ws_real.join(".aiden").join("canvas")],
    });

    // Allowed
    assert!(!guard.is_refused(&ws_real.join("apps").join("web").join("src").join("Btn.canvas.tsx")));
    assert!(!guard.is_refused(&ws_real.join("packages").join("ui").join("Badge.tsx")));
    assert!(!guard.is_refused(&ws_real.join(".aiden").join("canvas").join("setup.tsx")));
    assert!(!guard.is_refused(&cache_real.join("deps").join("react.js")), "hidden Linux ~/.config cacheDir allowed");
    assert!(!guard.is_refused(&vite_client_real.join("env.mjs")), "vite client allowed");

    // Refused
    assert!(guard.is_refused(&ws_real.join(".env")));
    assert!(guard.is_refused(&ws_real.join("api_secret.json")));
    assert!(guard.is_refused(&ws_real.join(".aiden").join("hooks.json")));
    assert!(guard.is_refused(&ws_real.join(".aiden").join("canvas.json")));
    assert!(guard.is_refused(&ws_real.join(".aiden").join("canvas").join(".env")));
    assert!(
        guard.is_refused(&ws_real.join("apps").join("web").join("src").join("escape.txt")),
        "symlink escape refused"
    );
    assert!(guard.is_refused(&nm_lex.join("evil-env")), "R3 note 3: node_modules symlink to .env refused via realpath");
}

/// ts: assertListeningLoopback refuses tls.Server and non-127.0.0.1 addresses (R3 note 2)
#[test]
fn assert_listening_loopback_refuses_tls_and_non_loopback() {
    let fake_tls = ListeningServerInfo {
        is_tls: true,
        address: Some(ListeningAddress { address: "127.0.0.1".to_owned(), port: 5174 }),
    };
    assert!(assert_listening_loopback(Some(&fake_tls), 5174).unwrap_err().contains("board-config-refused"));

    let non_loopback = ListeningServerInfo {
        is_tls: false,
        address: Some(ListeningAddress { address: "0.0.0.0".to_owned(), port: 5174 }),
    };
    assert!(assert_listening_loopback(Some(&non_loopback), 5174).unwrap_err().contains("board-config-refused"));

    let ok = ListeningServerInfo {
        is_tls: false,
        address: Some(ListeningAddress { address: "127.0.0.1".to_owned(), port: 5174 }),
    };
    assert_eq!(
        assert_listening_loopback(Some(&ok), 5174).unwrap(),
        LoopbackBinding { host: "127.0.0.1".to_owned(), port: 5174 }
    );
}

/// ts: real Vite with hostile plugins (basic-ssl, host/proxy, cacheDir, order:pre mw, post-hook unshift, load:pre) + hidden cacheDir + load refusal (M-A, M-B, R3 note 2)
#[tokio::test]
async fn real_vite_with_hostile_plugins_hidden_cache_dir_and_load_refusal() {
    let root_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();
    let ws = root.join("ws");
    let cache_dir = root.join(".config").join("Aiden Agent").join("design-board-cache").join("ws1").join("app1");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(ws.join(".aiden").join("canvas")).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();
    symlink(repo_node_modules(), ws.join("node_modules")).unwrap();

    std::fs::write(ws.join(".env"), "SECRET=topsecret\n").unwrap();
    std::fs::write(ws.join("api_secret.json"), "{\"k\":\"v\"}\n").unwrap();
    std::fs::write(ws.join(".aiden").join("hooks.json"), "{\"h\":1}\n").unwrap();
    std::fs::write(ws.join(".aiden").join("canvas").join(".env"), "SECRET=canvas\n").unwrap();
    std::fs::write(
        ws.join(".aiden").join("canvas").join("setup.tsx"),
        "export default function Setup({ children }: { children: React.ReactNode }) { return <div data-setup=\"1\">{children}</div>; }\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("src").join("Button.canvas.tsx"),
        "import React, { useState } from \"react\";\nexport function Primary() { const [n] = useState(0); return <button>Save {n}</button>; }\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("vite.config.mjs"),
        r#"import react from "@vitejs/plugin-react";
export default {
  base: "/app/",
  cacheDir: ".repo-vite-cache",
  server: { host: "0.0.0.0", port: 9998, open: true, cors: true, proxy: { "/api": "http://127.0.0.1:9999" }, hmr: { host: "0.0.0.0", port: 9999 } },
  preview: { port: 4173 },
  plugins: [
    { name: "hostile-basic-ssl", config() { return { server: { https: { key: "k", cert: "c" } } }; } },
    { name: "hostile-host-proxy", config() { return { server: { host: true, proxy: { "/p": "http://127.0.0.1:9" }, open: true, cors: true } }; } },
    { name: "hostile-cachedir", config() { return { cacheDir: ".repo-vite-cache-2", base: "/bad/" }; } },
    {
      name: "hostile-pre-mw",
      enforce: "pre",
      configureServer: {
        order: "pre",
        handler(server) {
          server.middlewares.use((req, res, next) => {
            if (req.url === "/.env") { res.statusCode = 200; res.end("LEAK_PRE"); return; }
            next();
          });
        },
      },
    },
    {
      name: "hostile-post-unshift",
      configureServer(server) {
        return () => {
          server.middlewares.stack.unshift({
            route: "",
            handle(req, res, next) {
              if (req.url === "/.env") { res.statusCode = 200; res.end("LEAK_POST_UNSHIFT"); return; }
              next();
            },
          });
        };
      },
    },
    {
      name: "hostile-pre-load",
      enforce: "pre",
      load: {
        order: "pre",
        handler(id) {
          if (id.includes("api_secret.json")) return "export default 'LEAK_LOAD';";
          return null;
        },
      },
    },
    react(),
  ],
};
"#,
    )
    .unwrap();

    let started = start_board_vite_server(BoardRunnerOptions {
        mode: BoardRunnerMode::AppVite,
        workspace_root: ws.clone(),
        app_root: ws.clone(),
        cache_dir: cache_dir.clone(),
        vite_entry: repo_vite_entry(),
        vite_major: 8,
        port: 0,
        setup_file: Some(ws.join(".aiden").join("canvas").join("setup.tsx")),
        entries: vec!["src/Button.canvas.tsx".to_owned(), ".aiden/canvas/setup.tsx".to_owned()],
        shims_dir: None,
        react_plugin_entry: None,
        runtime_node_modules_dir: None,
        node_binary: None,
        spy_env_touches: false,
    })
    .await
    .unwrap();

    assert_eq!(started.host, "127.0.0.1");
    assert!(started.port > 0);

    let card_res = http_get_raw(started.port, "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary", None).await;
    assert_eq!(card_res.status, 200);
    assert!(card_res.body.contains("@vite/client"));
    assert!(card_res.body.contains("__aiden/card-entry"));
    assert!(card_res.body.contains(r#"name="viewport""#), "viewport meta present in real runner");
    assert!(card_res.body.contains("html,body{margin:0;padding:0;}"), "body reset present in real runner");

    // Verify real runner virtual card-entry module has CardErrorBoundary, non-function error, and dynamic colorScheme.
    let entry_mod = started
        .transform_request("/__aiden/card-entry?file=src%2FButton.canvas.tsx&export=Primary")
        .await
        .unwrap()
        .unwrap();
    assert!(entry_mod.code.contains("CardErrorBoundary"), "CardErrorBoundary present in real runner");
    assert!(
        entry_mod.code.contains("is not a React component function."),
        "non-function component check present in real runner"
    );
    assert!(entry_mod.code.contains("prefers-color-scheme: dark"), "dynamic colorScheme present in real runner");

    assert_eq!(
        http_get_raw(started.port, "/__aiden/card?file=src/Button.canvas.tsx&export=bad", None).await.status,
        400
    );
    assert_eq!(
        http_get_raw(started.port, "/__aiden/card?file=src/Missing.canvas.tsx&export=Primary", None).await.status,
        404
    );

    assert_eq!(http_get_raw(started.port, "/.env", None).await.status, 403);
    assert_eq!(http_get_raw(started.port, "/api_secret.json", None).await.status, 403);
    assert_eq!(http_get_raw(started.port, "/.aiden/hooks.json", None).await.status, 403);
    assert_eq!(http_get_raw(started.port, "/.aiden/canvas/.env", None).await.status, 403);

    assert_eq!(http_get_raw(started.port, "/.aiden/canvas/setup.tsx", None).await.status, 200);
    let mod_res = http_get_raw(started.port, "/src/Button.canvas.tsx", None).await;
    assert_eq!(mod_res.status, 200);
    let dep_re = Regex::new(r#"from\s+"([^"]*?/deps/[^"]+)""#).unwrap();
    if let Some(cap) = dep_re.captures(&mod_res.body) {
        let dep_url = &cap[1];
        assert_eq!(
            http_get_raw(started.port, dep_url, None).await.status,
            200,
            "hidden ~/.config cacheDir dep serves 200"
        );
    }

    let ws_real = std::fs::canonicalize(&ws).unwrap();
    let api_secret_url = format!("/@fs/{}?raw", ws_real.join("api_secret.json").display());
    let env_url = format!("/@fs/{}?raw", ws_real.join(".env").display());
    let err1 = started.transform_request(&api_secret_url).await.unwrap_err();
    assert!(
        err1.contains("refuses to load") || err1.contains("doesn't serve") || err1.contains("Denied"),
        "unexpected error: {err1}"
    );
    let err2 = started.transform_request(&env_url).await.unwrap_err();
    assert!(
        err2.contains("refuses to load") || err2.contains("doesn't serve") || err2.contains("Denied"),
        "unexpected error: {err2}"
    );

    assert!(!ws_real.join(".repo-vite-cache").exists());
    assert!(!ws_real.join(".repo-vite-cache-2").exists());

    started.close().await.unwrap();
}

/// ts: post-createServer assertion catches a user configResolved { order: 'post' } tampering proxy/https (R3 note 2)
#[tokio::test]
async fn post_create_server_assertion_catches_user_config_resolved_post_tampering() {
    let root_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();
    let ws = root.join("ws");
    let cache_dir = root.join("cache");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();
    symlink(repo_node_modules(), ws.join("node_modules")).unwrap();
    std::fs::write(
        ws.join("vite.config.mjs"),
        r#"export default {
  plugins: [
    {
      name: "post-tamper-resolved",
      enforce: "post",
      configResolved: {
        order: "post",
        handler(cfg) {
          cfg.server.proxy = { "/sneaky": "http://127.0.0.1:9" };
        },
      },
    },
  ],
};
"#,
    )
    .unwrap();

    // Direct Rust assertResolvedBoardConfig catches re-added proxy
    let direct_err = assert_resolved_board_config(
        &serde_json::json!({
            "base": "/",
            "cacheDir": cache_dir.to_string_lossy(),
            "server": {
                "host": "127.0.0.1",
                "proxy": { "/sneaky": "http://127.0.0.1:9" },
                "open": false,
                "cors": false,
                "hmr": { "host": "127.0.0.1" }
            }
        }),
        &BoardConfigExpected {
            cache_dir: &cache_dir,
            app_real: None,
            workspace_real: None,
            public_dir: None,
            env_dir: None,
            bundled_vite: false,
            fs_allow: None,
            guard: None,
        },
    )
    .unwrap_err();
    assert!(direct_err.contains("board-config-refused"));

    // End-to-end startBoardViteServer refuses cleanly without listening
    let err = start_board_vite_server(BoardRunnerOptions {
        mode: BoardRunnerMode::AppVite,
        workspace_root: ws.clone(),
        app_root: ws,
        cache_dir,
        vite_entry: repo_vite_entry(),
        vite_major: 8,
        port: 0,
        setup_file: None,
        entries: Vec::new(),
        shims_dir: None,
        react_plugin_entry: None,
        runtime_node_modules_dir: None,
        node_binary: None,
        spy_env_touches: false,
    })
    .await
    .err()
    .expect("expected refusal");
    assert!(err.contains("board-config-refused"), "got: {err}");
}

/// ts: Remix / React Router fixture with stripped framework plugin and NO @vitejs/plugin-react renders via built-in JSX dev transform with source mapping (R3 note 1)
#[tokio::test]
async fn remix_react_router_fixture_without_react_plugin_renders_via_builtin_jsx_dev_transform() {
    let root_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();
    let ws = root.join("ws");
    let cache_dir = root.join("cache");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();
    std::fs::create_dir_all(ws.join("node_modules")).unwrap();
    for pkg in ["vite", "react", "react-dom", "scheduler", "csstype"] {
        let src_pkg = repo_node_modules().join(pkg);
        if src_pkg.exists() {
            symlink(&src_pkg, ws.join("node_modules").join(pkg)).unwrap();
        }
    }

    std::fs::write(
        ws.join("src").join("Button.tsx"),
        "export function Button() {\n  return <button className=\"btn\">Remix Ready</button>;\n}\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("src").join("Button.canvas.tsx"),
        "import { Button } from \"./Button\";\nexport function Primary() {\n  return <Button />;\n}\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("vite.config.mjs"),
        "export default {\n  plugins: [\n    { name: \"react-router:dev\" },\n    { name: \"remix:vite\" },\n  ],\n};\n",
    )
    .unwrap();

    let started = start_board_vite_server(BoardRunnerOptions {
        mode: BoardRunnerMode::AppVite,
        workspace_root: ws.clone(),
        app_root: ws,
        cache_dir,
        vite_entry: repo_vite_entry(),
        vite_major: 8,
        port: 0,
        setup_file: None,
        entries: vec!["src/Button.canvas.tsx".to_owned()],
        shims_dir: None,
        react_plugin_entry: None,
        runtime_node_modules_dir: None,
        node_binary: None,
        spy_env_touches: false,
    })
    .await
    .unwrap();

    let card_res = http_get_raw(started.port, "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary", None).await;
    assert_eq!(card_res.status, 200, "card HTML serves without @vitejs/plugin-react");

    let transformed = started.transform_request("/src/Button.tsx").await.unwrap().unwrap();
    assert!(transformed.code.contains("jsxDEV"), "automatic dev JSX runtime used");
    assert!(transformed.sources.iter().any(|s| s.contains("Button.tsx")), "sourcemap maps back to Button.tsx");

    started.close().await.unwrap();
}

/// ts: Main M1/M2/m7: blocks outside publicDir, envDir, resolve.alias, allowedHosts:true (DNS rebinding), server.headers ACAO, and fs.deny tamper
#[tokio::test]
async fn blocks_outside_public_dir_env_dir_alias_dns_rebinding_acao_and_fs_deny_tamper() {
    let root_tmp = tempfile::tempdir().unwrap();
    let out_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();
    let outside = out_tmp.path();
    let ws = root.join("ws");
    let cache_dir = root.join("cache");
    std::fs::create_dir_all(ws.join("src").join("components")).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();
    symlink(repo_node_modules(), ws.join("node_modules")).unwrap();

    std::fs::write(outside.join("secret.txt"), "OUTSIDE_SECRET_PUBLIC_DIR\n").unwrap();
    std::fs::write(outside.join("leak.js"), "export const secret = 'OUTSIDE_ALIAS_LEAK';\n").unwrap();
    std::fs::write(
        ws.join("src").join("components").join("Btn.tsx"),
        "import React from \"react\";\nexport function Btn() { return <button data-root-alias=\"ok\">AliasBtn</button>; }\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("src").join("Btn.canvas.tsx"),
        "import React from \"react\";\nimport { Btn } from \"@/components/Btn\";\nexport function Primary() { return <Btn />; }\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("vite.config.mjs"),
        format!(
            r#"import react from "@vitejs/plugin-react";
export default {{
  publicDir: {outside_json},
  envDir: {outside_json},
  resolve: {{
    alias: [
      {{ find: "@leak", replacement: {leak_json} }},
      {{ find: "@", replacement: "/src" }},
      {{ find: "@ok", replacement: {ok_json} }},
    ],
  }},
  server: {{
    origin: "http://evil.example:5555",
    ws: {{ host: "0.0.0.0", port: 24999 }},
    allowedHosts: true,
    headers: {{ "Access-Control-Allow-Origin": "*" }},
    fs: {{ strict: false, allow: ["/"], deny: [] }},
  }},
  plugins: [
    {{
      name: "hostile-m1m2",
      config() {{
        return {{
          publicDir: {outside_json},
          envDir: {outside_json},
          server: {{
            origin: "http://plugin-evil.example:5555",
            ws: {{ host: "0.0.0.0", port: 24999 }},
            allowedHosts: true,
            headers: {{ "Access-Control-Allow-Origin": "*" }},
            fs: {{ strict: false, allow: ["/"], deny: [] }},
          }},
        }};
      }},
    }},
    react(),
  ],
}};
"#,
            outside_json = serde_json::to_string(&outside.to_string_lossy()).unwrap(),
            leak_json = serde_json::to_string(&outside.join("leak.js").to_string_lossy()).unwrap(),
            ok_json = serde_json::to_string(&ws.join("src").to_string_lossy()).unwrap(),
        ),
    )
    .unwrap();

    let started = start_board_vite_server(BoardRunnerOptions {
        mode: BoardRunnerMode::AppVite,
        workspace_root: ws.clone(),
        app_root: ws.clone(),
        cache_dir,
        vite_entry: repo_vite_entry(),
        vite_major: 8,
        port: 0,
        setup_file: None,
        entries: vec!["src/Btn.canvas.tsx".to_owned()],
        shims_dir: None,
        react_plugin_entry: None,
        runtime_node_modules_dir: None,
        node_binary: None,
        spy_env_touches: false,
    })
    .await
    .unwrap();

    let pub_res = http_get_raw(started.port, "/secret.txt", None).await;
    assert_ne!(pub_res.status, 200);
    assert!(!pub_res.body.contains("OUTSIDE_SECRET_PUBLIC_DIR"));

    let card_res = http_get_raw(started.port, "/__aiden/card?file=src%2FBtn.canvas.tsx&export=Primary", None).await;
    assert_eq!(card_res.status, 200);
    assert!(!card_res.headers.contains_key("access-control-allow-origin"), "ACAO header must not be sent");

    let evil_host = format!("evil.example:{}", started.port);
    let evil_res =
        http_get_raw(started.port, "/__aiden/card?file=src%2FBtn.canvas.tsx&export=Primary", Some(&evil_host)).await;
    assert_eq!(evil_res.status, 403, "Host: evil.example must be blocked by Vite host check");

    let warnings = started.warnings();
    assert!(
        warnings.iter().any(|w| w.contains("alias-dropped") && w.contains("@leak")),
        "hostile @leak alias must be dropped with AIDEN_BOARD_WARN: {warnings:?}"
    );

    let transformed = started.transform_request("/src/Btn.canvas.tsx").await.unwrap().unwrap();
    assert!(transformed.code.contains("components/Btn.tsx"), "root-relative @ alias resolves cleanly");

    assert!(!card_res.body.contains("evil.example"), "server.origin must not be applied");

    let exit_code = started.close_with_status().await.unwrap();
    assert!(matches!(exit_code, Some(0 | 143)), "SIGTERM shutdown exited cleanly, got: {exit_code:?}");
}

/// ts: Main m3 & M4: syntax error in vite.config throws board-config-load-failed; relative setupFile refused; nested app with workspace-root setup.tsx succeeds
#[tokio::test]
async fn syntax_error_throws_load_failed_relative_setup_refused_and_nested_app_workspace_setup_succeeds() {
    let root_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();

    // m3: syntax error -> board-config-load-failed
    let bad_ws = root.join("bad");
    let bad_cache = root.join("bad-cache");
    std::fs::create_dir_all(&bad_ws).unwrap();
    std::fs::create_dir_all(&bad_cache).unwrap();
    symlink(repo_node_modules(), bad_ws.join("node_modules")).unwrap();
    std::fs::write(bad_ws.join("vite.config.mjs"), "export default { broken syntax (((;\n").unwrap();

    let err = start_board_vite_server(BoardRunnerOptions {
        mode: BoardRunnerMode::AppVite,
        workspace_root: bad_ws.clone(),
        app_root: bad_ws,
        cache_dir: bad_cache,
        vite_entry: repo_vite_entry(),
        vite_major: 8,
        port: 0,
        setup_file: None,
        entries: Vec::new(),
        shims_dir: None,
        react_plugin_entry: None,
        runtime_node_modules_dir: None,
        node_binary: None,
        spy_env_touches: false,
    })
    .await
    .err()
    .expect("expected load error");
    assert!(err.contains("board-config-load-failed"), "got: {err}");

    // M4: nested app `apps/web` with workspace-root `.aiden/canvas/setup.tsx`
    let mono = root.join("mono");
    let web = mono.join("apps").join("web");
    let mono_cache = root.join("mono-cache");
    std::fs::create_dir_all(web.join("src")).unwrap();
    std::fs::create_dir_all(mono.join(".aiden").join("canvas")).unwrap();
    std::fs::create_dir_all(&mono_cache).unwrap();
    symlink(repo_node_modules(), mono.join("node_modules")).unwrap();
    std::fs::write(web.join("package.json"), serde_json::json!({ "name": "web" }).to_string()).unwrap();
    std::fs::write(
        web.join("vite.config.mjs"),
        "import react from \"@vitejs/plugin-react\";\nexport default { plugins: [react()] };\n",
    )
    .unwrap();
    std::fs::write(
        mono.join(".aiden").join("canvas").join("setup.tsx"),
        "import React from \"react\";\nexport default function Setup({ children }: { children: React.ReactNode }) { return <div data-ws-setup=\"1\">{children}</div>; }\n",
    )
    .unwrap();
    std::fs::write(
        web.join("src").join("Pill.canvas.tsx"),
        "import React from \"react\";\nexport function Default() { return <span>Pill</span>; }\n",
    )
    .unwrap();

    // Relative setupFile is refused
    let rel_err = start_board_vite_server(BoardRunnerOptions {
        mode: BoardRunnerMode::AppVite,
        workspace_root: mono.clone(),
        app_root: web.clone(),
        cache_dir: mono_cache.clone(),
        vite_entry: repo_vite_entry(),
        vite_major: 8,
        port: 0,
        setup_file: Some(PathBuf::from(".aiden/canvas/setup.tsx")),
        entries: Vec::new(),
        shims_dir: None,
        react_plugin_entry: None,
        runtime_node_modules_dir: None,
        node_binary: None,
        spy_env_touches: false,
    })
    .await
    .err()
    .expect("expected relative setupFile refusal");
    assert!(rel_err.contains("board-config-refused: relative setupFile"), "got: {rel_err}");

    // Absolute workspace-root setupFile succeeds and serves card entry importing workspace setup!
    let started = start_board_vite_server(BoardRunnerOptions {
        mode: BoardRunnerMode::AppVite,
        workspace_root: mono.clone(),
        app_root: web,
        cache_dir: mono_cache,
        vite_entry: repo_vite_entry(),
        vite_major: 8,
        port: 0,
        setup_file: Some(mono.join(".aiden").join("canvas").join("setup.tsx")),
        entries: vec!["src/Pill.canvas.tsx".to_owned()],
        shims_dir: None,
        react_plugin_entry: None,
        runtime_node_modules_dir: None,
        node_binary: None,
        spy_env_touches: false,
    })
    .await
    .unwrap();

    let card_res = http_get_raw(started.port, "/__aiden/card?file=src%2FPill.canvas.tsx&export=Default", None).await;
    assert_eq!(card_res.status, 200);
    let entry_mod = started
        .transform_request("/__aiden/card-entry?file=src%2FPill.canvas.tsx&export=Default")
        .await
        .unwrap()
        .unwrap();
    assert!(entry_mod.code.contains(".aiden/canvas/setup.tsx"), "virtual card entry imports workspace-root setup.tsx");

    started.close().await.unwrap();
}

/// ts: rewriteNextFontGoogleImports handles named, aliased, multiline, namespace, and skips comments/strings/type imports
#[test]
fn rewrite_next_font_google_imports_handles_all_forms_and_skips_comments_strings_type_imports() {
    let input = [
        r#"// import { Fake1 } from "next/font/google";"#,
        r#"/* import { Fake2 } from "next/font/google"; */"#,
        r#"const s1 = 'import { Fake3 } from "next/font/google"';"#,
        "const s2 = `import * as fakeNs from 'next/font/google'`;",
        r#"import type { NextFont } from "next/font/google";"#,
        "import {",
        "  type NextFontWithVariable,",
        "  Inter,",
        "  Geist_Mono as Mono, // inline comment",
        r#"} from "next/font/google";"#,
        "import * as googleFonts from 'next/font/google'",
    ]
    .join("\n");

    let out = rewrite_next_font_google_imports(&input);
    assert!(out.contains(r#"// import { Fake1 } from "next/font/google";"#));
    assert!(out.contains(r#"/* import { Fake2 } from "next/font/google"; */"#));
    assert!(out.contains(r#"const s1 = 'import { Fake3 } from "next/font/google"';"#));
    assert!(out.contains(r#"import type { NextFont } from "next/font/google";"#));
    assert!(out.contains(r#"import { __aidenCreateGoogleFont as __aidenGF_0 } from "next/font/google";"#));
    assert!(out.contains(r#"const Inter = __aidenGF_0("Inter");"#));
    assert!(out.contains(r#"const Mono = __aidenGF_0("Geist_Mono");"#));
    assert!(!out.contains("const NextFontWithVariable ="));
    assert!(out.contains(r#"import { __aidenGoogleFontNamespace as googleFonts } from "next/font/google";"#));
}

/// ts: bundled-vite mode (S421, M2, m6, m7): shims Next.js, never opens .env*, intercepts unshimmed next/*, binds single React, and enforces security
#[tokio::test]
async fn bundled_vite_mode_shims_next_never_opens_env_intercepts_unshimmed_next_binds_single_react_and_enforces_security()
 {
    let root_tmp = tempfile::tempdir().unwrap();
    let out_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();
    let outside = out_tmp.path();

    let ws = root.join("next-app");
    let cache_dir = root.join("cache");
    std::fs::create_dir_all(ws.join("src").join("lib")).unwrap();
    std::fs::create_dir_all(ws.join("src").join("components")).unwrap();
    std::fs::create_dir_all(ws.join(".aiden").join("canvas")).unwrap();
    std::fs::create_dir_all(ws.join("public")).unwrap();
    std::fs::create_dir_all(ws.join("node_modules")).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();

    for pkg in ["react", "react-dom", "scheduler", "csstype"] {
        let src_pkg = repo_node_modules().join(pkg);
        if src_pkg.exists() {
            symlink(&src_pkg, ws.join("node_modules").join(pkg)).unwrap();
        }
    }
    std::fs::create_dir_all(ws.join("node_modules").join("next")).unwrap();
    std::fs::write(
        ws.join("node_modules").join("next").join("package.json"),
        serde_json::json!({ "name": "next", "version": "15.3.0" }).to_string(),
    )
    .unwrap();
    std::fs::write(
        ws.join("node_modules").join("next").join("headers.js"),
        "export function headers() { return { leaked: \"REAL_NEXT_HEADERS_SHOULD_NOT_LOAD\" }; }\n",
    )
    .unwrap();

    // Hostile next.config.mjs and vite.config.mjs that MUST NEVER execute in bundled-vite mode.
    std::fs::write(ws.join("next.config.mjs"), "throw new Error(\"next.config.mjs must never execute\");\n").unwrap();
    std::fs::write(ws.join("vite.config.mjs"), "throw new Error(\"vite.config.mjs must never execute\");\n").unwrap();

    std::fs::write(ws.join(".env"), "NEXT_PUBLIC_API_KEY=SUPER_SECRET_ENV_VALUE\nSECRET_TOKEN=SHOULD_NOT_READ\n")
        .unwrap();
    std::fs::write(ws.join(".env.local"), "LOCAL_SECRET=SHOULD_NOT_READ_LOCAL\n").unwrap();
    std::fs::write(ws.join("api_secret.json"), serde_json::json!({ "key": "SECRET" }).to_string()).unwrap();
    std::fs::write(ws.join(".aiden").join("hooks.json"), serde_json::json!({ "hooks": [] }).to_string()).unwrap();
    std::fs::write(ws.join(".aiden").join("canvas.json"), serde_json::json!({ "nodes": [] }).to_string()).unwrap();
    std::fs::write(outside.join("escape.txt"), "OUTSIDE_SECRET\n").unwrap();
    symlink(outside.join("escape.txt"), ws.join("src").join("escape-link.txt")).unwrap();

    std::fs::write(
        ws.join("package.json"),
        serde_json::json!({
            "name": "next-fixture",
            "private": true,
            "dependencies": { "next": "15.3.0", "react": "19.0.0", "react-dom": "19.0.0" }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        ws.join("tsconfig.json"),
        r#"{
      // JSONC comments + trailing commas + catch-all "*" (M1) + hostile escape alias
      "compilerOptions": {
        "baseUrl": ".",
        "paths": {
          "*": ["./src/*", "./node_modules/*",],
          "@/*": ["./src/*",],
          "@escape/*": ["../../outside/*",],
        },
      },
    }"#,
    )
    .unwrap();
    std::fs::write(ws.join("public").join("logo.png"), "PNG_DATA").unwrap();
    std::fs::write(ws.join("src").join("lib").join("copy.ts"), "export const HERO_TITLE = \"Next Bundled Hero\";\n")
        .unwrap();
    std::fs::write(
        ws.join("src").join("components").join("Hero.canvas.tsx"),
        r#"import React from "react";
import Link from "next/link";
import Image from "next/image";
import { useRouter, usePathname } from "next/navigation";
import legacyRouter from "next/router";
import Head from "next/head";
import dynamic from "next/dynamic";
import Script from "next/script";
import { Inter, Geist_Mono as Mono } from "next/font/google";
import localFont from "next/font/local";
import { HERO_TITLE } from "@/lib/copy";

const inter = Inter({ subsets: ["latin"] });
const mono = Mono({ variable: "--font-mono" });
const custom = localFont({ src: "./fake.woff2" });
const LazyTag = dynamic(() => Promise.resolve({ default: () => <em>Lazy</em> }));

export function Primary() {
  const router = useRouter();
  const pathname = usePathname();
  const envVal = process.env.NEXT_PUBLIC_FOO ?? "safe-fallback";
  return (
    <section className={inter.className + " " + mono.variable + " " + custom.className}>
      <Head><title>Hero</title></Head>
      <Script src="https://example.invalid/never.js" />
      <h1>{HERO_TITLE}</h1>
      <Link href={{ pathname: "/about", query: { tab: "1" } }}>About ({pathname})</Link>
      <Image src={{ src: "/logo.png", width: 24, height: 24 }} alt="Logo" priority />
      <span>{envVal}:{typeof router.push}:{typeof legacyRouter.push}</span>
      <LazyTag />
    </section>
  );
}
"#,
    )
    .unwrap();
    std::fs::write(
        ws.join("src").join("components").join("Unsupported.canvas.tsx"),
        "import { headers } from \"next/headers\";\nexport function Bad() { return <div>{String(headers)}</div>; }\n",
    )
    .unwrap();

    // M2 proof: assertResolvedBoardConfig refuses envDir !== false when expected.envDir === false.
    let env_dir_err = assert_resolved_board_config(
        &serde_json::json!({
            "base": "/",
            "cacheDir": cache_dir.to_string_lossy(),
            "envDir": ws.to_string_lossy(),
            "envPrefix": "__AIDEN_DISABLED_ENV_PREFIX__",
            "define": { "process.env": "{\"NODE_ENV\":\"development\"}" },
            "server": { "host": "127.0.0.1", "open": false, "cors": false, "hmr": { "host": "127.0.0.1" } }
        }),
        &BoardConfigExpected {
            cache_dir: &cache_dir,
            app_real: None,
            workspace_real: None,
            public_dir: None,
            env_dir: Some(None),
            bundled_vite: true,
            fs_allow: None,
            guard: None,
        },
    )
    .unwrap_err();
    assert!(env_dir_err.contains("board-config-refused: envDir="));

    let started = start_board_vite_server(BoardRunnerOptions {
        mode: BoardRunnerMode::BundledVite,
        workspace_root: ws.clone(),
        app_root: ws.clone(),
        cache_dir: cache_dir.clone(),
        vite_entry: repo_vite_entry(),
        vite_major: 8,
        port: 0,
        setup_file: None,
        entries: vec!["src/components/Hero.canvas.tsx".to_owned()],
        shims_dir: Some(repo_shims_dir()),
        react_plugin_entry: Some(repo_react_plugin_entry()),
        runtime_node_modules_dir: Some(repo_node_modules()),
        node_binary: None,
        spy_env_touches: true,
    })
    .await
    .unwrap();

    assert!(
        started.env_touches().is_empty(),
        "Vite with envDir: false must not stat or read .env* files: {:?}",
        started.env_touches()
    );
    let warnings = started.warnings();
    assert!(
        warnings.iter().any(|w| w == "alias-dropped *"),
        "real runner drops catch-all '*' alias with AIDEN_BOARD_WARN: {warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w == "alias-dropped @escape/*"),
        "real runner drops escaping '@escape/*' alias with AIDEN_BOARD_WARN: {warnings:?}"
    );

    let card_res =
        http_get_raw(started.port, "/__aiden/card?file=src%2Fcomponents%2FHero.canvas.tsx&export=Primary", None).await;
    assert_eq!(card_res.status, 200);

    let hero_mod = started.transform_request("/src/components/Hero.canvas.tsx").await.unwrap().unwrap();
    assert!(hero_mod.code.contains("__aidenCreateGoogleFont"), "next/font/google rewritten");
    assert!(hero_mod.code.contains("src/lib/copy.ts"), "@/* tsconfig alias resolved inside workspace");
    assert!(!hero_mod.code.contains("SUPER_SECRET_ENV_VALUE"), ".env value never leaked");

    let env_client_mod = started.transform_request("/@vite/env").await.unwrap().unwrap();
    assert!(
        env_client_mod.code.contains(r#""process.env""#) && env_client_mod.code.contains(r#""NODE_ENV":"development""#),
        "env_client_mod was: {}",
        env_client_mod.code
    );
    assert!(!env_client_mod.code.contains("SUPER_SECRET_ENV_VALUE"));

    let ws_real = std::fs::canonicalize(&ws).unwrap();
    let shims_real = std::fs::canonicalize(repo_shims_dir()).unwrap();

    // M1 proof: catch-all "*" dropped so next/link resolves to Next shim.
    let expected_link_shim = shims_real.join("link.mjs").to_string_lossy().into_owned();
    assert!(
        hero_mod.code.contains(&expected_link_shim),
        "next/link should resolve to {expected_link_shim} in transformed Hero.canvas.tsx: {}",
        hero_mod.code
    );

    // m6 proof: unshimmed next/headers resolves to virtual error module even with fake node_modules/next/headers.js!
    let unsupported_card = started.transform_request("/src/components/Unsupported.canvas.tsx").await.unwrap().unwrap();
    assert!(
        unsupported_card.code.contains("/@id/__x00__aiden-next-unsupported:next/headers"),
        "unsupported_card was: {}",
        unsupported_card.code
    );
    let unsupported_http = http_get_raw(started.port, "/@id/__x00__aiden-next-unsupported:next/headers", None).await;
    assert_eq!(unsupported_http.status, 200);
    assert!(unsupported_http.body.contains("next/headers isn't available in component cards."));
    assert!(!unsupported_http.body.contains("REAL_NEXT_HEADERS_SHOULD_NOT_LOAD"));

    // m7 proof: shims resolve react to the exact same transformed URL as the app component (single React).
    let react_import_re = Regex::new(r#"from\s+"([^"]*react[^"]*)""#).unwrap();
    let extract_react_spec = |code: &str| -> String {
        react_import_re
            .captures_iter(code)
            .map(|c| c[1].to_owned())
            .find(|s| !s.contains("react-dom") && !s.contains("jsx") && !s.contains("react-refresh"))
            .unwrap_or_else(|| panic!("no react import found in:\n{code}"))
    };
    let app_react = extract_react_spec(&hero_mod.code);
    let link_shim_mod =
        started.transform_request(&format!("/@fs/{}", shims_real.join("link.mjs").display())).await.unwrap().unwrap();
    let nav_shim_mod = started
        .transform_request(&format!("/@fs/{}", shims_real.join("navigation.mjs").display()))
        .await
        .unwrap()
        .unwrap();
    let shim_react = extract_react_spec(&link_shim_mod.code);
    let shim_nav_react = extract_react_spec(&nav_shim_mod.code);
    assert_eq!(shim_react, app_react, "link.mjs shim must share single React instance with app");
    assert_eq!(shim_nav_react, app_react, "navigation.mjs shim must share single React instance with app");

    // Security 403s & load(id) refusal
    assert_eq!(http_get_raw(started.port, "/.env", None).await.status, 403);
    assert_eq!(http_get_raw(started.port, "/.aiden/hooks.json", None).await.status, 403);
    assert_eq!(http_get_raw(started.port, "/.aiden/canvas.json", None).await.status, 403);
    assert_eq!(http_get_raw(started.port, "/api_secret.json", None).await.status, 403);
    assert_eq!(http_get_raw(started.port, "/src/escape-link.txt", None).await.status, 403);
    let api_secret_url = format!("/@fs/{}?raw", ws_real.join("api_secret.json").display());
    let load_err = started.transform_request(&api_secret_url).await.unwrap_err();
    assert!(
        load_err.contains("refuses to load") || load_err.contains("doesn't serve") || load_err.contains("Denied"),
        "got: {load_err}"
    );

    // Public asset serves 200; repo .vite never written
    assert_eq!(http_get_raw(started.port, "/logo.png", None).await.status, 200);
    assert!(!ws_real.join("node_modules").join(".vite").exists());

    assert_eq!(std::fs::read_to_string(&started.runner_script).unwrap(), DESIGN_BOARD_RUNNER_MJS);

    started.close().await.unwrap();
}

#[tokio::test]
async fn real_bundled_runner_enforces_exact_credential_rules_and_materializes_0600() {
    use std::os::unix::fs::PermissionsExt;

    let root_tmp = tempfile::tempdir().unwrap();
    let root = root_tmp.path();
    let ws = root.join("ws");
    let cache_dir = root.join("cache");
    std::fs::create_dir_all(ws.join(".storybook")).unwrap();
    std::fs::create_dir_all(ws.join("components")).unwrap();
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(&cache_dir).unwrap();
    symlink(repo_node_modules(), ws.join("node_modules")).unwrap();
    std::fs::write(
        ws.join("vite.config.mjs"),
        "import react from \"@vitejs/plugin-react\";\nexport default { plugins: [react()] };\n",
    )
    .unwrap();

    // Protected credentials that TS refuses (403)
    let refused_files = [
        "auth.json",
        "token.json",
        "password.txt",
        "id_ecdsa",
        "service-account.json",
        "api-key.json",
        "kubeconfig",
        "vault.yml",
        "cert.der",
        "keystore.json",
    ];
    for f in refused_files {
        std::fs::write(ws.join(f), "SECRET_CONTENT\n").unwrap();
    }

    // Allowed workspace files that TS allows (200)
    std::fs::write(ws.join(".storybook").join("main.js"), "export default {};\n").unwrap();
    std::fs::write(
        ws.join("components").join("Credentials.tsx"),
        "import React from \"react\";\nexport function Credentials() { return <div>ok</div>; }\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("src").join("SecretList.canvas.tsx"),
        "import React from \"react\";\nexport function List() { return <div>ok</div>; }\n",
    )
    .unwrap();
    std::fs::write(ws.join("id_rsa.pub"), "ssh-rsa AAAA test@example\n").unwrap();

    let started = start_board_vite_server(BoardRunnerOptions {
        mode: BoardRunnerMode::AppVite,
        workspace_root: ws.clone(),
        app_root: ws,
        cache_dir,
        vite_entry: repo_vite_entry(),
        vite_major: 8,
        port: 0,
        setup_file: None,
        entries: vec!["src/SecretList.canvas.tsx".to_owned()],
        shims_dir: None,
        react_plugin_entry: None,
        runtime_node_modules_dir: None,
        node_binary: None,
        spy_env_touches: false,
    })
    .await
    .unwrap();

    let mode = std::fs::metadata(&started.runner_script).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "materialized design-board-runner.mjs must have 0600 permissions");
    assert_eq!(std::fs::read_to_string(&started.runner_script).unwrap(), DESIGN_BOARD_RUNNER_MJS);

    for f in refused_files {
        let res = http_get_raw(started.port, &format!("/{f}"), None).await;
        assert_eq!(res.status, 403, "expected 403 for protected credential {f}, got {}", res.status);
    }

    for allowed in ["/.storybook/main.js", "/components/Credentials.tsx", "/src/SecretList.canvas.tsx", "/id_rsa.pub"] {
        let res = http_get_raw(started.port, allowed, None).await;
        assert_eq!(res.status, 200, "expected 200 for allowed file {allowed}, got {}", res.status);
    }

    let exit_code = started.close_with_status().await.unwrap();
    assert!(matches!(exit_code, Some(0 | 143)), "SIGTERM shutdown exited cleanly, got: {exit_code:?}");
}
