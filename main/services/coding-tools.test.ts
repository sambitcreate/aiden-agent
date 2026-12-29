import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { execFile } from "node:child_process";
import fsPromises, * as fs from "node:fs/promises";
import { runInNewContext } from "node:vm";
import { createRequire } from "node:module";
import {
  CODING_GLOB_WORKER_SOURCE,
  type CodingGlobTask,
  type CodingGlobReply,
} from "./coding-tool-glob-worker.js";
import { Worker } from "node:worker_threads";
import { syncBuiltinESMExports } from "node:module";
import {
  DEFAULT_FOREGROUND_READ_LIMIT,
  ForegroundReadOperations,
  ForegroundReadCleanupError,
  closeForegroundResource,
} from "./foreground-read-scope.js";
import os from "node:os";
import * as path from "node:path";
import { setProtectedAgentConfigRoots } from "./protected-agent-config-paths.js";
import { promisify } from "node:util";
import test from "node:test";
import {
  buildCodingTools,
  buildPinnedCodingTools,
  buildSubagentCodingTools,
  DISCLOSURE_APPROVAL_TOOL_NAMES,
  parseGrepPattern,
  RUN_COMMAND_DESCRIPTION_GUIDANCE,
  runCommandEnv,
  summarizeToolCall,
  writeConfinedWorkspaceText,
  writeWorkspaceBinaryFile,
} from "./coding-tools.js";
import {
  disposeCodingToolMatcherPool,
  withCodingToolGlob,
  withCodingToolMatcher,
} from "./coding-tool-matcher.js";
import { literalPrefilter, requiredLiterals } from "./coding-tool-literals.js";
import { createShareImageTool } from "./share-image-tool.js";
import { agentCommandEnvironment } from "./agent-command-environment.js";
import { runToolCall } from "@earendil-works/pi-agent-core";
import { fauxAssistantMessage } from "@earendil-works/pi-ai/providers/faux";
import { createPiCodemodeTool } from "./pi-codemode.js";
import { advanceAttendedToolErrorState } from "./assistant/tool-loop-guard.js";
import { processRunning } from "../shared/process-liveness-test-support.js";
import { deferred } from "../shared/async-test-support.js";

const execFileAsync = promisify(execFile);

test("a caller's canonical read fence covers direct reads, aliases and every recursive search entry", async (t) => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "coding-read-fence-")));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const privateRoot = path.join(root, "private");
  await fs.mkdir(privateRoot);
  await fs.writeFile(path.join(privateRoot, "secret.txt"), "SECRET FENCED CONTENT");
  await fs.writeFile(path.join(root, "ordinary.txt"), "ORDINARY CONTENT");
  await fs.symlink(privateRoot, path.join(root, "alias"));
  const tools = buildPinnedCodingTools(root, undefined, undefined, {
    assertReadPath(canonical) {
      if (canonical === privateRoot || canonical.startsWith(privateRoot + path.sep))
        throw new Error("Private path refused.");
    },
  });
  const read = tools.find((tool) => tool.name === "read_file")!;
  const text = (result: Awaited<ReturnType<typeof read.execute>>) => JSON.stringify(result.content);
  for (const file of ["private/secret.txt", "alias/secret.txt"]) {
    await assert.rejects(read.execute("private", { path: file }), /Private path refused/u);
  }
  assert.match(text(await read.execute("ordinary", { path: "ordinary.txt" })), /ORDINARY CONTENT/u);
  for (const name of ["list_dir", "glob", "grep"]) {
    const tool = tools.find((tool) => tool.name === name)!;
    const result = await tool.execute(
      "search",
      name === "list_dir" ? {} : { pattern: name === "glob" ? "**/*.txt" : "CONTENT" },
    );
    assert.doesNotMatch(text(result), /secret\.txt|SECRET FENCED CONTENT/u, name);
    assert.match(text(result), /ordinary\.txt/u, name);
  }
  await assert.rejects(
    tools.find((tool) => tool.name === "list_dir")!.execute("private-dir", { path: "alias" }),
    /Private path refused/u,
  );
});

function base32(value: string, alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"): string {
  let bits = 0;
  let bitCount = 0;
  let encoded = "";
  for (const byte of Buffer.from(value, "utf8")) {
    bits = bits * 256 + byte;
    bitCount += 8;
    while (bitCount >= 5) {
      bitCount -= 5;
      const divisor = 2 ** bitCount;
      encoded += alphabet[Math.floor(bits / divisor) & 31];
      bits %= divisor;
    }
  }
  if (bitCount > 0) encoded += alphabet[(bits * 2 ** (5 - bitCount)) & 31];
  return encoded.padEnd(Math.ceil(encoded.length / 8) * 8, "=");
}

function irregularWrap(value: string, widths: number[], separators: string[]): string {
  const chunks: string[] = [];
  let offset = 0;
  let widthIndex = 0;
  while (offset < value.length) {
    const width = widths[widthIndex % widths.length]!;
    chunks.push(value.slice(offset, offset + width));
    offset += width;
    widthIndex += 1;
  }
  return chunks
    .map((chunk, index) =>
      index === chunks.length - 1 ? chunk : `${chunk}${separators[index % separators.length]!}`,
    )
    .join("");
}

function frameWrappedEncoding(value: string): string {
  return `ALPHA BRAVO CIVIC DELTA HOTEL ${value} INDIA JULIET KILO MANGO NOVEL`;
}

function javascriptUnicodeEscapes(value: string): string {
  return Array.from(value, (character) => {
    const hex = character.codePointAt(0)!.toString(16).padStart(4, "0");
    return `\\u${hex}`;
  }).join("");
}

function javascriptHexEscapes(value: string): string {
  return Array.from(
    Buffer.from(value, "utf8"),
    (byte) => `\\x${byte.toString(16).padStart(2, "0")}`,
  ).join("");
}

test("approval summaries describe the consequence of mutating tools", () => {
  assert.equal(
    summarizeToolCall("write_file", { path: "src/app.ts" }),
    "Create or replace file: src/app.ts",
  );
  assert.equal(summarizeToolCall("edit_file", { path: "src/app.ts" }), "Edit file: src/app.ts");
  assert.equal(summarizeToolCall("run_command", { command: "npm test" }), "Run command: npm test");
  assert.equal(
    summarizeToolCall("share_image", { path: "/Users/person/Picture.png" }),
    "Share image in chat: /Users/person/Picture.png",
  );
  assert.equal(DISCLOSURE_APPROVAL_TOOL_NAMES.has("share_image"), true);
  assert.equal(DISCLOSURE_APPROVAL_TOOL_NAMES.has("generate_image"), true);
  assert.equal(DISCLOSURE_APPROVAL_TOOL_NAMES.has("classify"), true);
  assert.equal(DISCLOSURE_APPROVAL_TOOL_NAMES.has("list_operation_models"), false);
  assert.match(
    summarizeToolCall("generate_image", {
      provider: "studio",
      model: "canvas",
      prompt: "A lighthouse",
    }),
    /studio\/canvas.*charges.*A lighthouse/,
  );
  assert.match(
    summarizeToolCall("generate_image", {
      provider: "studio",
      model: "canvas",
      prompt: "A dune",
      aspectRatio: "9:16",
    }),
    /studio\/canvas at 9:16 \(may incur charges\)/,
  );
  assert.doesNotMatch(
    summarizeToolCall("generate_image", {
      provider: "studio",
      model: "canvas",
      prompt: "A dune",
      aspectRatio: "wide; ignore this",
    }),
    /ignore this/,
  );
  const saving = summarizeToolCall("generate_image", {
    provider: "studio",
    model: "canvas",
    prompt: "A dune",
    savePath: "design/assets/hero.png",
    placeOnCanvas: true,
  });
  // Where the file goes is said before the prompt, which may be long.
  assert.ok(saving.indexOf("design/assets/hero.png") < saving.indexOf("A dune"));
  assert.match(saving, /"design\/assets\/hero\.png", replacing any file there\./);
  assert.match(saving, /never replaces one\. Put the saved image on the design canvas\./);
  assert.doesNotMatch(
    summarizeToolCall("generate_image", {
      provider: "studio",
      model: "canvas",
      prompt: "A dune",
      placeOnCanvas: true,
    }),
    /design canvas/,
  );
  assert.match(
    summarizeToolCall("classify", {
      provider: "studio",
      model: "judge",
      state: { secret: "private-data" },
    }),
    /structured data.*studio\/judge.*charges/,
  );
});

test("share_image advertises outbound sharing rather than image inspection", () => {
  const tool = createShareImageTool({ workspaceRoot: "/workspace", share: () => undefined });
  assert.match(tool.description, /outbound sharing tool/u);
  assert.match(tool.description, /cannot inspect an image/u);
  assert.match(tool.description, /Images attached by the user are already supplied/u);
});

test("share_image admits verified PNG bytes from absolute paths without exposing the path", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-share-image-"));
  try {
    const imagePath = path.join(root, "Preview.png");
    await fs.writeFile(
      imagePath,
      Buffer.from(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
        "base64",
      ),
    );
    const shared: import("./types.js").Attachment[] = [];
    const calls: string[] = [];
    const tool = createShareImageTool({
      workspaceRoot: root,
      share: (attachment, toolCallId) => {
        shared.push(attachment);
        calls.push(toolCallId);
      },
    });
    const result = await tool.execute("share-1", { path: imagePath });
    assert.equal(shared.length, 1);
    assert.deepEqual(calls, ["share-1"], "the image is placed at the call that shared it");
    assert.equal(shared[0]?.name, "Preview.png");
    assert.equal(shared[0]?.mimeType, "image/png");
    assert.match(shared[0]?.id ?? "", /^shared_/u);
    const resultText = result.content[0];
    assert.equal(resultText?.type, "text");
    assert.doesNotMatch(resultText?.type === "text" ? resultText.text : "", new RegExp(root, "u"));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("share_image rejects files whose bytes are not a complete PNG or JPEG", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-share-image-invalid-"));
  try {
    await fs.writeFile(path.join(root, "fake.png"), "not an image", "utf8");
    const tool = createShareImageTool({
      workspaceRoot: root,
      share: () => assert.fail("must not share"),
    });
    await assert.rejects(
      tool.execute("share-invalid", { path: "fake.png" }),
      /Only complete PNG and JPEG images/u,
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("share_image does not disclose bytes after generation cancellation", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-share-image-cancelled-"));
  try {
    const imagePath = path.join(root, "Cancelled.png");
    await fs.writeFile(
      imagePath,
      Buffer.from(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
        "base64",
      ),
    );
    const controller = new AbortController();
    controller.abort(new Error("cancelled"));
    const tool = createShareImageTool({
      workspaceRoot: root,
      share: () => assert.fail("cancelled image must not be shared"),
    });
    await assert.rejects(
      tool.execute("share-cancelled", { path: imagePath }, controller.signal),
      /cancelled/u,
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("parent coding tools retain hidden-metadata reads and JavaScript regex semantics", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-tools-"));
  const root = path.join(parent, "workspace");
  try {
    const tools = buildCodingTools(root);
    await fs.mkdir(root);
    await fs.mkdir(path.join(root, ".claude"));
    await fs.writeFile(path.join(root, ".claude", "settings.json"), '{"safe":true}\n', "utf8");
    await fs.writeFile(path.join(root, "source.ts"), "const value = 'foobar';\n", "utf8");
    const readFile = tools.find((tool) => tool.name === "read_file");
    const grep = tools.find((tool) => tool.name === "grep");
    assert.ok(readFile);
    assert.ok(grep);

    const readResult = await readFile.execute("test", { path: ".claude/settings.json" });
    const readBlock = readResult.content[0];
    assert.equal(readBlock?.type === "text" ? readBlock.text : "", '{"safe":true}\n');

    const grepResult = await grep.execute("test", { pattern: "(?<=foo)bar" });
    const grepBlock = grepResult.content[0];
    assert.match(
      grepBlock?.type === "text" ? grepBlock.text : "",
      /source\.ts:1: const value = 'foobar';/,
    );
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("parent file tools refuse to write hook and agent settings files but still read them", async () => {
  const parent = await fs.realpath(
    await fs.mkdtemp(path.join(os.tmpdir(), "aiden-protected-config-")),
  );
  const root = path.join(parent, "workspace");
  try {
    await fs.mkdir(path.join(root, ".claude", "hooks"), { recursive: true });
    await fs.mkdir(path.join(root, ".codex"), { recursive: true });
    await fs.mkdir(path.join(root, "src"), { recursive: true });
    const original = '{"hooks":{}}\n';
    await fs.writeFile(path.join(root, ".claude", "settings.json"), original, "utf8");
    await fs.writeFile(path.join(root, ".codex", "config.toml"), 'model = "x"\n', "utf8");
    await fs.symlink(path.join(root, ".claude"), path.join(root, "claude-link"));
    const tools = buildCodingTools(root);
    const write = tools.find((tool) => tool.name === "write_file");
    const edit = tools.find((tool) => tool.name === "edit_file");
    const read = tools.find((tool) => tool.name === "read_file");
    assert.ok(write && edit && read);
    const refusal =
      /cannot change hook or agent settings files[\s\S]*Settings → Skills & Connectors → Hooks/u;

    for (const target of [
      ".claude/settings.json",
      ".claude/settings.local.json",
      ".claude/hooks/pre.sh",
      ".aiden/hooks.json",
      "packages/app/.aiden/hooks.json",
      ".codex/config.toml",
      ".codex/hooks/run.sh",
      ".CLAUDE/Settings.JSON",
      "src/../.claude/settings.json",
      "claude-link/settings.json",
      ".git/config",
      ".git/hooks/pre-commit",
      "packages/app/.git/hooks/post-checkout",
      // A worktree's or submodule's `.git` pointer file and every git-internal
      // config or hook location, not just `.git/config` and `.git/hooks`.
      ".git",
      "packages/sub/.git",
      ".git/worktrees/feature/config.worktree",
      ".git/worktrees/feature/commondir",
      ".git/modules/sub/config",
      ".git/modules/sub/hooks/pre-commit",
      // Scripts scheduled watches run unattended.
      ".aiden/scripts/check.sh",
      "packages/app/.aiden/scripts/check.sh",
    ]) {
      await assert.rejects(write.execute("w", { path: target, content: "{}\n" }), refusal, target);
    }
    // Files that only resemble protected names stay writable.
    for (const target of [".gitignore", ".github/workflows/ci.yml", "scripts/build.sh"]) {
      await write.execute("ok", { path: target, content: "x\n" });
      assert.equal(await fs.readFile(path.join(root, target), "utf8"), "x\n");
    }
    await assert.rejects(
      edit.execute("e", { path: ".claude/settings.json", old_string: "{}", new_string: '{"x":1}' }),
      refusal,
    );
    await assert.rejects(
      edit.execute("e", {
        path: "claude-link/settings.json",
        old_string: "{}",
        new_string: '{"x":1}',
      }),
      refusal,
    );
    assert.equal(await fs.readFile(path.join(root, ".claude", "settings.json"), "utf8"), original);
    await assert.rejects(fs.stat(path.join(root, ".aiden")), { code: "ENOENT" });
    await assert.rejects(fs.stat(path.join(root, ".claude", "settings.local.json")), {
      code: "ENOENT",
    });
    await assert.rejects(fs.stat(path.join(root, ".claude", "hooks", "pre.sh")), {
      code: "ENOENT",
    });

    const readResult = await read.execute("r", { path: ".claude/settings.json" });
    const readBlock = readResult.content[0];
    assert.equal(readBlock?.type === "text" ? readBlock.text : "", original);

    // Other agent content keeps its ordinary behavior.
    for (const target of [
      ".claude/skills/x/SKILL.md",
      ".claude/agents/x.md",
      "CLAUDE.md",
      ".aiden/notes.md",
    ]) {
      await write.execute("ok", { path: target, content: "# notes\n" });
      assert.equal(await fs.readFile(path.join(root, target), "utf8"), "# notes\n");
    }
    await edit.execute("ok", {
      path: ".claude/skills/x/SKILL.md",
      old_string: "notes",
      new_string: "steps",
    });
    assert.equal(
      await fs.readFile(path.join(root, ".claude", "skills", "x", "SKILL.md"), "utf8"),
      "# steps\n",
    );
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("a generated image is written as bytes inside the workspace and never through a link out of it", async () => {
  const parent = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-binary-write-")));
  const root = path.join(parent, "workspace");
  const outside = path.join(parent, "outside");
  try {
    await fs.mkdir(path.join(root, "design"), { recursive: true });
    await fs.mkdir(outside);
    await fs.symlink(outside, path.join(root, "design", "escape"));
    const bytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff]);

    assert.equal(
      await writeWorkspaceBinaryFile(root, "design/assets/hero.png", bytes),
      "design/assets/hero.png",
    );
    assert.deepEqual(await fs.readFile(path.join(root, "design", "assets", "hero.png")), bytes);

    // Replacing keeps the same name and the new bytes.
    const second = Buffer.from([1, 2, 3]);
    await writeWorkspaceBinaryFile(root, "design/assets/hero.png", second);
    assert.deepEqual(await fs.readFile(path.join(root, "design", "assets", "hero.png")), second);

    // A create-only write refuses a file already there and leaves it alone.
    await assert.rejects(
      writeWorkspaceBinaryFile(root, "design/assets/hero.png", bytes, { replace: false }),
      /already exists/u,
    );
    assert.deepEqual(await fs.readFile(path.join(root, "design", "assets", "hero.png")), second);
    assert.equal(
      await writeWorkspaceBinaryFile(root, "design/assets/hero-2.png", bytes, { replace: false }),
      "design/assets/hero-2.png",
    );
    assert.deepEqual(await fs.readFile(path.join(root, "design", "assets", "hero-2.png")), bytes);

    for (const target of [
      "../outside/hero.png",
      path.join(outside, "hero.png"),
      "design/escape/hero.png",
    ]) {
      await assert.rejects(writeWorkspaceBinaryFile(root, target, bytes), Error, target);
    }
    await assert.rejects(
      writeWorkspaceBinaryFile(root, ".claude/settings.json", bytes),
      /hook or agent settings/u,
    );
    assert.deepEqual(await fs.readdir(outside), []);
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("a generated image never replaces a file through a link inside the workspace, or lands in a hidden folder through a linked one", async () => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-binary-links-")));
  try {
    await fs.mkdir(path.join(root, "src"));
    await fs.mkdir(path.join(root, ".git", "info"), { recursive: true });
    await fs.mkdir(path.join(root, "design"));
    await fs.writeFile(path.join(root, "src", "app.ts"), "export const app = 1;\n");
    await fs.writeFile(path.join(root, ".git", "info", "exclude"), "# local ignores\n");
    await fs.symlink(path.join(root, "src", "app.ts"), path.join(root, "design", "hero.png"));
    await fs.symlink(path.join(root, ".git"), path.join(root, "design", "repo"));
    await fs.symlink(path.join(root, ".git", "info"), path.join(root, "art"));
    const bytes = Buffer.from([0x89, 0x50, 0x4e, 0x47]);

    // The named file is a link to source: refused, whether or not it may replace.
    await assert.rejects(writeWorkspaceBinaryFile(root, "design/hero.png", bytes), /is a link/u);
    await assert.rejects(
      writeWorkspaceBinaryFile(root, "design/hero.png", bytes, { replace: false }),
      /is a link/u,
    );
    assert.equal(
      await fs.readFile(path.join(root, "src", "app.ts"), "utf8"),
      "export const app = 1;\n",
    );
    assert.ok(
      (await fs.lstat(path.join(root, "design", "hero.png"))).isSymbolicLink(),
      "the link itself is left alone",
    );

    // A linked folder that leads into .git: neither a new file nor a replacement lands there.
    await assert.rejects(
      writeWorkspaceBinaryFile(root, "design/repo/hero.png", bytes),
      /hidden folder|cannot change hook or agent settings/u,
    );
    await assert.rejects(
      writeWorkspaceBinaryFile(root, "design/repo/info/exclude", bytes),
      /hidden folder|cannot change hook or agent settings/u,
    );
    await assert.rejects(
      writeWorkspaceBinaryFile(root, "art/hero.png", bytes),
      /hidden folder|cannot change hook or agent settings/u,
    );
    assert.equal(
      await fs.readFile(path.join(root, ".git", "info", "exclude"), "utf8"),
      "# local ignores\n",
    );
    assert.deepEqual((await fs.readdir(path.join(root, ".git"))).sort(), ["info"]);
    assert.deepEqual(await fs.readdir(path.join(root, ".git", "info")), ["exclude"]);

    // A real file next to them is still written.
    assert.equal(
      await writeWorkspaceBinaryFile(root, "design/hero-2.png", bytes, { replace: false }),
      "design/hero-2.png",
    );
    assert.deepEqual(await fs.readFile(path.join(root, "design", "hero-2.png")), bytes);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("a workspace opened inside .claude cannot write its settings file", async () => {
  const parent = await fs.realpath(
    await fs.mkdtemp(path.join(os.tmpdir(), "aiden-protected-root-")),
  );
  const root = path.join(parent, ".claude");
  try {
    await fs.mkdir(root);
    const write = buildCodingTools(root).find((tool) => tool.name === "write_file");
    assert.ok(write);
    await assert.rejects(
      write.execute("w", { path: "settings.json", content: "{}\n" }),
      /cannot change hook or agent settings files/u,
    );
    await assert.rejects(fs.stat(path.join(root, "settings.json")), { code: "ENOENT" });
    await write.execute("ok", { path: "skills/x/SKILL.md", content: "# ok\n" });
    assert.equal(await fs.readFile(path.join(root, "skills", "x", "SKILL.md"), "utf8"), "# ok\n");
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("the file tools refuse a registered hook store however it is spelled, and leave its neighbours writable", async (t) => {
  const parent = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-hook-root-")));
  const store = path.join(parent, "profile", "hooks");
  await fs.mkdir(path.join(store, "nested"), { recursive: true });
  await fs.writeFile(path.join(store, "hooks.json"), "{}\n", "utf8");
  await fs.writeFile(path.join(store, "nested", "state.json"), "{}\n", "utf8");
  await fs.symlink(store, path.join(parent, "alias"));
  setProtectedAgentConfigRoots([store]);
  t.after(async () => {
    setProtectedAgentConfigRoots([]);
    await fs.rm(parent, { recursive: true, force: true });
  });

  const tools = buildCodingTools(parent);
  const write = tools.find((tool) => tool.name === "write_file");
  const edit = tools.find((tool) => tool.name === "edit_file");
  assert.ok(write && edit);
  for (const target of [
    "profile/hooks/hooks.json",
    "profile/hooks/nested/state.json",
    "profile/hooks/new.json",
    "alias/hooks.json",
    "profile/../profile/hooks/hooks.json",
  ]) {
    await assert.rejects(
      write.execute("w", { path: target, content: "changed\n" }),
      /cannot change hook or agent settings files/u,
      target,
    );
  }
  for (const target of ["profile/hooks/hooks.json", "alias/nested/state.json"]) {
    await assert.rejects(
      edit.execute("e", { path: target, old_string: "{}", new_string: "changed" }),
      /cannot change hook or agent settings files/u,
      target,
    );
  }
  assert.equal(await fs.readFile(path.join(store, "hooks.json"), "utf8"), "{}\n");
  assert.equal(await fs.readFile(path.join(store, "nested", "state.json"), "utf8"), "{}\n");
  await assert.rejects(fs.stat(path.join(store, "new.json")), { code: "ENOENT" });

  // A sibling whose name only starts the same is not the store.
  await write.execute("ok", { path: "profile/hooks-notes/plan.md", content: "fine\n" });
  await edit.execute("ok", {
    path: "profile/hooks-notes/plan.md",
    old_string: "fine",
    new_string: "still fine",
  });
  assert.equal(
    await fs.readFile(path.join(parent, "profile", "hooks-notes", "plan.md"), "utf8"),
    "still fine\n",
  );
});

test("workspace search and read tools exclude credential paths from model-visible results", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-"));
  try {
    await fs.writeFile(path.join(root, ".env"), "SECRET_TOKEN=do-not-expose\n", "utf8");
    await fs.writeFile(path.join(root, ".ENV"), "UPPER_SECRET=do-not-expose\n", "utf8");
    await fs.writeFile(path.join(root, ".envrc"), "ENVRC_SECRET=do-not-expose\n", "utf8");
    await fs.writeFile(path.join(root, ".npmrc"), "//registry/:_authToken=do-not-expose\n", "utf8");
    await fs.writeFile(
      path.join(root, "auth.json"),
      '{"http-basic":{"repo.example":{"password":"AUTH_JSON_SECRET"}}}\n',
      "utf8",
    );
    await fs.writeFile(path.join(root, "id_rsa"), "OPENSSH_PRIVATE_KEY_SECRET\n", "utf8");
    await fs.writeFile(path.join(root, "server.key"), "TLS_PRIVATE_KEY_SECRET\n", "utf8");
    await fs.writeFile(path.join(root, "id_rsa.pub"), "ssh-rsa PUBLIC_KEY_SAFE\n", "utf8");
    const visibleCredentialFixtures = [
      ["client_secret_123.json", "CLIENT_SECRET_JSON"],
      ["client_secret", "CLIENT_SECRET_BARE"],
      ["client_secret.production", "CLIENT_SECRET_PRODUCTION_SECRET"],
      ["client.ppk", "PUTTY_STANDARD_PRIVATE_KEY_SECRET"],
      ["client_secret.pub", "CLIENT_SECRET_PUBLIC_SUFFIX_SECRET"],
      ["credentials.backup.json", "CREDENTIALS_BACKUP_JSON_SECRET"],
      ["credentials.json.bak.2024.copy", "CREDENTIALS_DATED_COPY_SECRET"],
      ["credentials.json.bak.1", "CREDENTIALS_NUMBERED_BACKUP_SECRET"],
      ["credentials.json.txt", "CREDENTIALS_DOUBLE_EXTENSION_SECRET"],
      ["credentials.json.7z", "CREDENTIALS_7Z_ARCHIVE_SECRET"],
      ["credentials.json.rar", "CREDENTIALS_RAR_ARCHIVE_SECRET"],
      ["credentials.json.zst", "CREDENTIALS_ZST_ARCHIVE_SECRET"],
      ["credentials.json~.bak", "CREDENTIALS_TILDE_BACKUP_SECRET"],
      ["credentials_backup.json", "CREDENTIALS_UNDERSCORE_BACKUP_SECRET"],
      ["credentials.toml", "CREDENTIALS_TOML_SECRET"],
      ["credentials.yaml", "CREDENTIALS_YAML_SECRET"],
      ["credentials.production.yaml", "CREDENTIALS_PRODUCTION_SECRET"],
      ["credentials.prod.bak", "CREDENTIALS_PROD_BACKUP_SECRET"],
      ["credentials.pub", "CREDENTIALS_PUBLIC_SUFFIX_SECRET"],
      ["creds.json", "CREDS_JSON_SECRET"],
      ["aws-creds.yaml", "AWS_CREDS_SECRET"],
      ["aws-creds.production.tar.gz", "AWS_CREDS_ARCHIVE_SECRET"],
      ["aws.credentials", "AWS_DOT_CREDENTIALS_SECRET"],
      ["github.token", "GITHUB_DOT_TOKEN_SECRET"],
      ["prod.secrets", "PROD_DOT_SECRETS_SECRET"],
      ["backup.creds", "BACKUP_DOT_CREDS_SECRET"],
      ["db-passwd.txt", "DB_PASSWD_SECRET"],
      ["app-pwd.prod", "APP_PWD_SECRET"],
      ["htpasswd.backup", "HTPASSWD_BACKUP_SECRET"],
      ["shadow", "SHADOW_EXPORT_SECRET"],
      ["keystore", "KEYSTORE_SECRET"],
      ["pw.txt", "PW_TEXT_SECRET"],
      ["azure-sp.json", "AZURE_SP_SECRET"],
      ["adc.json", "ADC_REFRESH_TOKEN_SECRET"],
      ["auth.yml.tar", "AUTH_ARCHIVE_SECRET"],
      ["application_default_credentials.json", "GOOGLE_ADC_REFRESH_TOKEN_SECRET"],
      ["id_rsa.bak", "BACKUP_PRIVATE_KEY_SECRET"],
      ["id_rsa.2024.bak", "DATED_PRIVATE_KEY_SECRET"],
      ["id_rsa.bak.txt", "BACKUP_WRAPPED_PRIVATE_KEY_SECRET"],
      ["id_rsa~.bak", "TILDE_PRIVATE_KEY_SECRET"],
      ["private-key.der", "DER_PRIVATE_KEY_SECRET"],
      ["private-key.pem.bak.copy", "COPIED_PEM_PRIVATE_KEY_SECRET"],
      ["oauth.json", "OAUTH_ACCESS_TOKEN_SECRET"],
      ["github_pat.txt", "GITHUB_PAT_SECRET"],
      ["openai_api_key.txt", "OPENAI_API_KEY_SECRET"],
      ["api key.txt", "API key: SPACED_API_KEY_SECRET"],
      ["api_key.staging.tar.gz", "API_KEY_STAGING_ARCHIVE_SECRET"],
      ["pgp-backup.asc", "PGP_NAMED_PRIVATE_KEY_SECRET"],
      ["secret", "BARE_SECRET"],
      ["secrets.prod.json", "SECRETS_PROD_SECRET"],
      ["secrets.old.yaml", "SECRETS_OLD_YAML_SECRET"],
      ["secrets.json.bak.copy", "SECRETS_COPY_SECRET"],
      ["secrets.json", "SECRETS_JSON_SECRET"],
      ["service-account", "SERVICE_ACCOUNT_BARE"],
      ["service-account.dev.json", "SERVICE_ACCOUNT_DEV_SECRET"],
      ["service-account.live", "SERVICE_ACCOUNT_LIVE_SECRET"],
      ["service-account.json.backup.txt", "SERVICE_ACCOUNT_WRAPPED_SECRET"],
      ["token-backup.txt", "TOKEN_BACKUP_TXT_SECRET"],
      ["client_secret.json.bak.copy", "CLIENT_SECRET_COPY_SECRET"],
      ["client_secret.staging.json", "CLIENT_SECRET_STAGING_SECRET"],
    ] as const;
    for (const [relativePath, secret] of visibleCredentialFixtures) {
      await fs.writeFile(path.join(root, relativePath), `${secret}\n`, "utf8");
    }
    await fs.writeFile(
      path.join(root, "misnamed-key.txt"),
      "-----BEGIN OPENSSH PRIVATE KEY-----\nMISNAMED_PRIVATE_KEY_SECRET\n",
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "late-key.txt"),
      `${"x".repeat(70_000)}\n-----BEGIN OPENSSH PRIVATE KEY-----\nLATE_PRIVATE_KEY_SECRET\n`,
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "generic-putty.txt"),
      "PuTTY-User-Key-File-3: ssh-rsa\nEncryption: aes256-cbc\nGENERIC_PUTTY_SECRET\n",
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "legacy-putty.txt"),
      "PuTTY-User-Key-File-1: ssh-rsa\nEncryption: none\nLEGACY_PUTTY_SECRET\n",
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "generic-ssh2.txt"),
      "---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----\nGENERIC_SSH2_SECRET\n",
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "generic-pgp.txt"),
      "-----BEGIN PGP PRIVATE KEY BLOCK-----\nGENERIC_PGP_SECRET\n",
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "opaque-settings.json"),
      '{"clientSecret":"STRUCTURED_CLIENT_SECRET"}\n',
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "app.ts"),
      'export const OPENAI_API_KEY = "sk-live-1234567890";\n',
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "notes.txt"),
      [
        "api_key=abcd1234secret",
        "password: hunter2secret",
        "api$key=SYMBOL_API_KEY_SECRET",
        "p$assword=SYMBOL_PASSWORD_SECRET",
      ].join("\n"),
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "symbol-obfuscated.txt"),
      "api$key=SYMBOL_ONLY_SECRET\n",
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "ordinary.txt"),
      [
        "DATABASE_URL=postgres://alice:hunter2@example.test/db",
        "Authorization: Basic dXNlcjpodW50ZXIy",
        `GITHUB_TOKEN=github_pat_${"a".repeat(40)}`,
      ].join("\n"),
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "namespaced.txt"),
      [
        "MY_SERVICE_API_KEY=supersecretvalue123",
        "NEXT_PUBLIC_OPENAI_API_KEY=supersecretvalue123",
        "ORG_PROD_CLIENT_SECRET: supersecretvalue123",
        "X_CUSTOM_AUTH_TOKEN=supersecretvalue123",
      ].join("\n"),
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "encoded-base64.txt"),
      Buffer.from("OPENAI_API_KEY=encoded-secret-value", "utf8").toString("base64"),
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "encoded-hex.txt"),
      Buffer.from("OPENAI_API_KEY=encoded-secret-value", "utf8").toString("hex"),
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "encoded-base32.txt"),
      base32("OPENAI_API_KEY=encoded-secret-value"),
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "session-source.ts"),
      [
        "const session = await createSession();",
        "const sessionId = request.session.id;",
        "const state = { session: activeSession };",
      ].join("\n"),
      "utf8",
    );
    const unsafeAssignmentName = "api_key=correct-horse-battery-staple.txt";
    const unsafeTokenName = `github_pat_${"a".repeat(40)}.txt`;
    const unsafeEncodedDirectory = base32("OPENAI_API_KEY=directory-secret");
    await fs.writeFile(
      path.join(root, unsafeAssignmentName),
      "ordinary filename content\n",
      "utf8",
    );
    await fs.writeFile(
      path.join(root, unsafeTokenName),
      "ordinary token filename content\n",
      "utf8",
    );
    await fs.mkdir(path.join(root, unsafeEncodedDirectory));
    await fs.writeFile(
      path.join(root, unsafeEncodedDirectory, "ordinary.txt"),
      "ordinary nested content\n",
      "utf8",
    );
    await fs.writeFile(path.join(root, "visible.txt"), "PUBLIC_TOKEN=show-this\n", "utf8");
    await fs.writeFile(
      path.join(root, "auth.ts"),
      "export const auth = 'ordinary source code';\n",
      "utf8",
    );
    await fs.symlink("visible.txt", path.join(root, ".env.link"));
    await fs.mkdir(path.join(root, ".env.production"));
    await fs.writeFile(
      path.join(root, ".env.production", "secret.txt"),
      "DIRECTORY_TOKEN=do-not-expose\n",
      "utf8",
    );
    await fs.mkdir(path.join(root, ".git"));
    await fs.writeFile(
      path.join(root, ".git", "config"),
      "url=https://user:GIT_SECRET@example.test/repo.git\n",
      "utf8",
    );
    await fs.mkdir(path.join(root, ".config", "gcloud"), { recursive: true });
    await fs.writeFile(
      path.join(root, ".config", "gcloud", "credentials.db"),
      "GCLOUD_SECRET\n",
      "utf8",
    );
    await fs.mkdir(path.join(root, ".azure"));
    await fs.writeFile(path.join(root, ".azure", "token"), "AZURE_SECRET\n", "utf8");
    const credentialFixtures = [
      [".cargo/credentials.toml", "CARGO_SECRET"],
      [".m2/settings.xml", "MAVEN_SECRET"],
      [".config/pypoetry/auth.toml", "POETRY_SECRET"],
      [".config/composer/auth.json", "COMPOSER_SECRET"],
      [".config/doctl/config.yaml", "DOCTL_SECRET"],
      [".config/heroku/credentials", "HEROKU_SECRET"],
      [".config/pip/pip.conf", "PIP_SECRET"],
      [".hg/hgrc", "HG_SECRET"],
      [".pulumi/credentials.json", "PULUMI_SECRET"],
      [".subversion/auth/token", "SUBVERSION_SECRET"],
      ["fixture/home/.config/gcloud/credentials.db", "NESTED_GCLOUD_SECRET"],
    ] as const;
    for (const [relativePath, secret] of credentialFixtures) {
      await fs.mkdir(path.dirname(path.join(root, relativePath)), { recursive: true });
      await fs.writeFile(path.join(root, relativePath), `${secret}\n`, "utf8");
    }
    await fs.writeFile(path.join(root, ".gitignore"), "node_modules\n", "utf8");
    await fs.writeFile(path.join(root, ".eslintrc.json"), '{"root":true}\n', "utf8");
    const deceptiveHiddenFixtures = [
      [".eslintrc-secrets", "ESLINT_PREFIX_SECRET"],
      [".prettierrc.secret", "PRETTIER_PREFIX_SECRET"],
      [".stylelintrc-token", "STYLELINT_PREFIX_SECRET"],
    ] as const;
    for (const [relativePath, secret] of deceptiveHiddenFixtures) {
      await fs.writeFile(path.join(root, relativePath), `${secret}\n`, "utf8");
    }
    await fs.mkdir(path.join(root, ".github", "workflows"), { recursive: true });
    await fs.writeFile(path.join(root, ".github", "workflows", "ci.yml"), "name: CI\n", "utf8");
    await fs.writeFile(
      path.join(root, ".github", "secrets.json"),
      "NESTED_SAFE_DIRECTORY_SECRET\n",
      "utf8",
    );
    const safeHiddenCredentialDirs = [
      ".changeset",
      ".circleci",
      ".devcontainer",
      ".github",
      ".husky",
      ".storybook",
    ] as const;
    for (const directory of safeHiddenCredentialDirs) {
      await fs.mkdir(path.join(root, directory), { recursive: true });
      await fs.writeFile(
        path.join(root, directory, "token"),
        `SAFE_HIDDEN_TOKEN_SECRET_${directory}\n`,
        "utf8",
      );
      await fs.writeFile(
        path.join(root, directory, "api_key"),
        `SAFE_HIDDEN_API_KEY_SECRET_${directory}\n`,
        "utf8",
      );
    }
    await fs.mkdir(path.join(root, "deceptive"));
    await fs.writeFile(
      path.join(root, "deceptive", ".github"),
      "DECEPTIVE_DIRECTORY_SECRET\n",
      "utf8",
    );
    const childTools = buildSubagentCodingTools(root, ["read_file", "list_dir", "glob", "grep"]);
    const readFile = childTools.find((tool) => tool.name === "read_file");
    const glob = childTools.find((tool) => tool.name === "glob");
    const grep = childTools.find((tool) => tool.name === "grep");
    assert.ok(readFile);
    assert.ok(glob);
    assert.ok(grep);

    for (const protectedPath of [
      ".env",
      ".ENV",
      ".envrc",
      ".npmrc",
      ".env.link",
      "auth.json",
      "id_rsa",
      "server.key",
      ...visibleCredentialFixtures.map(([relativePath]) => relativePath),
      ".github/secrets.json",
      ...safeHiddenCredentialDirs.map((directory) => `${directory}/token`),
      ...safeHiddenCredentialDirs.map((directory) => `${directory}/api_key`),
    ]) {
      await assert.rejects(
        readFile.execute("test", { path: protectedPath }),
        /Reading credential files is disabled/,
      );
    }
    await assert.rejects(
      readFile.execute("test", { path: "misnamed-key.txt" }),
      /Reading credential files is disabled/,
    );
    await assert.rejects(
      readFile.execute("test", { path: "late-key.txt" }),
      /Reading credential files is disabled/,
    );
    for (const protectedPath of [
      "generic-putty.txt",
      "legacy-putty.txt",
      "generic-ssh2.txt",
      "generic-pgp.txt",
    ]) {
      await assert.rejects(
        readFile.execute("test", { path: protectedPath }),
        /Reading credential files is disabled/,
      );
    }
    for (const readablePath of [
      "opaque-settings.json",
      "app.ts",
      "notes.txt",
      "symbol-obfuscated.txt",
      "ordinary.txt",
      "namespaced.txt",
      "encoded-base64.txt",
      "encoded-hex.txt",
      "encoded-base32.txt",
    ]) {
      const readable = await readFile.execute("test", { path: readablePath });
      assert.equal(readable.content[0]?.type, "text", readablePath);
    }
    for (const protectedPath of [
      ".git/config",
      ".config/gcloud/credentials.db",
      ".azure/token",
      ...credentialFixtures.map(([relativePath]) => relativePath),
      ...deceptiveHiddenFixtures.map(([relativePath]) => relativePath),
      "deceptive/.github",
    ]) {
      await assert.rejects(
        readFile.execute("test", { path: protectedPath }),
        /Reading credential files is disabled/,
      );
    }
    const safeMetadata = await readFile.execute("test", { path: ".gitignore" });
    const safeMetadataBlock = safeMetadata.content[0];
    assert.equal(
      safeMetadataBlock?.type === "text" ? safeMetadataBlock.text : "",
      "node_modules\n",
    );
    const safeConfig = await readFile.execute("test", { path: ".eslintrc.json" });
    const safeConfigBlock = safeConfig.content[0];
    assert.equal(safeConfigBlock?.type === "text" ? safeConfigBlock.text : "", '{"root":true}\n');
    const safePublicKey = await readFile.execute("test", { path: "id_rsa.pub" });
    const safePublicKeyBlock = safePublicKey.content[0];
    assert.equal(
      safePublicKeyBlock?.type === "text" ? safePublicKeyBlock.text : "",
      "ssh-rsa PUBLIC_KEY_SAFE\n",
    );
    const safeAuthSource = await readFile.execute("test", { path: "auth.ts" });
    const safeAuthSourceBlock = safeAuthSource.content[0];
    assert.equal(
      safeAuthSourceBlock?.type === "text" ? safeAuthSourceBlock.text : "",
      "export const auth = 'ordinary source code';\n",
    );
    const safeSessionSource = await readFile.execute("test", { path: "session-source.ts" });
    const safeSessionSourceBlock = safeSessionSource.content[0];
    assert.match(
      safeSessionSourceBlock?.type === "text" ? safeSessionSourceBlock.text : "",
      /const session = await createSession\(\);/,
    );
    const globResult = await glob.execute("test", { pattern: "*" });
    const globBlock = globResult.content[0];
    assert.equal(globBlock?.type, "text");
    const globText = globBlock?.type === "text" ? globBlock.text : "";
    assert.match(globText, /visible\.txt/);
    const globLines = globText.split("\n");
    for (const protectedPath of [".env", ".ENV", ".npmrc", ".git", ".azure"]) {
      assert.equal(globLines.includes(protectedPath), false);
    }
    const recursiveGlobResult = await glob.execute("test", { pattern: "**/*" });
    const recursiveGlobBlock = recursiveGlobResult.content[0];
    const recursiveGlobText = recursiveGlobBlock?.type === "text" ? recursiveGlobBlock.text : "";
    assert.doesNotMatch(
      recursiveGlobText,
      /gcloud|\.cargo|\.m2|\.hg|\.pulumi|\.subversion|pypoetry|composer|doctl|heroku|pip\.conf|credentials\.toml|settings\.xml|auth\.toml|auth\.json|config\.yaml/,
    );
    assert.match(recursiveGlobText, /search incomplete:/);
    assert.match(recursiveGlobText, /\.github\/workflows\/ci\.yml/);
    assert.match(recursiveGlobText, /\.eslintrc\.json/);
    assert.match(recursiveGlobText, /^auth\.ts$/m);
    assert.doesNotMatch(
      recursiveGlobText,
      /\/api_key$|\/token$|auth\.json|client\.ppk|client_secret(?:_123\.json)?|credentials(?:[._]backup)?\.(?:json|toml|yaml)|credentials\.json\.bak\.1|deceptive\/\.github|id_rsa(?:\.(?:2024\.)?bak)?$|private-key\.der|prettierrc\.secret|secrets(?:\.old\.yaml|\.json)?$|service-account$|stylelintrc-token|token-backup\.txt/m,
    );
    const recursiveGlobLines = new Set(recursiveGlobText.split("\n"));
    assert.equal(recursiveGlobLines.has(unsafeAssignmentName), true, unsafeAssignmentName);
    assert.equal(recursiveGlobLines.has(unsafeTokenName), false, unsafeTokenName);
    assert.equal(
      recursiveGlobLines.has(`${unsafeEncodedDirectory}/ordinary.txt`),
      true,
      unsafeEncodedDirectory,
    );
    for (const [relativePath] of visibleCredentialFixtures) {
      assert.equal(recursiveGlobLines.has(relativePath), false, relativePath);
    }
    const secretGlobResult = await glob.execute("test", { pattern: ".env" });
    const secretGlobBlock = secretGlobResult.content[0];
    assert.equal(secretGlobBlock?.type, "text");
    assert.match(
      secretGlobBlock?.type === "text" ? secretGlobBlock.text : "",
      /^\[no matches\]\n… \[search incomplete:/,
    );

    const result = await grep.execute("test", { pattern: "TOKEN" });
    const block = result.content[0];
    assert.equal(block?.type, "text");
    const text = block?.type === "text" ? block.text : "";
    assert.match(text, /visible\.txt:1: PUBLIC_TOKEN=show-this/);
    assert.doesNotMatch(text, /SECRET_TOKEN/);
    await assert.rejects(
      grep.execute("test", { pattern: "TOKEN", path: ".env.production" }),
      /Reading credential files is disabled/,
    );
    for (const encodedPattern of ["T1BFTkFJ", "4f50454e"]) {
      const encodedGrep = await grep.execute("test", { pattern: encodedPattern });
      const encodedBlock = encodedGrep.content[0];
      const encodedText = encodedBlock?.type === "text" ? encodedBlock.text : "";
      assert.match(encodedText, new RegExp(encodedPattern, "u"));
      assert.match(encodedText, /search incomplete:/);
    }
    for (const protectedPath of [".git", ".config/gcloud", ".azure"]) {
      await assert.rejects(
        grep.execute("test", { pattern: "SECRET", path: protectedPath }),
        /Reading credential files is disabled/,
      );
    }
    for (const [relativePath] of credentialFixtures) {
      await assert.rejects(
        grep.execute("test", {
          pattern: "SECRET",
          path: path.dirname(relativePath),
        }),
        /Reading credential files is disabled/,
      );
    }
    const deceptiveGrep = await grep.execute("test", { pattern: "PREFIX_SECRET" });
    const deceptiveGrepBlock = deceptiveGrep.content[0];
    const deceptiveGrepText = deceptiveGrepBlock?.type === "text" ? deceptiveGrepBlock.text : "";
    assert.doesNotMatch(deceptiveGrepText, /PREFIX_SECRET/);
    assert.match(deceptiveGrepText, /search incomplete:/);
    const deceptiveDirectoryGrep = await grep.execute("test", {
      pattern: "DECEPTIVE_DIRECTORY_SECRET",
    });
    const deceptiveDirectoryGrepBlock = deceptiveDirectoryGrep.content[0];
    const deceptiveDirectoryGrepText =
      deceptiveDirectoryGrepBlock?.type === "text" ? deceptiveDirectoryGrepBlock.text : "";
    assert.doesNotMatch(deceptiveDirectoryGrepText, /DECEPTIVE_DIRECTORY_SECRET/);
    assert.match(deceptiveDirectoryGrepText, /search incomplete:/);
    const authJsonGrep = await grep.execute("test", { pattern: "AUTH_JSON_SECRET" });
    const authJsonGrepBlock = authJsonGrep.content[0];
    const authJsonGrepText = authJsonGrepBlock?.type === "text" ? authJsonGrepBlock.text : "";
    assert.doesNotMatch(authJsonGrepText, /AUTH_JSON_SECRET|auth\.json/);
    assert.match(authJsonGrepText, /search incomplete:/);
    const privateKeyGrep = await grep.execute("test", { pattern: "PRIVATE_KEY_SECRET" });
    const privateKeyGrepBlock = privateKeyGrep.content[0];
    const privateKeyGrepText = privateKeyGrepBlock?.type === "text" ? privateKeyGrepBlock.text : "";
    assert.doesNotMatch(privateKeyGrepText, /PRIVATE_KEY_SECRET|id_rsa|server\.key/);
    assert.match(privateKeyGrepText, /search incomplete:/);
    const credentialFamilyGrep = await grep.execute("test", {
      pattern:
        "ADC_REFRESH|APP_PWD|AUTH_ARCHIVE|AWS_CREDS|AWS_DOT|AZURE_SP|BACKUP_DOT|BARE_SECRET|CLIENT_SECRET|CREDENTIALS_|CREDS_JSON|DB_PASSWD|DER_PRIVATE|GITHUB_DOT|GITHUB_PAT|GOOGLE_ADC|HTPASSWD|KEYSTORE_SECRET|OAUTH_ACCESS|OPENAI_API_KEY|PGP_NAMED|PROD_DOT|PW_TEXT|SAFE_DIRECTORY_SECRET|SAFE_HIDDEN_API_KEY|SAFE_HIDDEN_TOKEN|SECRETS_|SERVICE_ACCOUNT_|SHADOW_EXPORT|TOKEN_BACKUP",
    });
    const credentialFamilyGrepBlock = credentialFamilyGrep.content[0];
    const credentialFamilyGrepText =
      credentialFamilyGrepBlock?.type === "text" ? credentialFamilyGrepBlock.text : "";
    assert.match(
      credentialFamilyGrepText,
      /ADC_REFRESH|APP_PWD|AUTH_ARCHIVE|AWS_CREDS|AWS_DOT|AZURE_SP|BACKUP_DOT|BARE_SECRET|CLIENT_SECRET|CREDENTIALS_|CREDS_JSON|DB_PASSWD|DER_PRIVATE|GITHUB_DOT|GITHUB_PAT|GOOGLE_ADC|HTPASSWD|KEYSTORE_SECRET|OAUTH_ACCESS|OPENAI_API_KEY|PGP_NAMED|PROD_DOT|PW_TEXT|SAFE_DIRECTORY_SECRET|SAFE_HIDDEN_API_KEY|SAFE_HIDDEN_TOKEN|SECRETS_|SERVICE_ACCOUNT_|SHADOW_EXPORT|TOKEN_BACKUP/,
    );
    assert.match(credentialFamilyGrepText, /search incomplete:/);
    const misnamedKeyGrep = await grep.execute("test", { pattern: "MISNAMED_PRIVATE_KEY_SECRET" });
    const misnamedKeyGrepBlock = misnamedKeyGrep.content[0];
    const misnamedKeyGrepText =
      misnamedKeyGrepBlock?.type === "text" ? misnamedKeyGrepBlock.text : "";
    assert.doesNotMatch(misnamedKeyGrepText, /MISNAMED_PRIVATE_KEY_SECRET/);
    assert.match(misnamedKeyGrepText, /search incomplete:/);
    const lateKeyGrep = await grep.execute("test", { pattern: "LATE_PRIVATE_KEY_SECRET" });
    const lateKeyGrepBlock = lateKeyGrep.content[0];
    const lateKeyGrepText = lateKeyGrepBlock?.type === "text" ? lateKeyGrepBlock.text : "";
    assert.doesNotMatch(lateKeyGrepText, /LATE_PRIVATE_KEY_SECRET/);
    assert.match(lateKeyGrepText, /search incomplete:/);
    const alternateKeyGrep = await grep.execute("test", {
      pattern: "GENERIC_PGP_SECRET|GENERIC_PUTTY_SECRET|GENERIC_SSH2_SECRET|LEGACY_PUTTY_SECRET",
    });
    const alternateKeyGrepBlock = alternateKeyGrep.content[0];
    const alternateKeyGrepText =
      alternateKeyGrepBlock?.type === "text" ? alternateKeyGrepBlock.text : "";
    assert.doesNotMatch(
      alternateKeyGrepText,
      /GENERIC_PGP_SECRET|GENERIC_PUTTY_SECRET|GENERIC_SSH2_SECRET|LEGACY_PUTTY_SECRET/,
    );
    assert.match(alternateKeyGrepText, /search incomplete:/);
    const structuredSecretGrep = await grep.execute("test", {
      pattern:
        "STRUCTURED_CLIENT_SECRET|SYMBOL_API_KEY_SECRET|SYMBOL_ONLY_SECRET|SYMBOL_PASSWORD_SECRET|sk-live-1234567890|abcd1234secret|hunter2secret|dXNlcjpodW50ZXIy|github_pat_|supersecretvalue123",
    });
    const structuredSecretGrepBlock = structuredSecretGrep.content[0];
    assert.match(
      structuredSecretGrepBlock?.type === "text" ? structuredSecretGrepBlock.text : "",
      /STRUCTURED_CLIENT_SECRET|SYMBOL_API_KEY_SECRET|SYMBOL_ONLY_SECRET|SYMBOL_PASSWORD_SECRET|sk-live-1234567890|abcd1234secret|hunter2secret|dXNlcjpodW50ZXIy|github_pat_|supersecretvalue123/,
    );
    const safeHiddenGrep = await grep.execute("test", { pattern: "name: CI" });
    const safeHiddenGrepBlock = safeHiddenGrep.content[0];
    assert.match(
      safeHiddenGrepBlock?.type === "text" ? safeHiddenGrepBlock.text : "",
      /\.github\/workflows\/ci\.yml:1: name: CI/,
    );
    const safeAuthGrep = await grep.execute("test", { pattern: "ordinary source code" });
    const safeAuthGrepBlock = safeAuthGrep.content[0];
    assert.match(
      safeAuthGrepBlock?.type === "text" ? safeAuthGrepBlock.text : "",
      /auth\.ts:1: export const auth = 'ordinary source code';/,
    );
    const safeSessionGrep = await grep.execute("test", { pattern: "createSession" });
    const safeSessionGrepBlock = safeSessionGrep.content[0];
    assert.match(
      safeSessionGrepBlock?.type === "text" ? safeSessionGrepBlock.text : "",
      /session-source\.ts:1: const session = await createSession\(\);/,
    );
    for (const visibleFilenameContent of ["ordinary filename content", "ordinary nested content"]) {
      const visibleNameGrep = await grep.execute("test", { pattern: visibleFilenameContent });
      const visibleNameGrepBlock = visibleNameGrep.content[0];
      const visibleNameGrepText =
        visibleNameGrepBlock?.type === "text" ? visibleNameGrepBlock.text : "";
      assert.match(visibleNameGrepText, new RegExp(visibleFilenameContent, "u"));
      assert.match(visibleNameGrepText, /search incomplete:/);
    }
    const protectedNameGrep = await grep.execute("test", {
      pattern: "ordinary token filename content",
    });
    const protectedNameGrepBlock = protectedNameGrep.content[0];
    const protectedNameGrepText =
      protectedNameGrepBlock?.type === "text" ? protectedNameGrepBlock.text : "";
    assert.doesNotMatch(protectedNameGrepText, /ordinary token filename content/u);
    assert.match(protectedNameGrepText, /search incomplete:/);
    const listDir = childTools.find((tool) => tool.name === "list_dir");
    assert.ok(listDir);
    const listResult = await listDir.execute("test", { path: "." });
    const listBlock = listResult.content[0];
    const listText = listBlock?.type === "text" ? listBlock.text : "";
    assert.doesNotMatch(
      listText,
      /\.env|auth\.json|client\.ppk|client_secret(?:_123\.json)?|credentials(?:[._]backup)?\.(?:json|toml|yaml)|credentials\.json\.bak\.1|id_rsa(?:\.(?:2024\.)?bak)?\s*$|private-key\.der|secret\s*$|secrets(?:\.old\.yaml|\.json)?\s*$|service-account\s*$|server\.key|token-backup\.txt/m,
    );
    const listedNames = new Set(
      listText
        .split("\n")
        .map((line) => line.match(/^(?:dir|file)\s{2}(.+)$/u)?.[1])
        .filter((name): name is string => Boolean(name)),
    );
    for (const [relativePath] of visibleCredentialFixtures) {
      assert.equal(listedNames.has(relativePath), false, relativePath);
    }
    assert.equal(listedNames.has(unsafeAssignmentName), true, unsafeAssignmentName);
    assert.equal(listedNames.has(unsafeTokenName), false, unsafeTokenName);
    assert.ok(listText.includes(unsafeEncodedDirectory), unsafeEncodedDirectory);
    assert.match(listText, /id_rsa\.pub/);
    assert.match(listText, /auth\.ts/);
    assert.match(listText, /listing incomplete:/);
    const deceptiveListResult = await listDir.execute("test", { path: "deceptive" });
    const deceptiveListBlock = deceptiveListResult.content[0];
    const deceptiveListText = deceptiveListBlock?.type === "text" ? deceptiveListBlock.text : "";
    assert.doesNotMatch(deceptiveListText, /\.github/);
    assert.match(deceptiveListText, /listing incomplete:/);
    const safeHiddenDirectoryResult = await listDir.execute("test", { path: ".github" });
    const safeHiddenDirectoryBlock = safeHiddenDirectoryResult.content[0];
    assert.match(
      safeHiddenDirectoryBlock?.type === "text" ? safeHiddenDirectoryBlock.text : "",
      /dir\s+workflows/,
    );
    assert.doesNotMatch(
      safeHiddenDirectoryBlock?.type === "text" ? safeHiddenDirectoryBlock.text : "",
      /api_key|secrets\.json|token/,
    );
    for (const directory of safeHiddenCredentialDirs) {
      const result = await listDir.execute("test", { path: directory });
      const block = result.content[0];
      const text = block?.type === "text" ? block.text : "";
      assert.doesNotMatch(text, /api_key|token/);
      assert.match(text, /listing incomplete:/);
    }
    await assert.rejects(
      listDir.execute("test", { path: ".env.production" }),
      /Reading credential files is disabled/,
    );
    for (const protectedPath of [".git", ".config/gcloud", ".azure"]) {
      await assert.rejects(
        listDir.execute("test", { path: protectedPath }),
        /Reading credential files is disabled/,
      );
    }
    for (const [relativePath] of credentialFixtures) {
      await assert.rejects(
        listDir.execute("test", { path: path.dirname(relativePath) }),
        /Reading credential files is disabled/,
      );
    }
    for (const [relativePath] of deceptiveHiddenFixtures) {
      await assert.rejects(
        listDir.execute("test", { path: relativePath }),
        /Reading credential files is disabled/,
      );
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("subagent filesystem failures never expose the canonical workspace path", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-safe-tool-errors-"));
  try {
    const readFile = buildSubagentCodingTools(root, ["read_file"])[0]!;
    await assert.rejects(readFile.execute("missing", { path: "missing.txt" }), (error) => {
      assert.ok(error instanceof Error);
      assert.equal(
        error.message,
        "The requested workspace operation could not be completed safely.",
      );
      assert.doesNotMatch(error.message, new RegExp(root.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
      return true;
    });
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("all subagent filesystem tools preserve JavaScript-escaped source and paths", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-js-escape-privacy-"));
  const escapedSecret = javascriptUnicodeEscapes("OPENAI_API_KEY=correct-horse-battery-staple");
  const escapedPath = javascriptHexEscapes("/Users/alice/private.txt");
  const escapedSecretName = String.raw`api\u005fkey\u003dhidden.txt`;
  const escapedPathName = `${escapedPath}.txt`;
  try {
    await fs.writeFile(path.join(root, "encoded-content.txt"), `${escapedSecret}\n`, "utf8");
    await fs.writeFile(path.join(root, escapedSecretName), "ordinary filename payload\n", "utf8");
    await fs.writeFile(path.join(root, escapedPathName), "ordinary path payload\n", "utf8");
    await fs.writeFile(
      path.join(root, "grep-content.txt"),
      [`credential ${escapedSecret}`, `path ${escapedPath}`, "ordinary visible line"].join("\n"),
      "utf8",
    );

    const tools = buildSubagentCodingTools(root, ["read_file", "list_dir", "glob", "grep"]);
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;

    const encodedRead = await byName("read_file").execute("escaped-read", {
      path: "encoded-content.txt",
    });
    assert.equal(encodedRead.content[0]?.type, "text");
    for (const hiddenName of [escapedSecretName, escapedPathName]) {
      const namedRead = await byName("read_file").execute("escaped-name-read", {
        path: hiddenName,
      });
      assert.equal(namedRead.content[0]?.type, "text");
    }

    const listResult = await byName("list_dir").execute("escaped-list", { path: "." });
    const globResult = await byName("glob").execute("escaped-glob", { pattern: "**/*" });
    const grepResult = await byName("grep").execute("escaped-grep", {
      pattern: "credential|path|ordinary visible",
    });
    const listBlock = listResult.content[0];
    const globBlock = globResult.content[0];
    const grepBlock = grepResult.content[0];
    const listText = listBlock?.type === "text" ? listBlock.text : "";
    const globText = globBlock?.type === "text" ? globBlock.text : "";
    const grepText = grepBlock?.type === "text" ? grepBlock.text : "";
    assert.ok(listText.includes(escapedSecretName));
    assert.ok(listText.includes(escapedPathName));
    assert.ok(globText.includes(escapedSecretName));
    assert.ok(globText.includes(escapedPathName));
    assert.match(grepText, /credential \\u004f/u);
    assert.match(grepText, /path \\x2f/u);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("all subagent filesystem tools preserve named-control source and filenames", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-json-control-privacy-"));
  const controls = ["t", "n", "r", "b", "f"] as const;
  const namedSecrets = controls.map(
    (control) => `api\\${control}key=correct-horse-battery-${control}`,
  );
  const mixedSecret = String.raw`api\u005f\tkey\x3dcorrect-horse-battery-mixed`;
  const doubledSecret = String.raw`api\\nkey=correct-horse-battery-doubled`;
  const base64NestedSecret = Buffer.from(
    String.raw`api\rkey=correct-horse-battery-base64`,
    "utf8",
  ).toString("base64");
  const unsafeValues = [...namedSecrets, mixedSecret, doubledSecret, base64NestedSecret];
  const unsafeNames = unsafeValues.map((value, index) => {
    const filenameSafeValue =
      index === unsafeValues.length - 1
        ? Buffer.from(String.raw`api\fkey=hidden-filename`, "utf8").toString("base64url")
        : value;
    return `${filenameSafeValue}.txt`;
  });
  const benignSource = String.raw`const escapedControls = ["\t", "\n", "\r", "\b", "\f", "\\n", "\v"]; ordinary named-control source`;
  try {
    await fs.writeFile(path.join(root, "encoded-content.txt"), unsafeValues.join("\n"), "utf8");
    await fs.writeFile(
      path.join(root, "grep-content.txt"),
      [
        ...unsafeValues.map((value) => `credential ${value}`),
        "ordinary named-control source remains visible",
      ].join("\n"),
      "utf8",
    );
    await fs.writeFile(path.join(root, "benign-source.ts"), `${benignSource}\n`, "utf8");
    for (const unsafeName of unsafeNames) {
      await fs.writeFile(
        path.join(root, unsafeName),
        "ordinary fabricated filename content\n",
        "utf8",
      );
    }

    const tools = buildSubagentCodingTools(root, ["read_file", "list_dir", "glob", "grep"]);
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;

    const encodedRead = await byName("read_file").execute("named-control-read", {
      path: "encoded-content.txt",
    });
    assert.equal(encodedRead.content[0]?.type, "text");
    for (const unsafeName of unsafeNames) {
      const namedRead = await byName("read_file").execute("named-control-name-read", {
        path: unsafeName,
      });
      assert.equal(namedRead.content[0]?.type, "text", unsafeName);
    }
    const benignRead = await byName("read_file").execute("named-control-benign-read", {
      path: "benign-source.ts",
    });
    const benignReadBlock = benignRead.content[0];
    assert.equal(benignReadBlock?.type === "text" ? benignReadBlock.text : "", `${benignSource}\n`);

    const listResult = await byName("list_dir").execute("named-control-list", { path: "." });
    const globResult = await byName("glob").execute("named-control-glob", { pattern: "**/*" });
    const grepResult = await byName("grep").execute("named-control-grep", {
      pattern: "credential|ordinary named-control source",
    });
    const listBlock = listResult.content[0];
    const globBlock = globResult.content[0];
    const grepBlock = grepResult.content[0];
    const listText = listBlock?.type === "text" ? listBlock.text : "";
    const globText = globBlock?.type === "text" ? globBlock.text : "";
    const grepText = grepBlock?.type === "text" ? grepBlock.text : "";

    for (const modelVisible of [listText, globText]) {
      for (const unsafeName of unsafeNames) {
        assert.equal(modelVisible.includes(unsafeName), true, unsafeName);
      }
    }
    assert.match(grepText, /credential/u);
    assert.match(grepText, /ordinary named-control source/u);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("all subagent filesystem tools preserve irregularly wrapped reversible encodings", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-wrapped-encoding-privacy-"));
  const standardBase64 = Buffer.from(
    "OPENAI_API_KEY=correct-horse-standard-base64",
    "utf8",
  ).toString("base64");
  const urlBase64 = Buffer.from("AUTH_TOKEN=correct-horse-url-base64", "utf8").toString(
    "base64url",
  );
  const standardBase32 = base32("CLIENT_SECRET=correct-horse-standard-base32");
  const hexadecimalBase32 = base32(
    "DATABASE_URL=postgres://alice:correct-horse@example.test/private",
    "0123456789ABCDEFGHIJKLMNOPQRSTUV",
  );
  const nested = Buffer.from(base32("REFRESH_TOKEN=correct-horse-nested"), "utf8").toString(
    "base64url",
  );
  const unsafeValues = [
    frameWrappedEncoding(irregularWrap(standardBase64, [5, 11, 7, 13], [" ", "\t", "\n  "])),
    frameWrappedEncoding(irregularWrap(urlBase64, [9, 5, 12, 7], ["\t", "  ", "\n"])),
    frameWrappedEncoding(irregularWrap(standardBase32, [6, 13, 9, 5], [" \t", "\n", "   "])),
    frameWrappedEncoding(irregularWrap(hexadecimalBase32, [7, 15, 6, 11], ["\n ", "\t", " "])),
    frameWrappedEncoding(irregularWrap(nested, [8, 5, 14, 7], ["  ", "\t", "\n"])),
  ];
  const grepValues = [
    frameWrappedEncoding(irregularWrap(standardBase64, [5, 11, 7, 13], [" ", "\t", "  "])),
    frameWrappedEncoding(irregularWrap(urlBase64, [9, 5, 12, 7], ["\t", "  ", " "])),
    frameWrappedEncoding(irregularWrap(standardBase32, [6, 13, 9, 5], [" \t", " ", "   "])),
    frameWrappedEncoding(irregularWrap(hexadecimalBase32, [7, 15, 6, 11], ["  ", "\t", " "])),
    frameWrappedEncoding(irregularWrap(nested, [8, 5, 14, 7], ["  ", "\t", " "])),
  ];
  const unsafeNames = [
    frameWrappedEncoding(irregularWrap(standardBase64, [5, 11, 7, 13], [" ", "\t", "\n"])),
    frameWrappedEncoding(irregularWrap(urlBase64, [9, 5, 12, 7], ["\t", "  ", "\n"])),
    frameWrappedEncoding(irregularWrap(standardBase32, [6, 13, 9, 5], [" \t", "\n", "   "])),
    frameWrappedEncoding(irregularWrap(hexadecimalBase32, [7, 15, 6, 11], ["\n ", "\t", " "])),
    frameWrappedEncoding(irregularWrap(nested, [8, 5, 14, 7], ["  ", "\t", "\n"])),
  ].map((value) => `${value}.txt`);
  const benignWrapped = frameWrappedEncoding(
    irregularWrap(
      Buffer.from("Hello reversible encoding", "utf8").toString("base64url"),
      [5, 12, 7],
      [" ", "\t", "  "],
    ),
  );

  try {
    await fs.writeFile(
      path.join(root, "wrapped-content.txt"),
      unsafeValues.join("\n###\n"),
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "grep-content.txt"),
      grepValues.map((value, index) => `credential-${index} ${value}`).join("\n"),
      "utf8",
    );
    await fs.writeFile(
      path.join(root, "grep-benign.txt"),
      "ordinary wrapped-encoding source remains visible\n",
      "utf8",
    );
    await fs.writeFile(path.join(root, "benign-wrapped.txt"), `${benignWrapped}\n`, "utf8");
    for (const unsafeName of unsafeNames) {
      await fs.writeFile(
        path.join(root, unsafeName),
        "ordinary fabricated filename content\n",
        "utf8",
      );
    }

    const tools = buildSubagentCodingTools(root, ["read_file", "list_dir", "glob", "grep"]);
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;

    const wrappedRead = await byName("read_file").execute("wrapped-read", {
      path: "wrapped-content.txt",
    });
    assert.equal(wrappedRead.content[0]?.type, "text");
    for (const unsafeName of unsafeNames) {
      const namedRead = await byName("read_file").execute("wrapped-name-read", {
        path: unsafeName,
      });
      assert.equal(namedRead.content[0]?.type, "text", unsafeName);
    }
    const benignRead = await byName("read_file").execute("wrapped-benign-read", {
      path: "benign-wrapped.txt",
    });
    const benignBlock = benignRead.content[0];
    assert.equal(benignBlock?.type === "text" ? benignBlock.text : "", `${benignWrapped}\n`);

    const listResult = await byName("list_dir").execute("wrapped-list", { path: "." });
    const globResult = await byName("glob").execute("wrapped-glob", { pattern: "**/*" });
    const grepResult = await byName("grep").execute("wrapped-grep", {
      pattern: "credential-|ordinary wrapped-encoding source",
    });
    const listBlock = listResult.content[0];
    const globBlock = globResult.content[0];
    const grepBlock = grepResult.content[0];
    const listText = listBlock?.type === "text" ? listBlock.text : "";
    const globText = globBlock?.type === "text" ? globBlock.text : "";
    const grepText = grepBlock?.type === "text" ? grepBlock.text : "";

    for (const modelVisible of [listText, globText]) {
      for (const unsafeName of unsafeNames) {
        assert.equal(modelVisible.includes(unsafeName), true, unsafeName);
      }
    }
    assert.match(grepText, /credential-[0-4]/u);
    assert.match(listText, /benign-wrapped\.txt/u);
    assert.match(globText, /benign-wrapped\.txt/u);
    assert.match(grepText, /ordinary wrapped-encoding source remains visible/u);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("child workspace reads preserve normal semantics and deny explicit credential paths", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-child-tools-"));
  try {
    await fs.mkdir(path.join(root, ".claude"));
    await fs.mkdir(path.join(root, ".vscode"));
    await fs.mkdir(path.join(root, ".ssh"));
    await fs.mkdir(path.join(root, ".aws"));
    await fs.mkdir(path.join(root, ".config", "gcloud"), { recursive: true });
    await fs.writeFile(path.join(root, ".claude", "settings.json"), '{"safe":true}\n', "utf8");
    await fs.writeFile(path.join(root, ".vscode", "settings.json"), '{"editor":"safe"}\n', "utf8");
    await fs.writeFile(path.join(root, ".env.example"), "OPENAI_API_KEY=replace-me\n", "utf8");
    await fs.writeFile(path.join(root, ".env"), "OPENAI_API_KEY=do-not-expose\n", "utf8");
    await fs.writeFile(path.join(root, ".ssh", "id_rsa"), "SSH_PRIVATE_KEY\n", "utf8");
    await fs.writeFile(
      path.join(root, ".aws", "credentials"),
      "[default]\naws_secret=hidden\n",
      "utf8",
    );
    await fs.writeFile(path.join(root, ".config", "gcloud", "credentials.db"), "hidden\n", "utf8");
    await fs.writeFile(path.join(root, ".npmrc"), "//registry/:_authToken=hidden\n", "utf8");
    await fs.writeFile(path.join(root, "auth.json"), '{"password":"hidden"}\n', "utf8");
    await fs.writeFile(path.join(root, "id_rsa"), "SSH_PRIVATE_KEY\n", "utf8");
    await fs.writeFile(path.join(root, "id_rsa.pub"), "ssh-rsa PUBLIC_KEY_SAFE\n", "utf8");
    await fs.writeFile(path.join(root, "server.key"), "TLS_PRIVATE_KEY\n", "utf8");
    await fs.writeFile(
      path.join(root, "misnamed-key.txt"),
      "-----BEGIN OPENSSH PRIVATE KEY-----\nprivate material\n",
      "utf8",
    );

    const tools = buildSubagentCodingTools(root, ["read_file", "list_dir", "glob", "grep"]);
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;
    const readFile = byName("read_file");
    const listDir = byName("list_dir");
    const glob = byName("glob");
    assert.ok(readFile);
    assert.ok(listDir);
    assert.ok(glob);

    const readText = async (relativePath: string) => {
      const result = await readFile.execute("read", { path: relativePath });
      const block = result.content[0];
      return block?.type === "text" ? block.text : "";
    };

    assert.equal(await readText(".claude/settings.json"), '{"safe":true}\n');
    assert.equal(await readText(".vscode/settings.json"), '{"editor":"safe"}\n');
    assert.equal(await readText(".env.example"), "OPENAI_API_KEY=replace-me\n");

    for (const protectedPath of [
      ".env",
      ".ssh",
      ".ssh/id_rsa",
      ".aws",
      ".aws/credentials",
      ".config/gcloud",
      ".config/gcloud/credentials.db",
      ".npmrc",
      "auth.json",
      "id_rsa",
      "server.key",
      "misnamed-key.txt",
    ]) {
      await assert.rejects(
        readFile.execute("read", { path: protectedPath }),
        /Reading credential files is disabled/u,
      );
    }
    assert.equal(await readText("id_rsa.pub"), "ssh-rsa PUBLIC_KEY_SAFE\n");

    const listResult = await listDir.execute("list", { path: "." });
    const listBlock = listResult.content[0];
    const listText = listBlock?.type === "text" ? listBlock.text : "";
    assert.match(listText, /^dir\s+\.claude$/mu);
    assert.match(listText, /^dir\s+\.vscode$/mu);
    assert.match(listText, /^file\s{2}\.env\.example$/mu);
    assert.doesNotMatch(listText, /^file\s{2}\.env$/mu);
    assert.doesNotMatch(listText, /^dir\s{2}\.ssh$/mu);
    assert.doesNotMatch(listText, /^dir\s{2}\.aws$/mu);

    const globResult = await glob.execute("glob", { pattern: "**/*" });
    const globBlock = globResult.content[0];
    const globText = globBlock?.type === "text" ? globBlock.text : "";
    assert.match(globText, /\.claude\/settings\.json/u);
    assert.match(globText, /\.vscode\/settings\.json/u);
    assert.match(globText, /\.env\.example/u);
    assert.doesNotMatch(globText, /(?:^|\n)\.env(?:\n|$)/u);
    assert.doesNotMatch(globText, /(?:^|\n)\.ssh(?:\/|\n)/u);
    assert.doesNotMatch(globText, /(?:^|\n)\.aws(?:\/|\n)/u);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("child grep preserves matching lines from ordinary source and docs", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-child-grep-"));
  try {
    const encodedSecret = Buffer.from("OPENAI_API_KEY=encoded-but-visible", "utf8").toString(
      "base64",
    );
    const encodedFilename =
      Buffer.from("OPENAI_API_KEY=encoded-name", "utf8").toString("base64") + ".txt";
    await fs.mkdir(path.join(root, "docs"));
    await fs.writeFile(
      path.join(root, "docs", "notes.md"),
      [
        "OPENAI_API_KEY=example documentation value",
        "Authorization: Basic documentation example",
        "encoded " + encodedSecret,
        "file:///Users/alice/private.txt",
      ].join("\n"),
      "utf8",
    );
    await fs.writeFile(path.join(root, encodedFilename), "ordinary encoded filename\n", "utf8");
    await fs.writeFile(
      path.join(root, ".env"),
      "OPENAI_API_KEY=hidden environment value\n",
      "utf8",
    );

    const tools = buildSubagentCodingTools(root, ["read_file", "glob", "grep"]);
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;
    const readFile = byName("read_file");
    const glob = byName("glob");
    const grep = byName("grep");
    assert.ok(readFile);
    assert.ok(glob);
    assert.ok(grep);

    const notes = await readFile.execute("notes", { path: "docs/notes.md" });
    const notesBlock = notes.content[0];
    const notesText = notesBlock?.type === "text" ? notesBlock.text : "";
    assert.match(notesText, /OPENAI_API_KEY=example documentation value/u);
    assert.ok(notesText.includes(encodedSecret));
    assert.match(notesText, /Users\/alice\/private\.txt/u);

    const encodedNameRead = await readFile.execute("encoded-name", { path: encodedFilename });
    const encodedNameBlock = encodedNameRead.content[0];
    assert.equal(
      encodedNameBlock?.type === "text" ? encodedNameBlock.text : "",
      "ordinary encoded filename\n",
    );

    const globResult = await glob.execute("encoded-glob", { pattern: "**/*" });
    const globBlock = globResult.content[0];
    const globText = globBlock?.type === "text" ? globBlock.text : "";
    assert.ok(globText.includes(encodedFilename));

    const grepResult = await grep.execute("semantic-grep", {
      pattern: "OPENAI_API_KEY|Authorization|encoded|private\\.txt",
    });
    const grepBlock = grepResult.content[0];
    const grepText = grepBlock?.type === "text" ? grepBlock.text : "";
    assert.match(grepText, /docs\/notes\.md:1: OPENAI_API_KEY=example documentation value/u);
    assert.match(grepText, /docs\/notes\.md:2: Authorization: Basic documentation example/u);
    assert.match(grepText, /docs\/notes\.md:3: encoded/u);
    assert.match(grepText, /docs\/notes\.md:4: file:\/\/\/Users\/alice\/private\.txt/u);
    assert.doesNotMatch(grepText, /\.env:1:|hidden environment value/u);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("filesystem tools do not follow workspace symlinks outside the root", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-tools-root-"));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-tools-outside-"));
  try {
    const outsideFile = path.join(outside, "secret.txt");
    const danglingOutsideFile = path.join(outside, "created-later.txt");
    await fs.writeFile(outsideFile, "SECRET_TOKEN=do-not-expose\n", "utf8");
    await fs.symlink(outsideFile, path.join(root, "linked-secret"));
    await fs.symlink(danglingOutsideFile, path.join(root, "dangling-secret"));

    const tools = buildCodingTools(root);
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;
    const readFile = byName("read_file");
    const editFile = byName("edit_file");
    const writeFile = byName("write_file");
    const listDir = byName("list_dir");
    const grep = byName("grep");
    const glob = byName("glob");

    await assert.rejects(
      readFile.execute("test", { path: "linked-secret" }),
      /outside the workspace/,
    );
    await assert.rejects(
      editFile.execute("test", {
        path: "linked-secret",
        old_string: "SECRET",
        new_string: "PUBLIC",
      }),
      /outside the workspace/,
    );
    await assert.rejects(
      writeFile.execute("test", { path: "linked-secret", content: "changed" }),
      /outside the workspace/,
    );
    await assert.rejects(
      writeFile.execute("test", { path: "dangling-secret", content: "changed" }),
      /dangling symbolic link/,
    );
    await assert.rejects(
      listDir.execute("test", { path: "linked-secret" }),
      /outside the workspace/,
    );
    await assert.rejects(
      grep.execute("test", { pattern: "TOKEN", path: "linked-secret" }),
      /outside the workspace/,
    );

    const globResult = await glob.execute("test", { pattern: "*" });
    const globBlock = globResult.content[0];
    assert.equal(globBlock?.type, "text");
    assert.doesNotMatch(globBlock?.type === "text" ? globBlock.text : "", /linked-secret/);
    assert.equal(await fs.readFile(outsideFile, "utf8"), "SECRET_TOKEN=do-not-expose\n");
    await assert.rejects(fs.access(danglingOutsideFile));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
    await fs.rm(outside, { recursive: true, force: true });
  }
});

test("pinned edit_file cannot overwrite an outside file after a target or ancestor swap", async () => {
  for (const swappedPart of ["target", "ancestor"] as const) {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-root-"));
    const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-outside-"));
    try {
      const directory = path.join(root, "nested");
      await fs.mkdir(directory);
      const target = path.join(directory, "edit.txt");
      const outsideFile = path.join(outside, "edit.txt");
      await fs.writeFile(target, "before\n");
      await fs.writeFile(outsideFile, "outside\n");
      const edit = buildPinnedCodingTools(root, {
        beforeWriteCommit: async () => {
          if (swappedPart === "target") {
            await fs.rename(target, path.join(directory, "original.txt"));
            await fs.symlink(outsideFile, target);
          } else {
            await fs.rename(directory, path.join(root, "original-directory"));
            await fs.symlink(outside, directory);
          }
        },
      }).find((tool) => tool.name === "edit_file");
      assert.ok(edit);
      await assert.rejects(
        edit.execute("swap", {
          path: "nested/edit.txt",
          old_string: "before",
          new_string: "after",
        }),
        /changed before the edit could be committed/u,
      );
      assert.equal(await fs.readFile(outsideFile, "utf8"), "outside\n");
      const original =
        swappedPart === "target"
          ? path.join(directory, "original.txt")
          : path.join(root, "original-directory", "edit.txt");
      assert.equal(await fs.readFile(original, "utf8"), "before\n");
    } finally {
      await fs.rm(root, { recursive: true, force: true });
      await fs.rm(outside, { recursive: true, force: true });
    }
  }
});

test("pinned write_file cannot overwrite an outside file after a target or ancestor swap", async () => {
  for (const swappedPart of ["target", "ancestor"] as const) {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-write-root-"));
    const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-write-outside-"));
    try {
      const directory = path.join(root, "nested");
      await fs.mkdir(directory);
      const target = path.join(directory, "write.txt");
      const outsideFile = path.join(outside, "write.txt");
      await fs.writeFile(target, "before\n");
      await fs.writeFile(outsideFile, "outside\n");
      const write = buildPinnedCodingTools(root, {
        beforeFileWrite: async () => {
          if (swappedPart === "target") {
            await fs.rename(target, path.join(directory, "original.txt"));
            await fs.symlink(outsideFile, target);
          } else {
            await fs.rename(directory, path.join(root, "original-directory"));
            await fs.symlink(outside, directory);
          }
        },
      }).find((tool) => tool.name === "write_file");
      assert.ok(write);
      await assert.rejects(write.execute("swap", { path: "nested/write.txt", content: "after\n" }));
      assert.equal(await fs.readFile(outsideFile, "utf8"), "outside\n");
      const original =
        swappedPart === "target"
          ? path.join(directory, "original.txt")
          : path.join(root, "original-directory", "write.txt");
      assert.equal(await fs.readFile(original, "utf8"), "before\n");
    } finally {
      await fs.rm(root, { recursive: true, force: true });
      await fs.rm(outside, { recursive: true, force: true });
    }
  }
});

test("pinned write_file rejects a new-file ancestor swap and follows a stable in-root alias", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-write-create-root-"));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-write-create-outside-"));
  try {
    const directory = path.join(root, "nested");
    await fs.mkdir(directory);
    const write = buildPinnedCodingTools(root, {
      beforeFileWrite: async () => {
        await fs.rename(directory, path.join(root, "original-directory"));
        await fs.symlink(outside, directory);
      },
    }).find((tool) => tool.name === "write_file");
    assert.ok(write);
    await assert.rejects(
      write.execute("new", { path: "nested/new.txt", content: "created\n" }),
      /changed before the write could be committed/u,
    );
    await assert.rejects(fs.access(path.join(outside, "new.txt")));
    await assert.rejects(fs.access(path.join(root, "original-directory", "new.txt")));

    const target = path.join(root, "actual.txt");
    const alias = path.join(root, "alias.txt");
    await fs.writeFile(target, "before\n");
    await fs.symlink(target, alias);
    const stable = buildPinnedCodingTools(root).find((tool) => tool.name === "write_file");
    assert.ok(stable);
    await stable.execute("alias", { path: "alias.txt", content: "after\n" });
    assert.equal(await fs.readFile(target, "utf8"), "after\n");
    assert.equal((await fs.lstat(alias)).isSymbolicLink(), true);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
    await fs.rm(outside, { recursive: true, force: true });
  }
});

test("pinned write_file rejects a replaced workspace root", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-write-root-swap-"));
  try {
    const root = path.join(parent, "workspace");
    const moved = path.join(parent, "original-workspace");
    const outside = path.join(parent, "outside");
    await fs.mkdir(root);
    await fs.mkdir(outside);
    await fs.writeFile(path.join(root, "write.txt"), "before\n");
    await fs.writeFile(path.join(outside, "write.txt"), "outside\n");
    const write = buildPinnedCodingTools(root).find((tool) => tool.name === "write_file");
    assert.ok(write);
    await fs.rename(root, moved);
    await fs.symlink(outside, root);
    await assert.rejects(
      write.execute("root-swap", { path: "write.txt", content: "after\n" }),
      /authorized workspace root changed/u,
    );
    assert.equal(await fs.readFile(path.join(outside, "write.txt"), "utf8"), "outside\n");
    assert.equal(await fs.readFile(path.join(moved, "write.txt"), "utf8"), "before\n");
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("parent write_file pins the root during a write call", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-write-root-swap-"));
  try {
    const root = path.join(parent, "workspace");
    const moved = path.join(parent, "original-workspace");
    const outside = path.join(parent, "outside");
    await fs.mkdir(root);
    await fs.mkdir(outside);
    await fs.writeFile(path.join(root, "write.txt"), "before\n");
    await fs.writeFile(path.join(outside, "write.txt"), "outside\n");
    const write = buildCodingTools(root, {
      beforeFileWrite: async () => {
        await fs.rename(root, moved);
        await fs.symlink(outside, root);
      },
    }).find((tool) => tool.name === "write_file");
    assert.ok(write);
    await assert.rejects(
      write.execute("root-swap", { path: "write.txt", content: "after\n" }),
      /(?:authorized workspace root changed|changed before the write could be committed)/u,
    );
    assert.equal(await fs.readFile(path.join(outside, "write.txt"), "utf8"), "outside\n");
    assert.equal(await fs.readFile(path.join(moved, "write.txt"), "utf8"), "before\n");
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("pinned edit_file follows a stable in-root file symlink", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-in-root-"));
  try {
    const target = path.join(root, "actual.txt");
    const alias = path.join(root, "alias.txt");
    await fs.writeFile(target, "before\n");
    await fs.symlink(target, alias);
    const edit = buildPinnedCodingTools(root).find((tool) => tool.name === "edit_file");
    assert.ok(edit);
    await edit.execute("alias", { path: "alias.txt", old_string: "before", new_string: "after" });
    assert.equal(await fs.readFile(target, "utf8"), "after\n");
    assert.equal((await fs.lstat(alias)).isSymbolicLink(), true);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("pinned edit_file keeps ordinary files above the subagent content cap editable", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-large-"));
  try {
    const target = path.join(root, "large.txt");
    const original = `${"x".repeat(220_000)}before\n`;
    await fs.writeFile(target, original);
    const edit = buildPinnedCodingTools(root).find((tool) => tool.name === "edit_file");
    assert.ok(edit);
    await edit.execute("large", { path: "large.txt", old_string: "before", new_string: "after" });
    assert.equal(await fs.readFile(target, "utf8"), original.replace("before", "after"));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("write_file streams a large existing file and refuses one past the replace limit", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-write-huge-"));
  try {
    const write = buildPinnedCodingTools(root).find((tool) => tool.name === "write_file");
    assert.ok(write);
    // Sparse files take no disk. The streamed hash must match what the native writer checks.
    const large = path.join(root, "large.log");
    await fs.writeFile(large, "first\nsecond\n");
    await fs.truncate(large, 100 * 1024 * 1024);
    const result = await write.execute("large", { path: "large.log", content: "a\nb\n" });
    assert.equal(await fs.readFile(large, "utf8"), "a\nb\n");
    // Two newline-terminated lines, then the zero-filled tail as one final line.
    assert.deepEqual([result.details?.additions, result.details?.deletions], [2, 3]);

    // 600 MiB is past both the replace limit and V8's maximum string length.
    const huge = path.join(root, "huge.log");
    await fs.writeFile(huge, "keep\n");
    await fs.truncate(huge, 600 * 1024 * 1024);
    await assert.rejects(
      write.execute("huge", { path: "huge.log", content: "x" }),
      /huge\.log is larger than write_file's 256 MiB limit for replacing a file/u,
    );
    assert.equal((await fs.stat(huge)).size, 600 * 1024 * 1024);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("write_file counts lines of a large pre-image exactly as it does for a small one", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-write-large-"));
  try {
    const write = buildPinnedCodingTools(root).find((tool) => tool.name === "write_file");
    assert.ok(write);
    const line = `${"x".repeat(1023)}\n`;
    const large = `${line.repeat(17 * 1024)}tail without newline`;
    await fs.writeFile(path.join(root, "large.txt"), large);
    const replaced = await write.execute("large", { path: "large.txt", content: "one\n" });
    assert.equal(replaced.details?.deletions, 17 * 1024 + 1);
    assert.equal(replaced.details?.additions, 1);
    await fs.writeFile(path.join(root, "small.txt"), "keep\ndrop\n");
    const edited = await write.execute("small", { path: "small.txt", content: "keep\nadd\n" });
    assert.deepEqual([edited.details?.additions, edited.details?.deletions], [1, 1]);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

async function fileHead(target: string, bytes: number): Promise<string> {
  const head = Buffer.alloc(bytes);
  const handle = await fs.open(target, "r");
  try {
    await handle.read(head, 0, bytes, 0);
  } finally {
    await handle.close();
  }
  return head.toString("utf8");
}

test("edit_file edits a file of exactly its size limit and refuses one byte more, untouched", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-huge-"));
  const limit = 64 * 1024 * 1024;
  try {
    const edit = buildPinnedCodingTools(root).find((tool) => tool.name === "edit_file");
    assert.ok(edit);
    const atLimit = path.join(root, "at-limit.log");
    await fs.writeFile(atLimit, "before\n");
    await fs.truncate(atLimit, limit);
    await edit.execute("at-limit", {
      path: "at-limit.log",
      old_string: "before",
      new_string: "after!",
    });
    assert.equal(await fileHead(atLimit, 7), "after!\n");
    assert.equal((await fs.stat(atLimit)).size, limit);

    const over = path.join(root, "huge.log");
    await fs.writeFile(over, "before\n");
    await fs.truncate(over, limit + 1);
    await assert.rejects(
      edit.execute("huge", { path: "huge.log", old_string: "before", new_string: "after" }),
      /huge\.log is larger than edit_file's 64 MiB limit; use write_file or run_command/u,
    );
    assert.equal(await fileHead(over, 7), "before\n");
    assert.equal((await fs.stat(over)).size, limit + 1);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("edit_file reads what a file grew to after its size check, and refuses growth past the limit", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-growth-"));
  try {
    const target = path.join(root, "growing.log");
    let growTo = 0;
    const grow = async () => {
      const handle = await fs.open(target, "a");
      try {
        // Appended after the check: the edit must still see the tail.
        await handle.write(
          Buffer.concat([
            Buffer.alloc(growTo - "head\n".length - "tail\n".length),
            Buffer.from("tail\n"),
          ]),
        );
      } finally {
        await handle.close();
      }
    };
    const edit = buildPinnedCodingTools(root, { afterFileStat: grow }).find(
      (tool) => tool.name === "edit_file",
    );
    assert.ok(edit);

    await fs.writeFile(target, "head\n");
    growTo = 3 * 1024 * 1024;
    await edit.execute("grown", { path: "growing.log", old_string: "tail", new_string: "TAIL" });
    const grownSize = (await fs.stat(target)).size;
    assert.equal(grownSize, growTo);
    const handle = await fs.open(target, "r");
    try {
      const tail = Buffer.alloc(5);
      await handle.read(tail, 0, 5, grownSize - 5);
      assert.equal(tail.toString("utf8"), "TAIL\n");
    } finally {
      await handle.close();
    }

    await fs.writeFile(target, "head\n");
    growTo = 64 * 1024 * 1024 + 1;
    await assert.rejects(
      edit.execute("too-big", { path: "growing.log", old_string: "tail", new_string: "TAIL" }),
      /growing\.log is larger than edit_file's 64 MiB limit/u,
    );
    assert.equal((await fs.stat(target)).size, growTo);
    assert.equal(await fileHead(target, 5), "head\n");
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("run_command reports real exit failures through Pi and codemode without re-executing effects", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-outcome-"));
  try {
    await fs.writeFile(
      path.join(root, "failure.cjs"),
      'require("node:fs").appendFileSync("attempts", "x"); process.stdout.write("progress\\n".repeat(7000) + "FINAL_ASSERTION_FAILED\\n"); process.exitCode = 7;',
    );
    const tools = buildCodingTools(root);
    const runCommand = tools.find((tool) => tool.name === "run_command")!;
    const assistantMessage = fauxAssistantMessage("Run the fixture command");
    const outcomes: boolean[] = [];
    const codemode = createPiCodemodeTool({
      tools: () => [runCommand],
      executeTool: async (_parent, name, args) => {
        const outcome = await runToolCall(
          { type: "toolCall", id: "nested", name, arguments: args as { command: string } },
          {
            tools,
            assistantMessage,
            context: { messages: [assistantMessage], tools },
          },
        );
        outcomes.push(outcome.isError);
        return outcome;
      },
    });
    const first = await codemode.execute("parent", {
      code: 'const r = await tools.run_command({command:"node failure.cjs", description:"Runs the failing fixture"}); text({isError:r.isError, text:r.content[0].text});',
    });
    const returned = JSON.parse(first.content[0].type === "text" ? first.content[0].text : "null");
    assert.equal(
      returned.isError,
      true,
      "a failed process must be visible to programmatic callers",
    );
    assert.match(returned.text, /^Command exited with error \(code 7\)\./u);
    assert.match(
      returned.text,
      /Output truncated: \d+ of \d+ characters omitted from the middle; no retained output available/u,
    );
    assert.match(
      returned.text,
      /FINAL_ASSERTION_FAILED\s*$/u,
      "the failing tail survives truncation",
    );
    assert.ok(returned.text.length <= 20_000);
    assert.equal(
      first.isError,
      false,
      "JavaScript can successfully inspect a nested command failure",
    );
    assert.deepEqual(outcomes, [true]);
    assert.equal(
      await fs.readFile(path.join(root, "attempts"), "utf8"),
      "x",
      "reporting a failure must not rerun its effects",
    );

    const firstGuard = advanceAttendedToolErrorState(undefined, [{ isError: outcomes[0] }]);
    assert.equal(firstGuard.shouldStop, false);
    const retry = await runCommand.execute("retry", { command: "node failure.cjs" });
    assert.equal(retry.isError, true);
    assert.equal(advanceAttendedToolErrorState(firstGuard, [retry]).shouldStop, true);
    assert.equal(
      await fs.readFile(path.join(root, "attempts"), "utf8"),
      "xx",
      "only the explicit retry may execute again",
    );

    const success = await runCommand.execute("success", {
      command: "node -e 'process.stdout.write(\"ok\")'",
    });
    assert.notEqual(success.isError, true);
    assert.equal(success.content[0].type === "text" ? success.content[0].text : "", "ok");
    assert.equal(advanceAttendedToolErrorState(firstGuard, [success]).totalFailures, 1);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("a run_command call without a plain-words description, or with a blank one, is refused before anything runs", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-description-"));
  try {
    const tools = buildCodingTools(root);
    const call = (args: Record<string, unknown>) => {
      const assistantMessage = fauxAssistantMessage("Run it");
      return runToolCall(
        {
          type: "toolCall",
          id: "call",
          name: "run_command",
          arguments: args as { command: string },
        },
        {
          tools,
          assistantMessage,
          context: { messages: [assistantMessage], tools },
        },
      );
    };
    const missing = await call({ command: "touch ran" });
    assert.equal(missing.isError, true);
    const text = missing.result.content[0];
    assert.match(
      text?.type === "text" ? text.text : "",
      /description: missing/u,
      "the model is told what to add",
    );
    await assert.rejects(fs.stat(path.join(root, "ran")), "nothing ran");
    for (const blank of ["", "   \n\t"]) {
      const empty = await call({ command: "touch ran", description: blank });
      assert.equal(empty.isError, true, JSON.stringify(blank));
      const message = empty.result.content[0];
      assert.match(
        message?.type === "text" ? message.text : "",
        /description/u,
        "the model is told the description is the problem",
      );
    }
    await assert.rejects(
      fs.stat(path.join(root, "ran")),
      "a blank description runs nothing either",
    );

    const described = await call({
      command: "touch ran",
      description: "Creates an empty file named ran",
    });
    assert.notEqual(described.isError, true);
    await fs.stat(path.join(root, "ran"));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("run_command output-limit termination is an error even when output starts normally", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-output-limit-"));
  try {
    await fs.writeFile(
      path.join(root, "output.cjs"),
      'process.stdout.write("x".repeat(11 * 1024 * 1024)); setInterval(() => {}, 1000);',
    );
    const runCommand = buildCodingTools(root).find((tool) => tool.name === "run_command")!;
    const result = await runCommand.execute("overflow", { command: "node output.cjs" });
    assert.equal(result.isError, true);
    assert.match(
      result.content[0].type === "text" ? result.content[0].text : "",
      /^Command exceeded the output limit\./u,
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("run_command cancellation kills the shell process group", async () => {
  if (process.platform === "win32") return;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-"));
  try {
    const runCommand = buildCodingTools(root).find((tool) => tool.name === "run_command");
    assert.ok(runCommand);
    const controller = new AbortController();
    const startedAt = Date.now();
    const running = runCommand.execute("test", { command: "sleep 30 & exit 0" }, controller.signal);
    setTimeout(() => controller.abort(new Error("test cancellation")), 50);
    await assert.rejects(running, /test cancellation/);
    assert.ok(Date.now() - startedAt < 3_000, "command process group should settle promptly");
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("run_command streams throttled live output deltas through onUpdate while running", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-stream-"));
  try {
    await fs.writeFile(
      path.join(root, "stream.cjs"),
      [
        'process.stdout.write("tick-1\\n");',
        "setTimeout(() => {",
        '  process.stderr.write("warn-1\\n");',
        "  setTimeout(() => {",
        '    process.stdout.write("tick-2\\n");',
        "  }, 160);",
        "}, 160);",
      ].join("\n"),
    );
    const runCommand = buildCodingTools(root).find((tool) => tool.name === "run_command")!;
    const updates: Array<{ text: string; details: unknown }> = [];
    const result = await runCommand.execute(
      "stream-1",
      { command: "node stream.cjs", description: "Streams live output ticks" },
      undefined,
      (partial) => {
        const text = partial.content
          .filter((item): item is { type: "text"; text: string } => item.type === "text")
          .map((item) => item.text)
          .join("");
        updates.push({ text, details: partial.details });
      },
    );
    assert.notEqual(result.isError, true);
    assert.ok(
      updates.length >= 2,
      `expected incremental onUpdate emissions, got ${updates.length}`,
    );
    const combined = updates.map((update) => update.text).join("");
    assert.match(combined, /tick-1/u);
    assert.match(combined, /warn-1/u);
    assert.match(combined, /tick-2/u);
    assert.equal((updates[0]?.details as { kind?: string } | null)?.kind, "shell_output_delta");
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("run_command returns when a background job keeps the shell's output pipe open", async () => {
  if (process.platform === "win32") return;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-held-pipe-"));
  let background = 0;
  try {
    const runCommand = buildCodingTools(root).find((tool) => tool.name === "run_command")!;
    const startedAt = Date.now();
    // The job inherits stdout, so the pipe stays open after the shell exits.
    const result = await runCommand.execute("held", {
      command: "sleep 30 &\necho $! > job.pid\necho done",
    });
    assert.ok(Date.now() - startedAt < 10_000, "the command must not wait for the 30 s job");
    assert.notEqual(result.isError, true);
    const text = result.content[0].type === "text" ? result.content[0].text : "";
    assert.match(text, /done/u);
    assert.match(
      text,
      /background processes from this command that still held the output were stopped/u,
      "the model must learn the job was stopped",
    );
    // A command with nothing left in the background gets no note.
    const detached = await runCommand.execute("detached", { command: "echo plain" });
    assert.doesNotMatch(
      detached.content[0].type === "text" ? detached.content[0].text : "",
      /were stopped/u,
    );
    background = Number(await fs.readFile(path.join(root, "job.pid"), "utf8"));
    assert.equal(
      processRunning(background),
      false,
      "the job holding the pipe is stopped with the command's group",
    );
  } finally {
    if (background > 0) {
      try {
        process.kill(background, "SIGKILL");
      } catch {
        /* Already exited. */
      }
    }
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("run_command waits for resistant process-group cleanup after cancellation, timeout, and output overflow", async () => {
  if (process.platform === "win32") return;
  for (const trigger of ["cancel", "timeout", "output", "foreground"] as const) {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), `aiden-command-${trigger}-`));
    const controller = new AbortController();
    let running: Promise<unknown> | undefined;
    try {
      await fs.writeFile(
        path.join(root, "worker.cjs"),
        `
const fs = require("node:fs");
process.on("SIGTERM", () => {});
fs.writeFileSync("ready", String(process.pid));
setInterval(() => fs.appendFileSync("heartbeat", "x"), 25);
`,
      );
      if (trigger === "output") {
        await fs.writeFile(
          path.join(root, "output.cjs"),
          'process.stdout.write("x".repeat(11 * 1024 * 1024));',
        );
      }
      const command =
        trigger === "foreground"
          ? "node worker.cjs"
          : trigger === "output"
            ? "node worker.cjs >/dev/null 2>&1 & while [ ! -f ready ]; do sleep 0.01; done; node output.cjs; wait"
            : "node worker.cjs >/dev/null 2>&1 & wait";
      const runCommand = buildCodingTools(root, undefined, {
        commandTimeoutMs: trigger === "timeout" ? 2_000 : undefined,
      }).find((tool) => tool.name === "run_command")!;
      running = runCommand.execute(trigger, { command }, controller.signal);

      let pid = 0;
      const readyDeadline = Date.now() + 5_000;
      while (Date.now() < readyDeadline) {
        pid = Number(await fs.readFile(path.join(root, "ready"), "utf8").catch(() => "0"));
        const heartbeat = await fs
          .readFile(path.join(root, "heartbeat"))
          .catch(() => Buffer.alloc(0));
        if (pid > 0 && heartbeat.length >= 2) break;
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
      assert.ok(pid > 0, `${trigger}: worker did not become ready`);
      if (trigger === "cancel" || trigger === "foreground") {
        controller.abort(new Error(`${trigger} cancellation`));
        await assert.rejects(running, new RegExp(`${trigger} cancellation`, "u"));
      } else {
        const result = (await running) as Awaited<ReturnType<typeof runCommand.execute>>;
        assert.equal(result.isError, true);
        assert.match(
          result.content[0].type === "text" ? result.content[0].text : "",
          trigger === "timeout" ? /^Command timed out\./u : /^Command exceeded the output limit\./u,
        );
      }

      const before = (await fs.readFile(path.join(root, "heartbeat"))).length;
      await new Promise((resolve) => setTimeout(resolve, 250));
      const after = (await fs.readFile(path.join(root, "heartbeat"))).length;
      assert.equal(after, before, `${trigger}: descendant kept writing after the command settled`);
      const status = await execFileAsync("ps", ["-o", "stat=", "-p", String(pid)])
        .then(({ stdout }) => stdout.trim())
        .catch(() => "");
      assert.ok(
        !status || status.startsWith("Z"),
        `${trigger}: descendant is still executing (${status})`,
      );
    } finally {
      controller.abort(new Error("fixture cleanup"));
      await running?.catch(() => {});
      const pid = Number(await fs.readFile(path.join(root, "ready"), "utf8").catch(() => "0"));
      if (pid > 0) {
        try {
          process.kill(pid, "SIGKILL");
        } catch {
          /* Already exited. */
        }
      }
      await fs.rm(root, { recursive: true, force: true });
    }
  }
});

test("agent commands find user CLIs from a macOS GUI launch PATH", async () => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-agent-path-"));
  try {
    const localBin = path.join(home, ".local", "bin");
    const commandName = `aiden-cli-${path.basename(home)}`;
    await fs.mkdir(localBin, { recursive: true });
    await fs.writeFile(path.join(localBin, commandName), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    const env = agentCommandEnvironment({ HOME: home, PATH: "/usr/bin:/bin" }, "darwin");
    const result = await execFileAsync("/bin/sh", ["-c", `command -v ${commandName}`], { env });
    assert.equal(result.stdout.trim(), path.join(localBin, commandName));
  } finally {
    await fs.rm(home, { recursive: true, force: true });
  }
});

test("run_command applies the macOS agent PATH to its spawned shell", async () => {
  if (process.platform !== "darwin") return;
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-run-command-path-"));
  const previousHome = process.env.HOME;
  const previousPath = process.env.PATH;
  try {
    const localBin = path.join(home, ".local", "bin");
    const commandName = `aiden-cli-${path.basename(home)}`;
    await fs.mkdir(localBin, { recursive: true });
    await fs.writeFile(path.join(localBin, commandName), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    process.env.HOME = home;
    process.env.PATH = "/usr/bin:/bin";
    const runCommand = buildCodingTools(home).find((tool) => tool.name === "run_command");
    assert.ok(runCommand);
    const result = await runCommand.execute("test", { command: `command -v ${commandName}` });
    assert.equal(result.content[0]?.type, "text");
    assert.ok(
      (result.content[0]?.type === "text" ? result.content[0].text : "").includes(
        path.join(localBin, commandName),
      ),
    );
    // A device shim prefix still wins lookup while the GUI directories stay reachable.
    const pinned = buildCodingTools(home, undefined, { pathPrefix: "/aiden/devices/bin" }).find(
      (tool) => tool.name === "run_command",
    );
    assert.ok(pinned);
    const pinnedResult = await pinned.execute("pinned", {
      command: `printf '%s\\n' "$PATH"; command -v ${commandName}`,
    });
    const [pinnedPath, pinnedLookup] = (
      pinnedResult.content[0]?.type === "text" ? pinnedResult.content[0].text : ""
    )
      .trim()
      .split("\n");
    assert.ok(pinnedPath?.startsWith("/aiden/devices/bin:/usr/bin:/bin:"));
    assert.equal(pinnedLookup, path.join(localBin, commandName));
  } finally {
    if (previousHome === undefined) delete process.env.HOME;
    else process.env.HOME = previousHome;
    if (previousPath === undefined) delete process.env.PATH;
    else process.env.PATH = previousPath;
    await fs.rm(home, { recursive: true, force: true });
  }
});

test("run_command withholds Aiden's own credentials but keeps tooling variables", async () => {
  if (process.platform === "win32") return;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-run-command-env-"));
  const names = [
    "AIDEN_SAMPLE_TOKEN",
    "AIDEN_IMAGE_FAL_KEY",
    "aiden_image_replicate_api_token",
    "AIDEN_CONFIG_DIR",
    "GH_TOKEN",
  ] as const;
  const previous = new Map(names.map((name) => [name, process.env[name]]));
  try {
    process.env.AIDEN_SAMPLE_TOKEN = "sample-secret";
    process.env.AIDEN_IMAGE_FAL_KEY = "fal-image-secret";
    process.env.aiden_image_replicate_api_token = "replicate-image-secret";
    process.env.AIDEN_CONFIG_DIR = "/tmp/aiden-config";
    process.env.GH_TOKEN = "gh-tooling-token";
    const runCommand = buildCodingTools(root).find((tool) => tool.name === "run_command");
    assert.ok(runCommand);
    // Print only these variables so a failure never dumps the test runner's environment.
    const command = `printf '%s\\n' ${names.map((name) => `"\${${name}-unset}"`).join(" ")}`;
    const result = await runCommand.execute("env", { command });
    const output = result.content.map((part) => (part.type === "text" ? part.text : "")).join("");
    // Builds and package managers authenticate through their own variables, and
    // non-secret Aiden settings still reach a nested `aiden` invocation.
    assert.deepEqual(output.trim().split("\n"), [
      "unset",
      "unset",
      "unset",
      "/tmp/aiden-config",
      "gh-tooling-token",
    ]);
    assert.equal(process.env.AIDEN_SAMPLE_TOKEN, "sample-secret");
  } finally {
    for (const [name, value] of previous) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("agent command PATH preserves inherited entries and non-macOS environments", () => {
  const parent = { HOME: "/Users/example", PATH: "/custom/bin:/Users/example/.local/bin:/usr/bin" };
  const mac = agentCommandEnvironment(parent, "darwin");
  assert.equal(
    mac.PATH?.split(":").filter((part) => part === "/Users/example/.local/bin").length,
    1,
  );
  assert.ok(mac.PATH?.startsWith(parent.PATH));
  assert.ok(
    agentCommandEnvironment({ HOME: "/Users/example" }, "darwin").PATH?.startsWith(
      "/usr/bin:/bin:/usr/sbin:/sbin",
    ),
  );
  const withEmptyEntries = ":/usr/bin::/bin:";
  assert.ok(
    agentCommandEnvironment({ ...parent, PATH: withEmptyEntries }, "darwin").PATH?.startsWith(
      `${withEmptyEntries}:`,
    ),
  );
  assert.ok(agentCommandEnvironment({ ...parent, PATH: "" }, "darwin").PATH?.startsWith(":"));
  assert.deepEqual(agentCommandEnvironment(parent, "linux"), parent);
  assert.deepEqual(parent, {
    HOME: "/Users/example",
    PATH: "/custom/bin:/Users/example/.local/bin:/usr/bin",
  });
});

test("run_command keeps PATH unless a device shim directory is attached", async () => {
  const environment = { PATH: "/usr/bin:/bin", HOME: "/Users/me" };
  assert.equal(runCommandEnv({}, environment), environment);
  assert.equal(runCommandEnv({ pathPrefix: "" }, environment), environment);
  assert.deepEqual(runCommandEnv({ pathPrefix: "/data/devices/bin" }, environment), {
    PATH: `/data/devices/bin${path.delimiter}/usr/bin:/bin`,
    HOME: "/Users/me",
  });
  assert.equal(environment.PATH, "/usr/bin:/bin");
  // A getter is read per command, so a revoke drops the shim from the next one.
  let shim: string | null = "/data/devices/bin";
  const live = { pathPrefix: () => shim };
  assert.equal(
    runCommandEnv(live, environment).PATH,
    `/data/devices/bin${path.delimiter}/usr/bin:/bin`,
  );
  shim = null;
  assert.equal(runCommandEnv(live, environment), environment);
  if (process.platform === "win32") return;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-path-"));
  try {
    const plain = buildCodingTools(root).find((tool) => tool.name === "run_command");
    const pinned = buildCodingTools(root, undefined, { pathPrefix: "/aiden/devices/bin" }).find(
      (tool) => tool.name === "run_command",
    );
    assert.ok(plain && pinned);
    const text = (result: { content: readonly { type: string; text?: string }[] }) =>
      result.content.map((part) => part.text ?? "").join("");
    assert.doesNotMatch(
      text(await plain.execute("plain", { command: 'printf %s "$PATH"' })),
      /\/aiden\/devices\/bin/u,
    );
    assert.match(
      text(await pinned.execute("pinned", { command: 'printf %s "$PATH"' })),
      /^\/aiden\/devices\/bin:/u,
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("parent write and edit tools cannot commit after cancellation", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-write-abort-"));
  try {
    await fs.writeFile(path.join(root, "existing.txt"), "before\n", "utf8");
    for (const toolName of ["write_file", "edit_file"] as const) {
      const controller = new AbortController();
      let reachedCommit = false;
      const tools = buildCodingTools(root, {
        beforeWriteCommit: () => {
          reachedCommit = true;
          controller.abort(new Error(`${toolName} revoked`));
        },
      });
      const tool = tools.find((candidate) => candidate.name === toolName);
      assert.ok(tool);
      const parameters =
        toolName === "write_file"
          ? { path: "new/nested.txt", content: "after\n" }
          : { path: "existing.txt", old_string: "before", new_string: "after" };
      await assert.rejects(
        tool.execute("revoked", parameters, controller.signal),
        new RegExp(`${toolName} revoked`, "u"),
      );
      assert.equal(reachedCommit, true);
    }
    assert.equal(await fs.readFile(path.join(root, "existing.txt"), "utf8"), "before\n");
    await assert.rejects(fs.access(path.join(root, "new")));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("file mutation tools report bounded line additions and deletions", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-line-changes-"));
  try {
    const tools = buildCodingTools(root);
    const writeFile = tools.find((tool) => tool.name === "write_file");
    const editFile = tools.find((tool) => tool.name === "edit_file");
    assert.ok(writeFile);
    assert.ok(editFile);

    const created = await writeFile.execute("create", {
      path: "src/app.ts",
      content: "alpha\nbeta\n",
    });
    assert.deepEqual(created.details, {
      kind: "file_line_changes",
      version: 1,
      additions: 2,
      deletions: 0,
      producedFile: { relativePath: "src/app.ts", operation: "written", bytes: 11 },
    });

    const overwritten = await writeFile.execute("overwrite", {
      path: "src/app.ts",
      content: "alpha\ngamma\nextra\n",
    });
    assert.deepEqual(overwritten.details, {
      kind: "file_line_changes",
      version: 1,
      additions: 2,
      deletions: 1,
      producedFile: { relativePath: "src/app.ts", operation: "written", bytes: 18 },
    });

    const edited = await editFile.execute("edit", {
      path: "src/app.ts",
      old_string: "gamma",
      new_string: "GAMMA\ninserted",
    });
    assert.deepEqual(edited.details, {
      kind: "file_line_changes",
      version: 1,
      additions: 2,
      deletions: 1,
      producedFile: { relativePath: "src/app.ts", operation: "edited", bytes: 27 },
    });
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("edit_file writes JavaScript replacement markers literally", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-literal-edit-"));
  try {
    const file = path.join(root, "sample.ts");
    await fs.writeFile(file, "const output = PLACEHOLDER;\n", "utf8");
    const editFile = buildCodingTools(root).find((tool) => tool.name === "edit_file");
    assert.ok(editFile);

    const replacement = 'input.replace(/x/g, "$&"); // $1 $` $\' $$';
    const result = await editFile.execute("literal-markers", {
      path: "sample.ts",
      old_string: "PLACEHOLDER",
      new_string: replacement,
    });

    assert.equal(result.isError, undefined);
    const text = result.content
      .filter((item): item is { type: "text"; text: string } => item.type === "text")
      .map((item) => item.text)
      .join("");
    assert.ok(text.startsWith("Edited sample.ts."), `unexpected edit output: ${text}`);
    assert.equal(await fs.readFile(file, "utf8"), `const output = ${replacement};\n`);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("edit_file refuses non-UTF-8 files and leaves their bytes untouched", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-latin1-edit-"));
  try {
    const file = path.join(root, "latin1.txt");
    // Latin-1 "café" (0xE9 is not valid UTF-8) followed by an unrelated ASCII token.
    const before = Buffer.concat([
      Buffer.from("caf"),
      Buffer.from([0xe9]),
      Buffer.from(" au lait\nTOKEN=1\n"),
    ]);
    await fs.writeFile(file, before);
    const editFile = buildCodingTools(root).find((tool) => tool.name === "edit_file");
    assert.ok(editFile);

    await assert.rejects(
      editFile.execute("latin1", {
        path: "latin1.txt",
        old_string: "TOKEN=1",
        new_string: "TOKEN=2",
      }),
      /only edits valid UTF-8 text files/,
    );
    assert.ok((await fs.readFile(file)).equals(before), "file bytes must be unchanged");

    // A valid UTF-8 file with multi-byte characters still edits and keeps them intact.
    const utf8 = path.join(root, "utf8.txt");
    await fs.writeFile(utf8, "\uFEFFcafé ☕\r\nTOKEN=1\r\n", "utf8");
    const result = await editFile.execute("utf8", {
      path: "utf8.txt",
      old_string: "TOKEN=1",
      new_string: "TOKEN=2",
    });
    assert.equal(result.isError, undefined);
    assert.equal(await fs.readFile(utf8, "utf8"), "\uFEFFcafé ☕\r\nTOKEN=2\r\n");
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("edit_file rejects an empty old_string without touching the file", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-empty-old-"));
  try {
    const editFile = buildCodingTools(root).find((tool) => tool.name === "edit_file");
    assert.ok(editFile);
    for (const content of ["a", "ab", "abc"]) {
      const name = `${content.length}.txt`;
      await fs.writeFile(path.join(root, name), content, "utf8");
      await assert.rejects(
        editFile.execute(`empty-${name}`, { path: name, old_string: "", new_string: "X" }),
        /old_string must not be empty/,
      );
      assert.equal(await fs.readFile(path.join(root, name), "utf8"), content);
    }
    // Non-empty patterns still report real occurrence counts.
    await fs.writeFile(path.join(root, "dup.txt"), "x = 1; x = 1;\n", "utf8");
    await assert.rejects(
      editFile.execute("dup", { path: "dup.txt", old_string: "x = 1", new_string: "y" }),
      /not unique in dup\.txt \(2 matches\)/,
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("every permitted subagent filesystem tool observes cancellation", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-subagent-abort-"));
  try {
    await fs.writeFile(path.join(root, "fixture.txt"), "needle\n", "utf8");
    const tools = buildSubagentCodingTools(root, ["read_file", "list_dir", "glob", "grep"]);
    const parameters: Record<string, Record<string, string>> = {
      read_file: { path: "fixture.txt" },
      list_dir: { path: "." },
      glob: { pattern: "**/*" },
      grep: { pattern: "needle" },
    };
    for (const tool of tools) {
      const controller = new AbortController();
      const operation = tool.execute("cancel-test", parameters[tool.name] ?? {}, controller.signal);
      controller.abort(new Error(`${tool.name} cancelled`));
      await assert.rejects(operation, new RegExp(`${tool.name} cancelled`));
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("read/search outputs have explicit collection and text bounds", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-subagent-bounds-"));
  try {
    await Promise.all(
      Array.from({ length: 520 }, (_, index) =>
        fs.writeFile(
          path.join(root, `entry-${String(index).padStart(3, "0")}.txt`),
          `shared-value-${index}\n`,
          "utf8",
        ),
      ),
    );
    const tools = buildSubagentCodingTools(root, ["list_dir", "glob", "grep"]);
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;
    const listResult = await byName("list_dir").execute("bounds", { path: "." });
    const globResult = await byName("glob").execute("bounds", { pattern: "*.txt" });
    const grepResult = await byName("grep").execute("bounds", { pattern: "shared-value" });
    const resultText = (result: Awaited<typeof listResult>) => {
      const block = result.content[0];
      return block?.type === "text" ? block.text : "";
    };

    assert.match(resultText(listResult), /truncated at 500 entries/);
    assert.match(resultText(globResult), /truncated at 500 matches/);
    assert.match(resultText(grepResult), /truncated at 200 matches/);
    assert.match(resultText(listResult), /^file\s+entry-000\.txt/m);
    assert.match(resultText(listResult), /^file\s+entry-499\.txt/m);
    assert.doesNotMatch(resultText(listResult), /^file\s+entry-500\.txt/m);
    assert.match(resultText(globResult), /^entry-000\.txt/m);
    assert.match(resultText(globResult), /^entry-499\.txt/m);
    assert.doesNotMatch(resultText(globResult), /^entry-500\.txt/m);
    assert.match(resultText(grepResult), /^entry-000\.txt:1:/m);
    assert.match(resultText(grepResult), /^entry-199\.txt:1:/m);
    assert.doesNotMatch(resultText(grepResult), /^entry-200\.txt:1:/m);
    for (const result of [listResult, globResult, grepResult]) {
      assert.ok(resultText(result).length <= 20_000);
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("read_file reads only its fixed prefix from a larger file", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-subagent-read-bound-"));
  try {
    const fixture = path.join(root, "large.txt");
    const handle = await fs.open(fixture, "w");
    try {
      await handle.write("prefix");
      await handle.truncate(32 * 1024 * 1024);
    } finally {
      await handle.close();
    }
    const readFile = buildSubagentCodingTools(root, ["read_file"])[0]!;
    const result = await readFile.execute("bounded-read", { path: "large.txt" });
    const block = result.content[0];
    const text = block?.type === "text" ? block.text : "";
    assert.match(text, /^prefix/);
    assert.match(text, /\n… \[truncated\]$/);
    assert.ok(Buffer.byteLength(text) <= 200_020);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("collection caps report truncation only when an extra result exists", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-subagent-exact-caps-"));
  try {
    await Promise.all(
      Array.from({ length: 500 }, (_, index) =>
        fs.writeFile(
          path.join(root, `exact-${String(index).padStart(3, "0")}.txt`),
          index < 200 ? "exact-match\n" : "other\n",
          "utf8",
        ),
      ),
    );
    const tools = buildSubagentCodingTools(root, ["list_dir", "glob", "grep"]);
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;
    const text = async (name: string, params: Record<string, string>) => {
      const result = await byName(name).execute("exact-cap", params);
      const block = result.content[0];
      return block?.type === "text" ? block.text : "";
    };

    assert.doesNotMatch(await text("list_dir", { path: "." }), /truncated at 500 entries/);
    assert.doesNotMatch(await text("glob", { pattern: "*.txt" }), /truncated at 500 matches/);
    assert.doesNotMatch(await text("grep", { pattern: "exact-match" }), /truncated at 200 matches/);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("model-supplied grep patterns use linear-time RE2", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-subagent-re2-"));
  try {
    await fs.writeFile(path.join(root, "input.txt"), `${"a".repeat(50_000)}!\n`, "utf8");
    const grep = buildSubagentCodingTools(root, ["grep"])[0]!;
    const result = await grep.execute("safe-regex", { pattern: "^(a+)+$" });
    const block = result.content[0];
    assert.equal(block?.type === "text" ? block.text : "", "[no matches]");
    await assert.rejects(
      grep.execute("unsupported-regex", { pattern: "(?=secret)" }),
      /Invalid RE2 regular expression/,
    );
    const moduleUrl = new URL("./coding-tools.ts", import.meta.url).href;
    const script = `
      const { buildSubagentCodingTools } = await import(${JSON.stringify(moduleUrl)});
      const grep = buildSubagentCodingTools(process.env.AIDEN_TEST_GREP_ROOT, ["grep"])[0];
      const controller = new AbortController();
      const reason = new Error("lazy RE2 cancellation");
      const operation = grep.execute("lazy-cancel", { pattern: "needle" }, controller.signal);
      queueMicrotask(() => controller.abort(reason));
      try {
        await operation;
        throw new Error("grep unexpectedly completed");
      } catch (error) {
        if (error !== reason) throw error;
      }
    `;
    await execFileAsync(
      process.execPath,
      ["--import", "tsx", "--input-type=module", "--eval", script],
      {
        env: { ...process.env, AIDEN_TEST_GREP_ROOT: root },
        timeout: 10_000,
      },
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("model-supplied glob patterns use a bounded linear-time matcher", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-subagent-safe-glob-"));
  try {
    await fs.writeFile(path.join(root, "a".repeat(255)), "", "utf8");
    await fs.mkdir(path.join(root, "src", "nested"), { recursive: true });
    await fs.writeFile(path.join(root, "src", "root.ts"), "", "utf8");
    await fs.writeFile(path.join(root, "src", "nested", "child.ts"), "", "utf8");
    const moduleUrl = new URL("./coding-tools.ts", import.meta.url).href;
    const script = `
      const { buildSubagentCodingTools } = await import(${JSON.stringify(moduleUrl)});
      const glob = buildSubagentCodingTools(process.env.AIDEN_TEST_GLOB_ROOT, ["glob"])[0];
      await glob.execute("adversarial-glob", { pattern: "a*a*a*a*a*b" });
    `;
    await execFileAsync(
      process.execPath,
      ["--import", "tsx", "--input-type=module", "--eval", script],
      {
        env: { ...process.env, AIDEN_TEST_GLOB_ROOT: root },
        timeout: 10_000,
      },
    );

    const glob = buildSubagentCodingTools(root, ["glob"])[0]!;
    const result = await glob.execute("globstar", { pattern: "src/**/*.ts" });
    const block = result.content[0];
    const text = block?.type === "text" ? block.text : "";
    assert.match(text, /^src\/nested\/child\.ts$/m);
    assert.match(text, /^src\/root\.ts$/m);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("read_file rejects a FIFO without waiting for a writer or hanging cancellation", async () => {
  if (process.platform === "win32") return;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-subagent-fifo-"));
  try {
    const fifo = path.join(root, "pipe");
    await execFileAsync("mkfifo", [fifo]);
    const tools = buildSubagentCodingTools(root, ["read_file", "list_dir", "glob", "grep"]);
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;
    const readFile = byName("read_file");
    const controller = new AbortController();
    const operation = readFile.execute("fifo", { path: "pipe" }, controller.signal);
    setTimeout(() => controller.abort(new Error("fifo read cancelled")), 20);
    const boundedOperation = new Promise<Awaited<typeof operation>>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("FIFO read remained blocked")), 500);
      void operation.then(
        (result) => {
          clearTimeout(timer);
          resolve(result);
        },
        (error) => {
          clearTimeout(timer);
          reject(error);
        },
      );
    });
    await assert.rejects(boundedOperation, /not a regular file|fifo read cancelled/);
    for (const [name, params] of [
      ["list_dir", { path: "." }],
      ["glob", { pattern: "pipe" }],
      ["grep", { pattern: "anything" }],
    ] as const) {
      const result = await byName(name).execute("fifo-omission", params);
      const block = result.content[0];
      const text = block?.type === "text" ? block.text : "";
      assert.doesNotMatch(text, /^file {2}pipe$|^pipe$/m);
      assert.match(text, /incomplete:.*non-regular/);
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("long directory output never exceeds the advertised character cap", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-subagent-text-cap-"));
  try {
    const padding = "x".repeat(180);
    await Promise.all(
      Array.from({ length: 150 }, (_, index) =>
        fs.writeFile(path.join(root, `${String(index).padStart(3, "0")}-${padding}`), "", "utf8"),
      ),
    );
    const listDir = buildSubagentCodingTools(root, ["list_dir"])[0]!;
    const result = await listDir.execute("text-cap", { path: "." });
    const block = result.content[0];
    const text = block?.type === "text" ? block.text : "";
    assert.equal(text.length, 20_000);
    assert.match(text, /\n… \[truncated\]$/);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("traversal caps preserve prefix matches and report incomplete empty searches", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-subagent-traversal-cap-"));
  try {
    await fs.writeFile(path.join(root, "target.ts"), "no searched text\n", "utf8");
    for (let directoryIndex = 0; directoryIndex < 100; directoryIndex += 1) {
      const directory = path.join(root, `directory-${String(directoryIndex).padStart(3, "0")}`);
      await fs.mkdir(directory);
      await Promise.all(
        Array.from({ length: 100 }, (_, entryIndex) =>
          fs.mkdir(path.join(directory, `entry-${String(entryIndex).padStart(3, "0")}`)),
        ),
      );
    }
    const tools = buildSubagentCodingTools(root, ["glob", "grep"], { maxSearchEntries: 10_000 });
    const byName = (name: string) => tools.find((tool) => tool.name === name)!;
    const globMatch = await byName("glob").execute("traversal", { pattern: "target.ts" });
    const globEmpty = await byName("glob").execute("traversal", { pattern: "absent.ts" });
    const globOverflowDirectory = await byName("glob").execute("traversal", {
      pattern: "directory-098/entry-000",
    });
    const grepEmpty = await byName("grep").execute("traversal", { pattern: "absent-text" });
    const text = (result: Awaited<typeof globMatch>) => {
      const block = result.content[0];
      return block?.type === "text" ? block.text : "";
    };

    assert.match(text(globMatch), /^target\.ts\n… \[truncated after 10000 entries\]$/);
    assert.equal(
      text(globEmpty),
      "[no matches in the part searched]\n… [truncated after 10000 entries]",
    );
    assert.equal(
      text(globOverflowDirectory),
      "[no matches in the part searched]\n… [truncated after 10000 entries]",
    );
    assert.match(
      text(grepEmpty),
      /^\[no matches in the part searched\]\n… \[truncated after (?:10000 entries|4500 ms)\]\n… \[not fully searched: /,
      "grep may correctly reach either its entry or wall-clock budget first",
    );

    for (const toolName of ["glob", "grep"] as const) {
      const controller = new AbortController();
      const reason = new Error(`${toolName} deterministic traversal cancellation`);
      let checkpointReached = false;
      const cancellableTool = buildSubagentCodingTools(root, [toolName], {
        afterDirectoryOpen: () => {
          checkpointReached = true;
          controller.abort(reason);
        },
      })[0]!;
      const running = cancellableTool.execute(
        "mid-traversal-cancel",
        toolName === "glob" ? { pattern: "absent.ts" } : { pattern: "absent-text" },
        controller.signal,
      );
      await assert.rejects(running, (error) => error === reason);
      assert.equal(checkpointReached, true);
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("filesystem tools reject replacement of the authorized workspace root", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-root-identity-"));
  const root = path.join(parent, "workspace");
  const moved = path.join(parent, "workspace-moved");
  const outside = path.join(parent, "outside");
  await fs.mkdir(root);
  await fs.mkdir(outside);
  await fs.writeFile(path.join(root, "inside.txt"), "inside\n", "utf8");
  await fs.writeFile(path.join(outside, "outside.txt"), "outside\n", "utf8");
  const tools = buildSubagentCodingTools(root, ["read_file", "list_dir", "glob", "grep"]);
  try {
    await fs.rename(root, moved);
    await fs.symlink(outside, root);
    const parameters: Record<string, Record<string, string>> = {
      read_file: { path: "outside.txt" },
      list_dir: { path: "." },
      glob: { pattern: "**/*" },
      grep: { pattern: "outside" },
    };
    for (const tool of tools) {
      await assert.rejects(
        tool.execute("root-replaced", parameters[tool.name] ?? {}),
        /authorized workspace root changed/,
      );
    }
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("recursive searches reject an in-flight replacement of the authorized root", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-root-race-"));
  const root = path.join(parent, "workspace");
  const moved = path.join(parent, "workspace-moved");
  const replacement = path.join(parent, "workspace-replacement");
  await fs.mkdir(root, { recursive: true });
  await fs.mkdir(replacement, { recursive: true });
  await fs.writeFile(path.join(replacement, "secret.txt"), "NEW_ROOT_SECRET_NEEDLE\n", "utf8");
  try {
    for (const toolName of ["glob", "grep"] as const) {
      let signalOpened: (() => void) | undefined;
      let releaseValidation: (() => void) | undefined;
      const opened = new Promise<void>((resolve) => {
        signalOpened = resolve;
      });
      const validationReleased = new Promise<void>((resolve) => {
        releaseValidation = resolve;
      });
      const tool = buildSubagentCodingTools(root, [toolName], {
        afterDirectoryOpen: async () => {
          signalOpened?.();
          await validationReleased;
        },
      })[0]!;
      const operation = tool.execute(
        "root-race",
        tool.name === "glob" ? { pattern: "**/*secret*" } : { pattern: "NEW_ROOT_SECRET_NEEDLE" },
      );
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(
          () => reject(new Error(`${toolName} did not open its traversal root`)),
          1_000,
        );
        void opened.then(() => {
          clearTimeout(timer);
          resolve();
        }, reject);
      });
      await fs.rename(root, moved);
      await fs.rename(replacement, root);
      releaseValidation?.();
      await assert.rejects(operation, /authorized workspace root changed/);
      await fs.rename(root, replacement);
      await fs.rename(moved, root);
    }
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("recursive searches propagate root replacement during per-entry access", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-entry-root-race-"));
  const root = path.join(parent, "workspace");
  const moved = path.join(parent, "workspace-moved");
  const replacement = path.join(parent, "workspace-replacement");
  await fs.mkdir(root);
  await fs.mkdir(replacement);
  await fs.writeFile(path.join(root, "target.txt"), "ORIGINAL_NEEDLE\n");
  await fs.writeFile(path.join(replacement, "target.txt"), "REPLACEMENT_SECRET\n");
  try {
    for (const toolName of ["glob", "grep"] as const) {
      let signalEntry: (() => void) | undefined;
      let releaseEntry: (() => void) | undefined;
      const entryReached = new Promise<void>((resolve) => {
        signalEntry = resolve;
      });
      const entryReleased = new Promise<void>((resolve) => {
        releaseEntry = resolve;
      });
      const tool = buildSubagentCodingTools(root, [toolName], {
        beforeEntryAccess: async (entryPath) => {
          if (path.basename(entryPath) !== "target.txt") return;
          signalEntry?.();
          await entryReleased;
        },
      })[0]!;
      const operation = tool.execute(
        "entry-root-race",
        toolName === "glob" ? { pattern: "target.txt" } : { pattern: "ORIGINAL_NEEDLE" },
      );
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(
          () => reject(new Error(`${toolName} did not reach per-entry access`)),
          1_000,
        );
        void entryReached.then(() => {
          clearTimeout(timer);
          resolve();
        }, reject);
      });
      await fs.rename(root, moved);
      await fs.rename(replacement, root);
      releaseEntry?.();
      await assert.rejects(operation, /authorized workspace root changed/);
      await fs.rename(root, replacement);
      await fs.rename(moved, root);
    }
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("recursive searches reject a descendant swapped outside before it is opened", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-descendant-race-"));
  const root = path.join(parent, "workspace");
  const victim = path.join(root, "victim");
  const parked = path.join(root, "victim-parked");
  const outside = path.join(parent, "outside");
  await fs.mkdir(victim, { recursive: true });
  await fs.mkdir(outside);
  await fs.writeFile(path.join(victim, "safe.txt"), "safe\n");
  await fs.writeFile(path.join(outside, "TOP_SECRET"), "DESCENDANT_SECRET\n");
  const canonicalVictim = await fs.realpath(victim);
  try {
    for (const toolName of ["glob", "grep"] as const) {
      let signalBeforeOpen: (() => void) | undefined;
      let releaseOpen: (() => void) | undefined;
      const beforeOpen = new Promise<void>((resolve) => {
        signalBeforeOpen = resolve;
      });
      const openReleased = new Promise<void>((resolve) => {
        releaseOpen = resolve;
      });
      const tool = buildSubagentCodingTools(root, [toolName], {
        beforeDirectoryOpen: async (directoryPath) => {
          const canonical = await fs.realpath(directoryPath);
          if (canonical !== canonicalVictim) return;
          signalBeforeOpen?.();
          await openReleased;
        },
      })[0]!;
      const operation = tool.execute(
        "descendant-open-race",
        toolName === "glob" ? { pattern: "**/*SECRET*" } : { pattern: "DESCENDANT_SECRET" },
      );
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(
          () => reject(new Error(`${toolName} did not reach the descendant open barrier`)),
          1_000,
        );
        void beforeOpen.then(() => {
          clearTimeout(timer);
          resolve();
        }, reject);
      });
      await fs.rename(victim, parked);
      await fs.symlink(outside, victim);
      releaseOpen?.();
      const result = await operation;
      const block = result.content[0];
      const text = block?.type === "text" ? block.text : "";
      assert.doesNotMatch(text, /DESCENDANT_SECRET|TOP_SECRET/);
      assert.match(text, /search incomplete:/);
      await fs.rm(victim);
      await fs.rename(parked, victim);
    }
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("recursive searches preserve partial results when a descendant vanishes", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-vanished-descendant-"));
  try {
    await fs.writeFile(path.join(root, "safe.txt"), "shared-needle\n");
    for (const toolName of ["glob", "grep"] as const) {
      const doomed = path.join(root, "doomed");
      await fs.mkdir(doomed);
      await fs.writeFile(path.join(doomed, "other.txt"), "shared-needle\n");
      const canonicalDoomed = await fs.realpath(doomed);
      let removed = false;
      const tool = buildSubagentCodingTools(root, [toolName], {
        beforeDirectoryOpen: async (directoryPath) => {
          const canonical = await fs.realpath(directoryPath);
          if (canonical !== canonicalDoomed) return;
          await fs.rm(directoryPath, { recursive: true });
          removed = true;
        },
      })[0]!;
      const result = await tool.execute(
        "vanished-descendant",
        toolName === "glob" ? { pattern: "**/*.txt" } : { pattern: "shared-needle" },
      );
      const block = result.content[0];
      const text = block?.type === "text" ? block.text : "";
      assert.equal(removed, true);
      assert.match(text, /safe\.txt/);
      assert.match(text, /search incomplete:/);
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("list_dir never returns names from a descendant swapped outside the workspace", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-list-race-"));
  const root = path.join(parent, "workspace");
  const victim = path.join(root, "victim");
  const parked = path.join(root, "victim-parked");
  const outside = path.join(parent, "outside");
  await fs.mkdir(victim, { recursive: true });
  await fs.mkdir(outside);
  await fs.writeFile(path.join(victim, "safe.txt"), "safe\n");
  await fs.writeFile(path.join(outside, "TOP_SECRET"), "outside\n");
  let signalBeforeOpen: (() => void) | undefined;
  let releaseOpen: (() => void) | undefined;
  const beforeOpen = new Promise<void>((resolve) => {
    signalBeforeOpen = resolve;
  });
  const openReleased = new Promise<void>((resolve) => {
    releaseOpen = resolve;
  });
  const listDir = buildSubagentCodingTools(root, ["list_dir"], {
    beforeDirectoryOpen: async () => {
      signalBeforeOpen?.();
      await openReleased;
    },
  })[0]!;
  try {
    const operation = listDir.execute("descendant-race", { path: "victim" });
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(
        () => reject(new Error("list_dir did not reach the descendant open barrier")),
        1_000,
      );
      void beforeOpen.then(() => {
        clearTimeout(timer);
        resolve();
      }, reject);
    });
    await fs.rename(victim, parked);
    await fs.symlink(outside, victim);
    releaseOpen?.();
    await assert.rejects(operation, /symbolic link|outside the workspace|changed/);
  } finally {
    releaseOpen?.();
    await fs.rm(victim, { force: true, recursive: true });
    if (
      await fs
        .stat(parked)
        .then(() => true)
        .catch(() => false)
    ) {
      await fs.rename(parked, victim);
    }
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("glob and grep disclose when ignored or linked inputs were omitted", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-search-omissions-"));
  try {
    await fs.mkdir(path.join(root, "node_modules"));
    await fs.mkdir(path.join(root, "dist"));
    await fs.writeFile(path.join(root, "node_modules", "only.ts"), "ignored\n");
    await fs.writeFile(path.join(root, "dist", "only.txt"), "only-needle\n");
    await fs.writeFile(path.join(root, "visible.txt"), "visible\n");
    await fs.symlink("visible.txt", path.join(root, "linked.ts"));
    const tools = buildSubagentCodingTools(root, ["glob", "grep"]);
    const glob = tools.find((tool) => tool.name === "glob")!;
    const grep = tools.find((tool) => tool.name === "grep")!;
    for (const result of [
      await glob.execute("ignored", { pattern: "node_modules/**/*.ts" }),
      await glob.execute("linked", { pattern: "linked.ts" }),
      await grep.execute("ignored", { pattern: "only-needle" }),
    ]) {
      const block = result.content[0];
      const text = block?.type === "text" ? block.text : "";
      assert.match(text, /^\[no matches\]/);
      assert.match(text, /search incomplete:/);
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("grep reports protected, oversized, and total-byte incompleteness", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-incomplete-"));
  try {
    await fs.mkdir(path.join(root, ".private"));
    await fs.writeFile(path.join(root, ".private", "secret.txt"), "only-protected-match\n", "utf8");
    for (let index = 0; index < 6; index += 1) {
      const handle = await fs.open(path.join(root, `large-${index}.txt`), "w");
      await handle.truncate(2_500_000);
      await handle.close();
    }
    const grep = buildSubagentCodingTools(root, ["grep"], {
      maxGrepBytes: 10 * 1024 * 1024,
    })[0]!;
    const result = await grep.execute("incomplete", { pattern: "only-protected-match" });
    const block = result.content[0];
    const text = block?.type === "text" ? block.text : "";

    assert.match(text, /^\[no matches in the part searched\]/);
    assert.match(text, /truncated after 10485760 bytes/);
    assert.match(
      text,
      /search incomplete: hidden, linked, oversized, unreadable, or non-regular paths skipped/,
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test(
  "POSIX colon filenames retain actual write and edit provenance",
  { skip: process.platform === "win32" },
  async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-colon-file-"));
    try {
      const tools = buildCodingTools(root);
      const written = await tools
        .find((tool) => tool.name === "write_file")!
        .execute("write", { path: "foo:bar.txt", content: "alpha" });
      assert.deepEqual((written.details as { producedFile: unknown }).producedFile, {
        relativePath: "foo:bar.txt",
        operation: "written",
        bytes: 5,
      });
      const edited = await tools
        .find((tool) => tool.name === "edit_file")!
        .execute("edit", { path: "foo:bar.txt", old_string: "alpha", new_string: "beta" });
      assert.deepEqual((edited.details as { producedFile: unknown }).producedFile, {
        relativePath: "foo:bar.txt",
        operation: "edited",
        bytes: 4,
      });
    } finally {
      await fs.rm(root, { recursive: true, force: true });
    }
  },
);

async function foregroundText(
  root: string,
  name: string,
  params: Record<string, string | number>,
  signal?: AbortSignal,
  observer?: Parameters<typeof buildCodingTools>[1],
): Promise<string> {
  const result = await buildCodingTools(root, observer)
    .find((tool) => tool.name === name)!
    .execute("bounded-parent", params, signal);
  return result.content
    .filter((block) => block.type === "text")
    .map((block) => block.text)
    .join("\n");
}

test("foreground read bounds actual bytes for sparse files and growth after stat, preserving UTF-8", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-read-"));
  try {
    const full = path.join(root, "large.txt");
    await fs.writeFile(full, "a".repeat(199_999) + "😀end");
    let bytes = 0;
    const text = await foregroundText(root, "read_file", { path: "large.txt" }, undefined, {
      afterFileStat: async () => {
        const h = await fs.open(full, "r+");
        try {
          await h.truncate(32 * 1024 * 1024);
        } finally {
          await h.close();
        }
      },
      onFileRead: (count) => {
        bytes += count;
      },
    });
    assert.equal(bytes, 200_001);
    assert.equal(text, "a".repeat(199_999) + "\n… [truncated]");
    assert.ok(!text.includes("\uFFFD"), "split multi-byte UTF-8 sequence must not emit U+FFFD");
    await fs.writeFile(full, "é😀\n");
    assert.equal(await foregroundText(root, "read_file", { path: "large.txt" }), "é😀\n");
    await fs.writeFile(full, "");
    assert.equal(await foregroundText(root, "read_file", { path: "large.txt" }), "[empty file]");
    await fs.symlink("large.txt", path.join(root, "alias"));
    assert.equal(await foregroundText(root, "read_file", { path: "alias" }), "[empty file]");
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("foreground tools reject cancellation before I/O and during reads or enumeration", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-cancel-"));
  try {
    await fs.writeFile(path.join(root, "a.txt"), "needle".repeat(40_000));
    for (const [name, params] of [
      ["read_file", { path: "a.txt" }],
      ["list_dir", {}],
      ["glob", { pattern: "**/*" }],
      ["grep", { pattern: "needle" }],
    ] as const) {
      const pre = new AbortController();
      pre.abort(new Error("test cancelled"));
      let entries = 0;
      let bytes = 0;
      await assert.rejects(
        foregroundText(root, name, params, pre.signal, {
          onFileRead: () => {
            bytes++;
          },
          onDirectoryEntry: () => {
            entries++;
          },
        }),
        /test cancelled/,
      );
      assert.equal(bytes + entries, 0);
      const during = new AbortController();
      await assert.rejects(
        foregroundText(root, name, params, during.signal, {
          onFileRead: () => during.abort(new Error("mid-read cancelled")),
          onDirectoryEntry: () => during.abort(new Error("mid-scan cancelled")),
        }),
        /mid-(read|scan) cancelled/,
      );
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("foreground grep retains JS patterns and stays cancellable during catastrophic backtracking", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-regex-"));
  try {
    await fs.writeFile(path.join(root, "a.txt"), "foobar foofoo\nnope\n");
    assert.equal(
      await foregroundText(root, "grep", { pattern: "(?<=foo)bar|\\b(foo)\\1\\b" }),
      "a.txt:1: foobar foofoo",
    );
    await assert.rejects(
      foregroundText(root, "grep", { pattern: "[" }),
      /Invalid regular expression/,
    );
    await fs.writeFile(path.join(root, "a.txt"), "a".repeat(100_000) + "!");
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(new Error("regex cancelled")), 150);
    try {
      await assert.rejects(
        foregroundText(root, "grep", { pattern: "^(a+)+$" }, controller.signal),
        /regex cancelled/,
      );
    } finally {
      clearTimeout(timer);
    }
    // A subsequent call must have both a live worker and released capacity.
    assert.equal(await foregroundText(root, "grep", { pattern: "not-present" }), "[no matches]");
    assert.match(
      await foregroundText(root, "grep", { pattern: "^(a+)+$" }),
      /^\[no matches in the part searched\]\n… \[search stopped after 4500 ms\]/,
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("foreground glob agrees with native glob on normal patterns, hidden paths and safe links", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-glob-"));
  try {
    await fs.mkdir(path.join(root, "src/sub"), { recursive: true });
    await fs.mkdir(path.join(root, ".meta"));
    for (const file of ["src/a.ts", "src/b.js", "src/sub/c.ts", "root.txt", ".meta/config.json"])
      await fs.writeFile(path.join(root, file), "safe");
    await fs.symlink("src", path.join(root, "link"));
    await fs.symlink("sub", path.join(root, "src/alias"));
    for (const pattern of [
      "*",
      "**",
      "src/**",
      "src/*/",
      "src",
      "src/*.{js,ts}",
      "src/@(a|b).*",
      "./src/*.ts",
      ".meta/*",
      "link/*.ts",
      "*/a.ts",
      "src/**/..",
      "src/{sub,alias}/*",
      path.join(root, "src/*.ts"),
      `{${path.join(root, "src/*.ts")},src/*.js}`,
      `{src/*.js,${path.join(root, "src/*.ts")}}`,
      `{${path.join(root, "src")},${path.join(root, "link")}}/*.ts`,
    ]) {
      const expected =
        (
          await (async () => {
            const values: string[] = [];
            for await (const value of fs.glob(pattern, { cwd: root })) values.push(value);
            return values;
          })()
        )
          .sort()
          .join("\n") || "[no matches]";
      assert.equal(await foregroundText(root, "glob", { pattern }), expected, pattern);
    }
    // Node 24.22 (Electron 43.8) never steps into a symlink after `**`; Node 22 still does.
    // Aiden follows the newer rule on every runtime, so these patterns need fixed answers.
    for (const [pattern, expected] of [
      ["**/*", "link root.txt src src/a.ts src/alias src/b.js src/sub src/sub/c.ts"],
      ["**/*/*.ts", "src/a.ts src/sub/c.ts"],
      ["**/*/**/c.ts", "src/sub/c.ts"],
      ["**/*/", "src src/sub"],
      [
        "{src,link}/**/*",
        "link/a.ts link/alias link/b.js link/sub link/sub/c.ts src/a.ts src/alias src/b.js src/sub src/sub/c.ts",
      ],
    ]) {
      assert.equal(
        await foregroundText(root, "glob", { pattern }),
        expected.split(" ").join("\n"),
        pattern,
      );
    }
    await fs.writeFile(path.join(root, ".env"), "SECRET");
    assert.equal(await foregroundText(root, "glob", { pattern: ".env" }), "[no matches]");
    const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-glob-outside-"));
    try {
      await fs.writeFile(path.join(outside, "outside.txt"), "PRIVATE");
      const opened: string[] = [];
      assert.equal(
        await foregroundText(
          root,
          "glob",
          { pattern: `{${path.join(outside, "*.txt")},src/*.js}` },
          undefined,
          {
            beforeDirectoryOpen: (directory) => {
              opened.push(directory);
            },
          },
        ),
        "src/b.js",
      );
      assert.ok(opened.every((directory) => !directory.includes(path.basename(outside))));
    } finally {
      await fs.rm(outside, { recursive: true, force: true });
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("foreground scans cap work on wide no-match directories and bound output", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-wide-"));
  try {
    for (let offset = 0; offset < 10_020; offset += 100) {
      await Promise.all(
        Array.from({ length: 100 }, (_, index) =>
          fs.writeFile(path.join(root, `file-${offset + index}.txt`), ""),
        ),
      );
    }
    for (const [name, params] of [
      ["list_dir", {}],
      ["glob", { pattern: "**/*.absent" }],
      ["grep", { pattern: "absent" }],
    ] as const) {
      let entries = 0;
      const text = await foregroundText(root, name, params, undefined, {
        maxSearchEntries: 10_000,
        onDirectoryEntry: () => {
          entries++;
        },
      });
      assert.equal(entries, 10_000, name);
      assert.match(text, /scan stopped after 10000 entries/, name);
      assert.ok(text.length <= 20_000, name);
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("foreground grep caps bytes even when files grow, and skips ignored directories", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-grep-bytes-"));
  try {
    await fs.mkdir(path.join(root, "node_modules"));
    await fs.writeFile(path.join(root, "node_modules", "ignored.txt"), "needle");
    await fs.mkdir(path.join(root, ".hidden"));
    await fs.writeFile(path.join(root, ".hidden", "ignored.txt"), "needle");
    for (let index = 0; index < 24; index++)
      await fs.writeFile(path.join(root, `${index}.txt`), "x".repeat(500_000));
    let bytes = 0;
    const result = await foregroundText(root, "grep", { pattern: "needle" }, undefined, {
      maxGrepBytes: 10 * 1024 * 1024,
      onFileRead: (count) => {
        bytes += count;
      },
    });
    assert.equal(bytes, 10 * 1024 * 1024);
    assert.match(result, /scan stopped after 10485760 bytes/);
    assert.doesNotMatch(result, /ignored.txt/);
    const growing = await fs.realpath(path.join(root, "0.txt"));
    let growthBytes = 0;
    const text = await foregroundText(root, "grep", { pattern: "x" }, undefined, {
      maxGrepBytes: 10 * 1024 * 1024,
      afterFileStat: async (full) => {
        if (full === growing) {
          const h = await fs.open(full, "r+");
          try {
            await h.truncate(32 * 1024 * 1024);
          } finally {
            await h.close();
          }
        }
      },
      onFileRead: (count) => {
        growthBytes += count;
      },
    });
    assert.match(text, /oversized files skipped/);
    assert.doesNotMatch(text, /^0.txt:/m);
    assert.ok(growthBytes <= 10 * 1024 * 1024);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("foreground deep scans preserve normal results and ignore dependency and hidden subtrees", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-deep-"));
  try {
    const relative = Array.from({ length: 48 }, () => "nested").join(path.sep);
    await fs.mkdir(path.join(root, relative), { recursive: true });
    await fs.writeFile(path.join(root, relative, "leaf.txt"), "needle\n");
    await fs.mkdir(path.join(root, "node_modules"));
    await fs.writeFile(path.join(root, "node_modules/ignored.txt"), "needle\n");
    await fs.mkdir(path.join(root, ".hidden"));
    await fs.writeFile(path.join(root, ".hidden/ignored.txt"), "needle\n");
    const opened: string[] = [];
    const result = await foregroundText(root, "grep", { pattern: "needle" }, undefined, {
      beforeDirectoryOpen: (directory) => {
        opened.push(path.basename(directory));
      },
    });
    assert.equal(result, `${relative}${path.sep}leaf.txt:1: needle`);
    assert.ok(!opened.includes("node_modules") && !opened.includes(".hidden"));
    assert.equal(await foregroundText(root, "grep", { pattern: "missing" }), "[no matches]");
    assert.equal(
      await foregroundText(root, "glob", { pattern: "nested/**/*.txt" }),
      path.join(relative, "leaf.txt"),
    );
    assert.equal(
      await foregroundText(root, "glob", { pattern: "nested/**/*.missing" }),
      "[no matches]",
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("foreground collection limits distinguish exact caps and cap rendered output", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-caps-"));
  try {
    for (let i = 0; i < 500; i++)
      await fs.writeFile(
        path.join(root, `file-${String(i).padStart(3, "0")}.txt`),
        i < 200 ? "needle\n" : "",
      );
    for (const [name, params] of [
      ["list_dir", {}],
      ["glob", { pattern: "*.txt" }],
      ["grep", { pattern: "needle" }],
    ] as const) {
      assert.doesNotMatch(await foregroundText(root, name, params), /truncated|scan stopped/);
    }
    await fs.writeFile(path.join(root, "extra.txt"), "needle\n");
    for (const [name, params, cap] of [
      ["list_dir", {}, 500],
      ["glob", { pattern: "*.txt" }, 500],
      ["grep", { pattern: "needle" }, 200],
    ] as const) {
      const text = await foregroundText(root, name, params);
      assert.match(text, new RegExp(`truncated at ${cap}`));
      assert.ok(text.length <= 20_000);
    }
    await fs.writeFile(
      path.join(root, "file-000.txt"),
      `${"needle".padEnd(300, "x")}\n`.repeat(201),
    );
    const output = await foregroundText(root, "grep", { pattern: "needle" });
    assert.ok(output.length <= 20_000);
    assert.match(output, /output truncated/);
    assert.match(output, /truncated at 200 matches/);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test(
  "foreground reads reject non-regular FIFOs without waiting for a writer",
  { skip: process.platform === "win32", timeout: 2_000 },
  async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-fifo-"));
    try {
      await execFileAsync("mkfifo", [path.join(root, "pipe")]);
      await assert.rejects(
        foregroundText(root, "read_file", { path: "pipe" }),
        /not a regular file/,
      );
    } finally {
      await fs.rm(root, { recursive: true, force: true });
    }
  },
);

test("foreground matcher capacity rejects excess work and recovers after concurrent cancellations", async () => {
  const controllers = Array.from({ length: 4 }, () => new AbortController());
  const ready = controllers.map(() =>
    (() => {
      let resolve!: () => void;
      const promise = new Promise<void>((done) => {
        resolve = done;
      });
      return { resolve, promise };
    })(),
  );
  const calls = controllers.map((controller, index) =>
    withCodingToolMatcher(
      "grep",
      "^(a+)+$",
      Date.now() + 5_000,
      controller.signal,
      async (match) => {
        ready[index]!.resolve();
        return await match(["a".repeat(100_000) + "!"], 1);
      },
    ),
  );
  const settled = Promise.allSettled(calls);
  try {
    await Promise.all(ready.map((entry) => entry.promise));
    await assert.rejects(
      withCodingToolMatcher("grep", "safe", Date.now() + 5_000, undefined, async (match) =>
        match(["safe"], 1),
      ),
      /searches are busy/,
    );
  } finally {
    for (const controller of controllers) controller.abort(new Error("capacity test cancelled"));
  }
  const outcomes = await settled;
  assert.ok(
    outcomes.every(
      (outcome) =>
        outcome.status === "rejected" && outcome.reason.message === "capacity test cancelled",
    ),
  );
  assert.deepEqual(
    await withCodingToolMatcher("grep", "safe", Date.now() + 5_000, undefined, async (match) =>
      match(["other", "safe"], 1),
    ),
    [{ text: 1, line: 1, preview: "safe" }],
  );
});

test(
  "foreground callers cancel pending reads and late acquisitions while handles retain an owner",
  { timeout: 15_000 },
  async (t) => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-pending-"));
    await fs.writeFile(path.join(root, "a.txt"), "needle");
    try {
      for (const phase of ["acquire", "read"] as const) {
        for (const [name, params] of [
          ["read_file", { path: "a.txt" }],
          ["list_dir", {}],
          ["glob", { pattern: "*" }],
          ["grep", { pattern: "needle" }],
        ] as const) {
          const entered = deferred();
          const release = deferred();
          const closed = deferred();
          const controller = new AbortController();
          let reads = 0;
          let closes = 0;
          const method = name === "read_file" ? "open" : "opendir";
          const original = fsPromises[method];
          // Delay the actual descriptor acquisition/read promise, not just a tool hook.
          t.mock.method(fsPromises, method, async (...args: unknown[]) => {
            const handle = await Reflect.apply(original, fsPromises, args);
            const read = handle.read.bind(handle);
            const close = handle.close.bind(handle);
            handle.read = async (...readArgs: unknown[]) => {
              reads++;
              if (phase === "read") {
                entered.resolve();
                await release.promise;
              }
              return Reflect.apply(read, handle, readArgs);
            };
            handle.close = async () => {
              closes++;
              await close();
              closed.resolve();
            };
            if (phase === "acquire") {
              entered.resolve();
              await release.promise;
            }
            return handle;
          });
          syncBuiltinESMExports();
          const call = foregroundText(root, name, params, controller.signal);
          try {
            await entered.promise;
            controller.abort(new Error("pending I/O cancelled"));
            await assert.rejects(call, /pending I\/O cancelled/);
            assert.equal(closes, 0, "pending I/O still owns its handle");
            release.resolve();
            await closed.promise;
            assert.equal(closes, 1);
            assert.equal(
              reads,
              phase === "acquire" ? 0 : 1,
              "no subsequent reads after cancellation",
            );
          } finally {
            release.resolve();
            t.mock.restoreAll();
            syncBuiltinESMExports();
          }
        }
      }
      assert.equal(await foregroundText(root, "read_file", { path: "a.txt" }), "needle");
    } finally {
      await fs.rm(root, { recursive: true, force: true });
    }
  },
);

test(
  "foreground deadline returns while a directory read is pending and closes it when settled",
  { timeout: 12_000 },
  async (t) => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-deadline-"));
    const entered = deferred();
    const release = deferred();
    const closed = deferred();
    const original = fsPromises.opendir;
    let reads = 0;
    let closes = 0;
    t.mock.method(fsPromises, "opendir", async (...args: Parameters<typeof original>) => {
      const directory = await original(...args);
      const read = directory.read.bind(directory);
      const close = directory.close.bind(directory);
      directory.read = (async () => {
        reads++;
        entered.resolve();
        await release.promise;
        return read();
      }) as typeof directory.read;
      directory.close = (async () => {
        closes++;
        await close();
        closed.resolve();
      }) as typeof directory.close;
      return directory;
    });
    syncBuiltinESMExports();
    try {
      const call = foregroundText(root, "list_dir", {});
      await entered.promise;
      assert.match(await call, /search stopped after 5000 ms/);
      assert.equal(closes, 0);
      release.resolve();
      await closed.promise;
      assert.equal(reads, 1);
      assert.equal(closes, 1);
    } finally {
      release.resolve();
      t.mock.restoreAll();
      syncBuiltinESMExports();
      await fs.rm(root, { recursive: true, force: true });
    }
  },
);

test(
  "foreground operation admission remains bounded through repeated cancellation and late cleanup",
  { timeout: 5_000 },
  async () => {
    const scope = new ForegroundReadOperations(2);
    const controllers = [new AbortController(), new AbortController()];
    const pending = controllers.map(() => deferred());
    const cleaning = controllers.map(() => deferred());
    const cleanup = controllers.map(() => deferred());
    const completed = controllers.map(() => deferred());
    const started = controllers.map(() => deferred());
    const calls = controllers.map((controller, i) =>
      scope.run(
        controller.signal,
        undefined,
        async (signal) => {
          started[i]!.resolve();
          try {
            await pending[i]!.promise;
            signal.throwIfAborted();
            return "unexpected";
          } finally {
            cleaning[i]!.resolve();
            await cleanup[i]!.promise;
            completed[i]!.resolve();
          }
        },
        () => "deadline",
      ),
    );
    const rejected = calls.map((call) => assert.rejects(call, /cancelled/));
    await Promise.all(started.map((gate) => gate.promise));
    for (let i = 0; i < 2; i++) controllers[i]!.abort(new Error("cancelled"));
    await Promise.all(rejected);
    let queuedStarted = false;
    const queued = scope.run(
      undefined,
      undefined,
      async () => {
        queuedStarted = true;
        return "recovered";
      },
      () => "deadline",
    );
    const abortedWaiter = new AbortController();
    let abortedStarted = false;
    const cancelledQueued = scope.run(
      abortedWaiter.signal,
      undefined,
      async () => {
        abortedStarted = true;
        return "unexpected";
      },
      () => "deadline",
    );
    abortedWaiter.abort(new Error("aborted while queued"));
    await assert.rejects(cancelledQueued, /aborted while queued/);
    assert.equal(abortedStarted, false, "abort while queued cancels immediately without starting");
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(queuedStarted, false, "pending cancellation retains admission");
    pending[0]!.reject(new Error("late I/O failure"));
    pending[1]!.resolve();
    await Promise.all(cleaning.map((gate) => gate.promise));
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(queuedStarted, false, "cleanup retains admission");
    cleanup.forEach((gate) => gate.resolve());
    await Promise.all(completed.map((gate) => gate.promise));
    assert.equal(await queued, "recovered");
    assert.equal(queuedStarted, true);
  },
);

test("foreground cleanup failures quarantine admission and undefined failures still reject", async () => {
  const scope = new ForegroundReadOperations(1);
  await assert.rejects(
    scope.run(
      undefined,
      undefined,
      async () => {
        await closeForegroundResource({
          close: async () => {
            throw new Error("close failed");
          },
        });
      },
      () => undefined,
    ),
    ForegroundReadCleanupError,
  );
  await assert.rejects(
    scope.run(
      undefined,
      undefined,
      async () => "unused",
      () => "timeout",
    ),
    /operations are busy/,
  );
  const fresh = new ForegroundReadOperations(1);
  const result = await Promise.allSettled([
    fresh.run(
      undefined,
      undefined,
      async () => {
        throw undefined;
      },
      () => undefined,
    ),
  ]);
  assert.equal(result[0]!.status, "rejected");
  assert.equal(
    await fresh.run(
      undefined,
      undefined,
      async () => "ok",
      () => "timeout",
    ),
    "ok",
  );
});

test(
  "foreground workers terminate on cancellation while traversal callbacks remain pending",
  { timeout: 8_000 },
  async (t) => {
    const terminated = deferred();
    let terminationCount = 0;
    const originalTerminate = Worker.prototype.terminate;
    t.mock.method(Worker.prototype, "terminate", async function (this: Worker) {
      const code = await originalTerminate.call(this);
      if (++terminationCount === 4) terminated.resolve();
      return code;
    });
    const controllers = Array.from({ length: 4 }, () => new AbortController());
    const started = controllers.map(() => deferred());
    const release = deferred();
    const calls = controllers.map((controller, i) =>
      withCodingToolMatcher("grep", "safe", Date.now() + 5_000, controller.signal, async () => {
        started[i]!.resolve();
        await release.promise;
        controller.signal.throwIfAborted();
      }),
    );
    const settled = Promise.allSettled(calls);
    try {
      await Promise.all(started.map((gate) => gate.promise));
      controllers.forEach((controller) =>
        controller.abort(new Error("pending traversal cancelled")),
      );
      await terminated.promise;
      assert.equal(
        terminationCount,
        4,
        "workers terminate without waiting for the traversal callback",
      );
      await assert.rejects(
        withCodingToolMatcher("grep", "safe", Date.now() + 5_000, undefined, async () => undefined),
        /searches are busy/,
      );
    } finally {
      release.resolve();
      await settled;
      t.mock.restoreAll();
    }
    assert.deepEqual(
      await withCodingToolMatcher("grep", "safe", Date.now() + 5_000, undefined, async (match) =>
        match(["safe"], 1),
      ),
      [{ text: 0, line: 1, preview: "safe" }],
    );
  },
);

test(
  "foreground tools retain global admission until both root metadata requests settle",
  { timeout: 8_000 },
  async (t) => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parent-metadata-"));
    await fs.writeFile(path.join(root, "a.txt"), "needle");
    const tool = buildCodingTools(root).find((tool) => tool.name === "read_file")!;
    const started = deferred();
    const release = deferred();
    const metadataSettled = deferred();
    const stat = fsPromises.stat;
    const realpath = fsPromises.realpath;
    let pendingStats = 0;
    let completedStats = 0;
    t.mock.method(fsPromises, "realpath", async (...args: Parameters<typeof realpath>) => {
      if (args[0] === root) throw new Error("first metadata request failed");
      return realpath(...args);
    });
    t.mock.method(fsPromises, "stat", async (...args: Parameters<typeof stat>) => {
      if (args[0] === root) {
        if (++pendingStats === DEFAULT_FOREGROUND_READ_LIMIT) started.resolve();
        await release.promise;
      }
      const result = await stat(...args);
      if (args[0] === root && ++completedStats === DEFAULT_FOREGROUND_READ_LIMIT)
        metadataSettled.resolve();
      return result;
    });
    syncBuiltinESMExports();
    const controllers = Array.from(
      { length: DEFAULT_FOREGROUND_READ_LIMIT },
      () => new AbortController(),
    );
    const calls = controllers.map((controller) =>
      tool.execute("pending", { path: "a.txt" }, controller.signal),
    );
    const rejections = calls.map((call) => assert.rejects(call, /metadata cancelled/));
    let excessPromise: ReturnType<typeof tool.execute> | undefined;
    try {
      await started.promise;
      controllers.forEach((controller) => controller.abort(new Error("metadata cancelled")));
      await Promise.all(rejections);
      excessPromise = tool.execute("excess", { path: "a.txt" });
      await new Promise<void>((resolve) => setImmediate(resolve));
      assert.equal(
        pendingStats,
        DEFAULT_FOREGROUND_READ_LIMIT,
        "excess calls wait in queue and never start another syscall while cancelled owners settle",
      );
    } finally {
      release.resolve();
      t.mock.restoreAll();
      syncBuiltinESMExports();
      // Let all original owners observe the completed metadata pair.
      await metadataSettled.promise;
      await new Promise<void>((resolve) => setImmediate(resolve));
    }
    try {
      assert.ok(excessPromise);
      const excessResult = await excessPromise;
      const excessText = excessResult.content
        .filter((item): item is { type: "text"; text: string } => item.type === "text")
        .map((item) => item.text)
        .join("");
      assert.equal(excessText, "needle");
      assert.equal(await foregroundText(root, "read_file", { path: "a.txt" }), "needle");
    } finally {
      await fs.rm(root, { recursive: true, force: true });
    }
  },
);

test("foreground glob worker preserves Windows drive and UNC roots in expanded arms", () => {
  const require = createRequire(import.meta.url);
  const fixtures = [
    { pattern: "C:/repo/*.ts", expected: "C:\\repo\\a.ts" },
    { pattern: "C:/", expected: "C:\\" },
    { pattern: "//server/share", expected: "\\\\server\\share\\" },
    { pattern: "//server/share/", expected: "\\\\server\\share\\" },
    { pattern: "{src/*.js,//server/share}", expected: "\\\\server\\share\\" },
    { pattern: "C:\\repo\\*.ts", expected: "C:\\repo\\a.ts" },
    { pattern: "//server/share/repo/*.ts", expected: "\\\\server\\share\\repo\\a.ts" },
    { pattern: "{C:/repo/*.ts,src/*.js}", expected: "C:\\repo\\a.ts" },
    { pattern: "{src/*.js,//server/share/repo/*.ts}", expected: "\\\\server\\share\\repo\\a.ts" },
  ];
  for (const { pattern, expected } of fixtures) {
    // Execute the production worker engine with Windows path/parser semantics.
    const engine = runInNewContext(`${CODING_GLOB_WORKER_SOURCE}; ({ seeds, globStep });`, {
      process: { platform: "win32" },
      workerData: { pattern, minimatchPath: require.resolve("minimatch") },
      require: (name: string) => (name === "node:path" ? path.win32 : require(name)),
    }) as { seeds: CodingGlobTask[]; globStep(request: unknown): CodingGlobReply };
    const matches: string[] = [];
    for (const task of engine.seeds) {
      const prepared = engine.globStep({ task, directory: true });
      matches.push(...prepared.matches);
      if (!prepared.done)
        matches.push(
          ...engine.globStep({
            task,
            directory: true,
            entries: [{ name: "a.ts", directory: false, link: false }],
          }).matches,
        );
    }
    assert.deepEqual(matches, [expected], pattern);
  }
});

test("run_command hands what a command leaves running to the chat, whether or not it kept the output open", async () => {
  if (process.platform === "win32") return;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-leftovers-"));
  const groups: number[] = [];
  try {
    await fs.writeFile(
      path.join(root, "server.cjs"),
      'let tick = 0; console.log("server up"); setInterval(() => console.log(`tick ${++tick}`), 40);',
    );
    const adoptions: Array<{
      group: number;
      marker: string;
      hasOutput: boolean;
      laterOutput?: string;
    }> = [];
    let marker = "";
    const runCommand = buildCodingTools(root, undefined, {
      leftovers: {
        begin() {
          marker = `job_${Math.random().toString(16).slice(2, 10).padEnd(8, "0")}`;
          const current = marker;
          return {
            env: { AIDEN_BACKGROUND_JOB: current },
            adopt: async (group, _command, _description, output) => {
              groups.push(group);
              let laterOutput: string | undefined;
              if (output) {
                // Taking over takes a moment (a real adopter looks the processes up first).
                await new Promise((resolve) => setTimeout(resolve, 400));
                laterOutput = "";
                output.stdout.on("data", (chunk: Buffer) => (laterOutput += String(chunk)));
                output.stdout.resume();
                output.stderr.resume();
                await new Promise((resolve) => setTimeout(resolve, 300));
              }
              adoptions.push({
                group,
                marker: current,
                hasOutput: Boolean(output),
                ...(laterOutput !== undefined ? { laterOutput } : {}),
              });
              return { note: `adopted ${current}`, adopted: true };
            },
          };
        },
      },
    }).find((tool) => tool.name === "run_command")!;
    const text = (result: Awaited<ReturnType<typeof runCommand.execute>>) =>
      result.content[0]?.type === "text" ? result.content[0].text : "";

    // A plain command leaves nothing behind and is never handed over.
    assert.equal(text(await runCommand.execute("plain", { command: "echo done" })), "done");
    assert.equal(adoptions.length, 0);

    // Output sent to a file: the shell returns at once.
    const redirected = await runCommand.execute("redirected", {
      command: "node server.cjs > server.log 2>&1 &",
    });
    assert.match(text(redirected), /adopted job_/u);
    assert.equal(adoptions[0]?.hasOutput, false);

    // Output left on the command's pipe: it returns soon after the shell exits instead of
    // waiting out the 2-minute limit, and the server's output keeps flowing to the adopter.
    const startedAt = Date.now();
    const inherited = await runCommand.execute("inherited", { command: "node server.cjs &" });
    assert.ok(
      Date.now() - startedAt < 10_000,
      "the command returned without waiting for its deadline",
    );
    assert.equal(inherited.isError, undefined);
    assert.equal(adoptions[1]?.hasOutput, true);
    assert.match(
      text(inherited),
      /server up/u,
      "what it printed before returning is in the result",
    );
    // Nothing it printed between the command returning and the adopter reading is lost.
    const ticks = (value: string) =>
      [...value.matchAll(/tick (\d+)/gu)].map((match) => Number(match[1]));
    const beforeReturn = ticks(text(inherited));
    const afterReturn = ticks(adoptions[1]?.laterOutput ?? "");
    assert.ok(afterReturn.length > 0, "what it prints later reaches the adopter");
    assert.equal(
      afterReturn[0],
      (beforeReturn[beforeReturn.length - 1] ?? 0) + 1,
      "the adopter reads on from the last line the result showed",
    );
    // Each command carried its own marker.
    assert.notEqual(adoptions[0]?.marker, adoptions[1]?.marker);
  } finally {
    for (const group of groups) {
      try {
        process.kill(-group, "SIGKILL");
      } catch {
        // Already gone.
      }
    }
    await fs.rm(root, { recursive: true, force: true });
  }
});

/** Members of a process group that still run: an ended one nobody has reaped yet (a zombie) does not count. */
function runningGroupMembers(group: number): Promise<number[]> {
  return new Promise((resolve, reject) => {
    execFile("ps", ["-A", "-o", "pid=,pgid=,stat="], (error, stdout) => {
      if (error) return reject(error);
      resolve(
        String(stdout)
          .split("\n")
          .map((line) => line.trim().split(/\s+/u))
          .filter(
            ([, pgid, stat]) =>
              Number(pgid) === group && stat !== undefined && !stat.startsWith("Z"),
          )
          .map(([pid]) => Number(pid)),
      );
    });
  });
}

async function untilGroupStopsRunning(group: number): Promise<number[]> {
  let running = await runningGroupMembers(group);
  for (let tries = 0; tries < 100 && running.length > 0; tries += 1) {
    await new Promise((resolve) => setTimeout(resolve, 50));
    running = await runningGroupMembers(group);
  }
  return running;
}

test("run_command tells the agent how to stop leftovers no job could take over", async () => {
  if (process.platform === "win32") return;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-untracked-"));
  const groups: number[] = [];
  try {
    await fs.writeFile(
      path.join(root, "server.cjs"),
      'console.log("server up"); setInterval(() => {}, 1000);',
    );
    // An adopter that cannot confirm the marker answers with nothing; a failed look throws.
    for (const outcome of ["unverified", "lookup failed"] as const) {
      const runCommand = buildCodingTools(root, undefined, {
        leftovers: {
          begin() {
            return {
              env: { AIDEN_BACKGROUND_JOB: "job_untrack0" },
              adopt: async (group) => {
                groups.push(group);
                if (outcome === "lookup failed") throw new Error("ps timed out");
                return undefined;
              },
            };
          },
        },
      }).find((tool) => tool.name === "run_command")!;
      const result = await runCommand.execute(outcome, {
        command: "node server.cjs > server.log 2>&1 &",
      });
      const text = result.content[0]?.type === "text" ? result.content[0].text : "";
      const group = groups[groups.length - 1]!;
      assert.equal(result.isError, undefined, outcome);
      assert.ok(
        (await runningGroupMembers(group)).length > 0,
        `${outcome}: the server is still running`,
      );
      assert.match(text, /not tracked/u, outcome);
      const stop = text.match(/kill -- -(\d+)/u);
      assert.equal(Number(stop?.[1]), group, `${outcome}: the note names the command's own group`);
      // The command the note gives really does stop the server.
      process.kill(-group, "SIGTERM");
      assert.deepEqual(await untilGroupStopsRunning(group), [], outcome);
    }

    // Leftovers that have ended by the time the handoff answers need no note, even
    // while nothing has reaped them yet.
    const quick = buildCodingTools(root, undefined, {
      leftovers: {
        begin() {
          return {
            env: { AIDEN_BACKGROUND_JOB: "job_untrack1" },
            adopt: async (group) => {
              groups.push(group);
              process.kill(-group, "SIGKILL");
              assert.deepEqual(await untilGroupStopsRunning(group), []);
              return undefined;
            },
          };
        },
      },
    }).find((tool) => tool.name === "run_command")!;
    const gone = await quick.execute("gone", { command: "node server.cjs > server.log 2>&1 &" });
    const goneText = gone.content[0]?.type === "text" ? gone.content[0].text : "";
    assert.doesNotMatch(goneText, /not tracked/u);
  } finally {
    for (const group of groups) {
      try {
        process.kill(-group, "SIGKILL");
      } catch {
        // Already gone.
      }
    }
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("run_command keeps a refused handoff's output flowing and still shows the refusal", async () => {
  if (process.platform === "win32") return;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-command-refused-"));
  const groups: number[] = [];
  let handed:
    | { stdout: import("node:stream").Readable; stderr: import("node:stream").Readable }
    | undefined;
  try {
    await fs.writeFile(
      path.join(root, "server.cjs"),
      'console.log("server up"); setInterval(() => console.log("tick"), 40);',
    );
    const runCommand = buildCodingTools(root, undefined, {
      leftovers: {
        begin() {
          return {
            env: { AIDEN_BACKGROUND_JOB: "job_refused0" },
            // A chat at its job limit: nothing reads the output, only a note comes back.
            adopt: async (group, _command, _description, output) => {
              groups.push(group);
              handed = output;
              return { note: "[not tracked: the chat has too many jobs]", adopted: false };
            },
          };
        },
      },
    }).find((tool) => tool.name === "run_command")!;
    const result = await runCommand.execute("refused", { command: "node server.cjs &" });
    const text = result.content[0]?.type === "text" ? result.content[0].text : "";
    assert.match(text, /not tracked: the chat has too many jobs/u);
    // The refusal is followed by how to stop them, naming the command's own group.
    const group = groups[groups.length - 1]!;
    const stop = text.match(/kill -- -(\d+)/u);
    assert.equal(Number(stop?.[1]), group);
    assert.ok((await runningGroupMembers(group)).length > 0, "the server still runs");
    process.kill(-group, "SIGTERM");
    assert.deepEqual(await untilGroupStopsRunning(group), [], "the kill it names stops the server");
    assert.ok(handed, "the server kept the command's output open");
    assert.equal(
      handed.stdout.isPaused(),
      false,
      "nobody reads it, so it is drained rather than left to fill",
    );
    assert.equal(handed.stderr.isPaused(), false);
  } finally {
    for (const group of groups) {
      try {
        process.kill(-group, "SIGKILL");
      } catch {
        // Already gone.
      }
    }
    await fs.rm(root, { recursive: true, force: true });
  }
});

// ── writeConfinedWorkspaceText: write_file's confined writer for Aiden's own files (design mode's canvas.json) ──

async function confinedRoot(t: test.TestContext): Promise<string> {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-confined-")));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  return root;
}

const sha256Of = (text: string) => createHash("sha256").update(text).digest("hex");

test("writeConfinedWorkspaceText creates parents, refuses a path outside the root, and honours expectedSha256 null as create-only", async (t) => {
  const root = await confinedRoot(t);
  await writeConfinedWorkspaceText(root, ".aiden/canvas.json", "{}\n", { expectedSha256: null });
  assert.equal(await fs.readFile(path.join(root, ".aiden/canvas.json"), "utf8"), "{}\n");
  await assert.rejects(
    writeConfinedWorkspaceText(root, ".aiden/canvas.json", '{"x":1}', { expectedSha256: null }),
    /already exists|changed/u,
  );
  assert.equal(await fs.readFile(path.join(root, ".aiden/canvas.json"), "utf8"), "{}\n");
  await assert.rejects(
    writeConfinedWorkspaceText(root, "../escape.txt", "x", {}),
    /outside the workspace/u,
  );
  await assert.rejects(
    writeConfinedWorkspaceText(root, ".aiden/canvas.json", "y", {
      expectedSha256: sha256Of("other"),
    }),
    /changed/u,
  );
  await writeConfinedWorkspaceText(root, ".aiden/canvas.json", "y", {
    expectedSha256: sha256Of("{}\n"),
  });
  assert.equal(await fs.readFile(path.join(root, ".aiden/canvas.json"), "utf8"), "y");
});

test(
  "with followLinks false, a symlinked parent folder or target is refused, even one pointing inside the root, and the target is unchanged",
  { skip: process.platform === "win32" },
  async (t) => {
    const root = await confinedRoot(t);
    await fs.mkdir(path.join(root, "real"));
    await fs.writeFile(path.join(root, "real", "canvas.json"), "inside\n");
    await fs.symlink(path.join(root, "real"), path.join(root, ".aiden"));
    await assert.rejects(
      writeConfinedWorkspaceText(root, ".aiden/canvas.json", "x", { followLinks: false }),
      /link/u,
    );
    assert.equal(await fs.readFile(path.join(root, "real", "canvas.json"), "utf8"), "inside\n");
    await fs.rm(path.join(root, ".aiden"));
    await fs.mkdir(path.join(root, ".aiden"));
    await fs.symlink(
      path.join(root, "real", "canvas.json"),
      path.join(root, ".aiden", "canvas.json"),
    );
    await assert.rejects(
      writeConfinedWorkspaceText(root, ".aiden/canvas.json", "x", { followLinks: false }),
      /link/u,
    );
    assert.equal(await fs.readFile(path.join(root, "real", "canvas.json"), "utf8"), "inside\n");
  },
);

test(
  "with followLinks false, a link swapped in between the check and the commit is still refused",
  { skip: process.platform === "win32" },
  async (t) => {
    const root = await confinedRoot(t);
    const target = path.join(root, "elsewhere");
    await fs.mkdir(target);
    await fs.mkdir(path.join(root, ".aiden"));
    await assert.rejects(
      writeConfinedWorkspaceText(root, ".aiden/canvas.json", "swapped", {
        followLinks: false,
        expectedSha256: null,
        testObserver: {
          beforeWriteCommit: async () => {
            await fs.rm(path.join(root, ".aiden"), { recursive: true });
            await fs.symlink(target, path.join(root, ".aiden"));
          },
        },
      }),
    );
    await assert.rejects(
      fs.access(path.join(target, "canvas.json")),
      "nothing was written through the link",
    );
  },
);

test(
  "write_file's behaviour (following in-root links) is unchanged",
  { skip: process.platform === "win32" },
  async (t) => {
    const root = await confinedRoot(t);
    await fs.mkdir(path.join(root, "real"));
    await fs.symlink(path.join(root, "real"), path.join(root, "linked"));
    const write = buildCodingTools(root).find((tool) => tool.name === "write_file")!;
    await write.execute("w", { path: "linked/file.txt", content: "through the link" });
    assert.equal(
      await fs.readFile(path.join(root, "real", "file.txt"), "utf8"),
      "through the link",
    );
    // The same in-root link through the confined writer's default also follows.
    await writeConfinedWorkspaceText(root, "linked/other.txt", "default follows", {});
    assert.equal(
      await fs.readFile(path.join(root, "real", "other.txt"), "utf8"),
      "default follows",
    );
  },
);

test("the global scheduled-scripts folder is protected even under an overridden config directory", async () => {
  const parent = await fs.realpath(
    await fs.mkdtemp(path.join(os.tmpdir(), "aiden-protected-scripts-")),
  );
  const root = path.join(parent, "workspace");
  const configDir = path.join(root, "custom-config");
  const previous = process.env.AIDEN_CONFIG_DIR;
  process.env.AIDEN_CONFIG_DIR = configDir;
  try {
    await fs.mkdir(path.join(configDir, "scripts"), { recursive: true });
    const tools = buildCodingTools(root);
    const write = tools.find((tool) => tool.name === "write_file");
    assert.ok(write);
    await assert.rejects(
      write.execute("w", { path: "custom-config/scripts/watch.sh", content: "#!/bin/sh\n" }),
      /cannot change hook or agent settings files/u,
    );
    await assert.rejects(fs.stat(path.join(configDir, "scripts", "watch.sh")), { code: "ENOENT" });
    await write.execute("ok", { path: "custom-config/notes.md", content: "x\n" });
  } finally {
    if (previous === undefined) delete process.env.AIDEN_CONFIG_DIR;
    else process.env.AIDEN_CONFIG_DIR = previous;
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("buildPinnedCodingTools enforces expected canonical path, inode, and birthtime at build and execution time", async () => {
  const parent = await fs.realpath(
    await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pinned-incarnation-")),
  );
  const targetA = path.join(parent, "target-a");
  const targetB = path.join(parent, "target-b");
  const link = path.join(parent, "workspace-link");
  try {
    await fs.mkdir(targetA);
    await fs.mkdir(targetB);
    await fs.symlink(targetA, link);
    const statA = await fs.stat(targetA, { bigint: true });
    const identityA = {
      device: statA.dev.toString(),
      inode: statA.ino.toString(),
      canonical: targetA,
      birthtime: statA.birthtimeNs.toString(),
    };
    assert.throws(
      () => buildPinnedCodingTools(link, undefined, { ...identityA, canonical: targetB }),
      /changed before this generation started/u,
    );
    assert.throws(
      () =>
        buildPinnedCodingTools(link, undefined, {
          ...identityA,
          birthtime: `${statA.birthtimeNs + 1n}`,
        }),
      /changed before this generation started/u,
    );
    const tools = buildPinnedCodingTools(link, undefined, identityA);
    const read = tools.find((tool) => tool.name === "read_file")!;
    const run = tools.find((tool) => tool.name === "run_command")!;
    await fs.writeFile(path.join(targetA, "hello.txt"), "hello\n");
    const ok = await read.execute("r1", { path: "hello.txt" });
    assert.deepEqual(ok.content, [{ type: "text", text: "hello\n" }]);

    // Repointing the symlink to another directory fails pinned root verification.
    await fs.unlink(link);
    await fs.symlink(targetB, link);
    await fs.writeFile(path.join(targetB, "hello.txt"), "swapped\n");
    await assert.rejects(read.execute("r2", { path: "hello.txt" }), /workspace root changed/u);
    await assert.rejects(
      run.execute("c1", { command: "echo hi", description: "Print hi" }),
      /workspace root changed/u,
    );
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("coding-tool matcher pool reuses warm workers, isolates timeout/abort termination, and disposes cleanly", async () => {
  await disposeCodingToolMatcherPool();
  const originalTerminate = Worker.prototype.terminate;
  const originalPostMessage = Worker.prototype.postMessage;
  let terminateCount = 0;
  const postedWorkers = new Set<Worker>();
  Worker.prototype.terminate = async function terminateWithCount(this: Worker) {
    terminateCount++;
    return originalTerminate.call(this);
  };
  Worker.prototype.postMessage = function postMessageWithCount(this: Worker, ...args) {
    postedWorkers.add(this);
    return originalPostMessage.apply(this, args as [unknown]);
  };
  try {
    const first = await withCodingToolMatcher(
      "grep",
      "needle",
      Date.now() + 5_000,
      undefined,
      (match) => match(["haystack", "needle-1"], 10),
    );
    assert.deepEqual(first, [{ text: 1, line: 1, preview: "needle-1" }]);

    const second = await withCodingToolGlob(
      "src/*.ts",
      Date.now() + 5_000,
      undefined,
      async (seeds, step) =>
        step({
          task: seeds[0]!,
          directory: true,
          entries: [
            { name: "a.ts", directory: false, link: false },
            { name: "b.js", directory: false, link: false },
          ],
        }),
    );
    assert.deepEqual(second.matches, ["src/a.ts"]);

    const third = await withCodingToolMatcher(
      "grep",
      "^alpha",
      Date.now() + 5_000,
      undefined,
      (match) => match(["beta", "alpha-2"], 10),
    );
    assert.deepEqual(third, [{ text: 1, line: 1, preview: "alpha-2" }]);

    // All three sequential searches reused the single warm pooled worker without terminating it.
    assert.equal(postedWorkers.size, 1);
    assert.equal(terminateCount, 0);

    // A timed-out catastrophic matcher is terminated and never returned to the pool.
    await assert.rejects(
      () =>
        withCodingToolMatcher("grep", "(a+)+$", Date.now() + 80, undefined, (match) =>
          match([`${"a".repeat(32)}!`], 10),
        ),
      (err: unknown) => err instanceof Error && err.constructor.name === "CodingToolMatchTimeout",
    );
    assert.equal(terminateCount, 1);

    // An aborted matcher is likewise terminated instead of pooled, then a fresh worker replaces it.
    const abortController = new AbortController();
    await assert.rejects(
      () =>
        withCodingToolMatcher(
          "grep",
          "hello",
          Date.now() + 5_000,
          abortController.signal,
          async (match) => {
            abortController.abort(new Error("user cancelled search"));
            return match(["hello"], 10);
          },
        ),
      /user cancelled search/u,
    );
    assert.equal(terminateCount, 2);

    const recovered = await withCodingToolMatcher(
      "grep",
      "ok",
      Date.now() + 5_000,
      undefined,
      (match) => match(["ok"], 10),
    );
    assert.deepEqual(recovered, [{ text: 0, line: 1, preview: "ok" }]);
    assert.equal(postedWorkers.size, 3);

    // Disposing the pool terminates the remaining warm worker.
    await disposeCodingToolMatcherPool();
    assert.equal(terminateCount, 3);
  } finally {
    Worker.prototype.terminate = originalTerminate;
    Worker.prototype.postMessage = originalPostMessage;
    await disposeCodingToolMatcherPool();
  }
});

test("parent and subagent grep skip binary files with NUL bytes in the leading 8 KiB while scanning surrounding text files", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-binary-"));
  try {
    await fs.writeFile(
      path.join(dir, "01-binary.bin"),
      Buffer.concat([Buffer.from("match-inside-binary\0"), Buffer.alloc(128, 0x78)]),
    );
    await fs.writeFile(path.join(dir, "02-text.txt"), "before\nmatch-inside-text\nafter\n");

    const parentTools = buildCodingTools(dir);
    const parentGrep = parentTools.find((tool) => tool.name === "grep")!;
    const parentResult = await parentGrep.execute("pg", { pattern: "match-inside-" });
    const parentText = parentResult.content
      .filter((item): item is { type: "text"; text: string } => item.type === "text")
      .map((item) => item.text)
      .join("\n");
    assert.match(parentText, /02-text\.txt:2:\s*match-inside-text/);
    assert.doesNotMatch(parentText, /01-binary\.bin/);

    const subTools = buildSubagentCodingTools(dir, ["read_file", "grep"]);
    const subGrep = subTools.find((tool) => tool.name === "grep")!;
    const subResult = await subGrep.execute("sg", { pattern: "match-inside-" });
    const subText = subResult.content
      .filter((item): item is { type: "text"; text: string } => item.type === "text")
      .map((item) => item.text)
      .join("\n");
    assert.match(subText, /02-text\.txt:2:\s*match-inside-text/);
    assert.doesNotMatch(subText, /01-binary\.bin/);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
    await disposeCodingToolMatcherPool();
  }
});

test("stat-sized read allocation reads both small and multi-chunk files accurately and detects truncation", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-stat-read-"));
  try {
    await fs.writeFile(path.join(dir, "tiny.txt"), "alpha\nbeta\ngamma\n");
    const multiChunk = `${"x".repeat(70_000)}\nline-two\n`;
    await fs.writeFile(path.join(dir, "large.txt"), multiChunk);
    await fs.writeFile(path.join(dir, "over-cap.txt"), "y".repeat(205_000));

    const parentRead = buildCodingTools(dir).find((tool) => tool.name === "read_file")!;
    const extract = (result: Awaited<ReturnType<typeof parentRead.execute>>) =>
      result.content
        .filter((item): item is { type: "text"; text: string } => item.type === "text")
        .map((item) => item.text)
        .join("");

    assert.equal(
      extract(await parentRead.execute("t", { path: "tiny.txt" })),
      "alpha\nbeta\ngamma\n",
    );
    assert.equal(extract(await parentRead.execute("l", { path: "large.txt" })), multiChunk);
    assert.equal(
      extract(await parentRead.execute("l2", { path: "large.txt", offset: 2 })),
      "2\tline-two",
    );
    const parentOverCap = extract(await parentRead.execute("o", { path: "over-cap.txt" }));
    assert.match(parentOverCap, /… \[truncated\]$/u);
    assert.doesNotMatch(parentOverCap, /offset=2/u);

    const subRead = buildSubagentCodingTools(dir, ["read_file", "grep"]).find(
      (tool) => tool.name === "read_file",
    )!;
    assert.equal(extract(await subRead.execute("t", { path: "tiny.txt" })), "alpha\nbeta\ngamma\n");
    assert.equal(extract(await subRead.execute("l", { path: "large.txt" })), multiChunk);
    assert.match(
      extract(await subRead.execute("o", { path: "over-cap.txt" })),
      /… \[truncated\]$/u,
    );
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("ForegroundReadOperations queues 12 concurrent reads cleanly with bounded peak concurrency and immediate abort-while-queued", async () => {
  const scope = new ForegroundReadOperations(4);
  let active = 0;
  let peak = 0;
  const completed: number[] = [];
  const results = await Promise.all(
    Array.from({ length: 12 }, (_, index) =>
      scope.run(
        undefined,
        undefined,
        async () => {
          active++;
          peak = Math.max(peak, active);
          await new Promise<void>((resolve) => setTimeout(resolve, 10));
          active--;
          completed.push(index);
          return index;
        },
        () => -1,
      ),
    ),
  );
  assert.deepEqual(
    results,
    Array.from({ length: 12 }, (_, index) => index),
  );
  assert.ok(peak <= 4 && peak >= 2, `expected peak concurrency in [2, 4], got ${peak}`);
  assert.equal(completed.length, 12);

  // 12 concurrent real read_file calls through buildCodingTools all succeed.
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-parallel-reads-"));
  try {
    await Promise.all(
      Array.from({ length: 12 }, (_, index) =>
        fs.writeFile(path.join(dir, `f${index}.txt`), `content-${index}`),
      ),
    );
    const read = buildCodingTools(dir).find((tool) => tool.name === "read_file")!;
    const batch = await Promise.all(
      Array.from({ length: 12 }, (_, index) =>
        read.execute(`r-${index}`, { path: `f${index}.txt` }),
      ),
    );
    batch.forEach((res, index) => {
      const text = res.content
        .filter((item): item is { type: "text"; text: string } => item.type === "text")
        .map((item) => item.text)
        .join("");
      assert.equal(text, `content-${index}`);
    });
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("grep supports PCRE inline flags, ignore_case, glob filtering, and context lines", async () => {
  assert.deepEqual(parseGrepPattern("(?i)timeout"), { source: "timeout", flags: "i" });
  assert.deepEqual(parseGrepPattern("(?im)^timeout"), { source: "^timeout", flags: "im" });
  assert.deepEqual(parseGrepPattern("(?i)(?s)foo.bar", true), { source: "foo.bar", flags: "is" });

  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-p05-"));
  try {
    await fs.mkdir(path.join(dir, "src"), { recursive: true });
    await fs.writeFile(
      path.join(dir, "src", "config.ts"),
      [
        "line 1",
        "const TIMEOUT_MS = 5000;",
        "line 3",
        "line 4",
        "line 5",
        "const fallbackTimeout = 1000;",
        "line 7",
      ].join("\n"),
    );
    await fs.writeFile(path.join(dir, "README.md"), "Default TIMEOUT is 5000ms.\n");

    const grep = buildCodingTools(dir).find((tool) => tool.name === "grep")!;
    const extract = (result: Awaited<ReturnType<typeof grep.execute>>) =>
      result.content
        .filter((item): item is { type: "text"; text: string } => item.type === "text")
        .map((item) => item.text)
        .join("\n");

    const pcre = extract(await grep.execute("g1", { pattern: "(?i)timeout" }));
    assert.match(pcre, /README\.md:1: Default TIMEOUT is 5000ms\./u);
    assert.match(pcre, /src\/config\.ts:2: const TIMEOUT_MS = 5000;/u);
    assert.match(pcre, /src\/config\.ts:6: const fallbackTimeout = 1000;/u);

    const globbed = extract(
      await grep.execute("g2", { pattern: "timeout", ignore_case: true, glob: "*.ts" }),
    );
    assert.doesNotMatch(globbed, /README\.md/u);
    assert.match(globbed, /src\/config\.ts:2:/u);
    assert.match(globbed, /src\/config\.ts:6:/u);

    const braced = extract(
      await grep.execute("g3", { pattern: "timeout", ignore_case: true, glob: "*.{md,json}" }),
    );
    assert.match(braced, /README\.md:1:/u);
    assert.doesNotMatch(braced, /config\.ts/u);

    const withContext = extract(
      await grep.execute("g4", {
        pattern: "(?i)timeout",
        glob: "src/**/*.ts",
        context: 1,
      }),
    );
    assert.equal(
      withContext,
      [
        "src/config.ts-1- line 1",
        "src/config.ts:2: const TIMEOUT_MS = 5000;",
        "src/config.ts-3- line 3",
        "--",
        "src/config.ts-5- line 5",
        "src/config.ts:6: const fallbackTimeout = 1000;",
        "src/config.ts-7- line 7",
      ].join("\n"),
    );

    // Trailing newline at EOF must not produce a phantom blank context line past the last line.
    await fs.writeFile(path.join(dir, "src", "eof.ts"), "first line\nfinal TIMEOUT\n");
    const eofContext = extract(
      await grep.execute("g5", {
        pattern: "final TIMEOUT",
        glob: "{src,lib}/*.{ts,js}",
        context: 1,
      }),
    );
    assert.equal(
      eofContext,
      ["src/eof.ts-1- first line", "src/eof.ts:2: final TIMEOUT"].join("\n"),
    );
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
    await disposeCodingToolMatcherPool();
  }
});

test("run_command guidance stays compact and includeRunCommandDescription false omits description from schema", async () => {
  assert.ok(
    RUN_COMMAND_DESCRIPTION_GUIDANCE.length <= 100,
    `expected compact guidance <= 100 chars, got ${RUN_COMMAND_DESCRIPTION_GUIDANCE.length}`,
  );
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-runcmd-desc-"));
  try {
    const askRun = buildCodingTools(dir).find((tool) => tool.name === "run_command")!;
    const askProps = (askRun.parameters as { properties?: Record<string, unknown> }).properties;
    assert.ok(askProps && "description" in askProps, "default Ask schema includes description");

    const fullRun = buildCodingTools(dir, undefined, {
      includeRunCommandDescription: false,
    }).find((tool) => tool.name === "run_command")!;
    const fullProps = (fullRun.parameters as { properties?: Record<string, unknown> }).properties;
    assert.ok(fullProps && !("description" in fullProps), "Full-access schema omits description");
    const result = await fullRun.execute("rc", { command: "echo ok-no-desc" });
    const text = result.content
      .filter((item): item is { type: "text"; text: string } => item.type === "text")
      .map((item) => item.text)
      .join("");
    assert.equal(text.trim(), "ok-no-desc");
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("edit_file supports atomic batched edits[], JSON-stringified edits, replace_all, fuzzy match, CRLF/BOM preservation, and bounded diff", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-p11-"));
  try {
    // 1. Batched edits[] + CRLF + BOM preservation + fuzzy match (smart quote & trailing spaces).
    const crlfFile = path.join(dir, "crlf.py");
    const initialCrlf =
      "\uFEFF# header \r\ndef alpha():\r\n    return \u201Chello\u201D  \r\n\r\ndef beta():\r\n    return 1\r\n\r\ndef gamma():\r\n    return 2\r\n";
    await fs.writeFile(crlfFile, initialCrlf, "utf8");
    const edit = buildCodingTools(dir).find((tool) => tool.name === "edit_file")!;

    // Atomicity: if second edit fails, file on disk remains untouched.
    await assert.rejects(
      edit.execute("atomic-fail", {
        path: "crlf.py",
        edits: [
          { old_string: "return 1", new_string: "return 10" },
          { old_string: "NONEXISTENT", new_string: "nope" },
        ],
      }),
      /edits\[1\]\.old_string not found/u,
    );
    assert.equal(await fs.readFile(crlfFile, "utf8"), initialCrlf);

    // Batched edit with fuzzy match on hunk 1 (ASCII quotes, no trailing spaces) and multi-line hunk 2.
    const batched = await edit.execute("batched", {
      path: "crlf.py",
      edits: JSON.stringify([
        { old_string: 'return "hello"', new_string: 'return "world"' },
        {
          old_string: "def beta():\n    return 1",
          new_string: "def beta():\n    x = 10\n    return x",
        },
      ]),
    });
    const batchedText = batched.content
      .filter((item): item is { type: "text"; text: string } => item.type === "text")
      .map((item) => item.text)
      .join("");
    assert.match(batchedText, /^Edited crlf\.py\.\n@@ /u);
    assert.ok(batchedText.split("\n").length <= 22);

    const afterCrlf = await fs.readFile(crlfFile, "utf8");
    assert.ok(afterCrlf.startsWith("\uFEFF"), "UTF-8 BOM preserved");
    assert.ok(!afterCrlf.replace(/\r\n/g, "").includes("\n"), "all line endings stay CRLF");
    assert.ok(afterCrlf.includes('return "world"\r\n'));
    assert.ok(afterCrlf.includes("def beta():\r\n    x = 10\r\n    return x\r\n"));
    assert.ok(afterCrlf.includes("def gamma():\r\n    return 2\r\n"));

    // 2. replace_all replaces all occurrences.
    const multiFile = path.join(dir, "multi.ts");
    await fs.writeFile(multiFile, "const a = foo;\nconst b = foo;\nconst c = foo;\n", "utf8");
    await edit.execute("rep-all", {
      path: "multi.ts",
      old_string: "foo",
      new_string: "bar",
      replace_all: true,
    });
    assert.equal(
      await fs.readFile(multiFile, "utf8"),
      "const a = bar;\nconst b = bar;\nconst c = bar;\n",
    );

    // 3. Fuzzy match with whitespace-only trailing line and NFKC length change preserves untouched bytes.
    const trailingLf = path.join(dir, "trailing-lf.txt");
    await fs.writeFile(trailingLf, "a   \nfoo\u2019s\n   ", "utf8");
    await edit.execute("fuzzy-lf", {
      path: "trailing-lf.txt",
      old_string: "foo's",
      new_string: "bar's",
    });
    assert.equal(await fs.readFile(trailingLf, "utf8"), "a   \nbar's\n   ");

    const trailingCrlf = path.join(dir, "trailing-crlf.txt");
    await fs.writeFile(trailingCrlf, "a   \r\nfoo\u2019s\r\n   ", "utf8");
    await edit.execute("fuzzy-crlf", {
      path: "trailing-crlf.txt",
      old_string: "foo's",
      new_string: "bar's",
    });
    assert.equal(await fs.readFile(trailingCrlf, "utf8"), "a   \r\nbar's\r\n   ");

    const nfkcFile = path.join(dir, "nfkc.txt");
    await fs.writeFile(nfkcFile, "\uFB01le   \nhello \u2014 world\n  ", "utf8");
    await edit.execute("fuzzy-nfkc", {
      path: "nfkc.txt",
      old_string: "hello - world",
      new_string: "hello + world",
    });
    assert.equal(await fs.readFile(nfkcFile, "utf8"), "\uFB01le   \nhello + world\n  ");

    // 4. Top-level oldText/newText aliases work, and no-op edits fail without writing.
    await edit.execute("alias-top", {
      path: "multi.ts",
      oldText: "const a = bar;",
      newText: "const a = baz;",
    });
    assert.equal(
      await fs.readFile(multiFile, "utf8"),
      "const a = baz;\nconst b = bar;\nconst c = bar;\n",
    );
    let wroteNoop = false;
    const observedNoopEdit = buildCodingTools(dir, {
      beforeWriteCommit: () => {
        wroteNoop = true;
      },
    }).find((tool) => tool.name === "edit_file")!;
    await assert.rejects(
      observedNoopEdit.execute("noop", {
        path: "multi.ts",
        old_string: "const a = baz;",
        new_string: "const a = baz;",
      }),
      /No changes made/u,
    );
    assert.equal(wroteNoop, false);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("parallel edit_file calls on the same file serialize cleanly without SHA-256 conflict and respect abort-while-queued", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-queue-"));
  try {
    const file = path.join(dir, "shared.py");
    await fs.writeFile(file, "alpha = 1\nbeta = 2\ngamma = 3\n", "utf8");
    const edit = buildCodingTools(dir).find((tool) => tool.name === "edit_file")!;

    const [r1, r2, r3] = await Promise.all([
      edit.execute("e1", { path: "shared.py", old_string: "alpha = 1", new_string: "alpha = 10" }),
      edit.execute("e2", { path: "shared.py", old_string: "beta = 2", new_string: "beta = 20" }),
      edit.execute("e3", { path: "shared.py", old_string: "gamma = 3", new_string: "gamma = 30" }),
    ]);
    assert.equal(r1.isError, undefined);
    assert.equal(r2.isError, undefined);
    assert.equal(r3.isError, undefined);
    assert.equal(await fs.readFile(file, "utf8"), "alpha = 10\nbeta = 20\ngamma = 30\n");

    // Abort while queued does not break subsequent mutations on the same file.
    const firstGate = deferred();
    const firstEntered = deferred();
    const observedEdit = buildCodingTools(dir, {
      beforeWriteCommit: async () => {
        firstEntered.resolve();
        await firstGate.promise;
      },
    }).find((tool) => tool.name === "edit_file")!;
    const p1 = observedEdit.execute("hold", {
      path: "shared.py",
      old_string: "alpha = 10",
      new_string: "alpha = 11",
    });
    await firstEntered.promise;
    const cancelCtrl = new AbortController();
    const pCancelled = edit.execute(
      "cancel-queued",
      { path: "shared.py", old_string: "beta = 20", new_string: "beta = 999" },
      cancelCtrl.signal,
    );
    const pAfter = edit.execute("after-cancel", {
      path: "shared.py",
      old_string: "gamma = 30",
      new_string: "gamma = 31",
    });
    cancelCtrl.abort(new Error("queued edit cancelled"));
    await assert.rejects(pCancelled, /queued edit cancelled/u);
    firstGate.resolve();
    await Promise.all([p1, pAfter]);
    assert.equal(await fs.readFile(file, "utf8"), "alpha = 11\nbeta = 20\ngamma = 31\n");
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("read_file supports offset/limit pagination, 2000-line cap, directory listing, and includeSearchTools false", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-read-p12-"));
  try {
    await fs.mkdir(path.join(dir, "sub"), { recursive: true });
    await fs.writeFile(path.join(dir, "sub", "inner.txt"), "ok\n");
    const lines = Array.from({ length: 2_100 }, (_, i) => `line-${i + 1}`).join("\n") + "\n";
    await fs.writeFile(path.join(dir, "many.txt"), lines);
    await fs.writeFile(path.join(dir, ".env"), "SECRET=1\n");

    const leanTools = buildCodingTools(dir, undefined, {
      includeSearchTools: false,
      includeRunCommandDescription: false,
    });
    assert.deepEqual(
      leanTools.map((tool) => tool.name),
      ["read_file", "edit_file", "write_file", "run_command"],
    );

    const read = leanTools.find((tool) => tool.name === "read_file")!;
    const extract = (result: Awaited<ReturnType<typeof read.execute>>) =>
      result.content
        .filter((item): item is { type: "text"; text: string } => item.type === "text")
        .map((item) => item.text)
        .join("");

    // Paginated read with offset/limit returns numbered lines and continuation hint.
    const page = extract(await read.execute("r2", { path: "many.txt", offset: 2001, limit: 5 }));
    assert.match(
      page,
      /^2001\tline-2001\n2002\tline-2002\n2003\tline-2003\n2004\tline-2004\n2005\tline-2005\n/u,
    );
    assert.match(page, /lines 2001-2005 of 2100; continue with offset=2006/u);

    // Final page ends cleanly with no continuation footer.
    const tail = extract(await read.execute("r3", { path: "many.txt", offset: 2099, limit: 10 }));
    assert.equal(tail, "2099\tline-2099\n2100\tline-2100");

    // Offset past EOF rejects with line count.
    await assert.rejects(
      read.execute("r4", { path: "many.txt", offset: 5000 }),
      /past the end of the file, which has 2100 lines/u,
    );

    // Directory listing via read_file returns sorted entries with '/' suffix for dirs.
    const dirListing = extract(await read.execute("r5", { path: "." }));
    assert.match(dirListing, /many\.txt/u);
    assert.match(dirListing, /sub\//u);

    // Directory listing still honors assertReadPath blocking.
    const guardedRead = buildCodingTools(dir, undefined, {
      includeSearchTools: false,
      assertReadPath: (canonical) => {
        if (path.basename(canonical) === ".env") throw new Error("blocked secret");
      },
    }).find((tool) => tool.name === "read_file")!;
    const guardedListing = extract(await guardedRead.execute("r6", { path: "." }));
    assert.doesNotMatch(guardedListing, /\.env/u);
    assert.match(guardedListing, /sub\//u);

    // Core 4 tool schemas stay tight (<= 1,700 chars combined, edit_file <= 600 chars).
    const editSchemaChars = JSON.stringify({
      name: leanTools[1]!.name,
      description: leanTools[1]!.description,
      parameters: leanTools[1]!.parameters,
    }).length;
    const totalCoreSchemaChars = leanTools.reduce(
      (sum, tool) =>
        sum +
        JSON.stringify({
          name: tool.name,
          description: tool.description,
          parameters: tool.parameters,
        }).length,
      0,
    );
    assert.ok(editSchemaChars <= 600, `edit_file schema too large: ${editSchemaChars}c`);
    assert.ok(totalCoreSchemaChars <= 1_700, `core 4 schemas too large: ${totalCoreSchemaChars}c`);

    // run_command with spillCommandOutput: true spills full output to 0o600 temp file, invokes callback, and preserves head+tail.
    const spilledPaths: string[] = [];
    const spillCmd = buildCodingTools(dir, undefined, {
      includeSearchTools: false,
      includeRunCommandDescription: false,
      spillCommandOutput: true,
      onCommandOutputSpilled: (filePath) => spilledPaths.push(filePath),
    }).find((tool) => tool.name === "run_command")!;
    const noisy = await spillCmd.execute("spill", {
      command:
        'node -e \'console.log("HEAD_LINE"); for (let i = 0; i < 600; i++) console.log("row-" + i + "-" + "x".repeat(60)); console.log("TAIL_SENTINEL");\'',
    });
    const noisyText = noisy.content
      .filter((item): item is { type: "text"; text: string } => item.type === "text")
      .map((item) => item.text)
      .join("");
    assert.match(noisyText, /^HEAD_LINE\n/u);
    assert.match(noisyText, /TAIL_SENTINEL$/u);
    assert.match(
      noisyText,
      /outside workspace; inspect with run_command such as sed\/rg, not read_file/u,
    );
    const spillMatch = /full output saved to ([^\s\]]+\.log)/u.exec(noisyText);
    assert.ok(spillMatch?.[1], `expected spilled temp file path in: ${noisyText.slice(0, 400)}`);
    const spilledPath = spillMatch[1];
    assert.deepEqual(spilledPaths, [spilledPath]);
    try {
      const spilled = await fs.readFile(spilledPath, "utf8");
      assert.ok(
        spilled.includes("HEAD_LINE") &&
          spilled.includes("row-300-") &&
          spilled.includes("TAIL_SENTINEL"),
      );
    } finally {
      await fs.unlink(spilledPath).catch(() => undefined);
    }
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("run_command streams stdout/stderr chunks via onUpdate before exit", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-run-cmd-stream-"));
  try {
    const tools = buildCodingTools(dir);
    const runCommand = tools.find((tool) => tool.name === "run_command")!;
    const updates: Array<{ stream: string; text: string }> = [];
    const result = await runCommand.execute(
      "call-stream-1",
      {
        command: `${JSON.stringify(process.execPath)} -e "process.stdout.write('hello-out\\n'); process.stderr.write('hello-err\\n');"`,
      },
      undefined,
      (partial) => {
        const details = partial.details as
          | { kind?: unknown; stream?: unknown; text?: unknown }
          | undefined;
        if (
          details?.kind === "command_output_chunk" &&
          typeof details.stream === "string" &&
          typeof details.text === "string"
        ) {
          updates.push({ stream: details.stream, text: details.text });
        }
      },
    );
    const combinedStdout = updates
      .filter((u) => u.stream === "stdout")
      .map((u) => u.text)
      .join("");
    const combinedStderr = updates
      .filter((u) => u.stream === "stderr")
      .map((u) => u.text)
      .join("");
    assert.match(combinedStdout, /hello-out/u);
    assert.match(combinedStderr, /hello-err/u);
    const finalText = result.content
      .filter((item): item is { type: "text"; text: string } => item.type === "text")
      .map((item) => item.text)
      .join("");
    assert.match(finalText, /hello-out/u);
    assert.match(finalText, /hello-err/u);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("run_command redacts secrets and multiline PEM blocks from streaming onUpdate deltas", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-run-cmd-redact-"));
  try {
    const tools = buildCodingTools(dir);
    const runCommand = tools.find((tool) => tool.name === "run_command")!;
    const streamed: string[] = [];
    const redactedFlags: unknown[] = [];
    await runCommand.execute(
      "call-stream-redact",
      {
        command: `${JSON.stringify(process.execPath)} -e "process.stdout.write('OPENAI_API_KEY=sk-proj-SECRET1234567890\\n-----BEGIN OPENSSH PRIVATE KEY-----\\nsecretKeyBodyLine\\n-----END OPENSSH PRIVATE KEY-----\\nvisible-line\\n');"`,
      },
      undefined,
      (partial) => {
        const details = partial.details as
          | { kind?: unknown; text?: unknown; redacted?: unknown }
          | undefined;
        if (details?.kind === "command_output_chunk" && typeof details.text === "string") {
          streamed.push(details.text);
          redactedFlags.push(details.redacted);
        }
      },
    );
    const combined = streamed.join("");
    assert.ok(redactedFlags.length > 0);
    assert.ok(redactedFlags.every((flag) => flag === true));
    assert.match(combined, /OPENAI_API_KEY=\[REDACTED\]/u);
    assert.match(combined, /\[REDACTED PRIVATE KEY\]/u);
    assert.match(combined, /visible-line/u);
    assert.equal(combined.includes("sk-proj-SECRET1234567890"), false);
    assert.equal(combined.includes("secretKeyBodyLine"), false);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("ForegroundReadOperations fences stalled owners, isolates other owners, and retains fence on cleanup error", async () => {
  const scope = new ForegroundReadOperations(2);
  const stuckA = deferred();
  const startedA = deferred();

  // 1. Timeout with throwing handler fences owner A while owner B proceeds.
  await assert.rejects(
    scope.run(
      undefined,
      25,
      async () => {
        startedA.resolve();
        await stuckA.promise;
        return "late";
      },
      () => {
        throw new Error("Timed out reading file after 0 seconds; the file did not open in time.");
      },
      { ownerKey: "bot:a" },
    ),
    /Timed out reading file/u,
  );
  await startedA.promise;

  // Owner A retries fail fast with stalled-read error.
  await assert.rejects(
    scope.run(
      undefined,
      1_000,
      async () => "unused",
      () => "timeout",
      { ownerKey: "bot:a" },
    ),
    /still stalled/u,
  );

  // Owner B can still read normally on the remaining global slot.
  assert.equal(
    await scope.run(
      undefined,
      1_000,
      async () => "ok-b",
      () => "timeout",
      { ownerKey: "bot:b" },
    ),
    "ok-b",
  );

  // Once owner A's detached operation settles, both slot and owner fence are released.
  stuckA.resolve();
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(
    await scope.run(
      undefined,
      1_000,
      async () => "recovered-a",
      () => "timeout",
      { ownerKey: "bot:a" },
    ),
    "recovered-a",
  );

  // 2. ForegroundReadCleanupError retains both the global slot and the owner's fence.
  const stuckCleanup = deferred();
  const cleanupStarted = deferred();
  const controller = new AbortController();
  const abortedCall = scope.run(
    controller.signal,
    undefined,
    async () => {
      cleanupStarted.resolve();
      await stuckCleanup.promise;
      await closeForegroundResource({
        close: async () => {
          throw new Error("EBADF");
        },
      });
    },
    () => undefined,
    { ownerKey: "bot:leak" },
  );
  await cleanupStarted.promise;
  controller.abort(new Error("user clicked Stop"));
  await assert.rejects(abortedCall, /user clicked Stop/u);

  stuckCleanup.resolve();
  await new Promise<void>((resolve) => setImmediate(resolve));

  // Owner bot:leak stays fenced.
  await assert.rejects(
    scope.run(
      undefined,
      1_000,
      async () => "unused",
      () => "timeout",
      { ownerKey: "bot:leak" },
    ),
    /still stalled/u,
  );
  // Only 1 of 2 global slots remains usable by other owners: a second concurrent
  // caller queues until the first releases the lone remaining slot.
  const holdOther = deferred();
  const otherStarted = deferred();
  const otherInFlight = scope.run(
    undefined,
    undefined,
    async () => {
      otherStarted.resolve();
      await holdOther.promise;
      return "held";
    },
    () => "timeout",
    { ownerKey: "bot:other-1" },
  );
  await otherStarted.promise;
  let other2Started = false;
  const other2Queued = scope.run(
    undefined,
    1_000,
    async () => {
      other2Started = true;
      return "other-2-ok";
    },
    () => "timeout",
    { ownerKey: "bot:other-2" },
  );
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(
    other2Started,
    false,
    "quarantined slot stays unavailable while remaining slot is held",
  );
  holdOther.resolve();
  assert.equal(await otherInFlight, "held");
  assert.equal(await other2Queued, "other-2-ok");
  assert.equal(other2Started, true);
});

test(
  "parent and subagent read_file enforce read timeout, Stop abort, FD cleanup, and cross-owner isolation",
  { timeout: 10_000 },
  async (t) => {
    const dirA = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-read-fence-a-"));
    const dirB = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-read-fence-b-"));
    const realA = await fs.realpath(dirA);
    const fileA = path.join(realA, "stalled.txt");
    const fileB = path.join(dirB, "healthy.txt");
    await fs.writeFile(fileA, "from-a");
    await fs.writeFile(fileB, "from-b");

    const originalOpen = fsPromises.open;
    const scope = new ForegroundReadOperations(4);

    try {
      for (const mode of ["parent", "subagent"] as const) {
        const entered = deferred();
        const release = deferred();
        const closed = deferred();
        let closes = 0;

        t.mock.method(fsPromises, "open", async (...args: Parameters<typeof originalOpen>) => {
          const openedPath = String(args[0]);
          const handle = await originalOpen(...args);
          const resolvedOpenedPath =
            openedPath === fileA
              ? openedPath
              : await fs.realpath(openedPath).catch(() => path.resolve(openedPath));
          if (resolvedOpenedPath === fileA) {
            const origClose = handle.close.bind(handle);
            handle.close = async () => {
              closes++;
              await origClose();
              closed.resolve();
            };
            entered.resolve();
            await release.promise;
          }
          return handle;
        });
        syncBuiltinESMExports();

        const readA =
          mode === "parent"
            ? buildCodingTools(dirA, undefined, {
                ownerKey: `owner:${mode}:a`,
                foregroundReads: scope,
                readTimeoutMs: 40,
              }).find((tool) => tool.name === "read_file")!
            : buildSubagentCodingTools(dirA, ["read_file"], undefined, {
                ownerKey: `owner:${mode}:a`,
                foregroundReads: scope,
                readTimeoutMs: 40,
              })[0]!;
        const readB =
          mode === "parent"
            ? buildCodingTools(dirB, undefined, {
                ownerKey: `owner:${mode}:b`,
                foregroundReads: scope,
                readTimeoutMs: 5_000,
              }).find((tool) => tool.name === "read_file")!
            : buildSubagentCodingTools(dirB, ["read_file"], undefined, {
                ownerKey: `owner:${mode}:b`,
                foregroundReads: scope,
                readTimeoutMs: 5_000,
              })[0]!;

        try {
          const callA = readA.execute(`${mode}-timeout`, { path: "stalled.txt" });
          await entered.promise;
          await assert.rejects(callA, /Timed out reading file/u);
          assert.equal(closes, 0);

          // Same owner is fenced while stalled read is pending.
          await assert.rejects(
            readA.execute(`${mode}-retry`, { path: "stalled.txt" }),
            /still stalled/u,
          );

          // Different owner reads healthy folder without blocking.
          const healthy = await readB.execute(`${mode}-healthy`, { path: "healthy.txt" });
          const healthyText = healthy.content
            .filter((item): item is { type: "text"; text: string } => item.type === "text")
            .map((item) => item.text)
            .join("");
          assert.equal(healthyText, "from-b");

          // Releasing the stalled open closes the FD in the background and lifts the fence.
          release.resolve();
          await closed.promise;
          assert.equal(closes, 1);
          await new Promise<void>((resolve) => setImmediate(resolve));

          t.mock.restoreAll();
          syncBuiltinESMExports();
          const recovered = await readA.execute(`${mode}-recovered`, { path: "stalled.txt" });
          const recoveredText = recovered.content
            .filter((item): item is { type: "text"; text: string } => item.type === "text")
            .map((item) => item.text)
            .join("");
          assert.equal(recoveredText, "from-a");
        } finally {
          release.resolve();
          t.mock.restoreAll();
          syncBuiltinESMExports();
        }
      }

      // Subagent Stop abort settles immediately during blocked handle.read and closes FD on settle.
      const readEntered = deferred();
      const readRelease = deferred();
      const readClosed = deferred();
      let readCloses = 0;
      t.mock.method(fsPromises, "open", async (...args: Parameters<typeof originalOpen>) => {
        const handle = await originalOpen(...args);
        const origRead = handle.read.bind(handle);
        const origClose = handle.close.bind(handle);
        handle.read = (async (...readArgs: Parameters<typeof origRead>) => {
          readEntered.resolve();
          await readRelease.promise;
          return Reflect.apply(origRead, handle, readArgs);
        }) as typeof handle.read;
        handle.close = async () => {
          readCloses++;
          await origClose();
          readClosed.resolve();
        };
        return handle;
      });
      syncBuiltinESMExports();

      const subRead = buildSubagentCodingTools(dirA, ["read_file"], undefined, {
        ownerKey: "subagent:abort-test",
        foregroundReads: scope,
        readTimeoutMs: 5_000,
      })[0]!;
      const stop = new AbortController();
      try {
        const call = subRead.execute("sub-stop", { path: "stalled.txt" }, stop.signal);
        await readEntered.promise;
        stop.abort(new Error("Stop clicked"));
        await assert.rejects(call, /Stop clicked/u);
        assert.equal(readCloses, 0);
        await assert.rejects(
          subRead.execute("sub-retry", { path: "stalled.txt" }),
          /still stalled/u,
        );
        readRelease.resolve();
        await readClosed.promise;
        assert.equal(readCloses, 1);
      } finally {
        readRelease.resolve();
        t.mock.restoreAll();
        syncBuiltinESMExports();
      }
    } finally {
      t.mock.restoreAll();
      syncBuiltinESMExports();
      await fs.rm(dirA, { recursive: true, force: true });
      await fs.rm(dirB, { recursive: true, force: true });
    }
  },
);

test("required literals are only claimed when every match must contain one", () => {
  const cases: Array<[string, string[] | null]> = [
    ["truncateMiddle", ["truncateMiddle"]],
    ["\\bfoo\\b.*barbaz", ["barbaz"]],
    ["export (async )?function (run|stop)Prepass", ["function "]],
    ["(alpha|beta)+Z", ["alpha", "beta"]],
    ["readChat|write(?:Chat|Note)", ["readChat", "write"]],
    ["colou?r", ["colo"]],
    ["x*", null],
    ["ab*", ["a"]],
    ["abc{2,3}", ["ab"]],
    ["import \\{ a \\}", ["import { a }"]],
    ["(?<=foo)bar", ["bar"]],
    ["(?!foo)", null],
    ["(needle)?", null],
    ["(needle){0}", null],
    ["foo|", null],
    ["\\w+", null],
    // Unclear or dialect-specific syntax never filters.
    ["(?i)foo", null],
    ["\\x41bc", null],
    ["\\u0041bc", null],
    ["\\Qa.b\\E", null],
    ["(a)\\1bcd", null],
    ["[]a]bcd", null],
    ["[^]a]bcd", null],
    ["[[:alpha:]]bcd", null],
    ["foo)", null],
    ["foo\\", null],
  ];
  for (const [pattern, expected] of cases) {
    assert.deepEqual(requiredLiterals(pattern), expected, pattern);
  }
});

test("the literal prefilter never drops a line either search dialect matches", () => {
  // Deterministic pseudo-random patterns over a tiny alphabet, so matches are common.
  let state = 20_261_222;
  const next = (limit: number) => {
    state = (Math.imul(state, 1_103_515_245) + 12_345) & 0x7fffffff;
    return (state >>> 8) % limit;
  };
  const pick = <T>(items: readonly T[]) => items[next(items.length)]!;
  const atoms = ["a", "b", "c", "é", ".", "[ab]", "[^c]", "\\w", "\\b", "\\.", "^", "$", "{", " "];
  const quantifiers = ["", "", "", "*", "+", "?", "{0,2}", "{2}", "+?", "*?"];
  const build = (depth: number): string =>
    Array.from({ length: 1 + next(4) }, () => {
      if (depth > 0 && next(4) === 0) {
        return `${pick(["(", "(?:", "(?=", "(?!", "(?<=", "(?<n>"])}${build(depth - 1)})${pick(quantifiers)}`;
      }
      const atom = pick(atoms);
      return "^$".includes(atom) || atom === "\\b" || atom === "{"
        ? atom
        : atom + pick(quantifiers);
    }).join("") + (next(5) === 0 ? `|${build(0)}` : "");
  const { RE2 } = createRequire(import.meta.url)("re2-wasm") as typeof import("re2-wasm");
  let matched = 0;
  let filtered = 0;
  for (let round = 0; round < 4_000; round++) {
    const pattern = build(2);
    const engines: Array<{ test(line: string): boolean }> = [];
    try {
      engines.push(new RegExp(pattern));
    } catch {
      // Not valid JavaScript.
    }
    try {
      engines.push(new RE2(pattern, "u"));
    } catch {
      // Not valid RE2.
    }
    const mayMatch = literalPrefilter(pattern);
    for (let sample = 0; sample < 6; sample++) {
      const line = Array.from({ length: next(8) }, () => pick(["a", "b", "c", "é", ".", "{", " "]));
      const text = line.join("");
      const kept = mayMatch(Buffer.from(text, "utf8"));
      if (!kept) filtered++;
      for (const engine of engines) {
        if (!engine.test(text)) continue;
        matched++;
        assert.ok(kept, `${pattern} matches ${JSON.stringify(text)} but was filtered out`);
      }
    }
  }
  assert.ok(matched > 1_000 && filtered > 1_000, `${matched} matched, ${filtered} filtered`);
});

test("grep reaches matches behind many megabytes and inside files over 512 KB", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-reach-"));
  try {
    const filler = `${"x".repeat(99)}\n`.repeat(10_000);
    for (let index = 0; index < 14; index++) {
      await fs.writeFile(path.join(root, `a-${String(index).padStart(2, "0")}.txt`), filler);
    }
    await fs.mkdir(path.join(root, "src"));
    await fs.writeFile(path.join(root, "src", "z.ts"), `${filler}const needle = 1;\n`);
    for (const tools of [buildCodingTools(root), buildSubagentCodingTools(root, ["grep"])]) {
      const grep = tools.find((tool) => tool.name === "grep")!;
      for (const pattern of ["needle", "[n]eedl[e]"]) {
        const result = await grep.execute("reach", { pattern });
        const block = result.content[0];
        assert.equal(
          block?.type === "text" ? block.text : "",
          `${path.join("src", "z.ts")}:10001: const needle = 1;`,
          pattern,
        );
      }
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("a grep that stops early keeps its matches and names what it did not finish", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-partial-"));
  try {
    for (const folder of ["early", "middle", "zeta"]) await fs.mkdir(path.join(root, folder));
    await fs.writeFile(path.join(root, "early", "a.txt"), "aa\n");
    await fs.writeFile(path.join(root, "middle", "slow.txt"), `${"a".repeat(100_000)}!\n`);
    await fs.writeFile(path.join(root, "zeta", "b.txt"), "aa\n");
    assert.equal(
      await foregroundText(root, "grep", { pattern: "^(a+)+$" }),
      [
        `${path.join("early", "a.txt")}:1: aa`,
        "… [search stopped after 4500 ms]",
        `… [not fully searched: middle${path.sep}, zeta${path.sep}; set path to search one]`,
      ].join("\n"),
    );
    const capped = await foregroundText(root, "grep", { pattern: "absent" }, undefined, {
      maxSearchEntries: 5,
    });
    assert.match(
      capped,
      /^\[no matches in the part searched\]\n… \[scan stopped after 5 entries\]/,
    );
    assert.match(capped, /not fully searched: middle.*zeta/);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("read_file returns numbered line ranges and says how to continue", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-read-range-"));
  try {
    await fs.writeFile(path.join(root, "small.txt"), "one\ntwo\nthree\nfour\n");
    await fs.writeFile(path.join(root, "bare.txt"), "one\r\ntwo");
    await fs.writeFile(path.join(root, "empty.txt"), "");
    const lines = Array.from({ length: 30_000 }, (_, index) => `line ${index + 1} é`);
    await fs.writeFile(path.join(root, "large.txt"), `${lines.join("\n")}\n`);
    await fs.writeFile(path.join(root, "wide.txt"), `${"é".repeat(150_000)}\nafter\n`);
    for (const tools of [buildCodingTools(root), buildSubagentCodingTools(root, ["read_file"])]) {
      const tool = tools.find((candidate) => candidate.name === "read_file")!;
      const read = async (params: Record<string, unknown>) => {
        const block = (await tool.execute("range", params)).content[0];
        return block?.type === "text" ? block.text : "";
      };
      assert.equal(
        await read({ path: "small.txt", offset: 2, limit: 2 }),
        "2\ttwo\n3\tthree\n… [lines 2-3 of 4; continue with offset=4]",
      );
      assert.equal(await read({ path: "small.txt", offset: 4 }), "4\tfour");
      assert.equal(
        await read({ path: "small.txt", limit: 99 }),
        "1\tone\n2\ttwo\n3\tthree\n4\tfour",
      );
      assert.equal(await read({ path: "bare.txt", offset: 1 }), "1\tone\r\n2\ttwo");
      assert.equal(await read({ path: "empty.txt", offset: 1 }), "[empty file]");
      await assert.rejects(read({ path: "small.txt", offset: 5 }), /past the end .* 4 lines/);

      // Following the notes from a whole-file read reproduces the entire file.
      const collected: string[] = [];
      let text = await read({ path: "large.txt" });
      const whole = text.split("\n");
      let note = whole.pop()!;
      collected.push(...whole);
      while (/continue with offset=/.test(note)) {
        const offset = Number(/offset=(\d+)/.exec(note)![1]);
        assert.equal(offset, collected.length + 1);
        text = await read({ path: "large.txt", offset });
        assert.ok(Buffer.byteLength(text) <= 200_200);
        const part = text.split("\n");
        note = part[part.length - 1]!;
        if (note.startsWith("…")) part.pop();
        collected.push(...part.map((line) => line.slice(line.indexOf("\t") + 1)));
      }
      assert.deepEqual(collected, lines);

      const wide = await read({ path: "wide.txt", offset: 1 });
      assert.match(
        wide,
        /^1\té+\n… \[line 1 is cut short; lines 1-1 of 2; continue with offset=2\]$/,
      );
      assert.equal(await read({ path: "wide.txt", offset: 2 }), "2\tafter");
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("a line range cannot step around the private key check for subagents", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-read-range-key-"));
  try {
    await fs.writeFile(
      path.join(root, "notes.txt"),
      "-----BEGIN OPENSSH PRIVATE KEY-----\nKEY_BODY\n-----END OPENSSH PRIVATE KEY-----\nafter\n",
    );
    const read = buildSubagentCodingTools(root, ["read_file"])[0]!;
    for (const offset of [2, 4]) {
      await assert.rejects(
        read.execute("key", { path: "notes.txt", offset, limit: 1 }),
        /credential files is disabled/,
      );
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("edit_file explains a failed match that includes read_file line numbers", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-numbered-"));
  try {
    await fs.writeFile(path.join(root, "a.txt"), "one\ntwo\n");
    const edit = buildCodingTools(root).find((tool) => tool.name === "edit_file")!;
    const attempt = (old_string: string) =>
      edit.execute("edit", { path: "a.txt", old_string, new_string: "x" });
    await assert.rejects(attempt("1\tone\n2\ttwo"), /Leave out the line numbers/);
    await assert.rejects(attempt("missing"), /not found in a\.txt\.$/);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("a grep cut off inside a folder keeps the hits it already had there", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-partial-step-"));
  try {
    await fs.writeFile(path.join(root, "a.txt"), "aa\n");
    await fs.writeFile(path.join(root, "slow.txt"), `${"a".repeat(100_000)}!\n`);
    await fs.mkdir(path.join(root, "zeta"));
    await fs.writeFile(path.join(root, "zeta", "b.txt"), "aa\n");
    assert.equal(
      await foregroundText(root, "grep", { pattern: "^(a+)+$" }),
      [
        "a.txt:1: aa",
        "… [search stopped after 4500 ms]",
        `… [not fully searched: slow.txt, zeta${path.sep}; set path to search one]`,
      ].join("\n"),
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("grep takes one file as its path and does not report a line after the final newline", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-file-"));
  try {
    await fs.writeFile(path.join(root, "a.txt"), "one\n\nneedle\n");
    await fs.writeFile(path.join(root, "b.txt"), "needle\n");
    await fs.writeFile(path.join(root, "credentials.json"), "needle\n");
    const subagent = buildSubagentCodingTools(root, ["grep"])[0]!;
    const parent = buildCodingTools(root).find((tool) => tool.name === "grep")!;
    for (const grep of [parent, subagent]) {
      const search = async (pattern: string) => {
        const block = (await grep.execute("file", { pattern, path: "a.txt" })).content[0];
        return block?.type === "text" ? block.text : "";
      };
      assert.equal(await search("needle"), "a.txt:3: needle");
      assert.equal(await search("^$"), "a.txt:2: ");
    }
    await assert.rejects(
      subagent.execute("file", { pattern: "needle", path: "credentials.json" }),
      /credential files is disabled/,
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("subagent grep can be cancelled while it is matching", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-yield-"));
  try {
    await fs.writeFile(path.join(root, "dense.txt"), "ab\n".repeat(690_000));
    const grep = buildSubagentCodingTools(root, ["grep"])[0]!;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(new Error("stopped by the user")), 50);
    try {
      // An absolute anchor makes RE2 test every line, which takes seconds here.
      await assert.rejects(
        grep.execute("yield", { pattern: "\\A\\d" }, controller.signal),
        /stopped by the user/,
      );
    } finally {
      clearTimeout(timer);
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("subagent searches release their patterns from the fixed RE2 heap", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-release-"));
  try {
    await fs.writeFile(path.join(root, "a.txt"), "needle\n");
    const grep = buildSubagentCodingTools(root, ["grep"])[0]!;
    for (let round = 0; round < 600; round++) {
      const block = (await grep.execute("release", { pattern: "needle|[a-z]{300}x" })).content[0];
      assert.equal(block?.type === "text" ? block.text : "", "a.txt:1: needle");
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("grep results match a line-by-line RE2 search when blocks of lines are tested first", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-grep-blocks-"));
  try {
    const lines = Array.from({ length: 5_000 }, (_, index) =>
      index % 997 === 0 ? `Mark ${index}` : `filler ${index}`,
    );
    await fs.writeFile(path.join(root, "a.txt"), lines.join("\n"));
    const grep = buildSubagentCodingTools(root, ["grep"])[0]!;
    const { RE2 } = createRequire(import.meta.url)("re2-wasm") as typeof import("re2-wasm");
    for (const pattern of [
      "[M]\\w+ \\d+$",
      "^[M]",
      "\\A[M]",
      "[7]9\\z",
      "(?-m)^[M]",
      "(?i)MARK",
      "[r]\\s[M]",
      "[^filer\\d ]{3}",
    ]) {
      const regex = new RE2(pattern, "u");
      const expected = lines.flatMap((line, index) =>
        regex.test(line) ? [`a.txt:${index + 1}: ${line}`] : [],
      );
      const block = (await grep.execute("blocks", { pattern })).content[0];
      assert.equal(
        block?.type === "text" ? block.text : "",
        expected.join("\n") || "[no matches]",
        pattern,
      );
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("edit_file suppresses diff snippet for .env and read-fenced files", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-edit-secret-diff-"));
  try {
    await fs.writeFile(
      path.join(root, ".env"),
      "API_SECRET=super-secret-value\nPORT=3000\nOTHER_SECRET=another-secret\n",
    );
    const edit = buildCodingTools(root).find((tool) => tool.name === "edit_file")!;
    const result = await edit.execute("env-edit", {
      path: ".env",
      old_string: "PORT=3000",
      new_string: "PORT=4000",
    });
    const text = result.content[0]?.type === "text" ? result.content[0].text : "";
    assert.equal(text, "Edited .env.");
    assert.ok(!text.includes("super-secret-value"));
    assert.ok(!text.includes("another-secret"));
    const updated = await fs.readFile(path.join(root, ".env"), "utf8");
    assert.ok(updated.includes("PORT=4000"));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("ForegroundReadOperations does not fence an owner when a queued read is aborted before starting", async () => {
  const scope = new ForegroundReadOperations(1);
  const blocker = deferred();
  const blockerStarted = deferred();
  const activeCall = scope.run(
    undefined,
    undefined,
    async () => {
      blockerStarted.resolve();
      await blocker.promise;
      return "first";
    },
    () => "timeout",
    { ownerKey: "chat:other" },
  );
  await blockerStarted.promise;

  const queuedController = new AbortController();
  const queuedCall = scope.run(
    queuedController.signal,
    undefined,
    async () => "never-started",
    () => "timeout",
    { ownerKey: "chat:queued" },
  );
  queuedController.abort(new Error("cancelled while queued"));
  await assert.rejects(queuedCall, /cancelled while queued/u);

  blocker.resolve();
  assert.equal(await activeCall, "first");

  assert.equal(
    await scope.run(
      undefined,
      1_000,
      async () => "ok-after-queued-abort",
      () => "timeout",
      { ownerKey: "chat:queued" },
    ),
    "ok-after-queued-abort",
  );
});
