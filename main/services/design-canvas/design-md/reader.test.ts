import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, rename, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { runDesignMdWorker } from "./lint-client.js";
import type { LocatedDesignMd } from "./locate.js";
import {
  DESIGN_MD_MAX_BYTES,
  DesignMdReader,
  withAidenFindings,
  type DesignMdState,
} from "./reader.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const fixture = (name: string) => readFile(path.join(here, "fixtures", name), "utf8");
const at = (relative: string): LocatedDesignMd => ({ path: relative, source: "workspace" });
const pathological = () => "*a_".repeat(Math.floor(DESIGN_MD_MAX_BYTES / 3));

async function withWorkspace(run: (ws: string) => Promise<void>): Promise<void> {
  const ws = await mkdtemp(path.join(tmpdir(), "aiden-design-md-reader-"));
  try {
    await run(ws);
  } finally {
    await rm(ws, { recursive: true, force: true });
  }
}

/** A reader on the real worker that counts how many lints it starts. */
function countingReader(options: { report?: (event: string, props: unknown) => void } = {}) {
  const counter = { runs: 0 };
  const reader = new DesignMdReader({
    run: ((request, runOptions) => {
      counter.runs++;
      return runDesignMdWorker(request, runOptions);
    }) as typeof runDesignMdWorker,
    report: options.report,
  });
  return { reader, counter };
}

function ok(state: DesignMdState): Extract<DesignMdState, { status: "ok" }> {
  assert.equal(state.status, "ok", JSON.stringify(state));
  return state as Extract<DesignMdState, { status: "ok" }>;
}

test("a valid file reads as ok with counts, sections, omitted and tokens", async () => {
  await withWorkspace(async (ws) => {
    // 0.4.0 accepts only token groups under omitted.
    const content = (await fixture("valid.md"))
      .replace("spacing:\n  sm: 8px\n  md: 16px\n", "")
      .replace(
        "---\n\n## Overview",
        "omitted:\n  - section: spacing\n    reason: Not designed yet.\n---\n\n## Overview",
      );
    await writeFile(path.join(ws, "DESIGN.md"), content);
    const state = ok(await countingReader().reader.read(ws, at("DESIGN.md")));
    assert.equal(state.path, "DESIGN.md");
    assert.deepEqual(state.summary, { errors: 0, warnings: 0, infos: state.summary.infos });
    assert.ok(state.summary.infos >= 1);
    assert.equal(state.sections[0], "Overview");
    assert.deepEqual(state.omitted, [{ section: "spacing", reason: "Not designed yet." }]);
    assert.deepEqual(
      state.tokens.find((token) => token.path === "colors.primary"),
      { path: "colors.primary", kind: "color", value: "#1a1c1e" },
    );
    assert.match(
      state.tokens.find((token) => token.path === "typography.body")!.value,
      /fontFamily: Inter/,
    );
    assert.equal(state.truncated, false);
    assert.match(state.hash, /^[0-9a-f]{64}$/);
  });
});

test("a duplicate section adds one aiden/duplicate-section warning, folding aliases", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), await fixture("duplicate-section.md"));
    const state = ok(await countingReader().reader.read(ws, at("DESIGN.md")));
    const duplicates = state.findings.filter(
      (finding) => finding.rule === "aiden/duplicate-section",
    );
    assert.deepEqual(duplicates, [
      {
        severity: "warning",
        rule: "aiden/duplicate-section",
        path: "sections",
        message: 'Section "Overview" appears 2 times.',
      },
    ]);
    assert.equal(
      state.summary.warnings,
      state.findings.filter((finding) => finding.severity === "warning").length,
    );
  });
});

test("an unresolved token reference adds aiden/unresolved-ref, and the token isn't listed", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), await fixture("broken-ref.md"));
    const state = ok(await countingReader().reader.read(ws, at("DESIGN.md")));
    assert.deepEqual(
      state.findings.filter((finding) => finding.rule === "aiden/unresolved-ref"),
      [
        {
          severity: "warning",
          rule: "aiden/unresolved-ref",
          path: "colors.ghost",
          message:
            "colors.ghost refers to {colors.nope}, which doesn't resolve, so the token is left out.",
        },
      ],
    );
    assert.equal(state.summary.errors, 1);
    assert.equal(state.summary.warnings, 1);
    assert.ok(!state.tokens.some((token) => token.path === "colors.ghost"));
  });
});

test("withAidenFindings adds to the counts without touching the library's findings", () => {
  const result = withAidenFindings({
    summary: { errors: 0, warnings: 0, infos: 0 },
    findings: [],
    sections: ["Colors", "Layout & Spacing", "Layout", "Colors", "Colors"],
    omitted: [],
    symbols: [
      ["colors.a", { unresolved: "{colors.b}" }],
      ["colors.c", { kind: "color", text: "#000000" }],
    ],
    components: [],
    tailwindConfig: null,
  });
  assert.deepEqual(result.summary, { errors: 0, warnings: 3, infos: 0 });
  assert.deepEqual(
    result.findings.map((finding) => finding.message),
    [
      'Section "Colors" appears 3 times.',
      'Section "Layout" appears 2 times.',
      "colors.a refers to {colors.b}, which doesn't resolve, so the token is left out.",
    ],
  );
});

test("a file over 64 KiB is too-large and no worker runs; exactly 64 KiB is linted", async () => {
  await withWorkspace(async (ws) => {
    const { reader, counter } = countingReader();
    const valid = await fixture("valid.md");
    const exact = valid + "\n" + "x".repeat(DESIGN_MD_MAX_BYTES - Buffer.byteLength(valid) - 1);
    assert.equal(Buffer.byteLength(exact), DESIGN_MD_MAX_BYTES);
    await writeFile(path.join(ws, "DESIGN.md"), exact + "x");
    assert.deepEqual(await reader.read(ws, at("DESIGN.md")), {
      status: "too-large",
      path: "DESIGN.md",
      source: "workspace",
      size: DESIGN_MD_MAX_BYTES + 1,
    });
    assert.equal(counter.runs, 0);
    await writeFile(path.join(ws, "DESIGN.md"), exact);
    ok(await reader.read(ws, at("DESIGN.md")));
    assert.equal(counter.runs, 1);
  });
});

test(
  "a vanished file, a FIFO or a folder reads as unreadable without hanging",
  { timeout: 10_000 },
  async () => {
    await withWorkspace(async (ws) => {
      const { reader, counter } = countingReader();
      assert.equal((await reader.read(ws, at("DESIGN.md"))).status, "unreadable");
      execFileSync("mkfifo", [path.join(ws, "DESIGN.md")]);
      assert.equal((await reader.read(ws, at("DESIGN.md"))).status, "unreadable");
      await rm(path.join(ws, "DESIGN.md"));
      await mkdir(path.join(ws, "DESIGN.md"));
      assert.equal((await reader.read(ws, at("DESIGN.md"))).status, "unreadable");
      assert.equal(counter.runs, 0);
    });
  },
);

test("a DESIGN.md that resolves to a credential file is unreadable and never linted", async () => {
  await withWorkspace(async (ws) => {
    const { reader, counter } = countingReader();
    await writeFile(path.join(ws, ".env"), "---\nname: SECRET_TOKEN=abc\n---\n\n## Overview\n");
    await symlink(".env", path.join(ws, "DESIGN.md"));
    await mkdir(path.join(ws, "keys"));
    await writeFile(path.join(ws, "keys", "id_rsa"), "SECRET_KEY\n");
    await symlink(path.join("keys", "id_rsa"), path.join(ws, "keys.md"));
    for (const relative of ["DESIGN.md", "keys.md"]) {
      const state = await reader.read(ws, at(relative));
      assert.deepEqual(
        state,
        { status: "unreadable", path: relative, source: "workspace" },
        relative,
      );
      assert.equal(
        (await reader.export(ws, at(relative), "css-vars")).status,
        "unreadable",
        relative,
      );
    }
    assert.equal(counter.runs, 0);
  });
});

test("a folder swapped for a link out of the workspace mid-read fails closed as unreadable", async () => {
  await withWorkspace(async (base) => {
    const ws = path.join(base, "ws");
    await mkdir(path.join(ws, "a"), { recursive: true });
    await mkdir(path.join(base, "out", "a"), { recursive: true });
    await writeFile(path.join(ws, "a", "DESIGN.md"), await fixture("valid.md"));
    await writeFile(
      path.join(base, "out", "a", "DESIGN.md"),
      "---\nname: SECRET\n---\n\n## Overview\n",
    );
    let runs = 0;
    const reader = new DesignMdReader({
      run: ((request, options) => {
        runs++;
        return runDesignMdWorker(request, options);
      }) as typeof runDesignMdWorker,
      beforeRead: async () => {
        await rename(path.join(ws, "a"), path.join(ws, "a-old"));
        await symlink(path.join(base, "out", "a"), path.join(ws, "a"));
      },
    });
    const state = await reader.read(ws, at("a/DESIGN.md"));
    assert.deepEqual(state, { status: "unreadable", path: "a/DESIGN.md", source: "workspace" });
    assert.equal(runs, 0);
  });
});

test("missing and invalid lookups pass through as states", async () => {
  await withWorkspace(async (ws) => {
    const { reader } = countingReader();
    assert.deepEqual(await reader.read(ws, { missing: true, searched: ["web", "."] }), {
      status: "missing",
      searched: ["web", "."],
    });
    assert.deepEqual(await reader.read(ws, { invalid: "outside-workspace" }), {
      status: "invalid",
      reason: "outside-workspace",
    });
  });
});

test("a pathological file is timed-out, and the second read doesn't start a worker", async () => {
  await withWorkspace(async (ws) => {
    const { reader, counter } = countingReader();
    await writeFile(path.join(ws, "DESIGN.md"), pathological());
    const first = await reader.read(ws, at("DESIGN.md"));
    assert.equal(first.status, "timed-out");
    assert.deepEqual(await reader.read(ws, at("DESIGN.md")), first);
    assert.equal(counter.runs, 1);
  });
});

test("a lint that throws gives lint-failed with fixed words, and no thrown text reaches the state or the log", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), await fixture("valid.md"));
    const logs: string[] = [];
    const reader = new DesignMdReader({
      run: ((request, options) =>
        runDesignMdWorker(request, {
          ...options,
          workerUrl: pathToFileURL(path.join(here, "test-support", "throws-on-lint.mjs")),
        })) as typeof runDesignMdWorker,
      log: (message) => logs.push(message),
    });
    const state = await reader.read(ws, at("DESIGN.md"));
    assert.equal(state.status, "lint-failed");
    assert.ok(!JSON.stringify(state).includes("SECRET"));
    assert.ok(logs.length >= 1);
    assert.ok(!logs.join("\n").includes("SECRET"));

    const faked = new DesignMdReader({
      run: (async () => ({
        ok: false,
        status: "lint-failed",
      })) as unknown as typeof runDesignMdWorker,
    });
    assert.equal((await faked.read(ws, at("DESIGN.md"))).status, "lint-failed");
  });
});

test("an unchanged file is linted once; an edit is linted again", async () => {
  await withWorkspace(async (ws) => {
    const { reader, counter } = countingReader();
    const valid = await fixture("valid.md");
    await writeFile(path.join(ws, "DESIGN.md"), valid);
    await reader.read(ws, at("DESIGN.md"));
    await reader.read(ws, at("DESIGN.md"));
    assert.equal(counter.runs, 1);
    await writeFile(path.join(ws, "DESIGN.md"), valid + "\nMore prose.\n");
    await reader.read(ws, at("DESIGN.md"));
    assert.equal(counter.runs, 2);
  });
});

test("the cache keeps 16 files", async () => {
  await withWorkspace(async (ws) => {
    let runs = 0;
    const reader = new DesignMdReader({
      run: (async () => {
        runs++;
        return {
          ok: true,
          result: {
            summary: { errors: 0, warnings: 0, infos: 0 },
            findings: [],
            sections: [],
            omitted: [],
            symbols: [],
            tailwindConfig: null,
          },
        };
      }) as unknown as typeof runDesignMdWorker,
    });
    for (let index = 0; index < 17; index++) {
      await mkdir(path.join(ws, `app${index}`));
      await writeFile(path.join(ws, `app${index}`, "DESIGN.md"), `# ${index}\n`);
      await reader.read(ws, at(`app${index}/DESIGN.md`));
    }
    assert.equal(runs, 17);
    await reader.read(ws, at("app16/DESIGN.md"));
    await reader.read(ws, at("app1/DESIGN.md"));
    assert.equal(runs, 17);
    await reader.read(ws, at("app0/DESIGN.md"));
    assert.equal(runs, 18);
  });
});

test("a BOM is stripped before linting", async () => {
  await withWorkspace(async (ws) => {
    const seen: string[] = [];
    const reader = new DesignMdReader({
      run: ((request, options) => {
        seen.push(request.content);
        return runDesignMdWorker(request, options);
      }) as typeof runDesignMdWorker,
    });
    const valid = await fixture("valid.md");
    await writeFile(path.join(ws, "DESIGN.md"), `\uFEFF${valid}`);
    const state = ok(await reader.read(ws, at("DESIGN.md")));
    assert.equal(seen[0], valid);
    assert.ok(state.tokens.some((token) => token.path === "colors.primary"));
  });
});

test("tokens are flat, sorted and capped at 300 with truncated; long values are cut at 200", async () => {
  await withWorkspace(async (ws) => {
    const colors = Array.from(
      { length: 320 },
      (_, index) =>
        `  c${String(index).padStart(3, "0")}: "#${index.toString(16).padStart(6, "0")}"`,
    );
    const family = "F".repeat(300);
    await writeFile(
      path.join(ws, "DESIGN.md"),
      `---\nname: Many\ncolors:\n${colors.join("\n")}\ntypography:\n  aaa:\n    fontFamily: ${family}\n---\n\n## Overview\n`,
    );
    const state = ok(await countingReader().reader.read(ws, at("DESIGN.md")));
    assert.equal(state.tokens.length, 300);
    assert.equal(state.truncated, true);
    const paths = state.tokens.map((token) => token.path);
    assert.deepEqual(paths, [...paths].sort());
    assert.equal(paths[0], "colors.c000");

    await writeFile(
      path.join(ws, "DESIGN.md"),
      `---\nname: Long\ntypography:\n  aaa:\n    fontFamily: ${family}\n---\n\n## Overview\n`,
    );
    const long = ok(await countingReader().reader.read(ws, at("DESIGN.md")));
    const value = long.tokens.find((token) => token.path === "typography.aaa")!.value;
    assert.ok(value.length <= 200, `${value.length}`);
    assert.ok(value.startsWith("fontFamily: FFF"));
  });
});

test("token parts are cut to 200 characters, and tokens without parts have none", async () => {
  await withWorkspace(async (ws) => {
    const family = "F".repeat(300);
    await writeFile(
      path.join(ws, "DESIGN.md"),
      `---\nname: Parts\ncolors:\n  primary: "#1A1C1E"\ntypography:\n  aaa:\n    fontFamily: ${family}\n    fontSize: 16px\n    letterSpacing: -0.01em\n---\n\n## Overview\n`,
    );
    const state = ok(await countingReader().reader.read(ws, at("DESIGN.md")));
    const typography = state.tokens.find((token) => token.path === "typography.aaa")!;
    assert.equal(typography.parts?.fontFamily?.length, 200);
    assert.ok(typography.parts?.fontFamily?.startsWith("FFF"));
    assert.equal(typography.parts?.fontSize, "16px");
    assert.equal(typography.parts?.letterSpacing, "-0.01em");
    assert.deepEqual(
      state.tokens.find((token) => token.path === "colors.primary"),
      { path: "colors.primary", kind: "color", value: "#1a1c1e" },
    );
  });
});

test("300 tokens stay the bound when they're typography levels with parts", async () => {
  await withWorkspace(async (ws) => {
    const levels = Array.from(
      { length: 320 },
      (_, index) => `  t${String(index).padStart(3, "0")}:\n    fontSize: ${index + 1}px`,
    );
    await writeFile(
      path.join(ws, "DESIGN.md"),
      `---\nname: Many\ntypography:\n${levels.join("\n")}\n---\n\n## Overview\n`,
    );
    const state = ok(await countingReader().reader.read(ws, at("DESIGN.md")));
    assert.equal(state.tokens.length, 300);
    assert.equal(state.truncated, true);
    assert.deepEqual(state.tokens[0]?.parts, { fontSize: "1px" });
  });
});

test("a file read reports design_md_linted once per new content, bucketed", async () => {
  await withWorkspace(async (ws) => {
    const events: Array<[string, unknown]> = [];
    const { reader } = countingReader({ report: (event, props) => events.push([event, props]) });
    // Two warnings: a duplicate section (Aiden's) and the library's section order.
    await writeFile(path.join(ws, "DESIGN.md"), await fixture("duplicate-section.md"));
    const state = ok(await reader.read(ws, at("DESIGN.md")));
    assert.equal(state.summary.errors, 0);
    assert.equal(state.summary.warnings, 2);
    assert.deepEqual(events, [
      ["design_md_linted", { errors_bucket: "0", warnings_bucket: "2-3" }],
    ]);

    await reader.read(ws, at("DESIGN.md"));
    await reader.lintContent(await fixture("broken-ref.md"));
    assert.equal(events.length, 1);

    await writeFile(path.join(ws, "DESIGN.md"), await fixture("broken-ref.md"));
    await reader.read(ws, at("DESIGN.md"), { report: false });
    assert.equal(events.length, 1);
    await reader.read(ws, at("DESIGN.md"));
    assert.deepEqual(events[1], ["design_md_linted", { errors_bucket: "1", warnings_bucket: "1" }]);
    await reader.read(ws, at("DESIGN.md"));
    assert.equal(events.length, 2);
  });
});

test("reads of one file that overlap share one lint and one event", async () => {
  await withWorkspace(async (ws) => {
    const events: Array<[string, unknown]> = [];
    const { reader, counter } = countingReader({
      report: (event, props) => events.push([event, props]),
    });
    await writeFile(path.join(ws, "DESIGN.md"), await fixture("duplicate-section.md"));
    // Eight app roots inheriting the workspace's DESIGN.md read it at once.
    const states = await Promise.all(
      Array.from({ length: 8 }, () => reader.read(ws, at("DESIGN.md"))),
    );
    for (const state of states) assert.equal(ok(state).summary.warnings, 2);
    assert.equal(counter.runs, 1);
    assert.equal(events.length, 1);
  });
});

test("an export requested twice at once starts one worker", async () => {
  await withWorkspace(async (ws) => {
    const { reader, counter } = countingReader();
    await writeFile(path.join(ws, "DESIGN.md"), await fixture("valid.md"));
    const [first, second] = await Promise.all([
      reader.export(ws, at("DESIGN.md"), "css-vars"),
      reader.export(ws, at("DESIGN.md"), "css-vars"),
    ]);
    assert.equal(first.status, "ok");
    assert.deepEqual(second, first);
    assert.equal(counter.runs, 1);
  });
});

test("a reader whose turn is cancelled stops waiting without cancelling the shared lint", async () => {
  await withWorkspace(async (ws) => {
    const { reader, counter } = countingReader();
    await writeFile(path.join(ws, "DESIGN.md"), await fixture("valid.md"));
    const controller = new AbortController();
    const cancelled = reader.read(ws, at("DESIGN.md"), { signal: controller.signal });
    const kept = reader.read(ws, at("DESIGN.md"));
    controller.abort();
    await assert.rejects(cancelled, { name: "AbortError" });
    assert.equal((await kept).status, "ok");
    assert.equal(counter.runs, 1);
  });
});

const emptyResult = () => ({
  summary: { errors: 0, warnings: 0, infos: 0 },
  findings: [],
  sections: [],
  omitted: [],
  symbols: [],
  tailwindConfig: null,
});

test("a timed-out file is retried after five minutes, not before", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), "# x\n");
    let clock = 1_000_000;
    const outcomes: unknown[] = [
      { ok: false, status: "timed-out" },
      { ok: true, result: emptyResult() },
    ];
    let runs = 0;
    const reader = new DesignMdReader({
      now: () => clock,
      run: (async () => outcomes[runs++]) as unknown as typeof runDesignMdWorker,
    });
    assert.equal((await reader.read(ws, at("DESIGN.md"))).status, "timed-out");
    clock += 5 * 60_000 - 1;
    assert.equal((await reader.read(ws, at("DESIGN.md"))).status, "timed-out");
    assert.equal(runs, 1);
    clock += 1;
    assert.equal((await reader.read(ws, at("DESIGN.md"))).status, "ok");
    assert.equal(runs, 2);
    await reader.read(ws, at("DESIGN.md"));
    assert.equal(runs, 2);
  });
});

test("a timed-out export is retried after five minutes too", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), "# x\n");
    let clock = 0;
    const outcomes: unknown[] = [
      { ok: false, status: "timed-out" },
      { ok: true, result: { success: true, text: ":root {}" } },
    ];
    let runs = 0;
    const reader = new DesignMdReader({
      now: () => clock,
      run: (async () => outcomes[runs++]) as unknown as typeof runDesignMdWorker,
    });
    assert.equal((await reader.export(ws, at("DESIGN.md"), "css-vars")).status, "timed-out");
    assert.equal((await reader.export(ws, at("DESIGN.md"), "css-vars")).status, "timed-out");
    clock += 5 * 60_000;
    assert.equal((await reader.export(ws, at("DESIGN.md"), "css-vars")).status, "ok");
    assert.equal(runs, 2);
  });
});

test("after the linter fails to load in time, no more workers start this run", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), "# x\n");
    let runs = 0;
    const reader = new DesignMdReader({
      run: (async () => {
        runs++;
        return { ok: false, status: "linter-unavailable", cause: "load-timeout" };
      }) as unknown as typeof runDesignMdWorker,
    });
    assert.equal((await reader.read(ws, at("DESIGN.md"))).status, "linter-unavailable");
    await writeFile(path.join(ws, "DESIGN.md"), "# y\n");
    assert.equal((await reader.read(ws, at("DESIGN.md"))).status, "linter-unavailable");
    assert.equal((await reader.lintContent("# z\n")).status, "linter-unavailable");
    assert.equal(
      (await reader.export(ws, at("DESIGN.md"), "css-vars")).status,
      "linter-unavailable",
    );
    assert.equal(runs, 1);
  });
});

test("a linter that can't load for another reason is tried again next time", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), "# x\n");
    let runs = 0;
    const reader = new DesignMdReader({
      run: (async () => {
        runs++;
        return { ok: false, status: "linter-unavailable" };
      }) as unknown as typeof runDesignMdWorker,
    });
    await reader.read(ws, at("DESIGN.md"));
    await reader.read(ws, at("DESIGN.md"));
    assert.equal(runs, 2);
  });
});

test("an export over 64 KiB is kept only as its size", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), "# x\n");
    const big = "x".repeat(DESIGN_MD_MAX_BYTES + 1);
    let runs = 0;
    const reader = new DesignMdReader({
      run: (async () => {
        runs++;
        return { ok: true, result: { success: true, text: big } };
      }) as unknown as typeof runDesignMdWorker,
    });
    const first = await reader.export(ws, at("DESIGN.md"), "dtcg");
    assert.deepEqual(first, {
      status: "oversized",
      path: "DESIGN.md",
      source: "workspace",
      bytes: DESIGN_MD_MAX_BYTES + 1,
    });
    assert.deepEqual(await reader.export(ws, at("DESIGN.md"), "dtcg"), first);
    assert.equal(runs, 1);
  });
});

test("long finding paths, rules, section names and omitted entries are bounded", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), "# x\n");
    const long = "L".repeat(5_000);
    const reader = new DesignMdReader({
      run: (async () => ({
        ok: true,
        result: {
          ...emptyResult(),
          findings: [{ severity: "warning", rule: long, path: long, message: "m" }],
          sections: [long],
          omitted: Array.from({ length: 100 }, (_, index) => ({
            section: `${index}${long}`,
            reason: long,
          })),
        },
      })) as unknown as typeof runDesignMdWorker,
    });
    const state = ok(await reader.read(ws, at("DESIGN.md")));
    assert.ok(state.findings[0]!.rule!.length <= 200);
    assert.ok(state.findings[0]!.path!.length <= 200);
    assert.ok(state.sections[0]!.length <= 200);
    assert.equal(state.omitted.length, 40);
    for (const entry of state.omitted) {
      assert.ok(entry.section.length <= 200);
      assert.ok(entry.reason!.length <= 200);
    }
    assert.ok(state.omitted[0]!.section.startsWith("0L"));
  });
});

test("3d: exportContent gives the same CSS as export on the same text, from one worker run", async () => {
  await withWorkspace(async (ws) => {
    const { reader, counter } = countingReader();
    const text = await fixture("valid.md");
    await writeFile(path.join(ws, "DESIGN.md"), text);
    const fromText = await reader.exportContent(text, "css-vars");
    assert.equal(fromText.status, "ok", JSON.stringify(fromText));
    const fromFile = await reader.export(ws, at("DESIGN.md"), "css-vars");
    assert.equal(fromFile.status, "ok");
    assert.equal((fromFile as { text: string }).text, (fromText as { text: string }).text);
    assert.match((fromText as { text: string }).text, /--/u, "custom properties");
    assert.equal(counter.runs, 1, "the same text is cached by its hash");
    assert.deepEqual(await reader.exportContent("x".repeat(DESIGN_MD_MAX_BYTES + 1), "css-vars"), {
      status: "too-large",
      size: DESIGN_MD_MAX_BYTES + 1,
    });
    assert.equal(counter.runs, 1, "no worker for text over the cap");
  });
});

// ---- Components and prose (design mode v2 Phase 5b, S237) ----

test("the ok state carries components and prose from the one pinned read", async () => {
  await withWorkspace(async (ws) => {
    const file = path.join(ws, "DESIGN.md");
    await writeFile(file, await fixture("valid.md"));
    let reads = 0;
    const reader = new DesignMdReader({
      beforeRead: async () => {
        reads++;
      },
      // Rewrite the file while the lint runs: prose must come from the bytes
      // that were read and linted, not from a second open.
      run: (async (request, options) => {
        await writeFile(file, "---\nname: Changed\n---\n\n## Overview\n\nA SECOND READ.\n");
        return runDesignMdWorker(request, options);
      }) as typeof runDesignMdWorker,
    });
    const state = ok(await reader.read(ws, at("DESIGN.md")));
    assert.equal(reads, 1);
    assert.deepEqual(state.prose, {
      overview: [{ type: "p", text: "Calm and legible, with one strong accent." }],
      dosAndDonts: [{ type: "p", text: "Do keep one accent per screen." }],
    });
    assert.deepEqual(state.components, [
      {
        name: "button-primary",
        properties: [
          { name: "backgroundColor", kind: "color", value: "#1a1c1e" },
          { name: "textColor", kind: "color", value: "#ffffff" },
          { name: "rounded", kind: "dimension", value: "8px" },
          { name: "padding", kind: "dimension", value: "12px" },
        ],
      },
    ]);
    assert.ok(!JSON.stringify(state).includes("A SECOND READ"));
  });
});

test("a lint result over the caps is cut to 40 × 20 × 200 by the reader too", async () => {
  await withWorkspace(async (ws) => {
    await writeFile(path.join(ws, "DESIGN.md"), "---\nname: Caps\n---\n\n## Overview\n");
    const long = "z".repeat(5_000);
    const components = Array.from({ length: 50 }, (_, index) => ({
      name: index === 0 ? long : `c${index}`,
      properties: Array.from({ length: 30 }, (_, property) => ({
        name: property === 0 ? long : `p${property}`,
        kind: "value",
        value: long,
      })),
    }));
    const reader = new DesignMdReader({
      run: (async () => ({
        ok: true,
        result: {
          summary: { errors: 0, warnings: 0, infos: 0 },
          findings: [],
          sections: ["Overview"],
          omitted: [],
          symbols: [],
          tailwindConfig: null,
          components: [...components, { name: 7, properties: "no" }, "junk"],
        },
      })) as unknown as typeof runDesignMdWorker,
    });
    const state = ok(await reader.read(ws, at("DESIGN.md")));
    assert.equal(state.components.length, 40);
    for (const component of state.components) {
      assert.ok(component.name.length <= 200);
      assert.equal(component.properties.length, 20);
      for (const property of component.properties) {
        assert.ok(
          property.name.length <= 200 &&
            property.value.length <= 200 &&
            property.kind.length <= 200,
        );
      }
    }
    assert.equal(state.components[0]!.name.length, 200);
    assert.equal(state.components[0]!.properties[0]!.value.length, 200);

    // A worker from before 5b, with no components at all, gives an empty list.
    const older = new DesignMdReader({
      run: (async () => ({
        ok: true,
        result: {
          summary: { errors: 0, warnings: 0, infos: 0 },
          findings: [],
          sections: [],
          omitted: [],
          symbols: [],
          tailwindConfig: null,
        },
      })) as unknown as typeof runDesignMdWorker,
    });
    assert.deepEqual(ok(await older.read(ws, at("DESIGN.md"))).components, []);
  });
});

test("6b componentRefs is opt-in, updates live on canvas file create/delete without editing DESIGN.md, and returns on lint-failed/timed-out (m9)", async () => {
  await withWorkspace(async (ws) => {
    const md = `---\nname: Demo\n---\n\n## Components\n\n### button\n@src/Button.canvas.tsx#Primary\n`;
    await writeFile(path.join(ws, "DESIGN.md"), md);
    let lintMode: "ok" | "lint-failed" | "timed-out" = "ok";
    const reader = new DesignMdReader({
      run: (async () => {
        if (lintMode === "ok") return { ok: true, result: emptyResult() };
        return { ok: false, status: lintMode };
      }) as unknown as typeof runDesignMdWorker,
    });

    // Without options.componentRefs: omitted cleanly (no extra ref work)
    const plain = ok(await reader.read(ws, at("DESIGN.md")));
    assert.equal(plain.componentRefs, undefined);

    // With options.componentRefs: initially missing
    const r1 = ok(await reader.read(ws, at("DESIGN.md"), { componentRefs: { appRoot: "." } }));
    assert.deepEqual(r1.componentRefs, [
      {
        file: "src/Button.canvas.tsx",
        exportName: "Primary",
        componentName: "button",
        status: "missing",
      },
    ]);

    // Creating Button.canvas.tsx without editing DESIGN.md flips status live to "ok"!
    await mkdir(path.join(ws, "src"), { recursive: true });
    await writeFile(
      path.join(ws, "src", "Button.canvas.tsx"),
      "export function Primary() { return null; }\n",
    );
    const r2 = ok(await reader.read(ws, at("DESIGN.md"), { componentRefs: { appRoot: "." } }));
    assert.deepEqual(r2.componentRefs, [
      {
        file: "src/Button.canvas.tsx",
        exportName: "Primary",
        componentName: "button",
        status: "ok",
      },
    ]);

    // Deleting Button.canvas.tsx flips status back to "missing"
    await rm(path.join(ws, "src", "Button.canvas.tsx"));
    const r3 = ok(await reader.read(ws, at("DESIGN.md"), { componentRefs: { appRoot: "." } }));
    assert.deepEqual(r3.componentRefs, [
      {
        file: "src/Button.canvas.tsx",
        exportName: "Primary",
        componentName: "button",
        status: "missing",
      },
    ]);

    // m9: componentRefs is still returned when lint returns lint-failed or timed-out!
    lintMode = "lint-failed";
    const failingReader = new DesignMdReader({
      run: (async () => ({ ok: false, status: lintMode })) as unknown as typeof runDesignMdWorker,
    });
    const failed = await failingReader.read(ws, at("DESIGN.md"), {
      componentRefs: { appRoot: "." },
    });
    assert.equal(failed.status, "lint-failed");
    assert.ok("componentRefs" in failed);
    assert.deepEqual(failed.componentRefs, [
      {
        file: "src/Button.canvas.tsx",
        exportName: "Primary",
        componentName: "button",
        status: "missing",
      },
    ]);
  });
});
