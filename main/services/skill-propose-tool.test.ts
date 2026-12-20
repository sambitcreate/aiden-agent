import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { AppProposalService, type StoredAppProposal } from "./app-proposals/service.js";
import { resolveSafeAidenFilePath } from "./app-proposals/safe-aiden-path.js";
import { createAidenProposeSkillTool, validateSkillProposalDraft } from "./skill-propose-tool.js";
import type { AppProposalRef } from "../../renderer/shared/app-proposals.js";

test("aiden_propose_skill validates slugs/safety and creates scope-narrowable host-only skill cards", async () => {
  assert.throws(
    () =>
      validateSkillProposalDraft({
        name: "../escape",
        description: "Bad",
        instructions: "Do stuff",
      }),
    /lowercase letters, digits, or dashes/u,
  );

  let stored: StoredAppProposal[] = [];
  const proposals = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  const presented: AppProposalRef[] = [];

  const tool = createAidenProposeSkillTool({
    chatId: "chat-1",
    workspaceId: "ws-1",
    workspaceName: "DemoRepo",
    hasWorkspaceFolder: true,
    fileExists: async (scope) => scope === "global",
    createProposal: (input) => proposals.create(input),
    present: (ref) => presented.push(ref),
  });

  const out = JSON.parse(
    (
      (
        await tool.execute(
          "s1",
          {
            name: "release-checklist",
            description: "Run the release checklist before tagging a build.",
            instructions: "1. Run npm run verify:static\n2. Check changelog.",
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  assert.equal(out.status, "proposal_shown");
  assert.equal(out.defaultScope, "workspace");
  assert.equal(presented.length, 1);

  const view = await proposals.get(out.proposalId);
  assert.equal(view?.kind, "skill.propose");
  assert.equal(view?.remoteSupported, false);
  assert.equal(view?.scopeOptions?.length, 2);
  assert.deepEqual(view?.warnings, [
    'Replaces the global skill "release-checklist" already saved.',
  ]);
  assert.equal(view?.defaultScopeId, "workspace");
  // Static Target row omitted when scopeOptions handles dynamic target description.
  assert.equal(
    view?.details.some((d) => d.label === "Target"),
    false,
  );
  // Full instructions shown in multiline detail row.
  const instrRow = view?.details.find((d) => d.label === "Instructions");
  assert.equal(instrRow?.multiline, true);
  assert.equal(instrRow?.value, "1. Run npm run verify:static\n2. Check changelog.");
});

test("resolveSafeAidenFilePath blocks symlink escapes and handles symlinked base roots cleanly", async () => {
  const tmp = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-safe-path-"));
  try {
    const outsideDir = path.join(tmp, "outside");
    const wsDir = path.join(tmp, "workspace");
    await fs.mkdir(outsideDir, { recursive: true });
    await fs.mkdir(wsDir, { recursive: true });

    // Symlinked base directory (simulates macOS /var -> /private/var).
    const linkedWs = path.join(tmp, "linked-workspace");
    await fs.symlink(wsDir, linkedWs);
    const resolvedOk = await resolveSafeAidenFilePath(linkedWs, [
      ".aiden",
      "skills",
      "demo",
      "SKILL.md",
    ]);
    assert.ok(resolvedOk.endsWith(path.join(".aiden", "skills", "demo", "SKILL.md")));

    // Symlinked intermediate `.aiden` pointing outside must be rejected.
    const evilWs = path.join(tmp, "evil-ws");
    await fs.mkdir(evilWs, { recursive: true });
    await fs.symlink(outsideDir, path.join(evilWs, ".aiden"));
    await assert.rejects(
      resolveSafeAidenFilePath(evilWs, [".aiden", "skills", "escape", "SKILL.md"]),
      /symbolic link|escapes/u,
    );

    // Symlinked leaf file must be rejected.
    const leafWs = path.join(tmp, "leaf-ws");
    await fs.mkdir(path.join(leafWs, ".aiden"), { recursive: true });
    await fs.writeFile(path.join(outsideDir, "secret.txt"), "x");
    await fs.symlink(
      path.join(outsideDir, "secret.txt"),
      path.join(leafWs, ".aiden", "WATCHDOG.md"),
    );
    await assert.rejects(
      resolveSafeAidenFilePath(leafWs, [".aiden", "WATCHDOG.md"]),
      /symbolic link/u,
    );
  } finally {
    await fs.rm(tmp, { recursive: true, force: true });
  }
});
