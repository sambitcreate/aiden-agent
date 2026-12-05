import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const modulePath = fileURLToPath(import.meta.url);
export const repositoryRoot = path.resolve(path.dirname(modulePath), "..");

export const GENERATIVE_UI_VENDOR_SOURCES = Object.freeze({
  "chart.umd.min.js": ["chart.js", "dist", "chart.umd.min.js"],
  "plotly.min.js": ["plotly.js-dist-min", "plotly.min.js"],
  "katex.min.js": ["katex", "dist", "katex.min.js"],
  "katex.min.css": ["katex", "dist", "katex.min.css"],
});

const FONT_BASENAME = /^KaTeX_[A-Za-z0-9._-]+\.(woff2|woff|ttf)$/u;

export function vendorSourcePath(root, segments) {
  return path.join(root, "node_modules", ...segments);
}

export function vendorDestinationDirectory(root = repositoryRoot) {
  return path.join(root, "resources", "generative-ui");
}

function mimeForFont(filename) {
  if (filename.endsWith(".woff2")) return "font/woff2";
  if (filename.endsWith(".woff")) return "font/woff";
  return "font/ttf";
}

const FONT_FACE_RULE = /@font-face\s*\{([^}]*)\}/gu;
const FONT_SOURCE_ENTRY = /url\(([^)]*)\)(?:\s*format\(\s*(['"]?)([^)'"]*)\2\s*\))?/gu;

function isWoff2Source(rawUrl, format) {
  if (format) return format === "woff2";
  const cleaned =
    rawUrl
      .replace(/^['"]|['"]$/gu, "")
      .split("?")[0]
      ?.split("#")[0] ?? "";
  return cleaned.endsWith(".woff2");
}

/**
 * KaTeX lists each font as woff2, woff and ttf. Every surface that loads the
 * vendored stylesheet (Electron's artifact iframes, the standalone HTML
 * export, the CLI's headless-Chromium stills and the phone web views) reads
 * woff2, so inlining the fallbacks would only triple the file. Throws when a
 * font face has no woff2 source, rather than shipping a face that cannot load.
 */
export function keepWoff2FontSources(css) {
  return css.replace(FONT_FACE_RULE, (rule, body) => {
    const src = /(^|;)(\s*src\s*:)([^;]*)/u.exec(body);
    if (!src) throw new Error(`KaTeX @font-face has no src: ${rule}`);
    const kept = [...src[3].matchAll(FONT_SOURCE_ENTRY)]
      .filter((entry) => isWoff2Source(entry[1] ?? "", entry[3]))
      .map((entry) => entry[0]);
    if (kept.length === 0) throw new Error(`KaTeX @font-face has no woff2 source: ${rule}`);
    const start = src.index + src[1].length;
    const nextBody = `${body.slice(0, start)}${src[2]}${kept.join(",")}${body.slice(start + src[2].length + src[3].length)}`;
    return `${rule.slice(0, rule.length - body.length - 1)}${nextBody}}`;
  });
}

export async function inlineKatexFonts(css, fontsDirectory) {
  return css.replace(/url\((['"]?)([^)'"]+)\1\)/gu, (match, _quote, rawUrl) => {
    const cleaned = rawUrl.split("?")[0]?.split("#")[0] ?? "";
    if (cleaned.startsWith("data:")) return match;
    const basename = path.basename(cleaned);
    if (!FONT_BASENAME.test(basename)) {
      throw new Error(`Unexpected KaTeX font URL: ${rawUrl}`);
    }
    const fontPath = path.join(fontsDirectory, basename);
    if (path.basename(fontPath) !== basename) {
      throw new Error(`Rejected KaTeX font path: ${rawUrl}`);
    }
    return `url("data:${mimeForFont(basename)};base64,{{${basename}}}")`;
  });
}

async function replaceFontPlaceholders(css, fontsDirectory) {
  const names = [...css.matchAll(/\{\{([^}]+)\}\}/gu)].map((entry) => entry[1]);
  let result = css;
  for (const name of new Set(names)) {
    if (!name || !FONT_BASENAME.test(name)) {
      throw new Error(`Unexpected KaTeX font placeholder: ${name ?? ""}`);
    }
    const bytes = await readFile(path.join(fontsDirectory, name));
    result = result.replaceAll(`{{${name}}}`, bytes.toString("base64"));
  }
  return result;
}

/** The vendored KaTeX stylesheet: woff2 sources only, each inlined as a data URL. */
export async function vendorKatexCss(css, fontsDirectory) {
  const rewritten = await inlineKatexFonts(keepWoff2FontSources(css), fontsDirectory);
  return replaceFontPlaceholders(rewritten, fontsDirectory);
}

export async function vendorGenerativeUiLibraries(root = repositoryRoot) {
  const destination = vendorDestinationDirectory(root);
  await mkdir(destination, { recursive: true });
  for (const [filename, segments] of Object.entries(GENERATIVE_UI_VENDOR_SOURCES)) {
    const source = vendorSourcePath(root, segments);
    if (!source.startsWith(path.join(root, "node_modules") + path.sep)) {
      throw new Error(`Refusing to vendor from outside node_modules: ${source}`);
    }
    let contents = await readFile(source);
    if (filename === "katex.min.css") {
      const fontsDirectory = path.join(root, "node_modules", "katex", "dist", "fonts");
      contents = Buffer.from(
        await vendorKatexCss(contents.toString("utf8"), fontsDirectory),
        "utf8",
      );
    }
    await writeFile(path.join(destination, filename), contents, { mode: 0o644 });
  }
  return destination;
}

const invokedDirectly = process.argv[1] && path.resolve(process.argv[1]) === modulePath;
if (invokedDirectly) {
  await vendorGenerativeUiLibraries();
}
