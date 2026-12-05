import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { isProtectedCredentialPath } from "../../model-file-policy.js";
import {
  loadConfinedTsconfigPaths,
  readConfinedTsconfigChain,
  stripJsonc,
} from "./tsconfig-paths-core.js";

function withTempWorkspace(fn: (workspaceReal: string, outsideReal: string) => void): void {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "aiden-tsconfig-paths-"));
  const workspace = path.join(root, "workspace");
  const outside = path.join(root, "outside");
  fs.mkdirSync(workspace, { recursive: true });
  fs.mkdirSync(outside, { recursive: true });
  try {
    fn(fs.realpathSync(workspace), fs.realpathSync(outside));
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

function makeRefused(workspaceReal: string): (absPath: string) => boolean {
  return (absPath: string) => {
    const rel = path.relative(workspaceReal, absPath).split(path.sep).join("/");
    if (!rel || rel.startsWith("..")) return false;
    return isProtectedCredentialPath(rel, "file");
  };
}

function applyAliases(
  specifier: string,
  aliases: Array<{ find: RegExp; replacement: string }>,
): string | null {
  for (const alias of aliases) {
    if (alias.find.test(specifier)) {
      return specifier.replace(alias.find, alias.replacement);
    }
  }
  return null;
}

test("stripJsonc removes comments and trailing commas while preserving URLs, globs and escaped quotes", () => {
  const raw = `{
    // Line comment about Next.js paths
    "compilerOptions": {
      /* Block comment with // and "quotes" inside */
      "baseUrl": ".",
      "paths": {
        "@/*": ["./src/*",], // trailing comma inside array
        "@docs/*": ["https://example.com/*",],
        "@quote": ["a\\"//b/*c*/",],
      },
    },
  }`;
  const parsed = JSON.parse(stripJsonc(raw)) as {
    compilerOptions: { baseUrl: string; paths: Record<string, string[]> };
  };
  assert.equal(parsed.compilerOptions.baseUrl, ".");
  assert.deepEqual(parsed.compilerOptions.paths["@/*"], ["./src/*"]);
  assert.deepEqual(parsed.compilerOptions.paths["@docs/*"], ["https://example.com/*"]);
  assert.deepEqual(parsed.compilerOptions.paths["@quote"], ['a"//b/*c*/']);
});

test("readConfinedTsconfigChain follows confined relative extends, detects cycles, enforces depth 5, and skips package extends", () => {
  withTempWorkspace((workspaceReal, outsideReal) => {
    const appDir = path.join(workspaceReal, "apps", "web");
    fs.mkdirSync(path.join(appDir, "src"), { recursive: true });

    // Package-style extends is silently skipped while child paths still load.
    fs.writeFileSync(
      path.join(appDir, "tsconfig.json"),
      JSON.stringify({
        extends: "@tsconfig/next/tsconfig.json",
        compilerOptions: { paths: { "@/*": ["./src/*"] } },
      }),
    );
    const pkgExt = readConfinedTsconfigChain(workspaceReal, appDir, makeRefused(workspaceReal));
    assert.deepEqual(pkgExt.paths, { "@/*": ["./src/*"] });
    assert.equal(pkgExt.configFiles.length, 1);

    // Relative extends chain without .json suffix inherits paths and baseUrl.
    fs.writeFileSync(
      path.join(workspaceReal, "tsconfig.base.json"),
      `{
        // Shared monorepo base
        "compilerOptions": {
          "baseUrl": ".",
          "paths": {
            "@ui/*": ["./packages/ui/src/*"],
          },
        },
      }`,
    );
    fs.writeFileSync(
      path.join(appDir, "tsconfig.json"),
      JSON.stringify({ extends: "../../tsconfig.base" }),
    );
    const inherited = readConfinedTsconfigChain(workspaceReal, appDir, makeRefused(workspaceReal));
    assert.equal(inherited.baseUrlDir, workspaceReal);
    assert.deepEqual(inherited.paths, { "@ui/*": ["./packages/ui/src/*"] });
    assert.deepEqual(inherited.configFiles, [
      path.join(appDir, "tsconfig.json"),
      path.join(workspaceReal, "tsconfig.base.json"),
    ]);

    // Cycle detection (a <-> b) terminates cleanly.
    fs.writeFileSync(path.join(appDir, "a.json"), JSON.stringify({ extends: "./b.json" }));
    fs.writeFileSync(
      path.join(appDir, "b.json"),
      JSON.stringify({
        extends: "./a.json",
        compilerOptions: { paths: { "@cyc/*": ["./src/*"] } },
      }),
    );
    fs.writeFileSync(path.join(appDir, "tsconfig.json"), JSON.stringify({ extends: "./a.json" }));
    const cyclic = readConfinedTsconfigChain(workspaceReal, appDir, makeRefused(workspaceReal));
    assert.deepEqual(cyclic.paths, { "@cyc/*": ["./src/*"] });
    assert.equal(cyclic.configFiles.length, 3);

    // Depth > 5 stops following deeper extends.
    for (let i = 1; i <= 7; i += 1) {
      const next = i < 7 ? `./d${i + 1}.json` : undefined;
      fs.writeFileSync(
        path.join(appDir, `d${i}.json`),
        JSON.stringify({
          ...(next ? { extends: next } : {}),
          ...(i === 7 ? { compilerOptions: { paths: { "@too-deep/*": ["./src/*"] } } } : {}),
        }),
      );
    }
    fs.writeFileSync(path.join(appDir, "tsconfig.json"), JSON.stringify({ extends: "./d1.json" }));
    const deep = readConfinedTsconfigChain(workspaceReal, appDir, makeRefused(workspaceReal));
    assert.deepEqual(deep.paths, {});
    assert.equal(deep.configFiles.length, 6); // entry (depth 0) + d1..d5 (depth 1..5)

    // Symlinked tsconfig.json pointing outside workspace is refused.
    fs.writeFileSync(
      path.join(outsideReal, "hostile.json"),
      JSON.stringify({ compilerOptions: { paths: { "@/*": ["./src/*"] } } }),
    );
    fs.unlinkSync(path.join(appDir, "tsconfig.json"));
    fs.symlinkSync(path.join(outsideReal, "hostile.json"), path.join(appDir, "tsconfig.json"));
    const symlinked = readConfinedTsconfigChain(workspaceReal, appDir, makeRefused(workspaceReal));
    assert.deepEqual(symlinked.configFiles, []);
    assert.deepEqual(symlinked.paths, {});
  });
});

test("loadConfinedTsconfigPaths confines targets, drops escapes/symlinks/credentials, and sorts longest-prefix-first", () => {
  withTempWorkspace((workspaceReal, outsideReal) => {
    const appDir = path.join(workspaceReal, "apps", "web");
    const uiSrc = path.join(workspaceReal, "packages", "ui", "src");
    fs.mkdirSync(path.join(appDir, "src", "components"), { recursive: true });
    fs.mkdirSync(uiSrc, { recursive: true });
    fs.writeFileSync(path.join(appDir, ".env"), "SECRET=1\n");
    fs.writeFileSync(path.join(outsideReal, "secret.ts"), "export const x = 1;\n");
    fs.symlinkSync(outsideReal, path.join(appDir, "src", "linked-out"));

    fs.writeFileSync(
      path.join(appDir, "jsconfig.json"),
      `{
        // Next.js JS app with JSONC comments
        "compilerOptions": {
          "paths": {
            "@/*": ["./src/*"],
            "@/components/*": ["./src/components/*"],
            "@ui/*": ["../../packages/ui/src/*"],
            "$lib/*": ["./src/lib/*"],
            "@config": ["./src/config.ts"],
            "@escape/*": ["../../../outside/*"],
            "@abs/*": ["/etc/*"],
            "@sym/*": ["./src/linked-out/*"],
            "@cred": ["./.env"],
            "*": ["./src/*", "./node_modules/*"],
            "*.ts": ["./src/*.ts"],
            "react": ["./src/fake-react.ts"],
            "next/*": ["./src/fake-next/*"],
          },
        },
      }`,
    );

    const res = loadConfinedTsconfigPaths(workspaceReal, appDir, makeRefused(workspaceReal));
    assert.deepEqual(res.dropped.sort(), [
      "*",
      "*.ts",
      "@abs/*",
      "@cred",
      "@escape/*",
      "@sym/*",
      "next/*",
      "react",
    ]);
    assert.equal(applyAliases("react", res.aliases), null);
    assert.equal(applyAliases("next/link", res.aliases), null);
    assert.equal(applyAliases("/@vite/client", res.aliases), null);

    // Longest-prefix wins: @/components/* matches before @/*.
    assert.equal(
      applyAliases("@/components/Button", res.aliases),
      path.join(appDir, "src", "components", "Button"),
    );
    assert.equal(
      applyAliases("@/utils/format", res.aliases),
      path.join(appDir, "src", "utils", "format"),
    );
    assert.equal(applyAliases("@ui/Card", res.aliases), path.join(uiSrc, "Card"));
    assert.equal(applyAliases("$lib/copy", res.aliases), path.join(appDir, "src", "lib", "copy"));
    assert.equal(applyAliases("@config", res.aliases), path.join(appDir, "src", "config.ts"));
    assert.equal(applyAliases("@config/sub", res.aliases), null);
    assert.equal(applyAliases("@escape/secret", res.aliases), null);
    assert.equal(applyAliases("@sym/secret", res.aliases), null);
  });
});

function fastestStrip(text: string): number {
  let best = Infinity;
  for (let run = 0; run < 5; run += 1) {
    const started = performance.now();
    stripJsonc(text);
    best = Math.min(best, performance.now() - started);
  }
  return best;
}

function growthStrip(make: (size: number) => string): number {
  const small = make(1_024);
  const large = make(65_536);
  stripJsonc(small);
  stripJsonc(large);
  return fastestStrip(large) / Math.max(fastestStrip(small), 0.05);
}

test("stripJsonc scales linearly on 64 KiB adversarial comment and trailing-comma inputs", () => {
  const LINEAR = 1_000;
  const shapes: Array<{ name: string; make: (size: number) => string }> = [
    {
      name: "repeated slashes and stars inside strings",
      make: (size) => `{"a":"${"/*//".repeat(Math.ceil(size / 4)).slice(0, size)}"}`,
    },
    {
      name: "long whitespace before closing brace after comma",
      make: (size) => `{"a": 1,${" ".repeat(size)}}`,
    },
    {
      name: "many block comments",
      make: (size) => `{${"/*x*/".repeat(Math.ceil(size / 5)).slice(0, size)}"a":1}`,
    },
    {
      name: "unterminated block comment",
      make: (size) => `{"a":1}/*${"*".repeat(size)}`,
    },
  ];
  for (const shape of shapes) {
    const ratio = growthStrip(shape.make);
    assert.ok(ratio < LINEAR, `${shape.name}: 64× the input took ${ratio.toFixed(1)}× as long`);
  }
});
