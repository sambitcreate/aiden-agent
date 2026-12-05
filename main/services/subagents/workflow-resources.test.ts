import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import * as path from "node:path";
import { isProtectedAgentConfigPath } from "../protected-agent-config-paths.js";
import {
  BUILTIN_WORKFLOW_RESOURCE_NAMES,
  getBuiltinWorkflowResource,
  listWorkflowResources,
  readContainedProjectWorkflowFile,
  registerProtectedWorkflowTrustRoot,
  resolveWorkflowResource,
  WORKFLOW_RESOURCES_TRUST_FILENAME,
  WorkflowResourceTrustStore,
} from "./workflow-resources.js";
import { MAX_WORKFLOW_SCRIPT_BYTES } from "./workflow-script-ast.js";

function withTempWorkspace(fn: (dir: string, profileDir: string) => Promise<void> | void) {
  const root = mkdtempSync(path.join(tmpdir(), "aiden-wf-res-"));
  const workspace = path.join(root, "workspace");
  const profile = path.join(root, "profile");
  mkdirSync(workspace, { recursive: true });
  mkdirSync(profile, { recursive: true });
  return Promise.resolve()
    .then(() => fn(workspace, profile))
    .finally(() => {
      rmSync(root, { recursive: true, force: true });
    });
}

test("built-in named resources (parallel, review-loop, verify-and-fix) are signed, AST-valid, and enforce hostPolicy", async () => {
  assert.deepEqual(
    [...BUILTIN_WORKFLOW_RESOURCE_NAMES],
    ["parallel", "review-loop", "verify-and-fix"],
  );
    const parallel = getBuiltinWorkflowResource("parallel");
    assert.ok(parallel);
    assert.equal(parallel.hostPolicy.allowed, false);
    assert.match(parallel.digest, /^[a-f0-9]{64}$/u);

    const reviewLoop = getBuiltinWorkflowResource("review-loop");
    assert.ok(reviewLoop);
    assert.equal(reviewLoop.hostPolicy.allowed, false);

    const verifyAndFix = getBuiltinWorkflowResource("verify-and-fix");
    assert.ok(verifyAndFix);
    assert.equal(verifyAndFix.hostPolicy.allowed, true);
    assert.equal(verifyAndFix.hostPolicy.maxHostCalls, 6);

    // Built-ins always take precedence over any workspace file sharing their name.
    await withTempWorkspace(async (workspace) => {
      const wfDir = path.join(workspace, ".aiden", "workflows");
      mkdirSync(wfDir, { recursive: true });
      writeFileSync(path.join(wfDir, "parallel.mjs"), 'return "hijacked";\n', "utf8");
      const resolved = await resolveWorkflowResource({
        name: "parallel",
        workspaceRoot: workspace,
      });
      assert.equal(resolved.source, "builtin");
      assert.equal(resolved.digest, parallel.digest);
      assert.equal(resolved.astSummary.usesHostCall, false);
      const resolvedVerify = await resolveWorkflowResource({
        name: "verify-and-fix",
        workspaceRoot: workspace,
      });
      assert.equal(resolvedVerify.astSummary.usesHostCall, true);
    });
});

test("project .aiden/workflows/*.mjs refuses symlinks, oversized files, and defaults hostPolicy to deny until SHA-256 approved", async () => {
  await withTempWorkspace(async (workspace, profile) => {
    const wfDir = path.join(workspace, ".aiden", "workflows");
    mkdirSync(wfDir, { recursive: true });

    // 1. Safe project workflow without host policy -> loads with hostPolicy.allowed === false.
    const safePath = path.join(wfDir, "triage.mjs");
    writeFileSync(
      safePath,
      'const r = await runs.run("scan", { role: "scout", task: "Scan" }); return r;\n',
      "utf8",
    );
    const trustStore = new WorkflowResourceTrustStore(() => profile);
    const safeResolved = await resolveWorkflowResource({
      name: "triage",
      workspaceRoot: workspace,
      trustStore,
    });
    assert.equal(safeResolved.source, "project");
    assert.equal(safeResolved.hostPolicy.allowed, false);
    assert.equal(safeResolved.declaresHostPolicy, false);

    // 2. Project workflow requesting runs.host -> denied until exact digest approval, re-denied on TOCTOU edit.
    const hostWfPath = path.join(wfDir, "ci-fix.mjs");
    const v1Source = [
      "// @aiden-host-policy: allow",
      'const h = await runs.host("check", { command: "npm test" });',
      "return h;",
      "",
    ].join("\n");
    writeFileSync(hostWfPath, v1Source, "utf8");

    const beforeApproval = await resolveWorkflowResource({
      name: "ci-fix",
      workspaceRoot: workspace,
      trustStore,
    });
    assert.equal(beforeApproval.source, "project");
    assert.equal(beforeApproval.declaresHostPolicy, true);
    assert.equal(beforeApproval.hostPolicy.allowed, false);
    assert.equal(beforeApproval.trustVerdict, "waiting-for-approval");

    // Approve exact SHA-256 digest in 0o600 WorkflowResourceTrustStore.
    const canonicalRoot = realpathSync(workspace);
    await trustStore.approve({
      canonicalWorkspaceRoot: canonicalRoot,
      relativePath: ".aiden/workflows/ci-fix.mjs",
      digest: beforeApproval.digest,
      label: "ci-fix",
    });
    const trustFilePath = path.join(profile, WORKFLOW_RESOURCES_TRUST_FILENAME);
    assert.equal(statSync(trustFilePath).mode & 0o777, 0o600);

    const afterApproval = await resolveWorkflowResource({
      name: "ci-fix",
      workspaceRoot: workspace,
      trustStore,
    });
    assert.equal(afterApproval.source, "project");
    assert.equal(afterApproval.hostPolicy.allowed, true);
    assert.equal(afterApproval.trustVerdict, "approved");

    // Modify file on disk -> TOCTOU digest mismatch flips verdict to "changed" and disables hostPolicy!
    writeFileSync(hostWfPath, `${v1Source}// mutated\n`, "utf8");
    const afterTamper = await resolveWorkflowResource({
      name: "ci-fix",
      workspaceRoot: workspace,
      trustStore,
    });
    assert.equal(afterTamper.source, "project");
    assert.equal(afterTamper.hostPolicy.allowed, false);
    assert.equal(afterTamper.trustVerdict, "changed");

    // Revoking clears approval cleanly.
    await trustStore.revoke(canonicalRoot, ".aiden/workflows/ci-fix.mjs");
    const afterRevoke = await resolveWorkflowResource({
      name: "ci-fix",
      workspaceRoot: workspace,
      trustStore,
    });
    assert.equal(afterRevoke.source, "project");
    assert.equal(afterRevoke.trustVerdict, "waiting-for-approval");

    // 3. Symlink file inside .aiden/workflows/ is rejected via O_NOFOLLOW.
    const outsideFile = path.join(profile, "outside.mjs");
    writeFileSync(outsideFile, "return 1;\n", "utf8");
    symlinkSync(outsideFile, path.join(wfDir, "escaped.mjs"));
    await assert.rejects(
      () => readContainedProjectWorkflowFile(workspace, "escaped"),
      /symlink|containment|not found|ELOOP/i,
    );

    // 4. Oversized file (> 64 KiB) is rejected before parsing.
    writeFileSync(
      path.join(wfDir, "oversized.mjs"),
      `return "${"z".repeat(MAX_WORKFLOW_SCRIPT_BYTES + 16)}";\n`,
      "utf8",
    );
    await assert.rejects(
      () => readContainedProjectWorkflowFile(workspace, "oversized"),
      /exceeds the .*byte limit/i,
    );

    // 5. listWorkflowResources lists built-ins + valid project files, ignoring symlinks/invalid files.
    const inventory = await listWorkflowResources({
      workspaceRoot: workspace,
      trustStore,
    });
    const names = inventory.map((entry) => entry.name);
    assert.ok(names.includes("parallel"));
    assert.ok(names.includes("review-loop"));
    assert.ok(names.includes("verify-and-fix"));
    assert.ok(names.includes("triage"));
    assert.ok(names.includes("ci-fix"));
    assert.ok(!names.includes("escaped"));
    assert.ok(!names.includes("oversized"));
  });
});

test(".aiden/workflows/ and profile workflow-resources-trust.json are protected agent config paths", async () => {
  await withTempWorkspace(async (workspace, profile) => {
    const trustPath = registerProtectedWorkflowTrustRoot(profile);
    assert.equal(isProtectedAgentConfigPath(path.join(workspace, ".aiden", "workflows", "x.mjs")), true);
    assert.equal(isProtectedAgentConfigPath(path.join(workspace, ".aiden", "workflows")), true);
    assert.equal(isProtectedAgentConfigPath(trustPath), true);
    assert.equal(isProtectedAgentConfigPath(path.join(workspace, "src", "workflows", "x.mjs")), false);
  });
});

test("reused long-lived WorkflowResourceTrustStore reloads on every resolveWorkflowResource so external revocation takes effect immediately (#253-2)", async () => {
  await withTempWorkspace(async (workspace, profile) => {
    const wfDir = path.join(workspace, ".aiden", "workflows");
    mkdirSync(wfDir, { recursive: true });
    writeFileSync(
      path.join(wfDir, "daemon-check.mjs"),
      '// @aiden-host-policy: allow\nreturn await runs.host("c", { command: "npm test" });\n',
      "utf8",
    );
    const canonicalRoot = realpathSync(workspace);
    const writerStore = new WorkflowResourceTrustStore(() => profile);
    const longLivedDaemonStore = new WorkflowResourceTrustStore(() => profile);

    const initial = await resolveWorkflowResource({
      name: "daemon-check",
      workspaceRoot: workspace,
      trustStore: longLivedDaemonStore,
    });
    assert.equal(initial.hostPolicy.allowed, false);

    // Approve externally via a separate store instance.
    await writerStore.approve({
      canonicalWorkspaceRoot: canonicalRoot,
      relativePath: ".aiden/workflows/daemon-check.mjs",
      digest: initial.digest,
      label: "daemon-check",
    });

    // Long-lived daemon store immediately observes the approval on disk.
    const approved = await resolveWorkflowResource({
      name: "daemon-check",
      workspaceRoot: workspace,
      trustStore: longLivedDaemonStore,
    });
    assert.equal(approved.source, "project");
    assert.equal(approved.trustVerdict, "approved");
    assert.equal(approved.hostPolicy.allowed, true);

    // Externally revoke on disk via writerStore -> reused longLivedDaemonStore MUST immediately deny!
    await writerStore.revoke(canonicalRoot, ".aiden/workflows/daemon-check.mjs");
    const afterExternalRevoke = await resolveWorkflowResource({
      name: "daemon-check",
      workspaceRoot: workspace,
      trustStore: longLivedDaemonStore,
    });
    assert.equal(afterExternalRevoke.source, "project");
    assert.equal(afterExternalRevoke.trustVerdict, "waiting-for-approval");
    assert.equal(afterExternalRevoke.hostPolicy.allowed, false);
  });
});
