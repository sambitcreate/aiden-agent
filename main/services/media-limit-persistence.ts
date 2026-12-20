// Device-local persistence for learned route-level media bounds.
//
// The file lives in Electron's userData directory beside other machine-local
// caches (never in portable config). It is a small bounded cache of route
// limits, written 0600 and compact like other app-owned state. A corrupt or
// unsafe file is left for DataStore's rescue copy and reads as empty.

import { DataStore } from "./data-store.js";
import type { MediaLimitPersistence, PersistedMediaRouteBound } from "./media-limit.js";

export const MEDIA_LIMITS_FILE = "media-limits.json";
const MAX_BYTES = 256 * 1024;
const MAX_ROUTES = 256;

interface MediaLimitsDocument {
  version: 1;
  routes: PersistedMediaRouteBound[];
}

function emptyDocument(): MediaLimitsDocument {
  return { version: 1, routes: [] };
}

function positiveInt(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 1 ? value : undefined;
}

function parseRoute(value: unknown): PersistedMediaRouteBound | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  if (typeof raw.provider !== "string" || !raw.provider) return undefined;
  if (typeof raw.model !== "string" || !raw.model) return undefined;
  if (raw.baseUrl !== undefined && typeof raw.baseUrl !== "string") return undefined;
  const maxImages = raw.maxImages === undefined ? undefined : positiveInt(raw.maxImages);
  const maxBytes = raw.maxBytes === undefined ? undefined : positiveInt(raw.maxBytes);
  if (raw.maxImages !== undefined && maxImages === undefined) return undefined;
  if (raw.maxBytes !== undefined && maxBytes === undefined) return undefined;
  if (maxImages === undefined && maxBytes === undefined) return undefined;
  if (raw.allowDropAllBytes !== undefined && typeof raw.allowDropAllBytes !== "boolean") {
    return undefined;
  }
  const updatedAt =
    typeof raw.updatedAt === "number" && Number.isFinite(raw.updatedAt) ? raw.updatedAt : 0;
  return {
    provider: raw.provider,
    model: raw.model,
    ...(typeof raw.baseUrl === "string" && raw.baseUrl ? { baseUrl: raw.baseUrl } : {}),
    ...(maxImages === undefined ? {} : { maxImages }),
    ...(maxBytes === undefined ? {} : { maxBytes }),
    ...(raw.allowDropAllBytes === true ? { allowDropAllBytes: true } : {}),
    updatedAt,
  };
}

function parseDocument(value: unknown): MediaLimitsDocument {
  if (!value || typeof value !== "object" || Array.isArray(value)) return emptyDocument();
  const raw = value as Record<string, unknown>;
  if (raw.version !== 1 || !Array.isArray(raw.routes)) return emptyDocument();
  const routes: PersistedMediaRouteBound[] = [];
  const seen = new Set<string>();
  for (const entry of raw.routes) {
    if (routes.length >= MAX_ROUTES) break;
    const route = parseRoute(entry);
    if (!route) continue;
    const key = `${route.provider}\0${route.model}\0${(route.baseUrl ?? "").replace(/\/+$/u, "")}`;
    if (seen.has(key)) continue;
    seen.add(key);
    routes.push(route);
  }
  return { version: 1, routes };
}

export interface MediaLimitPersistenceOptions {
  /** Directory holding the file; defaults to Electron's userData directory. */
  root?: () => string;
}

export function createMediaLimitPersistence(
  options: MediaLimitPersistenceOptions = {},
): MediaLimitPersistence {
  const store = new DataStore<MediaLimitsDocument>(
    MEDIA_LIMITS_FILE,
    emptyDocument(),
    options.root,
    {
      maxBytes: MAX_BYTES,
      fileMode: 0o600,
      compact: true,
      normalize: parseDocument,
      isSafe: (value) => {
        const doc = parseDocument(value);
        return doc.routes.length > 0 || (value as { routes?: unknown })?.routes instanceof Array;
      },
    },
  );
  return {
    async load() {
      const doc = await store.load();
      return doc.routes;
    },
    async save(routes) {
      const bounded = routes.slice(-MAX_ROUTES).map((route) => ({ ...route }));
      await store.update((draft) => {
        draft.routes = bounded;
      });
    },
  };
}
