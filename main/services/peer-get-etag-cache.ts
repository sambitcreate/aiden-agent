export interface PeerGetEtagCacheEntry {
  readonly etag: string;
  readonly payload: unknown;
  readonly bytes: number;
}

export interface PeerGetEtagCacheOptions {
  readonly maxEntriesPerHost?: number;
  readonly maxBytesPerHost?: number;
}

interface HostCache {
  readonly entries: Map<string, PeerGetEtagCacheEntry>;
  bytes: number;
}

export const PEER_GET_CACHE_MAX_ENTRIES_PER_HOST = 64;
export const PEER_GET_CACHE_MAX_BYTES_PER_HOST = 4 * 1024 * 1024;

function cloneValue(value: unknown): unknown {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function estimateBytes(payload: unknown): number {
  const serialized = JSON.stringify(payload);
  return serialized === undefined ? 0 : Buffer.byteLength(serialized, "utf8");
}

/**
 * Bounded per-host LRU cache for conditional GET JSON responses.
 * Each host has an isolated entry and byte budget; stored and returned
 * payloads are deep-copied so callers cannot mutate cached entries.
 */
export class PeerGetEtagCache {
  private readonly hosts = new Map<string, HostCache>();
  private readonly maxEntriesPerHost: number;
  private readonly maxBytesPerHost: number;

  constructor(options: PeerGetEtagCacheOptions = {}) {
    this.maxEntriesPerHost = options.maxEntriesPerHost ?? PEER_GET_CACHE_MAX_ENTRIES_PER_HOST;
    this.maxBytesPerHost = options.maxBytesPerHost ?? PEER_GET_CACHE_MAX_BYTES_PER_HOST;
  }

  get(hostId: string, path: string): PeerGetEtagCacheEntry | undefined {
    const host = this.hosts.get(hostId);
    if (!host) return undefined;
    const entry = host.entries.get(path);
    if (!entry) return undefined;
    // Refresh LRU recency.
    host.entries.delete(path);
    host.entries.set(path, entry);
    return entry;
  }

  clonePayload(entry: PeerGetEtagCacheEntry): unknown {
    return cloneValue(entry.payload);
  }

  set(hostId: string, path: string, etag: string, payload: unknown, rawBytes?: number): void {
    const bytes = rawBytes !== undefined && rawBytes >= 0 ? rawBytes : estimateBytes(payload);
    if (bytes > this.maxBytesPerHost || this.maxEntriesPerHost <= 0) {
      this.delete(hostId, path);
      return;
    }
    let host = this.hosts.get(hostId);
    if (!host) {
      host = { entries: new Map(), bytes: 0 };
      this.hosts.set(hostId, host);
    }
    const existing = host.entries.get(path);
    if (existing) {
      host.bytes -= existing.bytes;
      host.entries.delete(path);
    }
    const entry: PeerGetEtagCacheEntry = {
      etag,
      payload: cloneValue(payload),
      bytes,
    };
    host.entries.set(path, entry);
    host.bytes += bytes;
    while (host.entries.size > this.maxEntriesPerHost || host.bytes > this.maxBytesPerHost) {
      const oldestKey = host.entries.keys().next().value;
      if (oldestKey === undefined) break;
      const oldest = host.entries.get(oldestKey);
      host.entries.delete(oldestKey);
      if (oldest) host.bytes -= oldest.bytes;
    }
    if (host.entries.size === 0) this.hosts.delete(hostId);
  }

  delete(hostId: string, path: string): void {
    const host = this.hosts.get(hostId);
    if (!host) return;
    const existing = host.entries.get(path);
    if (!existing) return;
    host.entries.delete(path);
    host.bytes -= existing.bytes;
    if (host.entries.size === 0) this.hosts.delete(hostId);
  }

  clearHost(hostId: string): void {
    this.hosts.delete(hostId);
  }

  clearAll(): void {
    this.hosts.clear();
  }
}
