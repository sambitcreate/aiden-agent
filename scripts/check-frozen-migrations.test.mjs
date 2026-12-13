import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { sha256File, verifyFrozenMigrations } from "./check-frozen-migrations.mjs";

test("verifyFrozenMigrations passes for the real repository manifest", () => {
  const result = verifyFrozenMigrations();
  assert.equal(result.ok, true, result.errors.join("\n"));
  assert.ok(result.checked >= 1);
});

test("verifyFrozenMigrations fails when a released migration file is modified", () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "aiden-frozen-mig-"));
  try {
    const migDir = path.join(dir, "migrations");
    mkdirSync(migDir, { recursive: true });
    const migFile = path.join(migDir, "0001_initial.ts");
    writeFileSync(migFile, "export const v = 1;\n");
    const manifestPath = path.join(dir, "frozen-migrations.json");
    writeFileSync(
      manifestPath,
      JSON.stringify({
        version: 1,
        migrations: [
          {
            store: "schedule-runs",
            version: 1,
            path: "migrations/0001_initial.ts",
            sha256: sha256File(migFile),
          },
        ],
      }),
    );

    assert.equal(verifyFrozenMigrations({ repoRoot: dir, manifestPath }).ok, true);

    // Mutate the released migration file in place.
    writeFileSync(migFile, "export const v = 1; // tampered\n");
    const tampered = verifyFrozenMigrations({ repoRoot: dir, manifestPath });
    assert.equal(tampered.ok, false);
    assert.match(tampered.errors[0] ?? "", /modified/u);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("verifyFrozenMigrations fails when a released migration file is deleted", () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "aiden-frozen-mig-del-"));
  try {
    const manifestPath = path.join(dir, "frozen-migrations.json");
    writeFileSync(
      manifestPath,
      JSON.stringify({
        version: 1,
        migrations: [
          {
            store: "schedule-runs",
            version: 1,
            path: "migrations/0001_initial.ts",
            sha256: "a".repeat(64),
          },
        ],
      }),
    );
    const result = verifyFrozenMigrations({ repoRoot: dir, manifestPath });
    assert.equal(result.ok, false);
    assert.match(result.errors[0] ?? "", /deleted or moved/u);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
