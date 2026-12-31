// The Adopt file plan (design mode v2 Phase 5c, S249 as ordered by S347):
// which files a direction's Adopt changes, and every refusal it can give
// before any read, on hand-built walks and real byte buffers.

import assert from "node:assert/strict";
import test from "node:test";
import type { OwnerFile } from "./app-page-files-core.js";
import type { RouteConvention } from "./app-routes-core.js";
import {
  ADOPT_LIMITS,
  adoptedBytes,
  adoptOwners,
  adoptSpecialFilesLost,
} from "./app-adopt-core.js";

type Walk = Parameters<typeof adoptOwners>[0];

/** A walk from `pattern → file` pairs, each in `convention`, with optional layouts. */
function walkOf(
  entries: Record<string, string | string[]>,
  options: {
    convention?: RouteConvention;
    conventions?: Record<string, RouteConvention>;
    layouts?: string[];
    truncated?: boolean;
    configRouter?: boolean;
  } = {},
): NonNullable<Walk> {
  const files = new Map<string, OwnerFile[]>();
  for (const [pattern, owned] of Object.entries(entries)) {
    files.set(
      pattern,
      (Array.isArray(owned) ? owned : [owned]).map((appRelPath) => ({
        appRelPath,
        convention: options.conventions?.[appRelPath] ?? options.convention ?? "tanstack",
      })),
    );
  }
  return {
    files,
    layouts: new Set(options.layouts ?? []),
    truncated: options.truncated ?? false,
    configRouter: options.configRouter ?? false,
  };
}

const directions = (...pairs: [string, number][]) => pairs.map(([path, n]) => ({ path, n }));
const tanstack = (appRelPath: string): OwnerFile => ({ appRelPath, convention: "tanstack" });
const nextApp = (appRelPath: string): OwnerFile => ({ appRelPath, convention: "next-app" });
const bytes = (text: string) => Buffer.from(text, "utf8");

test("TanStack /pricing with pricing-v2.tsx and pricing-v3.tsx gives one owner each, under one convention", () => {
  const walk = walkOf({
    "/pricing": "src/routes/pricing.tsx",
    "/pricing-v2": "src/routes/pricing-v2.tsx",
    "/pricing-v3": "src/routes/pricing-v3.tsx",
  });
  const owners = adoptOwners(walk, {
    originalPath: "/pricing",
    adoptedPath: "/pricing-v3",
    directionPaths: directions(["/pricing-v2", 2], ["/pricing-v3", 3]),
  });
  assert.deepEqual(owners, {
    original: tanstack("src/routes/pricing.tsx"),
    adopted: { path: "/pricing-v3", n: 3, owner: tanstack("src/routes/pricing-v3.tsx") },
    // The adopted direction first, then the others by n: the order the plan trashes them in.
    directions: [
      { path: "/pricing-v3", n: 3, owner: tanstack("src/routes/pricing-v3.tsx") },
      { path: "/pricing-v2", n: 2, owner: tanstack("src/routes/pricing-v2.tsx") },
    ],
  });
});

test("configRouter and truncated walks refuse config-router and truncated, before any owner lookup", () => {
  // No owner for anything: a lookup would say no-file, so these answers come first.
  const input = {
    originalPath: "/pricing",
    adoptedPath: "/pricing-v2",
    directionPaths: directions(["/pricing-v2", 2]),
  };
  assert.deepEqual(adoptOwners(walkOf({}, { configRouter: true }), input), {
    refused: "config-router",
  });
  assert.deepEqual(adoptOwners(walkOf({}, { truncated: true }), input), { refused: "truncated" });
  assert.deepEqual(adoptOwners(walkOf({}, { configRouter: true, truncated: true }), input), {
    refused: "config-router",
  });
  assert.deepEqual(adoptOwners(null, input), { refused: "no-file" }, "no walk at all");
});

test("a direction page with two owner files refuses several-files; one served by a [slug] pattern refuses dynamic; a layout path refuses layout", () => {
  const base = { "/pricing": "src/routes/pricing.tsx", "/pricing-v2": "src/routes/pricing-v2.tsx" };
  const input = (extra: string) => ({
    originalPath: "/pricing",
    adoptedPath: "/pricing-v2",
    directionPaths: directions(["/pricing-v2", 2], [extra, 3]),
  });
  assert.deepEqual(
    adoptOwners(
      walkOf({
        ...base,
        "/pricing-v3": ["src/routes/pricing-v3.tsx", "src/routes/pricing-v3.index.tsx"],
      }),
      input("/pricing-v3"),
    ),
    { refused: "several-files", at: "/pricing-v3" },
  );
  assert.deepEqual(
    adoptOwners(walkOf({ ...base, "/[slug]": "src/routes/$slug.tsx" }), input("/pricing-v3")),
    { refused: "dynamic", at: "/pricing-v3" },
  );
  assert.deepEqual(adoptOwners(walkOf(base, { layouts: ["/pricing-v3"] }), input("/pricing-v3")), {
    refused: "layout",
    at: "/pricing-v3",
  });
  // The original's own lookup refuses the same way.
  assert.deepEqual(
    adoptOwners(walkOf({ "/pricing-v2": "src/routes/pricing-v2.tsx" }, { layouts: ["/pricing"] }), {
      originalPath: "/pricing",
      adoptedPath: "/pricing-v2",
      directionPaths: directions(["/pricing-v2", 2]),
    }),
    { refused: "layout", at: "/pricing" },
  );
});

test("a direction page with no owner refuses no-file, even when the adopted one has an owner", () => {
  const walk = walkOf({
    "/pricing": "src/routes/pricing.tsx",
    "/pricing-v2": "src/routes/pricing-v2.tsx",
  });
  assert.deepEqual(
    adoptOwners(walk, {
      originalPath: "/pricing",
      adoptedPath: "/pricing-v2",
      directionPaths: directions(["/pricing-v2", 2], ["/pricing-v4", 4]),
    }),
    { refused: "no-file", at: "/pricing-v4" },
  );
});

test("Next app/pricing/page.tsx with a direction at pages/pricing-v2.tsx refuses convention", () => {
  const walk = walkOf(
    { "/pricing": "app/pricing/page.tsx", "/pricing-v2": "pages/pricing-v2.tsx" },
    { conventions: { "app/pricing/page.tsx": "next-app", "pages/pricing-v2.tsx": "next-pages" } },
  );
  assert.deepEqual(
    adoptOwners(walk, {
      originalPath: "/pricing",
      adoptedPath: "/pricing-v2",
      directionPaths: directions(["/pricing-v2", 2]),
    }),
    { refused: "convention" },
  );
});

test("a non-adopted direction in another convention doesn't refuse convention; the adopted one does", () => {
  const walk = walkOf(
    {
      "/pricing": "app/pricing/page.tsx",
      "/pricing-v2": "app/pricing-v2/page.tsx",
      "/pricing-v3": "pages/pricing-v3.tsx",
    },
    {
      conventions: {
        "app/pricing/page.tsx": "next-app",
        "app/pricing-v2/page.tsx": "next-app",
        "pages/pricing-v3.tsx": "next-pages",
      },
    },
  );
  const both = directions(["/pricing-v2", 2], ["/pricing-v3", 3]);
  const adoptingV2 = adoptOwners(walk, {
    originalPath: "/pricing",
    adoptedPath: "/pricing-v2",
    directionPaths: both,
  });
  assert.ok(!("refused" in adoptingV2), "v3 is only trashed, so its convention doesn't matter");
  assert.deepEqual(
    adoptingV2.directions.map((direction) => direction.owner),
    [
      nextApp("app/pricing-v2/page.tsx"),
      { appRelPath: "pages/pricing-v3.tsx", convention: "next-pages" },
    ],
  );
  assert.deepEqual(
    adoptOwners(walk, {
      originalPath: "/pricing",
      adoptedPath: "/pricing-v3",
      directionPaths: both,
    }),
    { refused: "convention" },
  );
});

test("two directions, or a direction and the original, resolving to the same file (case-folded on macOS) refuse several-files", () => {
  // One file can't be both rewritten and trashed, or trashed twice.
  const sameAsOriginal = walkOf({
    "/pricing": "src/routes/pricing.tsx",
    "/pricing-v2": "src/routes/pricing.tsx",
  });
  assert.deepEqual(
    adoptOwners(sameAsOriginal, {
      originalPath: "/pricing",
      adoptedPath: "/pricing-v2",
      directionPaths: directions(["/pricing-v2", 2]),
    }),
    { refused: "several-files", at: "/pricing-v2" },
  );
  const twoDirections = walkOf({
    "/pricing": "src/routes/pricing.tsx",
    "/pricing-v2": "src/routes/pricing-v2.tsx",
    "/pricing-v3": "src/routes/pricing-v2.tsx",
  });
  assert.deepEqual(
    adoptOwners(twoDirections, {
      originalPath: "/pricing",
      adoptedPath: "/pricing-v2",
      directionPaths: directions(["/pricing-v2", 2], ["/pricing-v3", 3]),
    }),
    { refused: "several-files", at: "/pricing-v3" },
  );
  // The same page path listed twice is one file twice as well.
  const walk = walkOf({
    "/pricing": "src/routes/pricing.tsx",
    "/pricing-v2": "src/routes/pricing-v2.tsx",
  });
  assert.deepEqual(
    adoptOwners(walk, {
      originalPath: "/pricing",
      adoptedPath: "/pricing-v2",
      directionPaths: directions(["/pricing-v2", 2], ["/pricing-v2", 2]),
    }),
    { refused: "several-files", at: "/pricing-v2" },
  );
});

test("with caseInsensitive true, Pricing-v2.tsx and pricing-v2.tsx collide; with false they don't", () => {
  const walk = walkOf({
    "/pricing": "src/routes/pricing.tsx",
    "/pricing-v2": "src/routes/pricing-v2.tsx",
    "/Pricing-v2": "src/routes/Pricing-v2.tsx",
  });
  const input = {
    originalPath: "/pricing",
    adoptedPath: "/pricing-v2",
    directionPaths: directions(["/pricing-v2", 2], ["/Pricing-v2", 2]),
  };
  assert.deepEqual(adoptOwners(walk, { ...input, caseInsensitive: true }), {
    refused: "several-files",
    at: "/Pricing-v2",
  });
  const sensitive = adoptOwners(walk, { ...input, caseInsensitive: false });
  assert.ok(!("refused" in sensitive));
  assert.deepEqual(
    sensitive.directions.map((direction) => direction.owner.appRelPath),
    ["src/routes/pricing-v2.tsx", "src/routes/Pricing-v2.tsx"],
  );
  // The original collides under case-folding too.
  const original = walkOf({
    "/pricing": "src/routes/pricing.tsx",
    "/pricing-v2": "src/routes/PRICING.tsx",
  });
  const one = {
    originalPath: "/pricing",
    adoptedPath: "/pricing-v2",
    directionPaths: directions(["/pricing-v2", 2]),
  };
  assert.deepEqual(adoptOwners(original, { ...one, caseInsensitive: true }), {
    refused: "several-files",
    at: "/pricing-v2",
  });
  assert.ok(!("refused" in adoptOwners(original, { ...one, caseInsensitive: false })));
});

test("an adopted path outside the set's directions is not-direction, and more than the limit is too-many", () => {
  const walk = walkOf({
    "/pricing": "src/routes/pricing.tsx",
    "/pricing-v2": "src/routes/pricing-v2.tsx",
  });
  assert.deepEqual(
    adoptOwners(walk, {
      originalPath: "/pricing",
      adoptedPath: "/pricing-v3",
      directionPaths: directions(["/pricing-v2", 2]),
    }),
    { refused: "not-direction" },
  );
  assert.deepEqual(
    adoptOwners(walk, { originalPath: "/pricing", adoptedPath: "/pricing-v2", directionPaths: [] }),
    { refused: "not-direction" },
  );
  const many = Array.from({ length: ADOPT_LIMITS.directions + 1 }, (_, index) => ({
    path: `/pricing-v${index + 2}`,
    n: index + 2,
  }));
  assert.deepEqual(
    adoptOwners(walk, {
      originalPath: "/pricing",
      adoptedPath: "/pricing-v2",
      directionPaths: many,
    }),
    { refused: "too-many" },
  );
});

test("adoptedBytes rewrites createFileRoute('/pricing-v2') to createFileRoute('/pricing') and keeps every other byte", () => {
  const head =
    "import { createFileRoute } from '@tanstack/react-router'\n\nexport const Route = createFileRoute(";
  const tail =
    ")({ component: Pricing })\n\nfunction Pricing() {\n  return <h1>Bolder pricing — v2</h1>\n}\n";
  const result = adoptedBytes({
    original: tanstack("src/routes/pricing.tsx"),
    direction: tanstack("src/routes/pricing-v2.tsx"),
    bytes: bytes(`${head}'/pricing-v2'${tail}`),
    text: `${head}'/pricing-v2'${tail}`,
  });
  assert.ok("bytes" in result);
  assert.equal(result.bytes.toString("utf8"), `${head}'/pricing'${tail}`);
  // Double quotes stay double quotes.
  const double = adoptedBytes({
    original: tanstack("src/routes/pricing.tsx"),
    direction: tanstack("src/routes/pricing-v2.tsx"),
    bytes: bytes(`${head}"/pricing-v2"${tail}`),
    text: `${head}"/pricing-v2"${tail}`,
  });
  assert.ok("bytes" in double);
  assert.equal(double.bytes.toString("utf8"), `${head}"/pricing"${tail}`);
});

test("a direction that still says createFileRoute('/pricing') is taken unchanged; one that says '/blog' refuses route-literal", () => {
  const same =
    "export const Route = createFileRoute('/pricing')({ component: P })\nfunction P() { return null }\n";
  const kept = adoptedBytes({
    original: tanstack("src/routes/pricing.tsx"),
    direction: tanstack("src/routes/pricing-v2.tsx"),
    bytes: bytes(same),
    text: same,
  });
  assert.ok("bytes" in kept);
  assert.ok(kept.bytes.equals(bytes(same)));
  const other = same.replace("/pricing", "/blog");
  assert.deepEqual(
    adoptedBytes({
      original: tanstack("src/routes/pricing.tsx"),
      direction: tanstack("src/routes/pricing-v2.tsx"),
      bytes: bytes(other),
      text: other,
    }),
    { refused: "route-literal" },
  );
  // A TanStack owner outside src/routes has no id to rewrite to.
  assert.deepEqual(
    adoptedBytes({
      original: tanstack("routes/pricing.tsx"),
      direction: tanstack("src/routes/pricing-v2.tsx"),
      bytes: bytes(same),
      text: same,
    }),
    { refused: "route-literal" },
  );
});

test("a direction in app/pricing-v2/ importing ./Cards refuses relative-imports; the same import from a flat sibling file is fine", () => {
  const source =
    'import { Cards } from "./Cards";\nexport default function Pricing() { return <Cards />; }\n';
  assert.deepEqual(
    adoptedBytes({
      original: nextApp("app/pricing/page.tsx"),
      direction: nextApp("app/pricing-v2/page.tsx"),
      bytes: bytes(source),
      text: source,
    }),
    { refused: "relative-imports" },
  );
  const flat = adoptedBytes({
    original: { appRelPath: "app/routes/pricing.tsx", convention: "react-router-flat" },
    direction: { appRelPath: "app/routes/pricing-v2.tsx", convention: "react-router-flat" },
    bytes: bytes(source),
    text: source,
  });
  assert.ok("bytes" in flat);
  assert.ok(flat.bytes.equals(bytes(source)), "a non-TanStack file is taken byte for byte");
  // A package import never moves.
  const pkg =
    'import { Cards } from "@/components/Cards";\nexport default function Pricing() { return <Cards />; }\n';
  assert.ok(
    "bytes" in
      adoptedBytes({
        original: nextApp("app/pricing/page.tsx"),
        direction: nextApp("app/pricing-v2/page.tsx"),
        bytes: bytes(pkg),
        text: pkg,
      }),
  );
});

test("a file with no route call is taken as is, even when it doesn't tokenize", () => {
  // JSX text with an apostrophe ends the tokenizer's scan; with no createFileRoute in it there's nothing to rewrite.
  const source = "export default function Pricing() {\n  return <p>Don't pay yet</p>\n}\n";
  const result = adoptedBytes({
    original: tanstack("src/routes/pricing.tsx"),
    direction: tanstack("src/routes/pricing-v2.tsx"),
    bytes: bytes(source),
    text: source,
  });
  assert.ok("bytes" in result);
  assert.ok(result.bytes.equals(bytes(source)));
});

test("adoptSpecialFilesLost: app/pricing-v2/layout.tsx beside the direction is lost; in the original's own folder nothing is; other conventions never", () => {
  const original = nextApp("app/pricing/page.tsx");
  const direction = nextApp("app/pricing-v2/page.tsx");
  assert.equal(adoptSpecialFilesLost(original, direction, ["page.tsx", "layout.tsx"]), true);
  for (const special of ["template.tsx", "loading.jsx", "error.js", "not-found.mdx"]) {
    assert.equal(adoptSpecialFilesLost(original, direction, ["page.tsx", special]), true, special);
  }
  // Only the direction's own folder counts: its siblings are what the caller lists.
  assert.equal(adoptSpecialFilesLost(original, direction, ["page.tsx", "PriceCard.tsx"]), false);
  assert.equal(
    adoptSpecialFilesLost(original, direction, ["page.tsx", "layout.css"]),
    false,
    "not a route file extension",
  );
  // A direction in the original's own folder moves nowhere.
  assert.equal(
    adoptSpecialFilesLost(nextApp("app/pricing/page.tsx"), nextApp("app/pricing/page.tsx"), [
      "page.tsx",
      "layout.tsx",
    ]),
    false,
  );
  // A child folder's own layout still stays behind.
  assert.equal(
    adoptSpecialFilesLost(nextApp("app/page.tsx"), nextApp("app/index-v2/page.tsx"), [
      "page.tsx",
      "layout.tsx",
    ]),
    true,
  );
  assert.equal(
    adoptSpecialFilesLost(
      tanstack("src/routes/pricing.tsx"),
      tanstack("src/routes/pricing-v2/index.tsx"),
      ["index.tsx", "layout.tsx"],
    ),
    false,
  );
  assert.equal(
    adoptSpecialFilesLost(
      { appRelPath: "pages/pricing.tsx", convention: "next-pages" },
      { appRelPath: "pages/pricing-v2/index.tsx", convention: "next-pages" },
      ["layout.tsx"],
    ),
    false,
  );
});
