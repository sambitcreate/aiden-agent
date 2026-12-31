// Behavioral verification of bundled Next.js board runner resources and zero-network shims
// (design mode v2 Phase 6b, S421, S422, m7, m10).

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";

const RUNNER_DIR = fileURLToPath(
  new URL("../../../../resources/design-board-runner/", import.meta.url),
);

test("bundled runner package.json, lockfile, and .npmrc carry exact pins without react and scripts off", async () => {
  const pkg = JSON.parse(await readFile(path.join(RUNNER_DIR, "package.json"), "utf8")) as {
    name?: string;
    private?: boolean;
    type?: string;
    aiden?: { designBoardRunner?: unknown };
    dependencies?: Record<string, string>;
    devDependencies?: Record<string, string>;
  };
  assert.equal(pkg.name, "aiden-design-board-runner");
  assert.equal(pkg.private, true);
  assert.equal(pkg.type, "module");
  assert.equal(pkg.aiden?.designBoardRunner, 1);
  assert.equal(pkg.dependencies?.vite, "8.3.5");
  assert.equal(pkg.dependencies?.["@vitejs/plugin-react"], "6.0.3");
  assert.equal("react" in (pkg.dependencies ?? {}), false);
  assert.equal("react-dom" in (pkg.dependencies ?? {}), false);
  assert.equal("react" in (pkg.devDependencies ?? {}), false);
  assert.equal("react-dom" in (pkg.devDependencies ?? {}), false);

  const lock = JSON.parse(await readFile(path.join(RUNNER_DIR, "package-lock.json"), "utf8")) as {
    name?: string;
    packages?: Record<string, { name?: string; version?: string; engines?: { node?: string } }>;
  };
  assert.equal(lock.name, "aiden-design-board-runner");
  assert.equal(lock.packages?.[""]?.name, "aiden-design-board-runner");
  assert.equal(lock.packages?.["node_modules/vite"]?.version, "8.3.5");
  assert.equal(lock.packages?.["node_modules/@vitejs/plugin-react"]?.version, "6.0.3");
  assert.ok(
    typeof lock.packages?.["node_modules/vite"]?.engines?.node === "string" &&
      lock.packages["node_modules/vite"].engines.node.length > 0,
  );
  assert.equal("node_modules/react" in (lock.packages ?? {}), false);
  assert.equal("node_modules/react-dom" in (lock.packages ?? {}), false);

  const npmrc = await readFile(path.join(RUNNER_DIR, ".npmrc"), "utf8");
  const lines = new Set(npmrc.split(/\r?\n/u).map((l) => l.trim()));
  assert.ok(lines.has("ignore-scripts=true"));
  assert.ok(lines.has("audit=false"));
  assert.ok(lines.has("fund=false"));
});

test("zero-network next/* shims render Link, Image (string + object + fill), Navigation, Router, Head, Script, and Fonts cleanly", async () => {
  const loadShim = async (name: string) =>
    import(pathToFileURL(path.join(RUNNER_DIR, "shims", "next", `${name}.mjs`)).href);

  const linkMod = (await loadShim("link")) as {
    default: React.ComponentType<Record<string, unknown>>;
  };
  const linkHtml = renderToStaticMarkup(
    React.createElement(
      linkMod.default,
      { href: { pathname: "/pricing", query: { plan: "pro" }, hash: "faq" }, prefetch: false },
      "Upgrade",
    ),
  );
  assert.match(linkHtml, /href="\/pricing\?plan=pro#faq"/u);
  assert.doesNotMatch(linkHtml, /prefetch/u);
  assert.match(linkHtml, />Upgrade<\/a>/u);

  const imageMod = (await loadShim("image")) as {
    default: React.ComponentType<Record<string, unknown>>;
    getImageProps(props: Record<string, unknown>): { props: Record<string, unknown> };
  };
  const imgStrHtml = renderToStaticMarkup(
    React.createElement(imageMod.default, {
      src: "/logo.png",
      alt: "Logo",
      width: 20,
      height: 20,
      priority: true,
      unoptimized: true,
      placeholder: "blur",
    }),
  );
  assert.match(imgStrHtml, /src="\/logo\.png"/u);
  assert.match(imgStrHtml, /loading="eager"/u);
  assert.doesNotMatch(imgStrHtml, /unoptimized|priority|placeholder/u);

  const imgObjHtml = renderToStaticMarkup(
    React.createElement(imageMod.default, {
      src: { src: "/hero.png", width: 320, height: 180 },
      alt: "Hero",
    }),
  );
  assert.match(imgObjHtml, /src="\/hero\.png"/u);
  assert.match(imgObjHtml, /width="320"/u);
  assert.match(imgObjHtml, /height="180"/u);

  const imgFillHtml = renderToStaticMarkup(
    React.createElement(imageMod.default, { src: "/bg.png", alt: "BG", fill: true }),
  );
  assert.match(imgFillHtml, /position:absolute/u);
  assert.doesNotMatch(imgFillHtml, /width="|height="/u);
  assert.equal(
    imageMod.getImageProps({ src: { src: "/a.png", width: 10, height: 12 }, alt: "A" }).props.src,
    "/a.png",
  );

  const navMod = (await loadShim("navigation")) as {
    useRouter(): { push(): void };
    usePathname(): string;
    useSearchParams(): URLSearchParams;
    useParams(): Record<string, unknown>;
    useSelectedLayoutSegment(): string | null;
    useSelectedLayoutSegments(): string[];
    redirect(u: string): never;
    notFound(): never;
  };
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

  const routerMod = (await loadShim("router")) as { useRouter(): { route: string } };
  function PagesRouterProbe() {
    const r = routerMod.useRouter();
    return React.createElement("span", null, r.route);
  }
  assert.equal(renderToStaticMarkup(React.createElement(PagesRouterProbe)), "<span>/</span>");

  const headMod = (await loadShim("head")) as {
    default: React.ComponentType<Record<string, unknown>>;
  };
  assert.equal(
    renderToStaticMarkup(
      React.createElement(headMod.default, null, React.createElement("title", null, "X")),
    ),
    "",
  );

  const scriptMod = (await loadShim("script")) as {
    default: React.ComponentType<Record<string, unknown>>;
  };
  assert.equal(
    renderToStaticMarkup(
      React.createElement(scriptMod.default, { src: "https://example.com/a.js" }),
    ),
    "",
  );

  const fontMod = (await loadShim("font")) as {
    __aidenCreateGoogleFont(name: string): (opts?: { variable?: string }) => {
      className: string;
      variable: string;
      style: { fontFamily: string };
    };
    __aidenGoogleFontNamespace: Record<
      string,
      (opts?: { variable?: string }) => {
        className: string;
        variable: string;
        style: { fontFamily: string };
      }
    >;
    localFont(opts?: { variable?: string }): {
      className: string;
      variable: string;
      style: { fontFamily: string };
    };
  };
  const inter = fontMod.__aidenCreateGoogleFont("Plus_Jakarta_Sans")({ variable: "--font-sans" });
  assert.equal(inter.className, "aiden-font-plus-jakarta-sans");
  assert.equal(inter.variable, "--font-sans");
  assert.equal(inter.style.fontFamily, '"Plus Jakarta Sans", system-ui, sans-serif');
  const nsMono = fontMod.__aidenGoogleFontNamespace.Geist_Mono!();
  assert.equal(nsMono.className, "aiden-font-geist-mono");
  assert.equal(nsMono.variable, "--font-geist-mono");
  assert.equal(fontMod.localFont({ variable: "--font-brand" }).variable, "--font-brand");
});
