// Authenticated owner-authored URL watch bindings for Bot event routines.
//
// `event-routines.json` lives in the Bot's session directory, which a
// Full-access `run_command` can rewrite. Relying on an unauthenticated
// `agentProposed: false` marker (or the absence of `sourceProposalId`) inside
// `event-routines.json` would let a shell command disable `botPublicOnlyFetch`
// permanently, even after Shell access is later revoked.
//
// Instead, the host records exact `(botId, routineId, url)` owner grants inside
// the Keychain/Secret-Service-checkpointed `botCapabilityStore` document. Only
// trusted profile `create` (without `sourceProposalId`) and profile `update`
// with a replaced `trigger.source` or explicit `approveOwnerUrl: true` write
// here. Reads fail closed: any URL watch whose `(botId, routineId, url)` does
// not match an authenticated grant (or whenever the authority document is
// unreadable/tampered) is treated as unapproved (`agentProposed: true`) and
// checked through `botPublicOnlyFetch`. Pre-upgrade owner watches with local or
// private addresses therefore require one explicit owner approval in the Bot's
// profile rather than trusting Bot-writable `event-routines.json`.

import { isPathSafeBotCapabilityId } from "../../../renderer/shared/bot-capabilities.js";
import { parseBotWatchUrl } from "../../../renderer/shared/bot-routine-trigger.js";
import { BOT_LIMITS } from "../../../renderer/shared/bots.js";
import { createKeyedSerial } from "../bot-routine-notes.js";

export const BOT_URL_WATCH_AUTHORITY_MAX_ENTRIES = 4_096;
export const BOT_URL_WATCH_AUTHORITY_MAX_BYTES = 1024 * 1024;
const ROUTINE_ID_MAX_CHARS = 128;

export interface BotUrlWatchOwnerGrant {
  botId: string;
  routineId: string;
  url: string;
}

interface BotUrlWatchAuthorityState {
  version: 1;
  ownerSources: BotUrlWatchOwnerGrant[];
}

export interface BotUrlWatchAuthorityPersistence {
  read(): Promise<string | null>;
  write(
    previous: string | null,
    next: string,
    assertCurrent: () => Promise<void>,
    isCurrent: () => boolean,
  ): Promise<void>;
}

export interface BotUrlWatchAuthority {
  /** True only when `(botId, routineId, url)` matches an authenticated owner grant. Fails closed (`false`). */
  isOwnerApproved(botId: string, routineId: string, url: string): Promise<boolean>;
  /** Exact `routineId -> url` owner grants for one Bot. Fails closed (empty map) if authority is unreadable. */
  ownerSourcesForBot(botId: string): Promise<ReadonlyMap<string, string>>;
  /** Exact `botId -> (routineId -> url)` owner grants across all Bots. Fails closed (empty map) if authority is unreadable. */
  allOwnerSources?(): Promise<ReadonlyMap<string, ReadonlyMap<string, string>>>;
  /** Record or update an owner-authored URL source for `(botId, routineId)`. */
  approveOwnerSource(botId: string, routineId: string, url: string): Promise<void>;
  /** Remove an owner URL grant for `(botId, routineId)` if present. */
  revoke(botId: string, routineId: string): Promise<void>;
  /** Remove all owner URL grants for `botId` if any exist. */
  forgetBot(botId: string): Promise<void>;
}

const EMPTY_OWNER_SOURCES: ReadonlyMap<string, string> = new Map();
const EMPTY_ALL_OWNER_SOURCES: ReadonlyMap<string, ReadonlyMap<string, string>> = new Map();

function invalidAuthority(): never {
  throw new Error("Invalid URL watch authority storage.");
}

function assertExactKeys(value: Record<string, unknown>, expected: readonly string[]): void {
  const keys = Object.keys(value);
  if (
    keys.length !== expected.length ||
    !expected.every((key) => Object.prototype.hasOwnProperty.call(value, key))
  ) {
    invalidAuthority();
  }
}

function parseGrant(value: unknown): BotUrlWatchOwnerGrant {
  if (!value || typeof value !== "object" || Array.isArray(value)) invalidAuthority();
  const record = value as Record<string, unknown>;
  assertExactKeys(record, ["botId", "routineId", "url"]);
  if (
    !isPathSafeBotCapabilityId(record.botId, BOT_LIMITS.idChars) ||
    !isPathSafeBotCapabilityId(record.routineId, ROUTINE_ID_MAX_CHARS) ||
    typeof record.url !== "string" ||
    parseBotWatchUrl(record.url) !== record.url
  ) {
    invalidAuthority();
  }
  return {
    botId: record.botId,
    routineId: record.routineId,
    url: record.url,
  };
}

function parseAuthorityState(raw: string | null): BotUrlWatchAuthorityState {
  if (raw === null) return { version: 1, ownerSources: [] };
  if (Buffer.byteLength(raw) > BOT_URL_WATCH_AUTHORITY_MAX_BYTES) invalidAuthority();
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    invalidAuthority();
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) invalidAuthority();
  const record = parsed as Record<string, unknown>;
  assertExactKeys(record, ["version", "ownerSources"]);
  if (
    record.version !== 1 ||
    !Array.isArray(record.ownerSources) ||
    record.ownerSources.length > BOT_URL_WATCH_AUTHORITY_MAX_ENTRIES
  ) {
    invalidAuthority();
  }
  const seen = new Set<string>();
  const ownerSources = record.ownerSources.map((entry) => {
    const grant = parseGrant(entry);
    const key = `${grant.botId}\u0000${grant.routineId}`;
    if (seen.has(key)) invalidAuthority();
    seen.add(key);
    return grant;
  });
  return { version: 1, ownerSources };
}

function indexOwnerSources(
  state: BotUrlWatchAuthorityState,
): ReadonlyMap<string, ReadonlyMap<string, string>> {
  const byBot = new Map<string, Map<string, string>>();
  for (const entry of state.ownerSources) {
    let grants = byBot.get(entry.botId);
    if (!grants) {
      grants = new Map<string, string>();
      byBot.set(entry.botId, grants);
    }
    grants.set(entry.routineId, entry.url);
  }
  return byBot;
}

export function createBotUrlWatchAuthority(options: {
  persistence: BotUrlWatchAuthorityPersistence;
}): BotUrlWatchAuthority {
  const serial = createKeyedSerial();
  let cached:
    | {
        raw: string | null;
        byBot: ReadonlyMap<string, ReadonlyMap<string, string>>;
      }
    | undefined;

  async function allOwnerSources(): Promise<ReadonlyMap<string, ReadonlyMap<string, string>>> {
    try {
      const raw = await options.persistence.read();
      if (cached && cached.raw === raw) {
        return cached.byBot;
      }
      const state = parseAuthorityState(raw);
      const byBot = indexOwnerSources(state);
      cached = { raw, byBot };
      return byBot;
    } catch {
      cached = undefined;
      return EMPTY_ALL_OWNER_SOURCES;
    }
  }

  async function ownerSourcesForBot(botId: string): Promise<ReadonlyMap<string, string>> {
    return (await allOwnerSources()).get(botId) ?? EMPTY_OWNER_SOURCES;
  }

  return {
    allOwnerSources,
    ownerSourcesForBot,

    async isOwnerApproved(botId: string, routineId: string, url: string): Promise<boolean> {
      const normalized = parseBotWatchUrl(url);
      if (!normalized) return false;
      return (await ownerSourcesForBot(botId)).get(routineId) === normalized;
    },

    approveOwnerSource(botId: string, routineId: string, url: string): Promise<void> {
      if (
        !isPathSafeBotCapabilityId(botId, BOT_LIMITS.idChars) ||
        !isPathSafeBotCapabilityId(routineId, ROUTINE_ID_MAX_CHARS)
      ) {
        throw new Error("Invalid URL watch authority identity.");
      }
      const normalized = parseBotWatchUrl(url);
      if (!normalized) throw new Error("Invalid URL watch authority address.");
      return serial("state", async () => {
        const previous = await options.persistence.read();
        const state = parseAuthorityState(previous);
        const existing = state.ownerSources.find(
          (entry) => entry.botId === botId && entry.routineId === routineId,
        );
        if (existing) {
          if (existing.url === normalized) return;
          existing.url = normalized;
        } else {
          if (state.ownerSources.length >= BOT_URL_WATCH_AUTHORITY_MAX_ENTRIES) {
            throw new Error("Protected URL watch authority storage is full.");
          }
          state.ownerSources.push({ botId, routineId, url: normalized });
        }
        const next = JSON.stringify(state);
        if (Buffer.byteLength(next) > BOT_URL_WATCH_AUTHORITY_MAX_BYTES) {
          throw new Error("Protected URL watch authority storage is full.");
        }
        await options.persistence.write(
          previous,
          next,
          async () => {},
          () => true,
        );
        cached = { raw: next, byBot: indexOwnerSources(state) };
      });
    },

    revoke(botId: string, routineId: string): Promise<void> {
      return serial("state", async () => {
        const previous = await options.persistence.read();
        const state = parseAuthorityState(previous);
        const kept = state.ownerSources.filter(
          (entry) => !(entry.botId === botId && entry.routineId === routineId),
        );
        if (kept.length === state.ownerSources.length) return;
        const nextState: BotUrlWatchAuthorityState = {
          version: 1,
          ownerSources: kept,
        };
        const next = JSON.stringify(nextState);
        await options.persistence.write(
          previous,
          next,
          async () => {},
          () => true,
        );
        cached = { raw: next, byBot: indexOwnerSources(nextState) };
      });
    },

    forgetBot(botId: string): Promise<void> {
      return serial("state", async () => {
        const previous = await options.persistence.read();
        const state = parseAuthorityState(previous);
        const kept = state.ownerSources.filter((entry) => entry.botId !== botId);
        if (kept.length === state.ownerSources.length) return;
        const nextState: BotUrlWatchAuthorityState = {
          version: 1,
          ownerSources: kept,
        };
        const next = JSON.stringify(nextState);
        await options.persistence.write(
          previous,
          next,
          async () => {},
          () => true,
        );
        cached = { raw: next, byBot: indexOwnerSources(nextState) };
      });
    },
  };
}
