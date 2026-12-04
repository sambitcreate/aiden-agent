import assert from "node:assert/strict";
import test from "node:test";
import { Buffer } from "node:buffer";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import {
  GENERATIVE_UI_VENDOR_SOURCES,
  inlineKatexFonts,
  keepWoff2FontSources,
  vendorDestinationDirectory,
  vendorKatexCss,
  vendorSourcePath,
} from "./vendor-generative-ui-libs.mjs";

test("vendor sources stay inside node_modules and write into resources/generative-ui", () => {
  const root = "/repo";
  assert.equal(
    vendorSourcePath(root, GENERATIVE_UI_VENDOR_SOURCES["chart.umd.min.js"]),
    path.join(root, "node_modules", "chart.js", "dist", "chart.umd.min.js"),
  );
  assert.equal(
    vendorDestinationDirectory(root),
    path.join(root, "resources", "generative-ui"),
  );
  for (const segments of Object.values(GENERATIVE_UI_VENDOR_SOURCES)) {
    const source = vendorSourcePath(root, segments);
    assert.ok(source.startsWith(path.join(root, "node_modules") + path.sep));
    assert.equal(path.extname(source) === ".js" || path.extname(source) === ".css", true);
  }
});

test("KaTeX CSS font URLs are rewritten to data URIs with an allowlisted basename", async () => {
  const css = await inlineKatexFonts(
    '@font-face{src:url(fonts/KaTeX_Main-Regular.woff2) format("woff2")}',
    "/tmp/fonts",
  );
  assert.match(css, /data:font\/woff2;base64,\{\{KaTeX_Main-Regular\.woff2\}\}/u);
  await assert.rejects(
    () => inlineKatexFonts("src:url(fonts/../evil.woff2)", "/tmp/fonts"),
    /Unexpected KaTeX font URL/u,
  );
});

test("the vendored KaTeX stylesheet inlines only each face's woff2 font", async () => {
  const fontsDirectory = await mkdtemp(path.join(os.tmpdir(), "katex-fonts-"));
  try {
    for (const [name, bytes] of [
      ["KaTeX_Main-Regular.woff2", "main-woff2"],
      ["KaTeX_Main-Regular.woff", "main-woff"],
      ["KaTeX_Main-Regular.ttf", "main-ttf"],
      ["KaTeX_Math-Italic.woff2", "math-woff2"],
      ["KaTeX_Math-Italic.woff", "math-woff"],
      ["KaTeX_Math-Italic.ttf", "math-ttf"],
    ]) {
      await writeFile(path.join(fontsDirectory, name), bytes);
    }
    const css = await vendorKatexCss(
      "@font-face{font-family:KaTeX_Main;src:url(fonts/KaTeX_Main-Regular.woff2) format(\"woff2\"),url(fonts/KaTeX_Main-Regular.woff) format(\"woff\"),url(fonts/KaTeX_Main-Regular.ttf) format(\"truetype\")}"
        + ".katex{font:normal 1.21em KaTeX_Main}"
        + "@font-face{font-family:KaTeX_Math;font-style:italic;src:url(fonts/KaTeX_Math-Italic.ttf) format(\"truetype\"),url(fonts/KaTeX_Math-Italic.woff2) format(\"woff2\");font-display:block}",
      fontsDirectory,
    );
    const dataUrls = [...css.matchAll(/url\("data:([^;]+);base64,([^"]*)"\)/gu)].map(([, mime, data]) => [
      mime,
      Buffer.from(data, "base64").toString("utf8"),
    ]);
    assert.deepEqual(dataUrls, [
      ["font/woff2", "main-woff2"],
      ["font/woff2", "math-woff2"],
    ]);
    assert.doesNotMatch(css, /truetype|format\("woff"\)/u);
    assert.match(css, /\.katex\{font:normal 1\.21em KaTeX_Main\}/u);
    assert.match(css, /font-display:block\}$/u);
  } finally {
    await rm(fontsDirectory, { recursive: true, force: true });
  }
});

test("a KaTeX font face without a woff2 source fails the vendor step", () => {
  assert.throws(
    () => keepWoff2FontSources(
      "@font-face{font-family:KaTeX_Size1;src:url(fonts/KaTeX_Size1-Regular.woff) format(\"woff\"),url(fonts/KaTeX_Size1-Regular.ttf) format(\"truetype\")}",
    ),
    /no woff2 source/u,
  );
});
