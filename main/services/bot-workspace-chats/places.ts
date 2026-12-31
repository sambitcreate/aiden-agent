// Which workspaces each Bot may start chats in (docs/bots-start-chats.md).
//
// Kept apart from the Bot's record, so only the person changes it (from the
// Bot's Profile), a Bot's own `update_bot` can't reach it, and phones never
// receive it. A workspace that is gone simply stops matching; a damaged file
// reads as empty, so a Bot may start chats nowhere rather than anywhere.

import {
  parseBotChatPlaces,
  type BotChatPlace,
  type BotChatPlaceApproval,
} from "../../../renderer/shared/bot-workspace-chats.js";
import type { Workspace } from "../types.js";

export interface BotChatPlacesDocument {
  version: 1;
  bots: Record<string, BotChatPlace[]>;
}

export interface BotChatPlacesStorage {
  load(): Promise<unknown>;
  save(document: BotChatPlacesDocument): Promise<void>;
}

const BOT_ID = /^[A-Za-z0-9._:-]{1,160}$/u;

export function emptyBotChatPlacesDocument(): BotChatPlacesDocument {
  return { version: 1, bots: {} };
}

export function parseBotChatPlacesDocument(value: unknown): BotChatPlacesDocument {
  if (!value || typeof value !== "object" || Array.isArray(value))
    return emptyBotChatPlacesDocument();
  const record = value as Record<string, unknown>;
  if (
    record.version !== 1 ||
    !record.bots ||
    typeof record.bots !== "object" ||
    Array.isArray(record.bots)
  ) {
    return emptyBotChatPlacesDocument();
  }
  const bots: Record<string, BotChatPlace[]> = {};
  for (const [botId, places] of Object.entries(record.bots as Record<string, unknown>)) {
    if (!BOT_ID.test(botId)) continue;
    const parsed = parseBotChatPlaces(places);
    if (parsed.length > 0) bots[botId] = parsed;
  }
  return { version: 1, bots };
}

/**
 * The approval a Bot's list gives a workspace, or undefined when it may not
 * start chats there. A managed worktree takes its repository's row: allowing
 * a repository allows its worktrees.
 */
export function botChatPlaceApproval(
  places: readonly BotChatPlace[],
  workspace: Pick<Workspace, "id" | "managedWorktree">,
  workspaces: readonly Pick<Workspace, "id" | "folderPath" | "managedWorktree">[],
): BotChatPlaceApproval | undefined {
  const own = places.find((place) => place.workspaceId === workspace.id);
  if (own) return own.approval;
  const repository = workspace.managedWorktree?.repositoryPath;
  if (!repository) return undefined;
  const source = workspaces.find(
    (candidate) => candidate.managedWorktree === undefined && candidate.folderPath === repository,
  );
  return source ? places.find((place) => place.workspaceId === source.id)?.approval : undefined;
}

export class BotChatPlaceStore {
  private document: BotChatPlacesDocument | undefined;
  private loading: Promise<BotChatPlacesDocument> | undefined;
  private writes: Promise<void> = Promise.resolve();

  constructor(
    private readonly storage: BotChatPlacesStorage,
    private readonly log: (message: string, error?: unknown) => void = () => undefined,
  ) {}

  private load(): Promise<BotChatPlacesDocument> {
    if (this.document) return Promise.resolve(this.document);
    this.loading ??= (async () => {
      let saved: unknown;
      try {
        saved = await this.storage.load();
      } catch (error) {
        this.log("Could not read the workspaces Bots may start chats in.", error);
      }
      this.document ??= parseBotChatPlacesDocument(saved);
      return this.document;
    })();
    return this.loading;
  }

  /** The Bot's list, in its order. */
  async list(botId: string): Promise<BotChatPlace[]> {
    return structuredClone((await this.load()).bots[botId] ?? []);
  }

  /** Replaces the Bot's list. Damaged and repeated rows are dropped, as on read. */
  async set(botId: string, places: unknown): Promise<BotChatPlace[]> {
    if (!BOT_ID.test(botId)) throw new Error("Invalid Bot.");
    const parsed = parseBotChatPlaces(places);
    return this.mutate((document) => {
      if (parsed.length > 0) document.bots[botId] = parsed;
      else delete document.bots[botId];
      return structuredClone(parsed);
    });
  }

  /** A deleted Bot's list goes with it. */
  async forget(botId: string): Promise<void> {
    await this.mutate((document) => {
      delete document.bots[botId];
    });
  }

  /** Waits for every save started so far. */
  flush(): Promise<void> {
    return this.writes;
  }

  /**
   * A change counts only once it is saved: a save that fails leaves the list
   * as it was, in memory too, and rejects, so a removal the person saw fail
   * can't come back after a restart as a still-allowed workspace.
   */
  private mutate<T>(change: (document: BotChatPlacesDocument) => T): Promise<T> {
    const run = this.writes.then(async () => {
      const next = structuredClone(await this.load());
      const value = change(next);
      await this.storage.save(next);
      this.document = next;
      return value;
    });
    this.writes = run.then(
      () => undefined,
      (error: unknown) => this.log("Could not save the workspaces Bots may start chats in.", error),
    );
    return run;
  }
}
