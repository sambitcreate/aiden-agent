//! port-of: main/services/design-canvas/components/design-board-runner-resources.test.ts

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_design_canvas::components::board_runtime_install::read_bundled_runner_spec;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn runner_dir() -> PathBuf {
    repo_root().join("resources").join("design-board-runner")
}

/// ts: bundled runner package.json, lockfile, and .npmrc carry exact pins without react and scripts off
#[test]
fn bundled_runner_package_json_lockfile_and_npmrc_carry_exact_pins_without_react_and_scripts_off() {
    let dir = runner_dir();
    let spec = read_bundled_runner_spec(&dir).unwrap();
    assert_eq!(spec.vite_version, "8.3.5");
    assert_eq!(spec.plugin_react_version, "6.0.3");

    let pkg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("package.json")).unwrap()).unwrap();
    assert_eq!(pkg["name"], "aiden-design-board-runner");
    assert_eq!(pkg["private"], true);
    assert_eq!(pkg["type"], "module");
    assert_eq!(pkg["aiden"]["designBoardRunner"], 1);
    assert_eq!(pkg["dependencies"]["vite"], "8.3.5");
    assert_eq!(pkg["dependencies"]["@vitejs/plugin-react"], "6.0.3");
    assert!(pkg["dependencies"].get("react").is_none());
    assert!(pkg["dependencies"].get("react-dom").is_none());
    assert!(pkg.get("devDependencies").and_then(|d| d.get("react")).is_none());
    assert!(pkg.get("devDependencies").and_then(|d| d.get("react-dom")).is_none());

    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("package-lock.json")).unwrap()).unwrap();
    assert_eq!(lock["name"], "aiden-design-board-runner");
    assert_eq!(lock["packages"][""]["name"], "aiden-design-board-runner");
    assert_eq!(lock["packages"]["node_modules/vite"]["version"], "8.3.5");
    assert_eq!(lock["packages"]["node_modules/@vitejs/plugin-react"]["version"], "6.0.3");
    let engines_node = lock["packages"]["node_modules/vite"]["engines"]["node"].as_str().unwrap_or("");
    assert!(!engines_node.is_empty());
    assert!(lock["packages"].get("node_modules/react").is_none());
    assert!(lock["packages"].get("node_modules/react-dom").is_none());

    let npmrc = std::fs::read_to_string(dir.join(".npmrc")).unwrap();
    let lines: HashSet<&str> = npmrc.lines().map(str::trim).collect();
    assert!(lines.contains("ignore-scripts=true"));
    assert!(lines.contains("audit=false"));
    assert!(lines.contains("fund=false"));
}

/// ts: zero-network next/* shims render Link, Image (string + object + fill), Navigation, Router, Head, Script, and Fonts cleanly
#[test]
fn zero_network_next_shims_render_all_components_and_fonts_cleanly() {
    let dir = runner_dir();
    let script = r#"
import assert from "node:assert/strict";
import path from "node:path";
import { pathToFileURL } from "node:url";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";

const runnerDir = process.env.AIDEN_TEST_RUNNER_DIR;
const loadShim = async (name) => import(pathToFileURL(path.join(runnerDir, "shims", "next", `${name}.mjs`)).href);

const linkMod = await loadShim("link");
const linkHtml = renderToStaticMarkup(
  React.createElement(linkMod.default, { href: { pathname: "/pricing", query: { plan: "pro" }, hash: "faq" }, prefetch: false }, "Upgrade"),
);
assert.match(linkHtml, /href="\/pricing\?plan=pro#faq"/u);
assert.doesNotMatch(linkHtml, /prefetch/u);
assert.match(linkHtml, />Upgrade<\/a>/u);

const imageMod = await loadShim("image");
const imgStrHtml = renderToStaticMarkup(
  React.createElement(imageMod.default, { src: "/logo.png", alt: "Logo", width: 20, height: 20, priority: true, unoptimized: true, placeholder: "blur" }),
);
assert.match(imgStrHtml, /src="\/logo\.png"/u);
assert.match(imgStrHtml, /loading="eager"/u);
assert.doesNotMatch(imgStrHtml, /unoptimized|priority|placeholder/u);

const imgObjHtml = renderToStaticMarkup(
  React.createElement(imageMod.default, { src: { src: "/hero.png", width: 320, height: 180 }, alt: "Hero" }),
);
assert.match(imgObjHtml, /src="\/hero\.png"/u);
assert.match(imgObjHtml, /width="320"/u);
assert.match(imgObjHtml, /height="180"/u);

const imgFillHtml = renderToStaticMarkup(
  React.createElement(imageMod.default, { src: "/bg.png", alt: "BG", fill: true }),
);
assert.match(imgFillHtml, /position:absolute/u);
assert.doesNotMatch(imgFillHtml, /width="|height="/u);
assert.equal(imageMod.getImageProps({ src: { src: "/a.png", width: 10, height: 12 }, alt: "A" }).props.src, "/a.png");

const navMod = await loadShim("navigation");
function NavProbe() {
  const r = navMod.useRouter();
  const p = navMod.usePathname();
  const sp = navMod.useSearchParams();
  const params = navMod.useParams();
  const seg = navMod.useSelectedLayoutSegment();
  const segs = navMod.useSelectedLayoutSegments();
  return React.createElement("div", {
    "data-ok":
      typeof r.push === "function" &&
      p === "/" &&
      sp.toString() === "" &&
      Object.keys(params).length === 0 &&
      seg === null &&
      segs.length === 0
        ? "1"
        : "0",
  });
}
assert.match(renderToStaticMarkup(React.createElement(NavProbe)), /data-ok="1"/u);
assert.throws(() => navMod.redirect("/login"), /component cards/u);
assert.throws(() => navMod.notFound(), /component cards/u);

const routerMod = await loadShim("router");
function PagesRouterProbe() {
  const r = routerMod.useRouter();
  return React.createElement("span", null, r.route);
}
assert.equal(renderToStaticMarkup(React.createElement(PagesRouterProbe)), "<span>/</span>");

const headMod = await loadShim("head");
assert.equal(renderToStaticMarkup(React.createElement(headMod.default, null, React.createElement("title", null, "X"))), "");

const scriptMod = await loadShim("script");
assert.equal(renderToStaticMarkup(React.createElement(scriptMod.default, { src: "https://example.com/a.js" })), "");

const fontMod = await loadShim("font");
const inter = fontMod.__aidenCreateGoogleFont("Plus_Jakarta_Sans")({ variable: "--font-sans" });
assert.equal(inter.className, "aiden-font-plus-jakarta-sans");
assert.equal(inter.variable, "--font-sans");
assert.equal(inter.style.fontFamily, '"Plus Jakarta Sans", system-ui, sans-serif');
const nsMono = fontMod.__aidenGoogleFontNamespace.Geist_Mono();
assert.equal(nsMono.className, "aiden-font-geist-mono");
assert.equal(nsMono.variable, "--font-geist-mono");
assert.equal(fontMod.localFont({ variable: "--font-brand" }).variable, "--font-brand");
console.log("SHIMS_OK");
"#;

    let output = Command::new("node")
        .args(["--input-type=module", "-e", script])
        .current_dir(repo_root())
        .env("AIDEN_TEST_RUNNER_DIR", &dir)
        .output()
        .expect("node executable must run");

    assert!(
        output.status.success(),
        "next/* shim check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("SHIMS_OK"));
}
