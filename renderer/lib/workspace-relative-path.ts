/** Normalize workspace-relative paths to canonical POSIX form for deduplication and git:review matching. */
export function normalizeWorkspaceRelativePath(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  let normalized = raw.trim().replace(/\\/gu, "/").replace(/\/+/gu, "/");
  while (normalized.startsWith("./")) {
    normalized = normalized.slice(2);
  }
  while (normalized.endsWith("/") && normalized.length > 1) {
    normalized = normalized.slice(0, -1);
  }
  return normalized.length > 0 && normalized !== "." ? normalized : undefined;
}
