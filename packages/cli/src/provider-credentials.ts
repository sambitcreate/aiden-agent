import type { Credential, CredentialStore } from "@earendil-works/pi-ai";
import { dirname, join } from "node:path";
import { rename, rm } from "node:fs/promises";
import { randomUUID } from "node:crypto";
import { EncryptedPiCredentialStore } from "../../../main/services/pi-credential-store-core.js";
import { fileCredentialCipher } from "./credentials.ts";
import { acquireLease, atomicJson, readJson } from "./state.ts";

const writers = new Map<string, Promise<unknown>>();
const migrations = new Map<string, Promise<void>>();

function needsMigration(current: Record<string, unknown> | null): boolean {
  return (
    !current ||
    current.version !== 1 ||
    !current.entries ||
    Object.hasOwn(current.entries, "azure-openai-responses")
  );
}

/** Compatible Pi credentials with atomic, owner-private migration of legacy auth.json. */
export function createCliProviderCredentials(file: string): CredentialStore {
  const cipher = fileCredentialCipher(dirname(file));
  const store = new EncryptedPiCredentialStore({ filePath: () => file, cipher });
  async function locked<T>(operation: () => Promise<T>, skipIfMigrated = false): Promise<T> {
    const previous = writers.get(file) ?? Promise.resolve();
    const next = previous
      .catch(() => {})
      .then(async () => {
        if (
          skipIfMigrated &&
          !needsMigration(readJson<Record<string, unknown> | null>(file, null))
        ) {
          return undefined as T;
        }
        const release = acquireLease(`${file}.writer`);
        try {
          const current = readJson<Record<string, unknown> | null>(file, null);
          if (current === null) atomicJson(file, { version: 1, entries: {} });
          else if (current.version !== 1 || !current.entries) {
            const staged = join(dirname(file), `.auth-migration-${randomUUID()}.json`);
            const migration = new EncryptedPiCredentialStore({ filePath: () => staged, cipher });
            try {
              // Validate every legacy entry before replacing the original file.
              atomicJson(staged, { version: 1, entries: {} });
              for (const [provider, value] of Object.entries(current).sort(
                ([left], [right]) =>
                  Number(left === "azure-openai-responses") -
                  Number(right === "azure-openai-responses"),
              )) {
                if (
                  !value ||
                  typeof value !== "object" ||
                  !["api_key", "oauth"].includes(String((value as Credential).type))
                )
                  throw new Error("Invalid legacy provider credential.");
                await migration.modify(provider, async () => value as Credential);
              }
              await rename(staged, file);
            } finally {
              await rm(staged, { force: true });
            }
          }
          return await operation();
        } finally {
          release();
        }
      });
    writers.set(file, next);
    try {
      return await next;
    } finally {
      if (writers.get(file) === next) writers.delete(file);
    }
  }
  async function ready() {
    const inFlight = migrations.get(file);
    if (inFlight) return inFlight;
    const current = readJson<Record<string, unknown> | null>(file, null);
    if (!needsMigration(current)) return;
    const migration = locked(async () => {
      const latest = readJson<Record<string, unknown> | null>(file, null);
      if (needsMigration(latest)) await store.list();
    }, true).finally(() => {
      if (migrations.get(file) === migration) migrations.delete(file);
    });
    migrations.set(file, migration);
    return migration;
  }
  return {
    read: async (id, options) => {
      options?.signal?.throwIfAborted();
      await ready();
      return store.read(id, options);
    },
    list: async (options) => {
      options?.signal?.throwIfAborted();
      await ready();
      return store.list(options);
    },
    modify: (id, update, options) => locked(() => store.modify(id, update, options)),
    delete: (id, options) => locked(() => store.delete(id, options)),
  };
}
