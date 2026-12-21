import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const distDir = path.join(rootDir, "dist");
const tmpDir = path.join(rootDir, ".tmp");
const serverDir = path.join(tmpDir, "server");
const templatePath = path.join(distDir, "index.html");
const serverEntry = path.join(serverDir, "entry-server.js");

function escapeHtml(str) {
  return String(str)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

const template = await readFile(templatePath, "utf8");
const { render, routePaths } = await import(pathToFileURL(serverEntry).href);

function replaceRequired(html, search, replacement) {
  if (!html.includes(search)) {
    throw new Error(`Prerender template is missing required marker: ${search}`);
  }
  return html.replace(search, replacement);
}

function replaceRequiredRange(html, start, end, replacement) {
  const startIndex = html.indexOf(start);
  const endIndex = startIndex === -1 ? -1 : html.indexOf(end, startIndex + start.length);

  if (startIndex === -1 || endIndex === -1) {
    throw new Error(`Prerender template is missing required marker range: ${start} ... ${end}`);
  }

  return `${html.slice(0, startIndex)}${replacement}${html.slice(endIndex + end.length)}`;
}

function assertPrerendered(html, route, title, description) {
  const checks = [
    [`<title>${title}</title>`, "route title"],
    [`<meta name="description" content="${description}" />`, "route description"],
    ['<main id="main-content"', "server-rendered app body"],
    ['data-prerendered="true"', "hydration marker"],
  ];

  for (const [needle, label] of checks) {
    if (!html.includes(needle)) {
      throw new Error(`Prerender output for ${route} is missing ${label}.`);
    }
  }
}

function applyRoute(templateHtml, route) {
  const rendered = render(route);
  const safeTitle = escapeHtml(rendered.title);
  const safeDescription = escapeHtml(rendered.description);

  const html = replaceRequired(
    replaceRequired(
      replaceRequired(
        replaceRequiredRange(
          replaceRequiredRange(
            templateHtml,
            "<!--app-title-start-->",
            "<!--app-title-end-->",
            `<title>${safeTitle}</title>`,
          ),
          "<!--app-description-start-->",
          "<!--app-description-end-->",
          `<meta name="description" content="${safeDescription}" />`,
        ),
        "<!--app-head-->",
        rendered.head,
      ),
      "<!--app-html-->",
      rendered.html,
    ),
    'data-prerendered="false"',
    'data-prerendered="true"',
  );

  assertPrerendered(html, route, safeTitle, safeDescription);
  return html;
}

for (const route of routePaths) {
  const html = applyRoute(template, route);
  const outputPath =
    route === "/"
      ? path.join(distDir, "index.html")
      : path.join(distDir, route.slice(1), "index.html");
  await mkdir(path.dirname(outputPath), { recursive: true });
  await writeFile(outputPath, html);

  if (route !== "/") {
    await writeFile(path.join(distDir, `${route.slice(1)}.html`), html);
  }
}

await rm(serverDir, { recursive: true, force: true });
