/* global console, process */
// Generates rust/crates/aiden-icons/src/{lucide,marks}.rs offline (design.md 3.8).
//
// - Lucide: every glyph the renderer imports from "lucide-react" (resolved through the installed
//   lucide-react 0.542.0 export map, aliases included), serialised from its `__iconNode` into a
//   `rune::Icon { name, view: 24.0, body }` with Lucide's default stroke attributes.
// - Marks: the Aiden mark and the memory-card glyph (inline SVG in renderer/components), plus
//   renderer/assets/provider-logos and image-model-logos. Monochrome marks render through a CSS
//   mask in Electron, so their paint becomes `currentColor`; multicolour ones keep their colours.
//
// Reads only installed files; never touches the network. Run from the repo root:
//   node rust/tools/ts-fixtures/design/icons.mjs   (or `cargo xtask parity fixtures design`)

import { readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { designPreflight } from "./lib/design-preflight.mjs";

designPreflight();

const root = process.cwd();
const lucideRoot = path.join(root, "node_modules", "lucide-react");
const lucideEsm = path.join(lucideRoot, "dist", "esm");
const lucideVersion = JSON.parse(
  readFileSync(path.join(lucideRoot, "package.json"), "utf8"),
).version;

// Component name -> icon file stem, from the ESM barrel's re-exports.
const pascalName = (stem) => stem.replace(/(?:^|-)([a-z0-9])/gu, (_, c) => c.toUpperCase());
const exportMap = new Map();
const stemComponents = new Map();
const barrel = readFileSync(path.join(lucideEsm, "lucide-react.js"), "utf8");
for (const match of barrel.matchAll(/export \{([^}]*)\} from '\.\/icons\/([a-z0-9-]+)\.js';/gu)) {
  const stem = match[2];
  const preferred = pascalName(stem);
  for (const alias of match[1].matchAll(/default as (\w+)/gu)) {
    exportMap.set(alias[1], stem);
    if (alias[1] === preferred || !stemComponents.has(stem)) stemComponents.set(stem, alias[1]);
  }
}

function walk(dir, out) {
  for (const entry of readdirSync(dir)) {
    if (entry === "node_modules") continue;
    const full = path.join(dir, entry);
    if (statSync(full).isDirectory()) walk(full, out);
    else if (/\.(tsx?|mts)$/u.test(entry)) out.push(full);
  }
  return out;
}

const used = new Map(); // stem -> Set of component names
let importSites = 0;
for (const file of walk(path.join(root, "renderer"), [])) {
  const source = readFileSync(file, "utf8");
  for (const match of source.matchAll(/import\s*(?:type\s*)?\{([^}]*)\}\s*from\s*["']lucide-react["']/gu)) {
    importSites += 1;
    for (const raw of match[1].split(",")) {
      const spec = raw.trim();
      if (!spec || spec.startsWith("type ")) continue;
      const name = spec.split(/\s+as\s+/u)[0].trim();
      const stem = exportMap.get(name);
      if (!stem) continue; // LucideIcon, LucideProps and other non-icon exports
      if (!used.has(stem)) used.set(stem, new Set());
      used.get(stem).add(name);
    }
  }
  // Menu items also reference Lucide glyphs by kebab-case name (`icon="circle-dashed"`, `icon="alarm-clock-off"`).
  for (const match of source.matchAll(/\bicon=["']([a-z0-9-]+)["']/gu)) {
    const stem = match[1];
    const component = stemComponents.get(stem);
    if (!component) continue;
    if (!used.has(stem)) used.set(stem, new Set());
    used.get(stem).add(component);
  }
}

const escapeAttr = (value) => String(value).replace(/&/gu, "&amp;").replace(/"/gu, "&quot;");
const kebabAttr = (name) => name.replace(/[A-Z]/gu, (c) => `-${c.toLowerCase()}`);

function serialiseNode(node) {
  return node
    .map(([tag, attrs]) => {
      const parts = Object.entries(attrs)
        .filter(([k]) => k !== "key")
        .map(([k, v]) => `${kebabAttr(k)}="${escapeAttr(v)}"`);
      return `<${tag} ${parts.join(" ")}/>`;
    })
    .join("");
}

const LUCIDE_GROUP =
  '<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">';

const constName = (stem) => stem.toUpperCase().replace(/[^A-Z0-9]/gu, "_").replace(/^(\d)/u, "_$1");

function rawString(body) {
  let hashes = "#";
  while (body.includes(`"${hashes}`)) hashes += "#";
  return `r${hashes}"${body}"${hashes}`;
}

const stems = [...used.keys()].sort();
const lucideEntries = [];
for (const stem of stems) {
  const mod = await import(pathToFileURL(path.join(lucideEsm, "icons", `${stem}.js`)).href);
  const body = `${LUCIDE_GROUP}${serialiseNode(mod.__iconNode)}</g>`;
  lucideEntries.push({ stem, body, components: [...used.get(stem)].sort() });
}

const header = (what) =>
  `//! ${what}. Generated; do not edit. Regenerate with \`cargo xtask parity fixtures design\`\n` +
  `//! (rust/tools/ts-fixtures/design/icons.mjs) from the installed lucide-react ${lucideVersion} and renderer sources.\n\n`;

let lucide = header(`The ${lucideEntries.length} Lucide glyphs the renderer imports (${importSites} import sites)`);
lucide += "use rune::Icon;\n\n";
lucide += `/// The lucide-react version these glyphs come from.\npub const LUCIDE_VERSION: &str = "${lucideVersion}";\n\n`;
for (const { stem, body, components } of lucideEntries) {
  lucide += `/// \`${components.join("`, `")}\`.\n`;
  lucide += `pub static ${constName(stem)}: Icon = Icon { name: "${stem}", view: 24.0, body: ${rawString(body)} };\n`;
}
lucide += "\n/// Every glyph by Lucide file name, sorted.\npub static ALL: &[&Icon] = &[\n";
for (const { stem } of lucideEntries) lucide += `    &${constName(stem)},\n`;
lucide += "];\n\n/// React component names (aliases included) to glyph, sorted by name.\n";
lucide += "pub static BY_COMPONENT: &[(&str, &Icon)] = &[\n";
const byComponent = lucideEntries.flatMap(({ stem, components }) => components.map((c) => [c, stem]));
byComponent.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
for (const [component, stem] of byComponent) lucide += `    ("${component}", &${constName(stem)}),\n`;
lucide += "];\n";

// ---- marks ----
function jsxSvgBody(file) {
  const source = readFileSync(path.join(root, file), "utf8");
  const svg = /<svg([\s\S]*?)>([\s\S]*?)<\/svg>/u.exec(source);
  if (!svg) throw new Error(`no <svg> in ${file}`);
  const attrs = {};
  for (const a of svg[1].matchAll(/(\w+)="([^"]*)"/gu)) attrs[a[1]] = a[2];
  const inner = svg[2].replace(/\s*\n\s*/gu, "");
  const paint = ["fill", "stroke", "strokeWidth", "strokeLinecap", "strokeLinejoin", "fillRule"]
    .filter((k) => attrs[k] !== undefined)
    .map((k) => `${kebabAttr(k)}="${attrs[k]}"`)
    .join(" ");
  return { viewBox: attrs.viewBox, body: `<g ${paint}>${inner.replace(/ \/>/gu, "/>")}</g>` };
}

// Rune draws a static SVG subset: inline simple `.class{prop:value}` rules as presentation
// attributes, drop `<style>` (media-query filters are no-ops here), and give a root `<svg>` that
// has only width/height an explicit viewBox.
function inlineClassStyles(svg) {
  const rules = new Map();
  for (const style of svg.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/gu)) {
    for (const rule of style[1].matchAll(/\.([\w-]+)\s*\{([^}]*)\}/gu)) {
      const decls = rule[2]
        .split(";")
        .map((d) => d.split(":").map((x) => x.trim()))
        .filter(([k, v]) => k && v && !k.startsWith("enable-"));
      rules.set(rule[1], decls);
    }
  }
  let out = svg.replace(/<style[^>]*>[\s\S]*?<\/style>/gu, "");
  out = out.replace(/ class="([\w-]+)"/gu, (_, name) =>
    (rules.get(name) ?? []).map(([k, v]) => ` ${k}="${v}"`).join(""),
  );
  return out.replace(/<svg\b([^>]*)>/u, (tag, attrs) => {
    if (/viewBox=/u.test(attrs)) return tag;
    const w = /width="([\d.]+)"/u.exec(attrs)?.[1];
    const h = /height="([\d.]+)"/u.exec(attrs)?.[1];
    return w && h ? `<svg${attrs} viewBox="0 0 ${w} ${h}">` : tag;
  });
}

function cleanSvg(text) {
  return inlineClassStyles(text)
    .replace(/<\?xml[\s\S]*?\?>/gu, "")
    .replace(/<!--[\s\S]*?-->/gu, "")
    .replace(/<(title|desc|metadata)\b[\s\S]*?<\/\1>/gu, "")
    .replace(/\s*\n\s*/gu, " ")
    .trim();
}

function monochrome(svg) {
  return svg
    .replace(/fill="(?!none)[^"]*"/gu, 'fill="currentColor"')
    .replace(/stroke="(?!none)[^"]*"/gu, 'stroke="currentColor"');
}

const providerSource = readFileSync(path.join(root, "renderer/components/provider-icon.tsx"), "utf8");
const multicolorBlock = /MULTICOLOR_PROVIDER_ICON_SLUGS = new Set<ProviderIconSlug>\(\[([\s\S]*?)\]\)/u.exec(providerSource);
const multicolor = new Set([...(multicolorBlock?.[1] ?? "").matchAll(/"([^"]+)"/gu)].map((m) => m[1]));

function logos(dir) {
  return readdirSync(path.join(root, dir))
    .filter((f) => f.endsWith(".svg"))
    .sort()
    .map((f) => {
      const slug = f.slice(0, -4);
      const svg = cleanSvg(readFileSync(path.join(root, dir, f), "utf8"));
      const colored = multicolor.has(slug) && dir.includes("provider-logos");
      return { slug, colored, body: colored ? svg : monochrome(svg) };
    });
}

const aiden = jsxSvgBody("renderer/components/aiden-icon.tsx");
const memory = jsxSvgBody("renderer/components/memory-card-icon.tsx");
const providers = logos("renderer/assets/provider-logos");
const imageModels = logos("renderer/assets/image-model-logos");

let marks = header("The Aiden mark, the memory-card glyph and provider / image-model logos");
marks += "use rune::Icon;\n\n";
marks += "/// `AidenIcon` (renderer/components/aiden-icon.tsx).\n";
marks += `pub static AIDEN: Icon = Icon { name: "aiden", view: 24.0, body: ${rawString(aiden.body)} };\n\n`;
marks += "/// `MemoryCardIcon` (renderer/components/memory-card-icon.tsx), drawn like a Lucide glyph.\n";
marks += `pub static MEMORY_CARD: Icon = Icon { name: "memory-card", view: 24.0, body: ${rawString(memory.body)} };\n\n`;
marks += "/// One logo: its slug, whether it keeps its own colours (`<img>` in Electron) and the glyph.\n";
marks += "#[derive(Debug)]\npub struct Logo {\n    pub slug: &'static str,\n    pub multicolor: bool,\n    pub icon: Icon,\n}\n\n";
const emitLogos = (name, doc, list, prefix) => {
  let out = `/// ${doc}\npub static ${name}: &[Logo] = &[\n`;
  for (const { slug, colored, body } of list) {
    out += `    Logo { slug: "${slug}", multicolor: ${colored}, icon: Icon::svg("${prefix}${slug}", ${rawString(body)}) },\n`;
  }
  return `${out}];\n\n`;
};
marks += emitLogos("PROVIDER_LOGOS", "renderer/assets/provider-logos, sorted by slug.", providers, "provider-");
marks += emitLogos("IMAGE_MODEL_LOGOS", "renderer/assets/image-model-logos, sorted by slug.", imageModels, "image-model-");

const out = path.join(root, "rust/crates/aiden-icons/src");
writeFileSync(path.join(out, "lucide.rs"), lucide);
writeFileSync(path.join(out, "marks.rs"), marks);
console.log(
  `wrote aiden-icons: ${lucideEntries.length} lucide glyphs from ${importSites} import sites, ` +
    `${providers.length} provider logos, ${imageModels.length} image-model logos`,
);
