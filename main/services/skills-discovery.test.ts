import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { SLASH_LIMITS } from "../../renderer/shared/slash-commands.js";
import { claudePluginSkillRoots } from "./claude-plugin-skill-roots.js";
import {
  SKILL_DISCOVERY_OPEN_FILE_PERMITS,
  withSkillDiscoveryOpenFileSemaphoreForTest,
} from "./skill-discovery-semaphore.js";
import {
  discoverSkillCandidates,
  discoverSkillCandidatesWithCachedGlobals,
  discoverSkills,
  invalidateSkillDiscoveryCache,
  SKILL_DISCOVERY_LIMITS,
} from "./skills-discovery.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

async function writeSkill(dir: string, name: string, body: string) {
  const skillDir = path.join(dir, name);
  await fs.mkdir(skillDir, { recursive: true });
  await fs.writeFile(path.join(skillDir, "SKILL.md"), body, "utf-8");
}

test("discovers legacy global .agents skills", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-home-");

  await writeSkill(
    path.join(home, ".agents"),
    "legacy-global",
    `---\nname: legacy-global\ndescription: Legacy layout skill.\n---\n# Instructions\n`,
  );

  const skills = await discoverSkills(undefined, home);
  assert.equal(skills.length, 1);
  assert.equal(skills[0]?.name, "legacy-global");
  assert.equal(skills[0]?.source, "global");
});

test("discovers nested global .agents/skills skills", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-home-");

  await writeSkill(
    path.join(home, ".agents", "skills"),
    "nested-global",
    `---\nname: nested-global\ndescription: Nested layout skill.\n---\n# Instructions\n`,
  );

  const skills = await discoverSkills(undefined, home);
  assert.equal(skills.length, 1);
  assert.equal(skills[0]?.name, "nested-global");
  assert.equal(skills[0]?.source, "global");
});

test("discovers global .claude/skills skills", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-home-");

  await writeSkill(
    path.join(home, ".claude", "skills"),
    "claude-skill",
    `---\nname: claude-skill\ndescription: Claude layout skill.\n---\n# Instructions\n`,
  );

  const skills = await discoverSkills(undefined, home);
  assert.equal(skills.length, 1);
  assert.equal(skills[0]?.name, "claude-skill");
});

test("discovers global .aiden/{skill,skills} skills", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-home-");

  await writeSkill(
    path.join(home, ".aiden", "skill"),
    "aiden-skill-one",
    `---\nname: aiden-skill-one\ndescription: Aiden skill layout.\n---\n# Instructions\n`,
  );
  await writeSkill(
    path.join(home, ".aiden", "skills"),
    "aiden-skill-two",
    `---\nname: aiden-skill-two\ndescription: Aiden skills layout.\n---\n# Instructions\n`,
  );

  const skills = await discoverSkills(undefined, home);
  assert.equal(skills.length, 2);
  assert.ok(skills.some((s) => s.name === "aiden-skill-one"));
  assert.ok(skills.some((s) => s.name === "aiden-skill-two"));
});

test("discovers workspace skills", async (t) => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-home-"));
  const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-workspace-"));
  t.after(async () => {
    await fs.rm(home, { recursive: true, force: true });
    await fs.rm(workspace, { recursive: true, force: true });
  });

  await writeSkill(
    path.join(workspace, ".agents", "skills"),
    "workspace-skill",
    `---\nname: workspace-skill\ndescription: Workspace skill.\n---\n# Instructions\n`,
  );

  const skills = await discoverSkills(workspace, home);
  assert.equal(skills.length, 1);
  assert.equal(skills[0]?.name, "workspace-skill");
  assert.equal(skills[0]?.source, "workspace");
});

test("workspace skills override global skills by name", async (t) => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-home-"));
  const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-workspace-"));
  t.after(async () => {
    await fs.rm(home, { recursive: true, force: true });
    await fs.rm(workspace, { recursive: true, force: true });
  });

  await writeSkill(
    path.join(home, ".agents", "skills"),
    "shared",
    `---\nname: shared\ndescription: Global version.\n---\nGlobal instructions\n`,
  );
  await writeSkill(
    path.join(workspace, ".agents", "skills"),
    "shared",
    `---\nname: shared\ndescription: Workspace version.\n---\nWorkspace instructions\n`,
  );

  const skills = await discoverSkills(workspace, home);
  assert.equal(skills.length, 1);
  assert.equal(skills[0]?.description, "Workspace version.");
  assert.equal(skills[0]?.source, "workspace");
});

test("authoritative discovery retains colliding candidates for registry resolution", async (t) => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-home-"));
  const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-workspace-"));
  t.after(async () => {
    await fs.rm(home, { recursive: true, force: true });
    await fs.rm(workspace, { recursive: true, force: true });
  });

  await writeSkill(
    path.join(home, ".agents", "skills"),
    "shared",
    "---\nname: shared\n---\nGlobal instructions\n",
  );
  await writeSkill(
    path.join(workspace, ".agents", "skills"),
    "shared",
    "---\nname: shared\n---\nWorkspace instructions\n",
  );

  const candidates = await discoverSkillCandidates(workspace, home);
  assert.deepEqual(candidates.map((skill) => skill.source).sort(), ["global", "workspace"]);
});

test("native, Claude, and Agents roots retain their documented precedence", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-home-");

  await writeSkill(
    path.join(home, ".agents", "skills"),
    "shared",
    "---\nname: shared\n---\nAgents\n",
  );
  await writeSkill(
    path.join(home, ".claude", "skills"),
    "shared",
    "---\nname: shared\n---\nClaude\n",
  );
  await writeSkill(
    path.join(home, ".aiden", "skills"),
    "shared",
    "---\nname: shared\n---\nAiden\n",
  );

  const legacy = await discoverSkills(undefined, home);
  assert.equal(legacy[0]?.instructions, "Aiden");
  const candidates = await discoverSkillCandidates(undefined, home);
  assert.deepEqual(
    candidates.map((skill) => skill.instructions),
    ["Aiden", "Claude", "Agents"],
  );
});

test("filesystem discovery enforces an aggregate candidate and traversal budget", async (t) => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-home-"));
  const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-workspace-"));
  t.after(async () => {
    await fs.rm(home, { recursive: true, force: true });
    await fs.rm(workspace, { recursive: true, force: true });
  });
  const root = path.join(workspace, ".aiden", "skills");
  await fs.mkdir(root, { recursive: true });
  await writeSkill(path.join(home, ".aiden", "skills"), "global-survivor", "global");

  const total = SKILL_DISCOVERY_LIMITS.candidatesPerSource + 25;
  for (let start = 0; start < total; start += 100) {
    await Promise.all(
      Array.from({ length: Math.min(100, total - start) }, async (_, offset) => {
        const index = start + offset;
        await writeSkill(root, `skill-${String(index).padStart(4, "0")}`, `instructions ${index}`);
      }),
    );
  }

  const candidates = await discoverSkillCandidates(workspace, home);
  assert.equal(candidates.length, SKILL_DISCOVERY_LIMITS.candidatesPerSource + 1);
  assert.equal(candidates.filter((skill) => skill.source === "workspace").length, 1_000);
  assert.ok(candidates.some((skill) => skill.name === "global-survivor"));
});

test("skips skills without instructions", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-home-");

  await writeSkill(path.join(home, ".agents", "skills"), "empty", `---\nname: empty\n---\n`);

  const skills = await discoverSkills(undefined, home);
  assert.equal(skills.length, 0);
});

test("skips an oversized skill without reading beyond the bounded contract", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-home-");

  await writeSkill(
    path.join(home, ".agents", "skills"),
    "oversized",
    `---\nname: oversized\n---\n${"x".repeat(SLASH_LIMITS.instructionBytes + 1)}`,
  );

  assert.deepEqual(await discoverSkills(undefined, home), []);
});

test("rejects skill files and directories that escape through symbolic links", async (t) => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-home-"));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-outside-"));
  t.after(async () => {
    await fs.rm(home, { recursive: true, force: true });
    await fs.rm(outside, { recursive: true, force: true });
  });

  const fileTarget = path.join(outside, "private.md");
  await fs.writeFile(fileTarget, "CANARY_PRIVATE_KEY_MATERIAL", "utf8");
  const fileSkill = path.join(home, ".agents", "skills", "file-link");
  await fs.mkdir(fileSkill, { recursive: true });
  await fs.symlink(fileTarget, path.join(fileSkill, "SKILL.md"));

  const directoryTarget = path.join(outside, "directory-link");
  await writeSkill(
    path.join(directoryTarget, "skills"),
    "nested",
    "---\nname: escaped\n---\nPRIVATE_DIRECTORY",
  );
  await fs.symlink(directoryTarget, path.join(home, ".claude"));

  assert.deepEqual(await discoverSkills(undefined, home), []);
});

test("rejects an ancestor symlink replacement between validation and open", async (t) => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-home-"));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-outside-"));
  t.after(async () => {
    await fs.rm(home, { recursive: true, force: true });
    await fs.rm(outside, { recursive: true, force: true });
  });

  const skillsRoot = path.join(home, ".agents", "skills");
  const original = path.join(skillsRoot, "raced");
  const parked = path.join(skillsRoot, "raced-original");
  await writeSkill(skillsRoot, "raced", "SAFE_INSTRUCTIONS");
  await writeSkill(outside, "replacement", "CANARY_PRIVATE_INSTRUCTIONS");

  let replaced = false;
  const candidates = await discoverSkillCandidates(undefined, home, {
    beforeSkillFileOpen: async () => {
      if (replaced) return;
      replaced = true;
      await fs.rename(original, parked);
      await fs.symlink(path.join(outside, "replacement"), original);
    },
  });

  assert.equal(replaced, true);
  assert.deepEqual(candidates, []);
});

test("rejects a skill root replacement before its canonical identity is trusted", async (t) => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-home-"));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-outside-"));
  t.after(async () => {
    await fs.rm(home, { recursive: true, force: true });
    await fs.rm(outside, { recursive: true, force: true });
  });

  const root = path.join(home, ".agents");
  const parked = path.join(home, ".agents-original");
  await writeSkill(path.join(root, "skills"), "safe", "SAFE_INSTRUCTIONS");
  await writeSkill(path.join(outside, "skills"), "escaped", "CANARY_PRIVATE_INSTRUCTIONS");

  let replaced = false;
  const candidates = await discoverSkillCandidates(undefined, home, {
    beforeSkillRootRealpath: async (candidateRoot) => {
      if (replaced || candidateRoot !== root) return;
      replaced = true;
      await fs.rename(root, parked);
      await fs.symlink(outside, root);
    },
  });

  assert.equal(replaced, true);
  assert.deepEqual(candidates, []);
});

test("caches repeated discovery for the same roots", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-home-");

  await writeSkill(
    path.join(home, ".agents", "skills"),
    "first",
    `---\nname: first\ndescription: First skill.\n---\n# Instructions\n`,
  );

  const initial = await discoverSkills(undefined, home);
  assert.equal(initial.length, 1);

  // Written after the first scan; the cached result is returned within the TTL.
  await writeSkill(
    path.join(home, ".agents", "skills"),
    "second",
    `---\nname: second\ndescription: Second skill.\n---\n# Instructions\n`,
  );

  const cached = await discoverSkills(undefined, home);
  assert.equal(cached.length, 1);
  assert.equal(cached[0]?.name, "first");
});

test("returns empty array when no skill directories exist", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-home-");

  const skills = await discoverSkills(undefined, home);
  assert.equal(skills.length, 0);
});

test("YAML skill metadata reaches the catalog and tools without losing multiline descriptions", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-yaml-");
  const fixtures = [
    {
      directory: "folded",
      metadata:
        "name: folded\ndescription: >-\n  Review code changes\n  and explain actionable findings.",
      description: "Review code changes and explain actionable findings.",
    },
    {
      directory: "literal",
      metadata:
        "name: literal\ndescription: |\n  Find matching files.\n  Explain why each file matters.",
      description: "Find matching files. Explain why each file matters.",
    },
    {
      directory: "quoted",
      metadata: `name: 'quoted' # a comment\ndescription: "Explain \\"quoted\\" text: # literally."`,
      description: 'Explain "quoted" text: # literally.',
    },
    {
      directory: "nested",
      metadata:
        "name: nested\ndescription: Top-level description.\nmetadata:\n  name: wrong-name\n  description: Wrong description.",
      description: "Top-level description.",
    },
    {
      directory: "single-quoted",
      metadata: "name: single-quoted\ndescription: 'Explain the author''s intent.'",
      description: "Explain the author's intent.",
    },
  ];
  for (const fixture of fixtures) {
    await writeSkill(
      path.join(home, ".aiden", "skills"),
      fixture.directory,
      `\uFEFF---\r\n${fixture.metadata.replace(/\n/g, "\r\n")}\r\n---\r\n# Instructions\r\n\r\nKeep this body.\r\n`,
    );
  }

  const { SkillRegistry, formatAvailableSkills } = await import("./skill-registry.js");
  const { buildSkillTools } = await import("./skill-tools.js");
  const registry = new SkillRegistry({
    getWorkspace: async () => undefined,
    listConfigured: async () => [],
    discover: () => discoverSkillCandidates(undefined, home),
  });
  const snapshot = await registry.snapshotResolved({ id: "workspace", permission: "ask" });
  const tools = buildSkillTools(snapshot);
  assert.equal(snapshot.available.length, fixtures.length);
  for (const fixture of fixtures) {
    const skill = snapshot.available.find((entry) => entry.name === fixture.directory);
    assert.ok(skill, fixture.directory);
    assert.equal(skill.description, fixture.description);
    assert.equal(skill.instructions, "# Instructions\r\n\r\nKeep this body.");
    assert.equal(
      snapshot.catalog.find((entry) => entry.name === fixture.directory)?.description,
      fixture.description,
    );
    // The one skill tool loads it by the name the prompt lists with its description.
    assert.match(
      JSON.stringify(await tools[0]!.execute("load", { name: fixture.directory })),
      /Keep this body/u,
    );
    assert.ok(formatAvailableSkills(snapshot)?.includes(fixture.description));
  }
});

test("malformed or non-string YAML metadata does not admit a skill or hide valid neighbors", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-yaml-invalid-");
  const invalid = [
    "name: [unterminated",
    "name: duplicate\nname: other",
    "&key name: first\n? *key\n: second",
    "&key description: First description.\n? *key\n: Second description.",
    "metadata: &key name\n? *key\n: alias-only-name",
    "? [name]\n: complex-key-name",
    "- name: sequence-root",
    "scalar-root",
    "name: 42",
    "description: false",
    "name: { nested: value }",
    "description: [first, second]",
    "name: !!unknown tagged",
    "name: !!unknown a: b",
    "metadata: &identity alias-name\nname: *identity",
    "metadata: &loop [*loop]\ndescription: *loop",
    "name: duplicate\nname: duplicate\ndescription: Use when: x",
    "description: { nested: value: extra }",
    "description: [first: second]",
    "description: - item: value",
    "description: ? key: value",
    "description: : value",
    "description: ] foo: bar",
    "description: } foo: bar",
    "description: , foo: bar",
  ];
  for (const [index, metadata] of invalid.entries()) {
    await writeSkill(
      path.join(home, ".aiden", "skills"),
      `a-invalid-${index}`,
      `---\n${metadata}\n---\nInstructions`,
    );
  }
  await writeSkill(
    path.join(home, ".aiden", "skills"),
    "z-valid",
    "---\nname: valid\n---\nValid instructions",
  );
  const skills = await discoverSkillCandidates(undefined, home);
  assert.deepEqual(
    skills.map((skill) => skill.name),
    ["valid"],
  );
});

test("unquoted colons in top-level plain scalars are recovered in memory for LF and CRLF files", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-unquoted-colon-");
  const root = path.join(home, ".aiden", "skills");
  const fixtures = [
    {
      directory: "lf-colon-space",
      content:
        "---\nname: lf-colon-space\ndescription: Use when: reviewing pull requests\n---\nReview instructions.\n",
      description: "Use when: reviewing pull requests",
      instructions: "Review instructions.",
    },
    {
      directory: "crlf-colon-space",
      content:
        "\uFEFF---\r\nname: crlf-colon-space\r\ndescription: Use when: debugging: prod issues\r\n---\r\nDebug instructions.\r\n",
      description: "Use when: debugging: prod issues",
      instructions: "Debug instructions.",
    },
    {
      directory: "trailing-colon",
      content:
        "---\nname: trailing-colon\ndescription: Use when:\n---\nTrailing colon instructions.\n",
      description: "Use when:",
      instructions: "Trailing colon instructions.",
    },
    {
      directory: "embedded-quotes",
      content:
        '---\r\nname: embedded-quotes\r\ndescription: Explain "strict" mode when: enabled\r\n---\r\nQuote instructions.\r\n',
      description: 'Explain "strict" mode when: enabled',
      instructions: "Quote instructions.",
    },
    {
      directory: "inline-comments",
      content:
        "---\nname: inline-comments # note: keep short\ndescription: Use when: writing C# code # internal: note\ndisable-model-invocation: true # see: docs\n---\nComment instructions.\n",
      description: "Use when: writing C# code",
      instructions: "Comment instructions.",
      modelInvocable: false,
    },
  ];
  for (const fixture of fixtures) {
    await writeSkill(root, fixture.directory, fixture.content);
  }

  const skills = await discoverSkillCandidates(undefined, home);
  assert.equal(skills.length, fixtures.length);
  for (const fixture of fixtures) {
    const skill = skills.find((entry) => entry.name === fixture.directory);
    assert.ok(skill, fixture.directory);
    assert.equal(skill.description, fixture.description);
    assert.equal(skill.instructions, fixture.instructions);
    if (fixture.modelInvocable !== undefined) {
      assert.equal(skill.modelInvocable, fixture.modelInvocable);
    }
    // Recovery is strictly in-memory: files on disk stay untouched.
    const onDisk = await fs.readFile(path.join(root, fixture.directory, "SKILL.md"), "utf8");
    assert.equal(onDisk, fixture.content);
  }
});

test("nested skill names cannot shadow a separately authored skill", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-yaml-identity-");
  const root = path.join(home, ".aiden", "skills");
  await writeSkill(
    root,
    "a-first",
    "---\nname: first\nmetadata:\n  name: target\n---\nFirst instructions",
  );
  await writeSkill(root, "z-target", "---\nname: target\n---\nTarget instructions");
  const skills = await discoverSkills(undefined, home);
  assert.equal(skills.length, 2);
  assert.equal(
    skills.find((skill) => skill.name === "target")?.instructions,
    "Target instructions",
  );
});

test("YAML parsing preserves legacy bodies, folder fallback, and description-only skills", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-yaml-fallback-");
  const root = path.join(home, ".aiden", "skills");
  const fixtures = [
    {
      name: "plain",
      content: "# Plain instructions\n\n---\nKeep the separator.",
      description: "",
      instructions: "# Plain instructions\n\n---\nKeep the separator.",
    },
    {
      name: "empty",
      content: "---\n---\nEmpty metadata body.",
      description: "",
      instructions: "Empty metadata body.",
    },
    {
      name: "nested-only",
      content:
        "---\nmetadata:\n  name: nested-name\n  description: Nested metadata.\n---\nFolder identity body.",
      description: "",
      instructions: "Folder identity body.",
    },
    {
      name: "description-only",
      content: "---\ndescription: >\n  Use this description\n  as instructions.\n---",
      description: "Use this description as instructions.",
      instructions: "Use this description as instructions.",
    },
    {
      name: "ignored-alias",
      content: "---\nmetadata: &loop [*loop]\n---\nIgnore unrelated aliases.",
      description: "",
      instructions: "Ignore unrelated aliases.",
    },
    {
      name: "anchored-key",
      content: "---\n&key name: anchored-key\nmetadata: *key\n---\nAnchored scalar identity.",
      description: "",
      instructions: "Anchored scalar identity.",
    },
  ];
  for (const fixture of fixtures) await writeSkill(root, fixture.name, fixture.content);
  await writeSkill(root, "unclosed", "---\nname: unclosed\nNo closing delimiter.");
  const skills = await discoverSkillCandidates(undefined, home);
  assert.equal(skills.length, fixtures.length);
  for (const fixture of fixtures) {
    const skill = skills.find((entry) => entry.name === fixture.name);
    assert.ok(skill, fixture.name);
    assert.equal(skill.description, fixture.description);
    assert.equal(skill.instructions, fixture.instructions);
  }
});

test("fresh skill resolution rejects selections after YAML description edits or parse errors", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skills-yaml-reload-");
  const root = path.join(home, ".aiden", "skills");
  await writeSkill(
    root,
    "review",
    "---\nname: review\ndescription: >\n  Review the first draft.\n---\nInstructions",
  );
  const { SkillRegistry } = await import("./skill-registry.js");
  const workspace = {
    id: "workspace",
    name: "Workspace",
    permission: "ask" as const,
    createdAt: 1,
    updatedAt: 1,
  };
  const registry = new SkillRegistry({
    getWorkspace: async () => workspace,
    listConfigured: async () => [],
    discover: () => discoverSkillCandidates(undefined, home),
  });
  const initial = (await registry.snapshot(workspace.id)).available[0];
  assert.ok(initial);
  await writeSkill(
    root,
    "review",
    "---\nname: review\ndescription: >\n  Review the second draft.\n---\nInstructions",
  );
  await assert.rejects(registry.resolveFresh(workspace.id, initial.invocationId), {
    code: "invalid_reference",
  });
  registry.invalidate();
  const updated = (await registry.snapshot(workspace.id)).available[0];
  assert.equal(updated?.description, "Review the second draft.");
  assert.notEqual(updated.invocationId, initial.invocationId);
  await writeSkill(root, "review", "---\nname: [broken\n---\nInstructions");
  await assert.rejects(registry.resolveFresh(workspace.id, updated.invocationId), {
    code: "invalid_reference",
  });
});

test("strict invocation booleans default to both and isolate malformed policies", async (t) => {
  const home = await temporaryDirectory(t, "aiden-skill-policy-");
  const root = path.join(home, ".agents", "skills");
  const cases = [
    ["legacy", "", true, true],
    ["user", "disable-model-invocation: true", false, true],
    ["model", "user-invocable: false", true, false],
    ["neither", "disable-model-invocation: true\nuser-invocable: false", false, false],
    ["both", "disable-model-invocation: false\nuser-invocable: true", true, true],
  ] as const;
  for (const [name, metadata] of cases) {
    await writeSkill(root, name, `---\nname: ${name}\n${metadata}\n---\nInstructions`);
  }
  for (const [i, metadata] of [
    'disable-model-invocation: "true"',
    'user-invocable: "false"',
    "user-invocable: null",
    "user-invocable: [false]",
    "user-invocable: false\nuser-invocable: true",
    "flag: &flag false\nuser-invocable: *flag",
  ].entries()) {
    await writeSkill(root, `invalid-${i}`, `---\n${metadata}\n---\nInstructions`);
  }
  const skills = await discoverSkillCandidates(undefined, home);
  assert.equal(skills.length, cases.length);
  for (const [name, , modelInvocable, userInvocable] of cases) {
    const skill = skills.find((candidate) => candidate.name === name)!;
    assert.equal(skill.modelInvocable, modelInvocable, name);
    assert.equal(skill.userInvocable, userInvocable, name);
  }
});

async function installPlugin(
  home: string,
  key: string,
  skills: Record<string, string>,
  options: {
    manifest?: Record<string, unknown>;
    scope?: string;
    projectPath?: string;
  } = {},
) {
  const root = path.join(home, "installed", key.replace(/@/g, "-"));
  for (const [name, content] of Object.entries(skills))
    await writeSkill(path.join(root, "skills"), name, content);
  if (options.manifest) {
    await fs.mkdir(path.join(root, ".claude-plugin"), { recursive: true });
    await fs.writeFile(
      path.join(root, ".claude-plugin", "plugin.json"),
      JSON.stringify(options.manifest),
    );
  }
  const inventory = path.join(home, ".claude", "plugins", "installed_plugins.json");
  await fs.mkdir(path.dirname(inventory), { recursive: true });
  const existing = await fs
    .readFile(inventory, "utf8")
    .then(JSON.parse)
    .catch(() => ({ plugins: {} }));
  existing.plugins[key] = [
    {
      scope: options.scope ?? "user",
      installPath: root,
      ...(options.projectPath ? { projectPath: options.projectPath } : {}),
    },
  ];
  await fs.writeFile(inventory, JSON.stringify(existing));
  return root;
}

async function enablePlugins(base: string, enabledPlugins: Record<string, unknown>, local = false) {
  const file = path.join(base, ".claude", local ? "settings.local.json" : "settings.json");
  await fs.mkdir(path.dirname(file), { recursive: true });
  await fs.writeFile(file, JSON.stringify({ enabledPlugins }));
}

test("enabled installed plugin skills reach the authoritative catalog with namespace and invocation policies", async (t) => {
  const home = await temporaryDirectory(t, "aiden-plugins-");
  const root = await installPlugin(
    home,
    "review@shop",
    {
      review:
        "---\nname: audit\ndescription: Review code.\ndisable-model-invocation: true\n---\nReview carefully.",
      hidden: "---\nuser-invocable: false\n---\nAutomatic only.",
      blank: '---\nname: " "\n---\nBlank identity.',
    },
    { manifest: { name: "engineering" } },
  );
  await installPlugin(home, "disabled@shop", { review: "Disabled instructions." });
  await installPlugin(home, "unconfigured@shop", { review: "Unconfigured instructions." });
  await enablePlugins(home, { "review@shop": true, "disabled@shop": false });
  const candidates = await discoverSkillCandidates(undefined, home);
  assert.deepEqual(
    candidates.map(({ name, source }) => [name, source]),
    [
      ["engineering:hidden", "global"],
      ["engineering:audit", "global"],
    ],
  );
  assert.equal(
    candidates.find((skill) => skill.name === "engineering:audit")?.instructions,
    "Review carefully.",
  );
  assert.equal(
    candidates.find((skill) => skill.name === "engineering:audit")?.modelInvocable,
    false,
  );
  assert.equal(
    candidates.find((skill) => skill.name === "engineering:hidden")?.userInvocable,
    false,
  );
  assert.equal(
    candidates.find((skill) => skill.name === "engineering:audit")?.path,
    await fs.realpath(path.join(root, "skills", "review", "SKILL.md")),
  );
  const { SkillRegistry } = await import("./skill-registry.js");
  const registry = new SkillRegistry({
    getWorkspace: async () => ({
      id: "w",
      name: "No folder",
      permission: "none",
      createdAt: 1,
      updatedAt: 1,
    }),
    listConfigured: async () => [],
    discover: async () => candidates,
  });
  assert.deepEqual(
    (await registry.snapshot("w")).catalog.map((skill) => skill.name),
    ["engineering:audit"],
  );
});

test("project plugin enablement and installed scope stay workspace-bound and require workspace access", async (t) => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-plugins-scope-"));
  const workspace = path.join(home, "project");
  const other = path.join(home, "other");
  t.after(() => fs.rm(home, { recursive: true, force: true }));
  await installPlugin(
    home,
    "project@shop",
    { review: "Project instructions." },
    { scope: "project", projectPath: workspace },
  );
  await installPlugin(home, "user@shop", { review: "User instructions." });
  await enablePlugins(home, { "project@shop": true, "user@shop": true });
  await enablePlugins(workspace, { "user@shop": false });
  assert.deepEqual(
    (await discoverSkillCandidates(workspace, home)).map((skill) => [skill.name, skill.source]),
    [["project:review", "workspace"]],
  );
  assert.deepEqual(
    (await discoverSkillCandidates(other, home)).map((skill) => skill.name),
    ["user:review"],
  );
  await enablePlugins(workspace, { "user@shop": true }, true);
  const candidates = await discoverSkillCandidates(workspace, home);
  assert.deepEqual(
    candidates.map((skill) => skill.source),
    ["workspace", "workspace"],
  );
  const { SkillRegistry } = await import("./skill-registry.js");
  const registry = new SkillRegistry({
    getWorkspace: async () => ({
      id: "w",
      name: "Project",
      folderPath: workspace,
      permission: "none",
      createdAt: 1,
      updatedAt: 1,
    }),
    listConfigured: async () => [],
    discover: async () => candidates,
  });
  const snapshot = await registry.snapshot("w");
  assert.equal(snapshot.available.length, 0);
  assert.equal(snapshot.catalog.length, 2);
  assert.ok(snapshot.catalog.every((skill) => !skill.available));
});

test("manifest collections and root skills use bounded plugin containment and preserve authored overrides", async (t) => {
  const home = await temporaryDirectory(t, "aiden-plugins-paths-");
  const root = await installPlugin(
    home,
    "tools@shop",
    { normal: "Normal body." },
    { manifest: { skills: ["./extra", "./linked", "../../outside", "/tmp", "./extra/SKILL.md"] } },
  );
  await fs.mkdir(path.join(root, "extra"));
  await fs.writeFile(path.join(root, "extra", "SKILL.md"), "---\nname: custom\n---\nCustom body.");
  await fs.writeFile(path.join(root, "SKILL.md"), "---\nname: root\n---\nRoot body.");
  // The standard collection holds `<name>/SKILL.md` skills; a SKILL.md at its top is not one.
  await fs.writeFile(
    path.join(root, "skills", "SKILL.md"),
    "---\nname: collection\n---\nCollection readme.",
  );
  const outside = path.join(home, "outside");
  await writeSkill(outside, "escaped", "Escaped body.");
  await fs.symlink(outside, path.join(root, "linked"));
  await enablePlugins(home, { "tools@shop": true });
  await writeSkill(
    path.join(home, ".aiden", "skills"),
    "override",
    "---\nname: tools:normal\n---\nUser override.",
  );
  const skills = await discoverSkills(undefined, home);
  assert.deepEqual(skills.map((skill) => skill.name).sort(), [
    "tools:custom",
    "tools:normal",
    "tools:root",
  ]);
  assert.equal(
    skills.find((skill) => skill.name === "tools:normal")?.instructions,
    "User override.",
  );
  const candidates = await discoverSkillCandidates(undefined, home);
  assert.equal(candidates.filter((skill) => skill.name === "tools:custom").length, 1);
  await writeSkill(root, "audit", "Root collection audit instructions.");
  assert.ok(
    !(await discoverSkillCandidates(undefined, home)).some((skill) => skill.name === "tools:audit"),
    "the implicit root fallback must remain direct-only",
  );
  for (const collection of [".", "./"]) {
    await fs.writeFile(
      path.join(root, ".claude-plugin", "plugin.json"),
      JSON.stringify({ skills: collection }),
    );
    const declared = await discoverSkillCandidates(undefined, home);
    assert.equal(
      declared.find((skill) => skill.name === "tools:audit")?.instructions,
      "Root collection audit instructions.",
    );
    assert.equal(declared.filter((skill) => skill.name === "tools:custom").length, 1);
    assert.ok(!declared.some((skill) => skill.name === "tools:escaped"));
  }
  // A manifest that names one SKILL.md gets that skill, not every skill nested beside it.
  await writeSkill(path.join(root, "extra"), "stray", "Undeclared nested body.");
  await fs.writeFile(
    path.join(root, ".claude-plugin", "plugin.json"),
    JSON.stringify({ skills: "./extra/SKILL.md" }),
  );
  const single = await discoverSkillCandidates(undefined, home);
  assert.equal(single.filter((skill) => skill.name === "tools:custom").length, 1);
  assert.ok(
    !single.some((skill) => skill.name === "tools:stray"),
    "a declared SKILL.md does not import its folder's nested skills",
  );
});

test("malformed plugin metadata and nonboolean enablement fail closed without hiding ordinary skills", async (t) => {
  const home = await temporaryDirectory(t, "aiden-plugins-invalid-");
  await writeSkill(path.join(home, ".claude", "skills"), "ordinary", "Ordinary body.");
  await installPlugin(home, "plugin@shop", { review: "Plugin body." });
  await enablePlugins(home, { "plugin@shop": ["^1.0.0"] });
  assert.deepEqual(
    (await discoverSkillCandidates(undefined, home)).map((skill) => skill.name),
    ["ordinary"],
  );
  await enablePlugins(home, { "plugin@shop": true });
  assert.deepEqual(
    (await discoverSkillCandidates(undefined, home)).map((skill) => skill.name).sort(),
    ["ordinary", "plugin:review"],
  );
  // "unsafe:" plus 75 characters is past the 80-character name limit, so the skill is left out.
  await installPlugin(home, "unsafe@shop", {
    review: `---\nname: ${"x".repeat(75)}\n---\nOverlong name.`,
  });
  await enablePlugins(home, { "plugin@shop": true, "unsafe@shop": true });
  assert.deepEqual(
    (await discoverSkillCandidates(undefined, home)).map((skill) => skill.name).sort(),
    ["ordinary", "plugin:review"],
  );
  await fs.writeFile(path.join(home, ".claude", "plugins", "installed_plugins.json"), "{");
  assert.deepEqual(
    (await discoverSkillCandidates(undefined, home)).map((skill) => skill.name),
    ["ordinary"],
  );
});

test("discoverSkillCandidatesWithCachedGlobals reuses global skills across worktrees while scanning each workspace fresh", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-skills-global-cache-"));
  t.after(async () => {
    invalidateSkillDiscoveryCache();
    await fs.rm(root, { recursive: true, force: true });
  });
  const home = path.join(root, "home");
  const ws1 = path.join(root, "ws1");
  const ws2 = path.join(root, "ws2");
  await writeSkill(path.join(home, ".claude", "skills"), "global-one", "Global instructions.");
  await writeSkill(path.join(ws1, ".claude", "skills"), "ws-one", "Workspace 1.");
  await writeSkill(path.join(ws2, ".claude", "skills"), "ws-two", "Workspace 2.");

  invalidateSkillDiscoveryCache();
  const first = await discoverSkillCandidatesWithCachedGlobals(ws1, home);
  assert.deepEqual(
    first.map((skill) => skill.name),
    ["ws-one", "global-one"],
  );

  // Add a second global skill without invalidating: ws2 still sees its own fresh
  // workspace skill while reusing the cached global scan.
  await writeSkill(path.join(home, ".claude", "skills"), "global-two", "Global 2.");
  const second = await discoverSkillCandidatesWithCachedGlobals(ws2, home);
  assert.deepEqual(
    second.map((skill) => skill.name),
    ["ws-two", "global-one"],
  );

  // Uncached discoverSkillCandidates still sees the new global skill immediately.
  const uncached = await discoverSkillCandidates(ws2, home);
  assert.deepEqual(uncached.map((skill) => skill.name).sort(), [
    "global-one",
    "global-two",
    "ws-two",
  ]);

  // After invalidation, cached-global discovery observes the new global skill.
  invalidateSkillDiscoveryCache();
  const refreshed = await discoverSkillCandidatesWithCachedGlobals(ws2, home);
  assert.deepEqual(refreshed.map((skill) => skill.name).sort(), [
    "global-one",
    "global-two",
    "ws-two",
  ]);
});

test("stat-stamped SKILL.md cache avoids re-reading unchanged files, tracks concurrent batches deterministically, and catches edits or symlinks", async (t) => {
  const root = await temporaryDirectory(t, "aiden-skills-stat-cache-");
  const home = path.join(root, "home");
  const skillsDir = path.join(home, ".agents", "skills");
  for (let i = 0; i < 12; i += 1) {
    const label = String(i).padStart(2, "0");
    await writeSkill(
      skillsDir,
      `skill-${label}`,
      `---\nname: skill-${label}\ndescription: Desc ${label}.\n---\nBody ${label}`,
    );
  }

  const first = await discoverSkillCandidates(undefined, home);
  assert.equal(first.length, 12);
  assert.deepEqual(
    first.map((skill) => skill.name),
    Array.from({ length: 12 }, (_, i) => `skill-${String(i).padStart(2, "0")}`),
  );

  // Unchanged second scan reuses parsed SKILL.md entries cleanly.
  const second = await discoverSkillCandidates(undefined, home);
  assert.deepEqual(second, first);

  // Same-size edit updates mtimeNs/ctimeNs and refreshes parsed instructions immediately.
  await writeSkill(
    skillsDir,
    "skill-03",
    `---\nname: skill-03\ndescription: Updated 3.\n---\nEdited 3`,
  );
  const third = await discoverSkillCandidates(undefined, home);
  assert.equal(third.find((skill) => skill.name === "skill-03")?.description, "Updated 3.");

  // Swapping a previously cached skill file for a symlink still fails closed and excludes it.
  const target = path.join(root, "outside.md");
  await fs.writeFile(target, `---\nname: escaped\ndescription: bad\n---\nSECRET`);
  await fs.unlink(path.join(skillsDir, "skill-05", "SKILL.md"));
  await fs.symlink(target, path.join(skillsDir, "skill-05", "SKILL.md"));
  const fourth = await discoverSkillCandidates(undefined, home);
  assert.equal(
    fourth.some((skill) => skill.name === "skill-05" || skill.name === "escaped"),
    false,
  );
});

test("claudePluginSkillRoots reads settings and enabled manifests concurrently with deterministic order and precedence", async (t) => {
  assert.equal(SKILL_DISCOVERY_OPEN_FILE_PERMITS, 64);
  const root = await temporaryDirectory(t, "aiden-plugin-roots-concurrent-");
  const home = path.join(root, "home");
  const workspace = path.join(root, "workspace");
  await fs.mkdir(home, { recursive: true });
  await fs.mkdir(workspace, { recursive: true });

  const globalEnabled: Record<string, boolean> = {};
  const workspaceEnabled: Record<string, boolean> = {};
  const localEnabled: Record<string, boolean> = {};
  const expectedNamespaces: string[] = [];

  for (let i = 0; i < 20; i += 1) {
    const label = String(i).padStart(2, "0");
    const key = `plug-${label}@market`;
    const isProject = i % 2 === 0;
    await installPlugin(
      home,
      key,
      { action: `Plugin ${label} instructions.` },
      {
        manifest: { name: `ns-${label}` },
        scope: isProject ? "project" : "user",
        ...(isProject ? { projectPath: workspace } : {}),
      },
    );
    globalEnabled[key] = true;
    if (i === 3) {
      // Disabled in workspace settings.json, never re-enabled.
      workspaceEnabled[key] = false;
    } else if (i === 5) {
      // Disabled in workspace settings.json, re-enabled in settings.local.json.
      workspaceEnabled[key] = false;
      localEnabled[key] = true;
      expectedNamespaces.push(`ns-${label}`);
    } else {
      expectedNamespaces.push(`ns-${label}`);
    }
  }
  await enablePlugins(home, globalEnabled);
  await enablePlugins(workspace, workspaceEnabled);
  await enablePlugins(workspace, localEnabled, true);

  await withSkillDiscoveryOpenFileSemaphoreForTest(8, async (getStats) => {
    const roots = await claudePluginSkillRoots(home, workspace);
    assert.deepEqual(
      roots.map((entry) => entry.namespace),
      expectedNamespaces,
    );
    assert.equal(roots.find((entry) => entry.namespace === "ns-05")?.scope, "workspace");
    assert.equal(roots.find((entry) => entry.namespace === "ns-01")?.scope, "global");
    assert.equal(roots.find((entry) => entry.namespace === "ns-00")?.scope, "workspace");
    const stats = getStats();
    assert.equal(stats.inFlight, 0);
    assert.ok(stats.acquisitions > 0);
    assert.ok(stats.peakInFlight <= 8);
  });
});

test("concurrent root scans enforce per-source budgets in priority order so higher-priority roots never lose budget", async (t) => {
  const root = await temporaryDirectory(t, "aiden-skills-priority-budget-");
  const home = path.join(root, "home");
  const workspace = path.join(root, "workspace");
  await fs.mkdir(home, { recursive: true });
  await fs.mkdir(workspace, { recursive: true });

  const highPriorityCount = 10;
  for (let i = 0; i < highPriorityCount; i += 1) {
    const label = String(i).padStart(2, "0");
    await writeSkill(
      path.join(workspace, ".aiden", "skills"),
      `aiden-${label}`,
      `---\nname: aiden-${label}\n---\nHigh priority ${label}`,
    );
  }

  // Flood lower-priority .agents root past the per-source candidate ceiling.
  const lowPriorityTotal = SKILL_DISCOVERY_LIMITS.candidatesPerSource + 10;
  const agentsRoot = path.join(workspace, ".agents", "skills");
  await fs.mkdir(agentsRoot, { recursive: true });
  for (let start = 0; start < lowPriorityTotal; start += 100) {
    await Promise.all(
      Array.from({ length: Math.min(100, lowPriorityTotal - start) }, async (_, offset) => {
        const index = start + offset;
        await writeSkill(
          agentsRoot,
          `agent-${String(index).padStart(4, "0")}`,
          `Low priority ${index}`,
        );
      }),
    );
  }

  await installPlugin(
    home,
    "extra@shop",
    { tool: "Plugin tool." },
    { scope: "project", projectPath: workspace },
  );
  await enablePlugins(home, { "extra@shop": true });
  await writeSkill(path.join(home, ".aiden", "skills"), "global-ok", "Global survivor.");

  invalidateSkillDiscoveryCache();
  const candidates = await discoverSkillCandidates(workspace, home);
  const workspaceCandidates = candidates.filter((skill) => skill.source === "workspace");
  const globalCandidates = candidates.filter((skill) => skill.source === "global");

  assert.equal(workspaceCandidates.length, SKILL_DISCOVERY_LIMITS.candidatesPerSource);
  assert.deepEqual(
    workspaceCandidates.slice(0, highPriorityCount).map((skill) => skill.name),
    Array.from({ length: highPriorityCount }, (_, i) => `aiden-${String(i).padStart(2, "0")}`),
  );
  assert.equal(
    workspaceCandidates.some((skill) => skill.name === "extra:tool"),
    false,
    "plugin root should be skipped once higher-priority roots exhaust the workspace budget",
  );
  assert.deepEqual(
    globalCandidates.map((skill) => skill.name),
    ["global-ok"],
  );
});

test("concurrent discoverSkillCandidates stress test stays within the shared open-file semaphore limit", async (t) => {
  const root = await temporaryDirectory(t, "aiden-skills-semaphore-stress-");
  const home = path.join(root, "home");
  const workspace = path.join(root, "workspace");
  await fs.mkdir(home, { recursive: true });
  await fs.mkdir(workspace, { recursive: true });

  for (let i = 0; i < 6; i += 1) {
    const label = String(i).padStart(2, "0");
    await writeSkill(
      path.join(workspace, ".aiden", "skills"),
      `ws-aiden-${label}`,
      `WS Aiden ${label}`,
    );
    await writeSkill(
      path.join(workspace, ".claude", "skills"),
      `ws-claude-${label}`,
      `WS Claude ${label}`,
    );
    await writeSkill(
      path.join(workspace, ".agents", "skills"),
      `ws-agents-${label}`,
      `WS Agents ${label}`,
    );
    await writeSkill(
      path.join(home, ".aiden", "skills"),
      `gl-aiden-${label}`,
      `Global Aiden ${label}`,
    );
  }
  const enabledPlugins: Record<string, boolean> = {};
  for (let i = 0; i < 8; i += 1) {
    const label = String(i).padStart(2, "0");
    const key = `stress-${label}@shop`;
    await installPlugin(
      home,
      key,
      {
        alpha: `Stress plugin ${label} alpha`,
        beta: `Stress plugin ${label} beta`,
      },
      { manifest: { name: `stress-${label}` } },
    );
    enabledPlugins[key] = true;
  }
  await enablePlugins(home, enabledPlugins);

  const permitLimit = 8;
  invalidateSkillDiscoveryCache();
  await withSkillDiscoveryOpenFileSemaphoreForTest(permitLimit, async (getStats) => {
    const runs = await Promise.all(
      Array.from({ length: 12 }, () => discoverSkillCandidates(workspace, home)),
    );
    const stats = getStats();
    assert.equal(stats.inFlight, 0);
    assert.ok(stats.acquisitions > permitLimit);
    assert.ok(
      stats.peakInFlight <= permitLimit,
      `peakInFlight ${stats.peakInFlight} exceeded limit ${permitLimit}`,
    );
    assert.ok(stats.peakInFlight > 1, "expected concurrent descriptor opens under load");

    const baseline = runs[0]!.map((skill) => skill.id);
    assert.equal(baseline.length, 6 * 4 + 8 * 2);
    for (const run of runs) {
      assert.deepEqual(
        run.map((skill) => skill.id),
        baseline,
      );
    }
  });
});

test("tight semaphore permits never deadlock across concurrent root handles, opendir streams, plugins, and SKILL.md reads", async (t) => {
  const root = await temporaryDirectory(t, "aiden-skills-semaphore-deadlock-");
  const home = path.join(root, "home");
  const workspace = path.join(root, "workspace");
  await fs.mkdir(home, { recursive: true });
  await fs.mkdir(workspace, { recursive: true });

  await writeSkill(
    path.join(workspace, ".aiden", "skills", "nested", "deep"),
    "ws-deep",
    "Workspace deep skill.",
  );
  await writeSkill(path.join(workspace, ".claude", "skills"), "ws-claude", "Workspace claude.");
  await writeSkill(path.join(workspace, ".agents", "skills"), "ws-agents", "Workspace agents.");
  await writeSkill(
    path.join(home, ".aiden", "skills", "nested"),
    "gl-nested",
    "Global nested skill.",
  );
  await writeSkill(path.join(home, ".claude", "skills"), "gl-claude", "Global claude.");
  await installPlugin(
    home,
    "tight@shop",
    { one: "Plugin one.", two: "Plugin two." },
    { manifest: { name: "tight" } },
  );
  await enablePlugins(home, { "tight@shop": true });
  await enablePlugins(workspace, { "tight@shop": true }, true);

  for (const permits of [1, 2]) {
    invalidateSkillDiscoveryCache();
    await withSkillDiscoveryOpenFileSemaphoreForTest(permits, async (getStats) => {
      const results = await Promise.all(
        Array.from({ length: 6 }, () => discoverSkillCandidates(workspace, home)),
      );
      const stats = getStats();
      assert.equal(stats.inFlight, 0, `permits=${permits} leaked a permit`);
      assert.ok(
        stats.peakInFlight <= permits,
        `permits=${permits} observed peakInFlight=${stats.peakInFlight}`,
      );
      assert.ok(stats.acquisitions > 0);
      for (const candidates of results) {
        assert.deepEqual(
          candidates.map((skill) => [skill.name, skill.source]),
          [
            ["ws-deep", "workspace"],
            ["ws-claude", "workspace"],
            ["ws-agents", "workspace"],
            ["tight:one", "workspace"],
            ["tight:two", "workspace"],
            ["gl-nested", "global"],
            ["gl-claude", "global"],
          ],
        );
      }
    });
  }
});
