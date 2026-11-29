/** Shared structural guards for untrusted JSON-shaped values in the main process. */

/** A plain object record: not null and not an array. */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The value itself when it is a plain object record (see `isRecord`); otherwise null. */
export function ownRecord(value: unknown): Record<string, unknown> | null {
  return isRecord(value) ? value : null;
}

/**
 * True when `record` owns every `required` key and has no key outside
 * `required` and `optional`. Inherited properties never satisfy a requirement.
 */
export function hasExactKeys(
  record: Record<string, unknown>,
  required: readonly string[],
  optional: readonly string[] = [],
): boolean {
  const allowed = new Set([...required, ...optional]);
  return (
    required.every((key) => Object.prototype.hasOwnProperty.call(record, key)) &&
    Object.keys(record).every((key) => allowed.has(key))
  );
}

/** The value itself when it is a non-empty string; otherwise throws naming `name`. */
export function asString(value: unknown, name: string): string {
  if (typeof value !== "string" || value.length === 0) {
    throw new Error(`Expected non-empty string for "${name}".`);
  }
  return value;
}
