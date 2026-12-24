// Generates aiden-pi-ai's pinned catalog from the pi-ai release the Rust port is pinned to
// (`PI_AI_VERSION`): copies every `providers/data/*.json` byte for byte into
// rust/crates/aiden-pi-ai/data/providers/, writes rust/crates/aiden-pi-ai/src/catalog_generated.rs
// from `builtinProviders()`, and checks that `PI_DEFAULT_MODEL_PER_PROVIDER` in
// rust/crates/aiden-pi-ai/src/catalog.rs equals main/services/pi-default-models.ts.
//
// Usage: node --import tsx rust/tools/ts-fixtures/providers/pi-catalog.mjs [--check] [--pi-ai-root <checkout>]
// `--pi-ai-root` reads the packages and pi-default-models.ts from another checkout of this
// repository (`pinnedPiRoot`).
// `--check` writes nothing and fails when any generated file differs. Local only; no network.

import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { pinnedPiRoot, repoRoot } from "../lib/preflight.mjs";

const check = process.argv.includes("--check");

const root = pinnedPiRoot();
const piAiRoot = join(root, "node_modules", "@earendil-works", "pi-ai");
const piAiVersion = JSON.parse(readFileSync(join(piAiRoot, "package.json"), "utf8")).version;
const sourceData = join(piAiRoot, "dist", "providers", "data");
const crate = join(repoRoot, "rust", "crates", "aiden-pi-ai");
const targetData = join(crate, "data", "providers");

const { builtinProviders } = await import(pathToFileURL(join(piAiRoot, "dist", "providers", "all.js")).href);
const { PI_DEFAULT_MODEL_PER_PROVIDER } = await import(
  pathToFileURL(join(root, "main", "services", "pi-default-models.ts")).href
);

let failed = 0;
function differs(what) {
  failed += 1;
  console.log(`DIFF ${what}`);
}

// 1. The bundled model documents.
const dataFiles = readdirSync(sourceData).filter((name) => name.endsWith(".json") && !name.startsWith("."));
if (!check) mkdirSync(targetData, { recursive: true });
for (const name of dataFiles) {
  const from = join(sourceData, name);
  const to = join(targetData, name);
  if (check) {
    if (!existsSync(to) || !readFileSync(to).equals(readFileSync(from))) differs(`data/providers/${name}`);
  } else {
    copyFileSync(from, to);
  }
}
if (existsSync(targetData)) {
  for (const name of readdirSync(targetData)) {
    if (!dataFiles.includes(name)) differs(`data/providers/${name} is not in pi-ai ${piAiVersion}`);
  }
}

// 2. catalog_generated.rs.
const rustString = (value) => JSON.stringify(value);
const providers = builtinProviders();
const missingData = providers.filter((provider) => !dataFiles.includes(`${provider.id}.json`));
if (missingData.length > 0) {
  console.error(`pi-ai ${piAiVersion} providers without data: ${missingData.map((p) => p.id).join(", ")}`);
  process.exit(1);
}
const entries = providers.map((provider) => {
  const oauthName = typeof provider.auth?.oauth?.name === "string" ? `Some(${rustString(provider.auth.oauth.name)})` : "None";
  const apiKeyName = typeof provider.auth?.apiKey?.name === "string" ? `Some(${rustString(provider.auth.apiKey.name)})` : "None";
  return [
    "    BuiltinProvider {",
    `        id: ${rustString(provider.id)},`,
    `        name: ${rustString(provider.name)},`,
    `        base_url: ${rustString(provider.baseUrl ?? "")},`,
    `        api_key_login: ${typeof provider.auth?.apiKey?.login === "function"},`,
    `        api_key_name: ${apiKeyName},`,
    `        oauth_login: ${typeof provider.auth?.oauth?.login === "function"},`,
    `        oauth_name: ${oauthName},`,
    `        oauth_refresh: ${typeof provider.auth?.oauth?.refresh === "function"},`,
    "    },",
  ].join("\n");
});
const arms = providers.map(
  (provider) => `        ${rustString(provider.id)} => Some(include_str!("../data/providers/${provider.id}.json")),`,
);
const generated = `//! Generated from the pinned pi-ai ${piAiVersion} provider modules and their bundled model data
//! (\`providers/data/*.json\`, copied byte for byte into \`data/providers/\`). Regenerate with the
//! pi-ai release, never by hand: \`node --import tsx rust/tools/ts-fixtures/providers/pi-catalog.mjs\`.

/// One pinned built-in provider (\`Provider\` without its stream functions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinProvider {
    /// \`id\`.
    pub id: &'static str,
    /// \`name\`.
    pub name: &'static str,
    /// \`baseUrl\`; empty when the provider module has none.
    pub base_url: &'static str,
    /// \`typeof auth.apiKey.login === "function"\`.
    pub api_key_login: bool,
    /// \`auth.apiKey.name\`, when the provider offers API-key auth (the setup method's label).
    pub api_key_name: Option<&'static str>,
    /// \`typeof auth.oauth.login === "function"\`.
    pub oauth_login: bool,
    /// \`auth.oauth.name\`, when the provider offers OAuth.
    pub oauth_name: Option<&'static str>,
    /// \`typeof auth.oauth.refresh === "function"\`.
    pub oauth_refresh: bool,
}

/// Every pinned built-in provider, in the pinned catalog order.
pub static BUILTIN_PROVIDERS: &[BuiltinProvider] = &[
${entries.join("\n")}
];

/// The bundled model document for \`provider\` (\`data/providers/<id>.json\`).
pub fn provider_data(provider: &str) -> Option<&'static str> {
    match provider {
${arms.join("\n")}
        _ => None,
    }
}

/// A pinned built-in provider by id.
pub fn builtin_provider(id: &str) -> Option<&'static BuiltinProvider> {
    BUILTIN_PROVIDERS.iter().find(|provider| provider.id == id)
}

/// \`getBuiltinProviders()\`: the pinned provider ids.
pub fn builtin_provider_ids() -> Vec<&'static str> {
    BUILTIN_PROVIDERS.iter().map(|provider| provider.id).collect()
}
`;
const generatedPath = join(crate, "src", "catalog_generated.rs");
if (check) {
  if (!existsSync(generatedPath) || readFileSync(generatedPath, "utf8") !== generated) differs("src/catalog_generated.rs");
} else {
  writeFileSync(generatedPath, generated);
}

// 3. PI_DEFAULT_MODEL_PER_PROVIDER in catalog.rs (hand-kept next to the functions that use it).
const catalogRs = readFileSync(join(crate, "src", "catalog.rs"), "utf8");
const table = catalogRs.match(/PI_DEFAULT_MODEL_PER_PROVIDER: &\[\(&str, &str\)\] = &\[([\s\S]*?)\];/u);
const rustDefaults = table ? [...table[1].matchAll(/\("([^"]+)", "([^"]+)"\)/gu)].map((m) => [m[1], m[2]]) : [];
if (JSON.stringify(rustDefaults) !== JSON.stringify(Object.entries(PI_DEFAULT_MODEL_PER_PROVIDER))) {
  differs("src/catalog.rs PI_DEFAULT_MODEL_PER_PROVIDER differs from main/services/pi-default-models.ts");
}

if (failed > 0) {
  console.log(`${failed} difference(s)${check ? "; run without --check to regenerate" : ""}`);
  process.exit(1);
}
console.log(`ok   pi-ai ${piAiVersion}: ${providers.length} providers, ${dataFiles.length} data files`);
