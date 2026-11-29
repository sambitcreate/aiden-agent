import { createHash } from "node:crypto";
import { join } from "node:path";
import type { AssistantMessage } from "@earendil-works/pi-ai";
import { createUsageStore, createEmptyUsageDatabase, type UsageRequestSource, type UsageRequestRecord } from "../../../main/services/usage-store-core.js";
import { reportedTokens } from "../../../main/services/usage-accounting.js";
import { MAX_ADVISOR_ATTEMPTS } from "../../../main/services/advisor-attempt-store.js";
import { acquireLease, atomicJson, readJson } from "./state.ts";

function ledger(agentDir: string) {
  const file = join(agentDir, "usage.json");
  return createUsageStore({ load: async () => readJson(file, createEmptyUsageDatabase()), save: async (value) => atomicJson(file, value) });
}
const tails = new Map<string, Promise<unknown>>();
/**
 * Attempt ids only guard against recording an advisor attempt's usage twice.
 * The advisor keeps at most MAX_ADVISOR_ATTEMPTS attempts, so a window several
 * times larger covers every attempt that can still be replayed while keeping
 * each write small and never refusing new usage.
 */
const ACCOUNTED_ATTEMPT_WINDOW = MAX_ADVISOR_ATTEMPTS * 8;
function usageRecordFor(source: UsageRequestSource, message: AssistantMessage): UsageRequestRecord {
  const usage = message.usage;
  const tokens = reportedTokens(usage);
  return { timestamp: message.timestamp, source, providerId: message.provider, providerLabel: message.provider,
    modelId: message.model, modelLabel: message.model, local: /^(ollama|lmstudio)$/.test(message.provider),
    status: message.stopReason === "aborted" ? "cancelled" : message.stopReason === "error" || message.stopReason === "length" ? "failed" : "completed",
    tokens,
    costStatus: usage?.cost && (tokens !== null || usage.cost.total > 0) ? "reported" : "unavailable",
    ...(usage?.cost && (tokens !== null || usage.cost.total > 0) ? { costUsd: usage.cost.total } : {}) };
}
export async function recordUsage(agentDir: string, source: UsageRequestSource, message: AssistantMessage, attemptId?: string) {
  return recordUsageRecord(agentDir, usageRecordFor(source, message), attemptId);
}
/**
 * Records a turn's messages under one lease, one read and one write of
 * usage.json, with the same result as recording each message on its own.
 * A message whose record cannot be built or applied is skipped and the rest
 * are still recorded. If the lease, read or write fails while the ledger on
 * disk is known to be unchanged, each record is tried again on its own, so a
 * transient failure loses no more than recording the messages one at a time
 * would. A write that may have landed is never retried, so nothing is counted
 * twice.
 */
export async function recordUsages(agentDir: string, source: UsageRequestSource, messages: readonly AssistantMessage[]) {
  const records: UsageRequestRecord[] = [];
  for (const message of messages) {
    try { records.push(usageRecordFor(source, message)); } catch { /* one bad message never blocks the others */ }
  }
  if (records.length === 0) return;
  try {
    await applyUsageRecords(agentDir, records.map((record) => ({ record })), false);
  } catch (error) {
    if (error instanceof AmbiguousUsageWrite) return;
    for (const record of records) await recordUsageRecord(agentDir, record).catch(() => undefined);
  }
}
export async function recordUsageRecord(agentDir: string, record: UsageRequestRecord, attemptId?: string) {
  return applyUsageRecords(agentDir, [{ record, attemptId }], true);
}
/**
 * Chains on the agentDir's tail and holds the cross-process lease for the
 * whole operation. Each record is applied in order to the same in-memory
 * database and the file is written once. `rethrow` surfaces a record's own
 * failure (single calls); a batch skips it and keeps the others.
 */
function applyUsageRecords(agentDir: string, entries: readonly { record: UsageRequestRecord; attemptId?: string }[], rethrow: boolean) {
  const operation = (tails.get(agentDir) ?? Promise.resolve()).catch(() => undefined).then(async () => {
    const release = acquireLease(join(agentDir, "usage-writer"));
    try {
      const file = join(agentDir, "usage.json");
      const database = await readJson(file, { ...createEmptyUsageDatabase(), accountedAttempts: [] as string[] });
      const accounted = Array.isArray(database.accountedAttempts) ? database.accountedAttempts.filter((id): id is string => typeof id === "string" && /^[a-f0-9]{64}$/.test(id)) : [];
      let latest: unknown;
      const store = createUsageStore({ load: async () => database, save: async (value) => { latest = value; } });
      for (const { record, attemptId } of entries) {
        const key = attemptId === undefined ? undefined : createHash("sha256").update(`${record.source}\0${attemptId}`).digest("hex");
        if (key && accounted.includes(key)) continue;
        try {
          await store.record(record);
          if (key) accounted.push(key);
        } catch (error) {
          if (rethrow) throw error;
        }
      }
      if (latest === undefined) return;
      const next = { ...(latest as object), accountedAttempts: accounted.slice(-ACCOUNTED_ATTEMPT_WINDOW) };
      try { atomicJson(file, next); } catch (error) {
        // A failure after the rename (the directory fsync) leaves the new
        // ledger in place; reporting it would make a retry count it twice.
        const landed = writeLanded(file, next);
        if (landed === "landed") return;
        throw landed === "unknown" ? new AmbiguousUsageWrite(error) : error;
      }
    } finally { release(); }
  });
  tails.set(agentDir, operation);
  return operation;
}
/** The ledger write failed and the file could not be read back, so it may already hold the records. */
class AmbiguousUsageWrite extends Error {
  constructor(cause: unknown) { super("usage.json may already hold this write", { cause }); }
}
function writeLanded(file: string, value: unknown): "landed" | "absent" | "unknown" {
  try { return JSON.stringify(readJson(file, null)) === JSON.stringify(value) ? "landed" : "absent"; } catch { return "unknown"; }
}
export const usageSummary = (agentDir: string) => ledger(agentDir).summary("all");
