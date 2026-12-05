// The page-file ledger (design mode v2 Phase 3c, S97): undo and redo of the
// person's Duplicate page as variant and Move page file to Trash, read from
// committed saves, with every file dependency faked. 5c's Adopt records
// (S248, S334, S340) run below on a real temporary workspace, with the real
// confined reads and writes and a fake Trash that moves files to a scratch
// folder.

import assert from "node:assert/strict";
import {
  lstat,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  realpath,
  rename,
  rm,
  rmdir,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test, { type TestContext } from "node:test";
import {
  appRouteKey,
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../../../renderer/shared/design-canvas/schema.js";
import {
  PAGE_LEDGER_LIMIT,
  PageFileLedger,
  lockAllWith,
  pageDigest,
  recordFiles,
  type PageAdoptRecord,
  type PageCopyRecord,
  type PageFileOutcome,
  type PageLedgerDeps,
  type PageTrashRecord,
} from "./app-page-ledger.js";
import {
  checkAbsent,
  confinedTarget,
  readRegularFileBytes,
  rewriteConfinedFile,
  writeConfinedFile,
} from "./app-server/app-page-files.js";

const ROOT = "/work";

/** A fake workspace: a map of absolute path to bytes, a Trash, and a log of what ran inside which lock. */
function harness(options: { canAct?: () => boolean; trashGate?: () => Promise<void> } = {}) {
  const files = new Map<string, Buffer>();
  const trashed: string[] = [];
  const written: string[] = [];
  const outcomes: PageFileOutcome[] = [];
  const log: string[] = [];
  const lock = async <T>(absolute: string, task: () => Promise<T>): Promise<T> => {
    log.push(`lock ${absolute}`);
    try {
      return await task();
    } finally {
      log.push(`unlock ${absolute}`);
    }
  };
  const deps: PageLedgerDeps = {
    lock,
    lockAll: (absolutes, task) => lockAllWith(lock, absolutes, task),
    // Copy and trash records never rewrite, check absence or read single-link.
    rewrite: async () => ({ ok: false, reason: "unavailable" }),
    checkAbsent: async () => "io",
    readSingle: async () => ({ ok: false, reason: "io" }),
    canAct: async () => options.canAct?.() ?? true,
    target: async (root, file) => ({ ok: true, absolute: path.resolve(root, file) }),
    read: async (absolute) => {
      const bytes = files.get(absolute);
      return bytes ? { ok: true, bytes, mode: 0o644 } : { ok: false, reason: "missing" };
    },
    trash: async (absolute) => {
      await options.trashGate?.();
      log.push(`trash ${absolute}`);
      files.delete(absolute);
      trashed.push(absolute);
    },
    write: async (root, file, bytes) => {
      const absolute = path.resolve(root, file);
      log.push(`write ${absolute}`);
      if (files.has(absolute)) return { ok: false, reason: "exists" };
      files.set(absolute, bytes);
      written.push(absolute);
      return { ok: true, absolute };
    },
    removeEmptyFolder: async () => undefined,
    notify: (outcome) => outcomes.push(outcome),
  };
  return { ledger: new PageFileLedger(deps), files, trashed, written, outcomes, log };
}

const bytes = (text: string) => Buffer.from(text, "utf8");

function copyRecord(overrides: Partial<PageCopyRecord> = {}): PageCopyRecord {
  const data = bytes("export default function Pricing() {}\n");
  return {
    kind: "copy",
    chatId: "chat-1",
    workspaceId: "ws-1",
    workspaceRoot: ROOT,
    appRoot: ".",
    route: "/pricing-v2",
    file: "src/routes/pricing-v2.tsx",
    bytes: data,
    mode: 0o644,
    digest: pageDigest(data),
    frameId: "copy-frame",
    state: "present",
    revision: 1,
    ...overrides,
  };
}

function trashRecord(overrides: Partial<PageTrashRecord> = {}): PageTrashRecord {
  const data = bytes("export default function About() {}\n");
  return {
    kind: "trash",
    chatId: "chat-1",
    workspaceId: "ws-1",
    workspaceRoot: ROOT,
    appRoot: ".",
    route: "/about",
    file: "src/routes/about.tsx",
    bytes: data,
    mode: 0o644,
    digest: pageDigest(data),
    frameIds: ["about-1", "about-2"],
    state: "trashed",
    revision: 1,
    ...overrides,
  };
}

/** Each save is a newer revision than the last, and than every record's (1). */
let nextRevision = 10;
function docWith(...ids: string[]): DesignCanvas {
  return docAt(nextRevision++, ...ids);
}

function docAt(revision: number, ...ids: string[]): DesignCanvas {
  const frames: DesignFrame[] = ids.map((id) => ({
    id,
    kind: "note",
    title: id,
    text: id,
    x: 0,
    y: 0,
    w: 10,
    h: 10,
    pageId: "page-1",
    createdBy: "person",
  }));
  return { ...emptyDesignCanvas(), revision, frames };
}

const COPY_FILE = path.resolve(ROOT, "src/routes/pricing-v2.tsx");
const TRASH_FILE = path.resolve(ROOT, "src/routes/about.tsx");
const COPY_KEY = appRouteKey(".", "/pricing-v2");

test("undo of a copy moves the unchanged copy to the Trash, and its redo writes it again", async () => {
  const { ledger, files, trashed, written, outcomes } = harness();
  const record = copyRecord();
  files.set(COPY_FILE, record.bytes);
  ledger.record(record);
  await ledger.reconcile("ws-1", "chat-1", docWith(), [COPY_KEY]);
  assert.deepEqual(trashed, [COPY_FILE]);
  assert.deepEqual(outcomes, [
    { chatId: "chat-1", file: "src/routes/pricing-v2.tsx", done: "trash" },
  ]);
  assert.equal(ledger.list("ws-1")[0]?.state, "trashed");

  await ledger.reconcile("ws-1", "chat-1", docWith("copy-frame"), []);
  assert.deepEqual(written, [COPY_FILE]);
  assert.deepEqual(files.get(COPY_FILE), record.bytes);
  assert.equal(ledger.list("ws-1")[0]?.state, "present");
});

test("undo of a changed copy keeps the file and forgets the record", async () => {
  const { ledger, files, trashed, written, outcomes } = harness();
  ledger.record(copyRecord());
  files.set(COPY_FILE, bytes("edited since"));
  await ledger.reconcile("ws-1", "chat-1", docWith(), [COPY_KEY]);
  assert.deepEqual(trashed, []);
  assert.deepEqual(outcomes, [
    { chatId: "chat-1", file: "src/routes/pricing-v2.tsx", failed: "trash", reason: "changed" },
  ]);
  assert.deepEqual(ledger.list("ws-1"), []);
  await ledger.reconcile("ws-1", "chat-1", docWith("copy-frame"), []);
  assert.deepEqual(written, [], "a later redo writes nothing");
});

test("removing a copy's frame without undo keeps the file and forgets the record", async () => {
  const { ledger, files, trashed } = harness();
  const record = copyRecord();
  files.set(COPY_FILE, record.bytes);
  ledger.record(record);
  await ledger.reconcile("ws-1", "chat-1", docWith(), [appRouteKey(".", "/somewhere-else")]);
  assert.deepEqual(trashed, []);
  assert.deepEqual(ledger.list("ws-1"), []);
  assert.ok(files.has(COPY_FILE));
});

test("redo of a copy never writes over a file: exists drops the record", async () => {
  const { ledger, files, outcomes } = harness();
  ledger.record(copyRecord({ state: "trashed" }));
  files.set(COPY_FILE, bytes("someone else's"));
  await ledger.reconcile("ws-1", "chat-1", docWith("copy-frame"), []);
  assert.deepEqual(files.get(COPY_FILE), bytes("someone else's"));
  assert.deepEqual(outcomes, [
    { chatId: "chat-1", file: "src/routes/pricing-v2.tsx", failed: "restore", reason: "exists" },
  ]);
  assert.deepEqual(ledger.list("ws-1"), []);
});

test("undo of a trash restores the bytes with wx; an existing file refuses and drops the record", async () => {
  const { ledger, files, outcomes } = harness();
  const record = trashRecord();
  ledger.record(record);
  await ledger.reconcile("ws-1", "chat-1", docWith("about-2"), []);
  assert.deepEqual(files.get(TRASH_FILE), record.bytes);
  assert.deepEqual(outcomes, [{ chatId: "chat-1", file: "src/routes/about.tsx", done: "restore" }]);
  assert.equal(ledger.list("ws-1")[0]?.state, "restored");

  const other = harness();
  other.ledger.record(trashRecord());
  other.files.set(TRASH_FILE, bytes("made again meanwhile"));
  await other.ledger.reconcile("ws-1", "chat-1", docWith("about-1"), []);
  assert.deepEqual(other.files.get(TRASH_FILE), bytes("made again meanwhile"));
  assert.deepEqual(other.outcomes, [
    { chatId: "chat-1", file: "src/routes/about.tsx", failed: "restore", reason: "exists" },
  ]);
  assert.deepEqual(other.ledger.list("ws-1"), []);
});

test("redo of a trash removes nothing and forgets the record", async () => {
  const { ledger, files, trashed } = harness();
  ledger.record(trashRecord());
  await ledger.reconcile("ws-1", "chat-1", docWith("about-1", "about-2"), []);
  assert.ok(files.has(TRASH_FILE));
  await ledger.reconcile("ws-1", "chat-1", docWith(), []);
  assert.deepEqual(trashed, []);
  assert.ok(files.has(TRASH_FILE), "the file stays");
  assert.deepEqual(ledger.list("ws-1"), []);
});

test("a newer record for the same file replaces the older", async () => {
  const { ledger, files, trashed } = harness();
  const copy = copyRecord({ file: "src/routes/about.tsx", route: "/about", frameId: "copy-frame" });
  ledger.record(copy);
  const trash = trashRecord({
    bytes: bytes("trashed bytes"),
    digest: pageDigest(bytes("trashed bytes")),
    frameIds: ["about-1"],
  });
  ledger.record(trash);
  assert.deepEqual(
    ledger.list("ws-1").map((record) => record.kind),
    ["trash"],
  );
  // The copy's frame gone by undo: the copy record is gone, so nothing is trashed.
  await ledger.reconcile("ws-1", "chat-1", docWith("about-1"), [appRouteKey(".", "/about")]);
  assert.deepEqual(trashed, []);
  assert.deepEqual(
    files.get(TRASH_FILE),
    bytes("trashed bytes"),
    "the trash record's bytes came back",
  );
});

test("a refused gate does nothing and drops the record", async () => {
  let allowed = false;
  const { ledger, files, trashed, written, outcomes } = harness({ canAct: () => allowed });
  const record = copyRecord();
  files.set(COPY_FILE, record.bytes);
  ledger.record(record);
  ledger.record(trashRecord());
  await ledger.reconcile("ws-1", "chat-1", docWith("about-1"), [COPY_KEY]);
  assert.deepEqual([trashed, written, outcomes], [[], [], []]);
  assert.deepEqual(ledger.list("ws-1"), []);
  allowed = true;
  await ledger.reconcile("ws-1", "chat-1", docWith("about-1"), [COPY_KEY]);
  assert.deepEqual([trashed, written], [[], []], "forgotten for good");
});

test("records are per workspace and chat, and at most 16 are kept", async () => {
  const { ledger, files, trashed } = harness();
  const record = copyRecord();
  files.set(COPY_FILE, record.bytes);
  ledger.record(record);
  await ledger.reconcile("ws-2", "chat-1", docWith(), [COPY_KEY]);
  await ledger.reconcile("ws-1", "chat-2", docWith(), [COPY_KEY]);
  assert.deepEqual(trashed, [], "another workspace's or chat's save acts on nothing");
  assert.equal(ledger.list("ws-1").length, 1);

  for (let index = 0; index < PAGE_LEDGER_LIMIT + 3; index += 1) {
    ledger.record(copyRecord({ file: `src/routes/p${index}.tsx`, frameId: `f${index}` }));
  }
  const kept = ledger.list("ws-1").map((entry) => recordFiles(entry)[0]);
  assert.equal(kept.length, PAGE_LEDGER_LIMIT);
  assert.equal(
    kept[kept.length - 1],
    `src/routes/p${PAGE_LEDGER_LIMIT + 2}.tsx`,
    "the newest kept",
  );
  assert.equal(kept.includes(record.file), false, "the oldest went first");
});

test("each action runs inside the file's lock, keyed on its resolved path", async () => {
  const { ledger, files, log } = harness();
  const record = copyRecord();
  files.set(COPY_FILE, record.bytes);
  ledger.record(record);
  await ledger.reconcile("ws-1", "chat-1", docWith(), [COPY_KEY]);
  await ledger.reconcile("ws-1", "chat-1", docWith("copy-frame"), []);
  assert.deepEqual(log, [
    `lock ${COPY_FILE}`,
    `trash ${COPY_FILE}`,
    `unlock ${COPY_FILE}`,
    `lock ${COPY_FILE}`,
    `write ${COPY_FILE}`,
    `unlock ${COPY_FILE}`,
  ]);
});

test("saves reconcile in the order they committed", async () => {
  const { ledger, files, log } = harness();
  const record = copyRecord();
  files.set(COPY_FILE, record.bytes);
  ledger.record(record);
  // Undo, then redo, queued back to back without waiting.
  const first = ledger.reconcile("ws-1", "chat-1", docWith(), [COPY_KEY]);
  const second = ledger.reconcile("ws-1", "chat-1", docWith("copy-frame"), []);
  await Promise.all([first, second]);
  assert.deepEqual(
    log.filter((line) => !line.startsWith("lock") && !line.startsWith("unlock")),
    [`trash ${COPY_FILE}`, `write ${COPY_FILE}`],
  );
  assert.ok(files.has(COPY_FILE));
});

// ── Only saves newer than a record's own revision act on it ──

test("a save committed before the Trash never puts the trashed file back", async () => {
  const { ledger, files, written, outcomes } = harness();
  // The Trash committed revision 7; a save from revision 6 (its frames still there) reconciles after it is recorded.
  ledger.record(trashRecord({ revision: 7, frameIds: ["about-1"] }));
  await ledger.reconcile("ws-1", "chat-1", docAt(6, "about-1"), []);
  assert.deepEqual([written, outcomes], [[], []]);
  assert.equal(files.has(TRASH_FILE), false);
  assert.equal(ledger.list("ws-1")[0]?.state, "trashed");
  // The person's undo, a later save, still puts it back.
  await ledger.reconcile("ws-1", "chat-1", docAt(8, "about-1"), []);
  assert.deepEqual(written, [TRASH_FILE]);
});

test("a save committed before the copy neither trashes the copy nor forgets it", async () => {
  const { ledger, files, trashed } = harness();
  const record = copyRecord({ revision: 7 });
  files.set(COPY_FILE, record.bytes);
  ledger.record(record);
  // Revision 6 has no copy frame, and even undid an earlier placement of the same route.
  await ledger.reconcile("ws-1", "chat-1", docAt(6), [COPY_KEY]);
  assert.deepEqual(trashed, []);
  assert.equal(ledger.list("ws-1")[0]?.state, "present", "kept for the copy's own undo");
  await ledger.reconcile("ws-1", "chat-1", docAt(8), [COPY_KEY]);
  assert.deepEqual(trashed, [COPY_FILE], "the undo of the copy itself still trashes it");
});

test("an action's own revision moves forward, so an older save can't turn it back", async () => {
  const { ledger, files, written } = harness();
  const record = copyRecord();
  files.set(COPY_FILE, record.bytes);
  ledger.record(record);
  await ledger.reconcile("ws-1", "chat-1", docAt(20), [COPY_KEY]);
  assert.equal(ledger.list("ws-1")[0]?.state, "trashed");
  // A save from before that undo (the frame still there) arrives late: the copy isn't written back.
  await ledger.reconcile("ws-1", "chat-1", docAt(19, "copy-frame"), []);
  assert.deepEqual(written, []);
  await ledger.reconcile("ws-1", "chat-1", docAt(21, "copy-frame"), []);
  assert.deepEqual(written, [COPY_FILE], "a newer redo still does");
});

test("a record replaced while an earlier action waits is left to its replacement", async () => {
  let release: () => void = () => undefined;
  const gate = new Promise<void>((resolve) => (release = resolve));
  const { ledger, files, written } = harness({ trashGate: () => gate });
  const copy = copyRecord();
  files.set(COPY_FILE, copy.bytes);
  ledger.record(copy);
  ledger.record(trashRecord({ frameIds: ["about-1"] }));
  // Save 32 undoes the copy (its trash waits) and shows about.tsx's frame.
  const run = ledger.reconcile("ws-1", "chat-1", docAt(32, "about-1"), [COPY_KEY]);
  await new Promise((resolve) => setImmediate(resolve));
  // Meanwhile the record of a newer Trash of about.tsx (revision 31) lands, with other bytes.
  const newer = bytes("export default function About() { return 2; }\n");
  ledger.record(
    trashRecord({ revision: 31, frameIds: ["about-1"], bytes: newer, digest: pageDigest(newer) }),
  );
  release();
  await run;
  assert.deepEqual(written, [TRASH_FILE], "written once, from the newer record");
  assert.deepEqual(files.get(TRASH_FILE), newer);
});

test("copy and trash records ignore redoneRoutes: a redo of the Trash still writes nothing", async () => {
  const { ledger, files, trashed, written } = harness();
  ledger.record(trashRecord());
  await ledger.reconcile("ws-1", "chat-1", docWith("about-1", "about-2"), []);
  assert.equal(ledger.list("ws-1")[0]?.state, "restored");
  await ledger.reconcile("ws-1", "chat-1", docWith(), [], [appRouteKey(".", "/about")]);
  assert.deepEqual(trashed, [], "the file is not trashed again");
  assert.deepEqual(written, [TRASH_FILE], "only the undo wrote");
  assert.ok(files.has(TRASH_FILE));
  assert.deepEqual(ledger.list("ws-1"), []);

  // A copy's redo (its frame back) still writes the copy whatever redoneRoutes says.
  const copy = harness();
  const record = copyRecord({ state: "trashed" });
  copy.ledger.record(record);
  await copy.ledger.reconcile("ws-1", "chat-1", docWith("copy-frame"), [], [COPY_KEY]);
  assert.deepEqual(copy.written, [COPY_FILE]);
});

// ── 5c: Adopt records on a real workspace (S248, S334, S340) ──

const CAP = 512 * 1024;
const ORIGINAL = "src/routes/pricing.tsx";
const V2 = "src/routes/pricing-v2.tsx";
const V3 = "src/routes/pricing-v3.tsx";
const BEFORE = bytes(
  "export const Route = createFileRoute('/pricing')({ component: () => <h1>Pricing</h1> })\n",
);
const AFTER = bytes(
  "export const Route = createFileRoute('/pricing')({ component: () => <h1>Bolder pricing</h1> })\n",
);
const V2_BYTES = bytes(
  "export const Route = createFileRoute('/pricing-v2')({ component: () => <h1>Bolder pricing</h1> })\n",
);
const V3_BYTES = bytes(
  "export const Route = createFileRoute('/pricing-v3')({ component: () => <h1>Quiet pricing</h1> })\n",
);
const ADOPT_FRAMES = ["v2-frame", "v3-frame", "v2-phone"];

/** Runs one task per file at a time, in order: the handler's `withFileLock`. */
function fileLock() {
  const locks = new Map<string, Promise<unknown>>();
  return <T>(file: string, task: () => Promise<T>): Promise<T> => {
    const before = locks.get(file) ?? Promise.resolve();
    const run = before.then(task, task);
    const settled = run.catch(() => undefined);
    locks.set(file, settled);
    void settled.then(() => {
      if (locks.get(file) === settled) locks.delete(file);
    });
    return run;
  };
}

type AdoptOverrides = Partial<Omit<PageLedgerDeps, "notify">>;

/**
 * A real workspace and a fake Trash: `trash` moves a file into a scratch
 * folder, so a test can see what went and with which bytes. Every dependency
 * is the one the handler wires, unless a test overrides it.
 */
async function adoptHarness(
  t: TestContext,
  overrides: (base: PageLedgerDeps, log: string[]) => AdoptOverrides = () => ({}),
) {
  const root = await realpath(await mkdtemp(path.join(tmpdir(), "aiden-ledger-")));
  const bin = await realpath(await mkdtemp(path.join(tmpdir(), "aiden-ledger-trash-")));
  t.after(async () => {
    await rm(root, { recursive: true, force: true });
    await rm(bin, { recursive: true, force: true });
  });
  const outcomes: PageFileOutcome[] = [];
  const log: string[] = [];
  /** Absolute path trashed → where its bytes went. */
  const inTrash: { absolute: string; stored: string }[] = [];
  const lock = fileLock();
  const base: PageLedgerDeps = {
    lock,
    lockAll: (absolutes, task) => lockAllWith(lock, absolutes, task),
    canAct: async () => true,
    target: (workspaceRoot, file) => confinedTarget(workspaceRoot, file, { create: false }),
    read: (absolute) => readRegularFileBytes(absolute, CAP),
    readSingle: async (absolute) => {
      log.push(`read ${path.relative(root, absolute)}`);
      return readRegularFileBytes(absolute, CAP, { singleLink: true });
    },
    trash: async (absolute) => {
      log.push(`trash ${path.relative(root, absolute)}`);
      const stored = path.join(bin, `${inTrash.length}-${path.basename(absolute)}`);
      await rename(absolute, stored);
      inTrash.push({ absolute, stored });
    },
    write: async (workspaceRoot, file, data, mode, create) => {
      log.push(`write ${file}`);
      return writeConfinedFile(workspaceRoot, file, data, mode, { create });
    },
    rewrite: async (workspaceRoot, file) => {
      log.push(`open ${file}`);
      const opened = await rewriteConfinedFile(workspaceRoot, file, CAP);
      if (!opened.ok) return opened;
      return {
        ...opened,
        write: async (data: Buffer) => {
          log.push(`rewrite ${file}`);
          return opened.write(data);
        },
        close: async () => {
          log.push(`close ${file}`);
          return opened.close();
        },
      };
    },
    checkAbsent: (workspaceRoot, file) => checkAbsent(workspaceRoot, file),
    removeEmptyFolder: (dir) => rmdir(dir),
    notify: (outcome) => outcomes.push(outcome),
  };
  const deps = { ...base, ...overrides(base, log) };
  const ledger = new PageFileLedger(deps);
  const at = (file: string) => path.join(root, file);
  const put = async (file: string, data: Buffer) => {
    await mkdir(path.dirname(at(file)), { recursive: true });
    await writeFile(at(file), data);
  };
  /** The file's bytes on disk, or null when nothing is there. */
  const onDisk = async (file: string): Promise<Buffer | null> =>
    // check-aiden-rules: allow no-source-grep-test reads page files in a temp workspace, not Aiden source
    readFile(at(file)).catch(() => null);
  /** The bytes of every copy of `file` in the Trash, oldest first. */
  const trashedBytes = async (file: string) =>
    Promise.all(
      inTrash.filter((entry) => entry.absolute === at(file)).map((entry) => readFile(entry.stored)),
    );
  /** Puts `data` in the Trash as `file`, as Adopt itself did before the ledger kept its record. */
  const binned = async (file: string, data: Buffer) => {
    const stored = path.join(bin, `${inTrash.length}-${path.basename(file)}`);
    await writeFile(stored, data);
    inTrash.push({ absolute: at(file), stored });
  };
  return { root, ledger, outcomes, log, inTrash, at, put, onDisk, trashedBytes, binned };
}

type AdoptHarness = Awaited<ReturnType<typeof adoptHarness>>;

function adoptRecord(root: string, overrides: Partial<PageAdoptRecord> = {}): PageAdoptRecord {
  return {
    kind: "adopt",
    chatId: "chat-1",
    workspaceId: "ws-1",
    workspaceRoot: root,
    appRoot: ".",
    revision: 1,
    n: 2,
    state: "adopted",
    original: {
      file: ORIGINAL,
      route: "/pricing",
      before: BEFORE,
      after: AFTER,
      mode: 0o644,
      beforeDigest: pageDigest(BEFORE),
      afterDigest: pageDigest(AFTER),
    },
    trashed: [
      {
        file: V2,
        route: "/pricing-v2",
        bytes: V2_BYTES,
        mode: 0o644,
        digest: pageDigest(V2_BYTES),
      },
      {
        file: V3,
        route: "/pricing-v3",
        bytes: V3_BYTES,
        mode: 0o644,
        digest: pageDigest(V3_BYTES),
      },
    ],
    frameIds: ADOPT_FRAMES,
    routeKeys: [appRouteKey(".", "/pricing-v2"), appRouteKey(".", "/pricing-v3")],
    ...overrides,
  };
}

/** The disk as Adopt left it: the original holds the direction's code, and the direction files are in the Trash. */
async function adopted(h: AdoptHarness, record = adoptRecord(h.root)): Promise<PageAdoptRecord> {
  await h.put(record.original.file, record.original.after);
  for (const entry of record.trashed) await h.binned(entry.file, entry.bytes);
  h.ledger.record(record);
  return record;
}

/** The disk as Adopt's undo left it: the original as it was, the direction files back. */
async function undone(
  h: AdoptHarness,
  record = adoptRecord(h.root, { state: "undone" }),
): Promise<PageAdoptRecord> {
  await h.put(record.original.file, record.original.before);
  for (const entry of record.trashed) await h.put(entry.file, entry.bytes);
  h.ledger.record(record);
  return record;
}

const REDONE = [appRouteKey(".", "/pricing-v2"), appRouteKey(".", "/pricing-v3")];

/**
 * The invariant every Adopt failure keeps: no file was deleted. The original
 * is on disk, and every direction file is on disk or in the Trash, with its
 * recorded bytes.
 */
async function assertNothingLost(
  h: AdoptHarness,
  record: PageAdoptRecord,
  original: Buffer[] = [record.original.before, record.original.after],
) {
  const now = await h.onDisk(record.original.file);
  assert.ok(
    now && original.some((expected) => expected.equals(now)),
    `the original is on disk with known bytes, got ${now?.toString("utf8")}`,
  );
  for (const entry of record.trashed) {
    const disk = await h.onDisk(entry.file);
    const binned = await h.trashedBytes(entry.file);
    assert.ok(
      (disk && disk.equals(entry.bytes)) || binned.some((stored) => stored.equals(entry.bytes)),
      `${entry.file} is on disk or in the Trash with its bytes`,
    );
  }
}

test("undo of an adopt (a save showing the frames again) writes the trashed files back with wx, then the original's before bytes, and broadcasts adopt-undo with n", async (t) => {
  const h = await adoptHarness(t);
  const record = await adopted(h);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10, "original", "v2-frame"), []);
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE);
  assert.deepEqual(await h.onDisk(V2), V2_BYTES);
  assert.deepEqual(await h.onDisk(V3), V3_BYTES);
  assert.deepEqual(
    h.log.filter((line) => !line.startsWith("close")),
    [`open ${ORIGINAL}`, `write ${V2}`, `write ${V3}`, `rewrite ${ORIGINAL}`],
    "every check first, then the direction files, then the original through the handle the check read",
  );
  assert.deepEqual(h.outcomes, [{ chatId: "chat-1", file: ORIGINAL, n: 2, done: "adopt-undo" }]);
  const kept = h.ledger.list("ws-1")[0] as PageAdoptRecord;
  assert.deepEqual([kept.state, kept.revision], ["undone", 10]);
  assert.equal(record.state, "adopted", "the record is replaced, not mutated");
});

test("undo when the original changed since is changed: nothing is written, the record is dropped", async (t) => {
  const h = await adoptHarness(t);
  const record = await adopted(h);
  const edited = bytes("export default function Edited() {}\n");
  await h.put(ORIGINAL, edited);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10, "v2-frame"), []);
  assert.deepEqual(await h.onDisk(ORIGINAL), edited, "the edit is kept");
  assert.equal(await h.onDisk(V2), null);
  assert.equal(await h.onDisk(V3), null);
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file: ORIGINAL, n: 2, failed: "adopt-undo", reason: "changed" },
  ]);
  assert.deepEqual(h.ledger.list("ws-1"), []);
  assert.ok(h.log.every((line) => !line.startsWith("write") && !line.startsWith("rewrite")));
  assert.ok(h.log.includes(`close ${ORIGINAL}`), "the handle is closed");
  await assertNothingLost(h, record, [edited]);
});

test("undo with a file already at a trashed path is exists: nothing is written", async (t) => {
  const h = await adoptHarness(t);
  const record = await adopted(h);
  const v2InTrash = await h.trashedBytes(V2);
  const theirs = bytes("someone else's v3");
  await h.put(V3, theirs);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10, "v3-frame"), []);
  assert.deepEqual(await h.onDisk(V3), theirs);
  assert.equal(await h.onDisk(V2), null, "v2 isn't written back either: every check comes first");
  assert.deepEqual(await h.onDisk(ORIGINAL), AFTER);
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file: V3, n: 2, failed: "adopt-undo", reason: "exists" },
  ]);
  assert.deepEqual(h.ledger.list("ws-1"), []);
  assert.deepEqual(await h.trashedBytes(V2), v2InTrash, "v2's bytes are still in the Trash");
  await assertNothingLost(h, record);
  assert.ok(h.log.every((line) => !line.startsWith("write") && !line.startsWith("rewrite")));
});

test("undo with a link where a trashed file's folder was is io, and nothing is written through it", async (t) => {
  const h = await adoptHarness(t);
  const outside = await realpath(await mkdtemp(path.join(tmpdir(), "aiden-ledger-outside-")));
  t.after(() => rm(outside, { recursive: true, force: true }));
  const record = await adopted(
    h,
    adoptRecord(h.root, {
      trashed: [
        {
          file: "app/pricing-v2/page.tsx",
          route: "/pricing-v2",
          bytes: V2_BYTES,
          mode: 0o644,
          digest: pageDigest(V2_BYTES),
        },
      ],
    }),
  );
  await mkdir(h.at("app"), { recursive: true });
  await symlink(outside, h.at("app/pricing-v2"));
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10, "v2-frame"), []);
  assert.deepEqual(await readdir(outside), [], "nothing written outside");
  assert.deepEqual(await h.onDisk(ORIGINAL), AFTER);
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file: "app/pricing-v2/page.tsx", n: 2, failed: "adopt-undo", reason: "io" },
  ]);
  await assertNothingLost(h, record);
});

test("undo after the person removed the emptied route folder makes it again and writes the file back", async (t) => {
  const h = await adoptHarness(t);
  const file = "app/pricing-v2/page.tsx";
  await adopted(
    h,
    adoptRecord(h.root, {
      original: {
        file: "app/pricing/page.tsx",
        route: "/pricing",
        before: BEFORE,
        after: AFTER,
        mode: 0o644,
        beforeDigest: pageDigest(BEFORE),
        afterDigest: pageDigest(AFTER),
      },
      trashed: [
        { file, route: "/pricing-v2", bytes: V2_BYTES, mode: 0o600, digest: pageDigest(V2_BYTES) },
      ],
      routeKeys: [appRouteKey(".", "/pricing-v2")],
    }),
  );
  await mkdir(h.at("app"), { recursive: true });
  assert.equal(await h.onDisk(file), null);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10, "v2-frame"), []);
  assert.deepEqual(await h.onDisk(file), V2_BYTES);
  assert.equal((await lstat(h.at(file))).mode & 0o777, 0o600, "with its own mode");
  assert.deepEqual(await h.onDisk("app/pricing/page.tsx"), BEFORE);
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file: "app/pricing/page.tsx", n: 2, done: "adopt-undo" },
  ]);
});

test("an undo whose write-back fails part-way stops, keeps what it put back in left, names what's still in the Trash, and leaves the original as Adopt left it", async (t) => {
  const h = await adoptHarness(t, (base) => ({
    write: async (workspaceRoot, file, data, mode, create) =>
      file === V3
        ? { ok: false, reason: "io" }
        : base.write(workspaceRoot, file, data, mode, create),
  }));
  const record = await adopted(h);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10, "v2-frame"), []);
  assert.deepEqual(await h.onDisk(V2), V2_BYTES, "v2 stays: nothing is removed");
  assert.deepEqual(await h.onDisk(ORIGINAL), AFTER);
  // Round 2 (S377): v3, where it stopped, is still in the Trash.
  assert.deepEqual(h.outcomes, [
    {
      chatId: "chat-1",
      file: V3,
      n: 2,
      failed: "adopt-undo",
      reason: "io",
      left: [V2],
      inTrash: [V3],
    },
  ]);
  assert.deepEqual(h.ledger.list("ws-1"), []);
  await assertNothingLost(h, record);
});

test("redo (frames gone, every route key in redoneRoutes) writes after and trashes the direction files again", async (t) => {
  const h = await adoptHarness(t);
  await undone(h);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10, "original"), [], REDONE);
  assert.deepEqual(await h.onDisk(ORIGINAL), AFTER);
  assert.equal(await h.onDisk(V2), null);
  assert.equal(await h.onDisk(V3), null);
  assert.deepEqual(await h.trashedBytes(V2), [V2_BYTES]);
  assert.deepEqual(await h.trashedBytes(V3), [V3_BYTES]);
  assert.deepEqual(h.outcomes, [{ chatId: "chat-1", file: ORIGINAL, n: 2, done: "adopt-redo" }]);
  const kept = h.ledger.list("ws-1")[0] as PageAdoptRecord;
  assert.deepEqual([kept.state, kept.revision], ["adopted", 10]);
});

test("redo closes the original's handle before the first Trash move", async (t) => {
  const h = await adoptHarness(t);
  await undone(h);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], REDONE);
  const at = (line: string) => h.log.indexOf(line);
  assert.ok(at(`close ${ORIGINAL}`) > at(`rewrite ${ORIGINAL}`));
  assert.ok(at(`close ${ORIGINAL}`) < at(`trash ${V2}`), h.log.join("\n"));
  assert.ok(
    at(`read ${V3}`) < at(`rewrite ${ORIGINAL}`),
    "every direction file is read before the original is written",
  );
});

test("frames gone without redoneRoutes drops the record and changes no file", async (t) => {
  const h = await adoptHarness(t);
  const record = await undone(h);
  // Only one of the two keys: the person removed the frames another way.
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], [appRouteKey(".", "/pricing-v2")]);
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE);
  assert.deepEqual([await h.onDisk(V2), await h.onDisk(V3)], [V2_BYTES, V3_BYTES]);
  assert.deepEqual(h.outcomes, []);
  assert.deepEqual(h.ledger.list("ws-1"), []);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(11), [], REDONE);
  assert.deepEqual(h.inTrash, [], "forgotten for good");
  await assertNothingLost(h, record);
});

test("redo of a direction shown as /pricing-v2?plan=pro needs that exact key in redoneRoutes", async (t) => {
  const h = await adoptHarness(t);
  const exact = appRouteKey(".", "/pricing-v2?plan=pro");
  const record = adoptRecord(h.root, {
    state: "undone",
    trashed: adoptRecord(h.root).trashed.slice(0, 1),
    routeKeys: [exact],
  });
  await undone(h, record);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], [appRouteKey(".", "/pricing-v2")]);
  assert.deepEqual(h.inTrash, [], "the bare page path isn't the key");
  assert.deepEqual(h.ledger.list("ws-1"), []);

  const again = await adoptHarness(t);
  await undone(
    again,
    adoptRecord(again.root, {
      state: "undone",
      trashed: adoptRecord(again.root).trashed.slice(0, 1),
      routeKeys: [exact],
    }),
  );
  await again.ledger.reconcile("ws-1", "chat-1", docAt(10), [], [exact]);
  assert.deepEqual(await again.trashedBytes(V2), [V2_BYTES]);
  assert.deepEqual(await again.onDisk(ORIGINAL), AFTER);
});

test("redo when a direction file came back changed is changed: nothing moves", async (t) => {
  const h = await adoptHarness(t);
  const record = await undone(h);
  const edited = bytes("export default function EditedV3() {}\n");
  await h.put(V3, edited);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], REDONE);
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE);
  assert.deepEqual([await h.onDisk(V2), await h.onDisk(V3)], [V2_BYTES, edited]);
  assert.deepEqual(h.inTrash, []);
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file: V3, n: 2, failed: "adopt-redo", reason: "changed" },
  ]);
  assert.deepEqual(h.ledger.list("ws-1"), []);
  await assertNothingLost(h, { ...record, trashed: record.trashed.slice(0, 1) });
});

test("redo when the original changed since the undo, or a direction file is gone, changes nothing", async (t) => {
  const changed = await adoptHarness(t);
  const record = await undone(changed);
  const edited = bytes("export default function Edited() {}\n");
  await changed.put(ORIGINAL, edited);
  await changed.ledger.reconcile("ws-1", "chat-1", docAt(10), [], REDONE);
  assert.deepEqual(await changed.onDisk(ORIGINAL), edited);
  assert.deepEqual(changed.inTrash, []);
  assert.deepEqual(changed.outcomes, [
    { chatId: "chat-1", file: ORIGINAL, n: 2, failed: "adopt-redo", reason: "changed" },
  ]);
  await assertNothingLost(changed, record, [edited]);

  const gone = await adoptHarness(t);
  await undone(gone);
  await rm(gone.at(V2));
  await gone.ledger.reconcile("ws-1", "chat-1", docAt(10), [], REDONE);
  assert.deepEqual(await gone.onDisk(ORIGINAL), BEFORE);
  assert.deepEqual(await gone.onDisk(V3), V3_BYTES);
  assert.deepEqual(gone.inTrash, []);
  assert.deepEqual(gone.outcomes, [
    { chatId: "chat-1", file: V2, n: 2, failed: "adopt-redo", reason: "changed" },
  ]);
});

test("redo refuses a hard-linked direction file, so its bytes can't stay at another path", async (t) => {
  const h = await adoptHarness(t);
  const record = await undone(h);
  const { link } = await import("node:fs/promises");
  await link(h.at(V2), h.at("src/elsewhere.tsx"));
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], REDONE);
  assert.deepEqual(h.inTrash, []);
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE);
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file: V2, n: 2, failed: "adopt-redo", reason: "changed" },
  ]);
  await assertNothingLost(h, record);
});

test("a redo whose direction file now resolves elsewhere (a folder swapped for a link) is changed, and nothing is read or trashed through it", async (t) => {
  const h = await adoptHarness(t);
  const outside = await realpath(await mkdtemp(path.join(tmpdir(), "aiden-ledger-outside-")));
  t.after(() => rm(outside, { recursive: true, force: true }));
  const file = "app/pricing-v2/page.tsx";
  const record = adoptRecord(h.root, {
    state: "undone",
    trashed: [
      { file, route: "/pricing-v2", bytes: V2_BYTES, mode: 0o644, digest: pageDigest(V2_BYTES) },
    ],
    routeKeys: [appRouteKey(".", "/pricing-v2")],
  });
  await undone(h, record);
  // The folder goes aside and a link to an outside folder with the same bytes takes its name.
  await rename(h.at("app/pricing-v2"), h.at("app/pricing-v2-aside"));
  await writeFile(path.join(outside, "page.tsx"), V2_BYTES);
  await symlink(outside, h.at("app/pricing-v2"));
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], [appRouteKey(".", "/pricing-v2")]);
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file, n: 2, failed: "adopt-redo", reason: "changed" },
  ]);
  assert.deepEqual(h.inTrash, []);
  assert.ok(
    h.log.every((line) => !line.startsWith("read") && !line.startsWith("open")),
    h.log.join("\n"),
  );
  assert.deepEqual(await readFile(path.join(outside, "page.tsx")), V2_BYTES);
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE);
});

test("a trash that fails during redo rolls back: the original gets before again, already-trashed files are written back, and failed names the file", async (t) => {
  const h = await adoptHarness(t, (base) => ({
    trash: async (absolute) => {
      if (absolute.endsWith("pricing-v3.tsx")) throw new Error("the Trash is unavailable");
      return base.trash(absolute);
    },
  }));
  const record = await undone(h);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], REDONE);
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE, "the original has its old bytes again");
  assert.deepEqual(await h.onDisk(V2), V2_BYTES, "v2 was written back from the record");
  assert.deepEqual(
    await h.trashedBytes(V2),
    [V2_BYTES],
    "and its trashed copy is still in the Trash",
  );
  assert.deepEqual(await h.onDisk(V3), V3_BYTES, "v3 never moved");
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file: V3, n: 2, failed: "adopt-redo", reason: "io" },
  ]);
  assert.deepEqual(h.ledger.list("ws-1"), []);
  await assertNothingLost(h, record);
});

test("a redo whose rollback can't put a file back fails with unrestored naming it, and no left", async (t) => {
  const theirs = bytes("made at v2's path meanwhile");
  const h = await adoptHarness(t, (base) => ({
    trash: async (absolute) => {
      if (absolute.endsWith("pricing-v3.tsx")) throw new Error("the Trash is unavailable");
      await base.trash(absolute);
      // Someone puts a file at v2's path right after it went to the Trash.
      await writeFile(absolute, theirs);
    },
  }));
  const record = await undone(h);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], REDONE);
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file: V3, n: 2, failed: "adopt-redo", reason: "io", unrestored: [V2] },
  ]);
  assert.deepEqual(await h.onDisk(V2), theirs, "their file is never written over");
  assert.deepEqual(await h.trashedBytes(V2), [V2_BYTES], "v2's bytes are in the Trash");
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE);
  await assertNothingLost(h, record);
});

test("a redo whose original was edited while a Trash move failed leaves the edit and names it in unrestored", async (t) => {
  const edited = bytes("edited during the redo");
  const h = await adoptHarness(t, () => ({
    trash: async (absolute) => {
      await writeFile(path.join(path.dirname(absolute), "pricing.tsx"), edited);
      throw new Error("the Trash is unavailable");
    },
  }));
  const record = await undone(h);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], REDONE);
  assert.deepEqual(
    await h.onDisk(ORIGINAL),
    edited,
    "the closed-handle restore checks the bytes, so the edit stays",
  );
  assert.deepEqual(h.outcomes, [
    {
      chatId: "chat-1",
      file: V2,
      n: 2,
      failed: "adopt-redo",
      reason: "io",
      unrestored: [ORIGINAL],
    },
  ]);
  await assertNothingLost(h, record, [edited]);
});

test("a redo whose original write throws after its first byte restores before through the same handle, and trashes nothing", async (t) => {
  const h = await adoptHarness(t, (base) => ({
    rewrite: async (workspaceRoot, file) => {
      const opened = await base.rewrite(workspaceRoot, file);
      if (!opened.ok) return opened;
      let writes = 0;
      return {
        ...opened,
        write: async (data: Buffer) => {
          writes += 1;
          if (writes === 1) {
            // Half of `after` lands, then the disk fails.
            await opened.write(data.subarray(0, 10));
            return { ok: false, reason: "io", touched: true };
          }
          return opened.write(data);
        },
      };
    },
  }));
  const record = await undone(h);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(10), [], REDONE);
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE);
  assert.deepEqual(h.inTrash, []);
  assert.deepEqual(h.outcomes, [
    { chatId: "chat-1", file: ORIGINAL, n: 2, failed: "adopt-redo", reason: "io" },
  ]);
  await assertNothingLost(h, record);
});

test("a refused gate on an adopt record changes no file, drops the record and says so", async (t) => {
  for (const state of ["adopted", "undone"] as const) {
    const h = await adoptHarness(t, () => ({ canAct: async () => false }));
    const record =
      state === "adopted"
        ? await adopted(h)
        : await undone(h, adoptRecord(h.root, { state: "undone" }));
    await h.ledger.reconcile(
      "ws-1",
      "chat-1",
      state === "adopted" ? docAt(10, "v2-frame") : docAt(10),
      [],
      REDONE,
    );
    assert.deepEqual(h.log, [], state);
    assert.deepEqual(h.outcomes, [
      {
        chatId: "chat-1",
        file: ORIGINAL,
        n: 2,
        failed: state === "adopted" ? "adopt-undo" : "adopt-redo",
        reason: "io",
      },
    ]);
    assert.deepEqual(h.ledger.list("ws-1"), []);
    await assertNothingLost(h, record);
  }
});

test("a save not newer than the record's revision never acts on it", async (t) => {
  const h = await adoptHarness(t);
  await adopted(h, adoptRecord(h.root, { revision: 7 }));
  await h.ledger.reconcile("ws-1", "chat-1", docAt(6, "v2-frame"), []);
  await h.ledger.reconcile("ws-1", "chat-1", docAt(7, "v2-frame"), []);
  assert.deepEqual([h.log, h.outcomes], [[], []]);
  assert.equal(h.ledger.list("ws-1")[0]?.state, "adopted");
  await h.ledger.reconcile("ws-1", "chat-1", docAt(8, "v2-frame"), []);
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE, "a newer save still undoes");
});

test("⌘Z ⇧⌘Z ⌘Z as three queued saves ends undone, each step acting once, with the record's revision the last save's", async (t) => {
  const h = await adoptHarness(t);
  await adopted(h);
  await Promise.all([
    h.ledger.reconcile("ws-1", "chat-1", docAt(10, ...ADOPT_FRAMES), []),
    h.ledger.reconcile("ws-1", "chat-1", docAt(11), [], REDONE),
    h.ledger.reconcile("ws-1", "chat-1", docAt(12, ...ADOPT_FRAMES), []),
  ]);
  assert.deepEqual(
    h.outcomes.map((outcome) => ("done" in outcome ? outcome.done : outcome.failed)),
    ["adopt-undo", "adopt-redo", "adopt-undo"],
  );
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE);
  assert.deepEqual([await h.onDisk(V2), await h.onDisk(V3)], [V2_BYTES, V3_BYTES]);
  const kept = h.ledger.list("ws-1")[0] as PageAdoptRecord;
  assert.deepEqual([kept.state, kept.revision], ["undone", 12]);
});

test("recording an adopt drops a copy or trash record that shares any of its files, and keeps one that doesn't", async (t) => {
  const h = await adoptHarness(t);
  const shared = copyRecord({
    workspaceRoot: h.root,
    file: V3,
    route: "/pricing-v3",
    frameId: "v3-copy",
  });
  const original = trashRecord({ workspaceRoot: h.root, file: ORIGINAL, route: "/pricing" });
  const other = trashRecord({ workspaceRoot: h.root, file: "src/routes/about.tsx" });
  h.ledger.record(shared);
  h.ledger.record(original);
  h.ledger.record(other);
  const record = adoptRecord(h.root);
  h.ledger.record(record);
  assert.deepEqual(h.ledger.list("ws-1"), [other, record]);
  // And a later copy of one of its files drops the adopt record in turn.
  const later = copyRecord({ workspaceRoot: h.root, file: V2, route: "/pricing-v2" });
  h.ledger.record(later);
  assert.deepEqual(h.ledger.list("ws-1"), [other, later]);
});

test("lockAll with a repeated path takes it once and finishes", async () => {
  const lock = fileLock();
  const taken: string[] = [];
  const recording = <T>(file: string, task: () => Promise<T>) => {
    taken.push(file);
    return lock(file, task);
  };
  const finished = lockAllWith(recording, ["/w/b", "/w/a", "/w/b", "/w/a"], async () => "done");
  const timeout = new Promise<string>((resolve) =>
    setTimeout(() => resolve("deadlocked"), 2000).unref(),
  );
  assert.equal(await Promise.race([finished, timeout]), "done");
  assert.deepEqual(taken, ["/w/a", "/w/b"], "once each, in code unit order");
});

test("two adopts sharing a file take their locks in sorted order and both finish", async (t) => {
  const order: string[][] = [];
  const lock = fileLock();
  const h = await adoptHarness(t, () => ({
    lockAll: (absolutes, task) => {
      const call: string[] = [];
      order.push(call);
      return lockAllWith(
        (file, inner) => {
          call.push(path.basename(file));
          return lock(file, inner);
        },
        absolutes,
        task,
      );
    },
  }));
  // Two workspaces at the one folder, each with an Adopt over the same original: the queues run side by side.
  await adopted(h);
  h.ledger.record(
    adoptRecord(h.root, {
      workspaceId: "ws-2",
      trashed: [adoptRecord(h.root).trashed[1]],
      routeKeys: [appRouteKey(".", "/pricing-v3")],
    }),
  );
  const both = Promise.all([
    h.ledger.reconcile("ws-1", "chat-1", docAt(10, "v2-frame"), []),
    h.ledger.reconcile("ws-2", "chat-1", docAt(10, "v3-frame"), []),
  ]).then(() => "settled");
  const timeout = new Promise<string>((resolve) =>
    setTimeout(() => resolve("deadlocked"), 5000).unref(),
  );
  assert.equal(await Promise.race([both, timeout]), "settled");
  assert.equal(order.length, 2);
  for (const call of order)
    assert.deepEqual(call, [...call].sort(), "each takes its files in sorted order");
  // The first undo put the original back; the second finds it changed and leaves everything.
  assert.deepEqual(
    h.outcomes
      .map((outcome) => ("done" in outcome ? outcome.done : `${outcome.failed} ${outcome.reason}`))
      .sort(),
    ["adopt-undo", "adopt-undo changed"],
  );
  assert.deepEqual(await h.onDisk(ORIGINAL), BEFORE);
});
