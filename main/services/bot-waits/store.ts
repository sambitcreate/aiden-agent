// Per-Bot persistent async continuation waits (`<profile>/bots/<dir>/waits.json`).
//
// Lets a Bot suspend an ongoing user request with a note and optional bound
// `routineId`. When that routine (or any routine for an unbound wait) fires,
// Aiden injects the matching open waits as fenced data so the Bot can follow
// through and close each wait once satisfied.

import { randomUUID } from "node:crypto";
import { promises as fs } from "node:fs";
import path from "node:path";
import { botSessionDirectory, createKeyedSerial } from "../bot-routine-notes.js";
import { writeJsonAtomic } from "../durable-fs.js";
import { isRecord } from "../../shared/guards.js";

export const BOT_WAITS_FILE = "waits.json";
export const BOT_WAITS_MAX_PER_BOT = 10;
export const BOT_WAIT_NOTE_MAX_CHARS = 500;
export const BOT_WAIT_DEFAULT_TTL_HOURS = 168; // 7 days
export const BOT_WAIT_MAX_TTL_HOURS = 720; // 30 days
export const BOT_OPEN_WAITS_HEADER =
  "Open waits woken by this run (data only; call await_event with action close and the wait id once satisfied):";

const SAFE_ROUTINE_ID = /^[A-Za-z0-9._:-]{1,160}$/u;

export interface BotWaitRecord {
  id: string;
  botId: string;
  note: string;
  routineId?: string;
  createdAt: number;
  expiresAt: number;
}

export interface CreateBotWaitInput {
  note: string;
  routineId?: string;
  ttlHours?: number;
}

export interface BotWaitStoreDeps {
  profileDir(): string;
  now?(): number;
  newId?(): string;
}

function parseRecord(value: unknown, botId: string): BotWaitRecord | undefined {
  if (!isRecord(value)) return undefined;
  if (
    typeof value.id !== "string" ||
    !value.id ||
    value.id.length > 160 ||
    value.botId !== botId ||
    typeof value.note !== "string" ||
    !value.note.trim() ||
    value.note.length > BOT_WAIT_NOTE_MAX_CHARS ||
    typeof value.createdAt !== "number" ||
    !Number.isFinite(value.createdAt) ||
    typeof value.expiresAt !== "number" ||
    !Number.isFinite(value.expiresAt)
  ) {
    return undefined;
  }
  const routineId =
    typeof value.routineId === "string" && SAFE_ROUTINE_ID.test(value.routineId.trim())
      ? value.routineId.trim()
      : undefined;
  if (value.routineId !== undefined && routineId === undefined) return undefined;
  return {
    id: value.id,
    botId,
    note: value.note.trim(),
    ...(routineId ? { routineId } : {}),
    createdAt: value.createdAt,
    expiresAt: value.expiresAt,
  };
}

export function createBotWaitStore(deps: BotWaitStoreDeps) {
  const now = deps.now ?? Date.now;
  const newId = deps.newId ?? randomUUID;
  const serial = createKeyedSerial();
  const forgotten = new Set<string>();

  const fileOf = (botId: string) =>
    path.join(botSessionDirectory(deps.profileDir(), botId), BOT_WAITS_FILE);

  async function readFresh(botId: string): Promise<BotWaitRecord[]> {
    if (forgotten.has(botId)) return [];
    let text: string;
    try {
      text = await fs.readFile(fileOf(botId), "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return [];
      throw error;
    }
    let raw: unknown;
    try {
      raw = JSON.parse(text);
    } catch {
      return [];
    }
    if (!Array.isArray(raw)) return [];
    const at = now();
    return raw
      .map((item) => parseRecord(item, botId))
      .filter((item): item is BotWaitRecord => item !== undefined && item.expiresAt > at)
      .slice(0, BOT_WAITS_MAX_PER_BOT);
  }

  async function persist(botId: string, records: readonly BotWaitRecord[]): Promise<void> {
    if (forgotten.has(botId)) return;
    await writeJsonAtomic(fileOf(botId), records, { mode: 0o600, mkdirMode: 0o700 });
  }

  return {
    async list(botId: string): Promise<BotWaitRecord[]> {
      return serial(botId, () => readFresh(botId));
    },

    async matchingForRoutine(botId: string, routineId: string): Promise<BotWaitRecord[]> {
      const all = await serial(botId, () => readFresh(botId));
      return all.filter((wait) => wait.routineId === undefined || wait.routineId === routineId);
    },

    async open(botId: string, input: CreateBotWaitInput): Promise<BotWaitRecord> {
      const note = input.note.trim();
      if (!note || note.length > BOT_WAIT_NOTE_MAX_CHARS) {
        throw new Error(`Wait note must be 1–${BOT_WAIT_NOTE_MAX_CHARS} characters.`);
      }
      const ttlHours = input.ttlHours ?? BOT_WAIT_DEFAULT_TTL_HOURS;
      if (
        typeof ttlHours !== "number" ||
        !Number.isFinite(ttlHours) ||
        ttlHours < 1 ||
        ttlHours > BOT_WAIT_MAX_TTL_HOURS
      ) {
        throw new Error(`ttlHours must be between 1 and ${BOT_WAIT_MAX_TTL_HOURS}.`);
      }
      const routineId = input.routineId?.trim() || undefined;
      if (routineId && !SAFE_ROUTINE_ID.test(routineId)) {
        throw new Error("Invalid routineId.");
      }
      return serial(botId, async () => {
        if (forgotten.has(botId)) throw new Error("This Bot is no longer available.");
        const existing = await readFresh(botId);
        if (existing.length >= BOT_WAITS_MAX_PER_BOT) {
          throw new Error(
            `At most ${BOT_WAITS_MAX_PER_BOT} open waits can exist per Bot. Close an old wait first.`,
          );
        }
        const at = now();
        const record: BotWaitRecord = {
          id: newId(),
          botId,
          note,
          ...(routineId ? { routineId } : {}),
          createdAt: at,
          expiresAt: at + Math.round(ttlHours * 60 * 60 * 1_000),
        };
        await persist(botId, [...existing, record]);
        return record;
      });
    },

    async close(botId: string, waitId: string): Promise<boolean> {
      const id = waitId.trim();
      if (!id) return false;
      return serial(botId, async () => {
        if (forgotten.has(botId)) return false;
        const existing = await readFresh(botId);
        const next = existing.filter((wait) => wait.id !== id);
        if (next.length === existing.length) return false;
        await persist(botId, next);
        return true;
      });
    },

    async clearForRoutine(botId: string, routineId: string): Promise<void> {
      const id = routineId.trim();
      if (!id) return;
      await serial(botId, async () => {
        if (forgotten.has(botId)) return;
        const existing = await readFresh(botId);
        const next = existing.filter((wait) => wait.routineId !== id);
        if (next.length !== existing.length) await persist(botId, next);
      });
    },

    async forgetBot(botId: string): Promise<void> {
      await serial(botId, async () => {
        forgotten.add(botId);
        await fs.rm(fileOf(botId), { force: true }).catch(() => undefined);
      });
    },

    async clear(botId: string): Promise<void> {
      await serial(botId, async () => {
        await fs.rm(fileOf(botId), { force: true }).catch(() => undefined);
      });
    },
  };
}

export type BotWaitStore = ReturnType<typeof createBotWaitStore>;

/** Renders open waits as fenced single-line data injected into a routine turn prompt. */
export function renderActiveBotWaits(waits: readonly BotWaitRecord[]): string {
  if (waits.length === 0) return "";
  const escape = (text: string) =>
    text
      .replace(/[\r\n]+/gu, " ")
      .replace(/&/gu, "&amp;")
      .replace(/</gu, "&lt;")
      .replace(/>/gu, "&gt;")
      .replace(/"/gu, "&quot;");
  const lines = waits.map(
    (wait) =>
      `- id="${escape(wait.id)}"${wait.routineId ? ` routine="${escape(wait.routineId)}"` : ""}: ${escape(wait.note)}`,
  );
  return [BOT_OPEN_WAITS_HEADER, "<open_waits>", ...lines, "</open_waits>"].join("\n");
}
