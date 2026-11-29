/**
 * Shared structural guards for untrusted JSON-shaped values. This module is
 * bundled into the renderer, main and the CLI, so it stays dependency-free and
 * uses no DOM APIs.
 */

/** An object record: not null and not an array. Null-prototype objects count. */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
