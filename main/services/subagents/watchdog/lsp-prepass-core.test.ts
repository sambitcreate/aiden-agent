import assert from "node:assert/strict";
import test from "node:test";
import {
  SUBAGENT_LSP_PREPASS_FEATURE_FLAG,
  SUBAGENT_V2_FEATURE_FLAG,
  SUBAGENTS_FEATURE_FLAG,
  subagentLspPrepassEnabled,
} from "../feature-flag.js";
import {
  canonicalLspRelativePath,
  formatSubagentLspFindingLine,
  lspLanguageIdForPath,
  MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS,
  MAX_LSP_DIAGNOSTICS_PER_FILE,
  MAX_LSP_DIAGNOSTICS_TOTAL,
  mapLspDiagnosticSeverity,
  normalizeLspDiagnostic,
  sanitizeLspDiagnosticText,
  SubagentDiagnosticLedger,
  type RawLspDiagnostic,
} from "./lsp-prepass-core.js";

test("subagentLspPrepassEnabled defaults on under V2 and honors rollback switches", () => {
  assert.equal(subagentLspPrepassEnabled({}), true);
  assert.equal(subagentLspPrepassEnabled({ [SUBAGENT_LSP_PREPASS_FEATURE_FLAG]: "1" }), true);
  assert.equal(subagentLspPrepassEnabled({ [SUBAGENT_LSP_PREPASS_FEATURE_FLAG]: "0" }), false);
  assert.equal(subagentLspPrepassEnabled({ [SUBAGENT_V2_FEATURE_FLAG]: "0" }), false);
  assert.equal(subagentLspPrepassEnabled({ [SUBAGENTS_FEATURE_FLAG]: "0" }), false);
});

test("canonicalLspRelativePath allows supported extensions and blocks escapes/forbidden dirs", () => {
  assert.equal(canonicalLspRelativePath("src/app.ts"), "src/app.ts");
  assert.equal(canonicalLspRelativePath("./src\\ui\\App.tsx"), "src/ui/App.tsx");
  assert.equal(canonicalLspRelativePath("lib/util.js"), "lib/util.js");
  assert.equal(canonicalLspRelativePath("lib/view.jsx"), "lib/view.jsx");
  assert.equal(canonicalLspRelativePath("esm/mod.mts"), "esm/mod.mts");
  assert.equal(canonicalLspRelativePath("cjs/mod.cts"), "cjs/mod.cts");

  assert.equal(lspLanguageIdForPath("src/app.ts"), "typescript");
  assert.equal(lspLanguageIdForPath("src/app.tsx"), "typescriptreact");
  assert.equal(lspLanguageIdForPath("src/app.js"), "javascript");
  assert.equal(lspLanguageIdForPath("src/app.jsx"), "javascriptreact");

  // Forbidden paths & extensions
  assert.equal(canonicalLspRelativePath(""), undefined);
  assert.equal(canonicalLspRelativePath("/abs/path.ts"), undefined);
  assert.equal(canonicalLspRelativePath("C:\\repo\\file.ts"), undefined);
  assert.equal(canonicalLspRelativePath("../escape.ts"), undefined);
  assert.equal(canonicalLspRelativePath("src/../../escape.ts"), undefined);
  assert.equal(canonicalLspRelativePath("src/bad\0.ts"), undefined);
  assert.equal(canonicalLspRelativePath("src/bidi\u202e.ts"), undefined);
  assert.equal(canonicalLspRelativePath(".git/hooks/check.ts"), undefined);
  assert.equal(canonicalLspRelativePath(".aiden/state.ts"), undefined);
  assert.equal(canonicalLspRelativePath("node_modules/pkg/index.ts"), undefined);
  assert.equal(canonicalLspRelativePath("packages/a/node_modules/pkg/index.ts"), undefined);
  assert.equal(canonicalLspRelativePath("README.md"), undefined);
  assert.equal(canonicalLspRelativePath("notes.txt"), undefined);
  assert.equal(canonicalLspRelativePath("package.json"), undefined);
});

test("SubagentDiagnosticLedger maps severities, deduplicates, diffs baseline, and prioritizes blockers", () => {
  assert.equal(mapLspDiagnosticSeverity(1), "blocker");
  assert.equal(mapLspDiagnosticSeverity(2), "concern");
  assert.equal(mapLspDiagnosticSeverity(3), undefined);
  assert.equal(mapLspDiagnosticSeverity(4), undefined);
  assert.equal(mapLspDiagnosticSeverity("error"), undefined);

  const ledger = new SubagentDiagnosticLedger();
  const preExisting: RawLspDiagnostic = {
    range: { start: { line: 4, character: 2 } },
    severity: 1,
    code: 2322,
    source: "ts",
    message: "Type 'string' is not assignable to type 'number'.",
  };
  ledger.recordBaseline("src/a.ts", [preExisting]);
  assert.equal(ledger.baselineSize, 1);

  const newBlocker: RawLspDiagnostic = {
    range: { start: { line: 9, character: 6 } },
    severity: 1,
    code: 2304,
    source: "ts",
    message: "Cannot find name 'missingSymbol'.",
  };
  const newConcern: RawLspDiagnostic = {
    range: { start: { line: 12, character: 0 } },
    severity: 2,
    code: 6133,
    source: "ts",
    message: "'unusedVar' is declared but its value is never read.",
  };
  const ignoredInfo: RawLspDiagnostic = {
    range: { start: { line: 1, character: 0 } },
    severity: 3,
    message: "Informational hint",
  };

  // Record duplicate notifications; baseline error must be excluded and new errors deduplicated.
  ledger.recordPostEdit("src/a.ts", [preExisting, newBlocker, newBlocker, newConcern, ignoredInfo]);
  ledger.recordPostEdit("src/a.ts", [newBlocker, newConcern]);

  assert.equal(ledger.getFindings().length, 2);
  assert.equal(ledger.getBlockers().length, 1);
  assert.equal(ledger.getConcerns().length, 1);
  assert.equal(ledger.getBlockers()[0]!.line, 10);
  assert.equal(ledger.getBlockers()[0]!.column, 7);
  assert.equal(ledger.getBlockers()[0]!.code, "2304");
  assert.equal(ledger.getBlockers()[0]!.source, "ts");
  assert.equal(
    ledger.getBlockerLines()[0],
    "src/a.ts:10:7 [ts 2304] Cannot find name 'missingSymbol'.",
  );
});

test("SubagentDiagnosticLedger enforces per-file (25) and total (100) caps while prioritizing blockers over concerns", () => {
  const ledger = new SubagentDiagnosticLedger();

  // Feed 30 warnings + 3 errors in one file: errors must win under the 25-per-file cap.
  const fileDiagnostics: RawLspDiagnostic[] = [];
  for (let i = 0; i < 30; i += 1) {
    fileDiagnostics.push({
      range: { start: { line: i, character: 0 } },
      severity: 2,
      code: `W${i}`,
      source: "ts",
      message: `Warning ${i}`,
    });
  }
  for (let i = 0; i < 3; i += 1) {
    fileDiagnostics.push({
      range: { start: { line: 100 + i, character: 0 } },
      severity: 1,
      code: `E${i}`,
      source: "ts",
      message: `Error ${i}`,
    });
  }

  ledger.recordPostEdit("src/heavy.ts", fileDiagnostics);
  assert.equal(ledger.getFindings().length, MAX_LSP_DIAGNOSTICS_PER_FILE);
  assert.equal(ledger.getBlockers().length, 3);
  assert.equal(ledger.getConcerns().length, MAX_LSP_DIAGNOSTICS_PER_FILE - 3);

  // Fill across 6 more files (25 each = 150) to verify total cap of 100.
  for (let fileIndex = 0; fileIndex < 6; fileIndex += 1) {
    const batch: RawLspDiagnostic[] = [];
    for (let i = 0; i < 25; i += 1) {
      batch.push({
        range: { start: { line: i, character: 0 } },
        severity: 1,
        code: `E${fileIndex}_${i}`,
        source: "ts",
        message: `Blocker ${fileIndex}-${i}`,
      });
    }
    ledger.recordPostEdit(`src/file-${fileIndex}.ts`, batch);
  }
  assert.equal(ledger.getFindings().length, MAX_LSP_DIAGNOSTICS_TOTAL);
});

test("sanitizeLspDiagnosticText redacts credentials, absolute host paths, control/bidi chars, and bounds length to 240", () => {
  const raw =
    "Error in /Users/alice/secret-repo/src/auth.ts\n" +
    "Bearer sk-ant-12345678901234567890123456\u202e\u0000 " +
    "password=super-secret-value " +
    "x".repeat(400);

  const sanitized = sanitizeLspDiagnosticText(raw);
  assert.ok(sanitized.length <= MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS);
  assert.doesNotMatch(sanitized, /\/Users\/alice/u);
  assert.doesNotMatch(sanitized, /sk-ant-123456/u);
  assert.doesNotMatch(sanitized, /super-secret-value/u);
  assert.equal(sanitized.includes("\0"), false);
  assert.doesNotMatch(sanitized, /[\u202e\r\n]/u);

  const finding = normalizeLspDiagnostic("src/auth.ts", {
    range: { start: { line: 2, character: 4 } },
    severity: 1,
    code: "TS2322",
    source: "ts",
    message:
      "Mismatch at file:///Users/alice/repo/src/auth.ts with token=ghp_123456789012345678901234567890123456",
  });
  assert.ok(finding);
  assert.equal(finding.relativePath, "src/auth.ts");
  assert.doesNotMatch(finding.message, /\/Users\/alice/u);
  assert.doesNotMatch(finding.message, /ghp_123456/u);

  const line = formatSubagentLspFindingLine(finding);
  assert.ok(line.startsWith("src/auth.ts:3:5 [ts TS2322] "));
  assert.ok(line.length <= MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS);
  assert.doesNotMatch(line, /\/Users\/alice/u);
  assert.doesNotMatch(line, /ghp_123456/u);
});

test("canonicalLspRelativePath rejects mixed-case forbidden segments and ledger evicts concerns for later blockers (B3 polish)", () => {
  assert.equal(canonicalLspRelativePath(".GIT/hooks/pre-commit.ts"), undefined);
  assert.equal(canonicalLspRelativePath("src/.Aiden/agents/helper.ts"), undefined);
  assert.equal(canonicalLspRelativePath("Node_Modules/pkg/index.ts"), undefined);

  const ledger = new SubagentDiagnosticLedger({ maxPerFile: 5, maxTotal: 3 });
  ledger.recordPostEdit("src/a.ts", [
    { range: { start: { line: 0, character: 0 } }, severity: 2, message: "Warning 1" },
    { range: { start: { line: 1, character: 0 } }, severity: 2, message: "Warning 2" },
    { range: { start: { line: 2, character: 0 } }, severity: 2, message: "Warning 3" },
  ]);
  assert.equal(ledger.getFindings().length, 3);
  assert.equal(ledger.getBlockers().length, 0);

  // Later file introduces 2 blockers -> evicts 2 concerns while staying within maxTotal = 3.
  ledger.recordPostEdit("src/b.ts", [
    { range: { start: { line: 4, character: 0 } }, severity: 1, message: "Type error A" },
    { range: { start: { line: 5, character: 0 } }, severity: 1, message: "Type error B" },
  ]);
  assert.equal(ledger.getFindings().length, 3);
  assert.equal(ledger.getBlockers().length, 2);
  assert.equal(ledger.getConcerns().length, 1);
  assert.ok(ledger.getBlockerLines().every((line) => line.startsWith("src/b.ts:")));
});
