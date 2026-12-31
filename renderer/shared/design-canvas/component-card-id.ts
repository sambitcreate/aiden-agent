// Pure leaf validators for component card filenames and export identifiers
// (design mode v2 Phase 6a, S391). Kept dependency-free so the standalone
// board runner bundle pulls zero renderer/markdown dependencies.

const COMPONENT_CANVAS_FILE_SUFFIX = /\.canvas\.(?:tsx|jsx)$/u;
const COMPONENT_EXPORT_NAME = /^[A-Z][A-Za-z0-9_$]{0,63}$/u;
const MAX_COMPONENT_FILE_CHARS = 256;

/** An app-relative POSIX `*.canvas.{tsx,jsx}` path: no hidden segments, no `node_modules`, no `:`, `?`, or `#`. */
export function isComponentCanvasFile(value: unknown): value is string {
  if (typeof value !== "string" || value.length === 0 || value.length > MAX_COMPONENT_FILE_CHARS)
    return false;
  if (!COMPONENT_CANVAS_FILE_SUFFIX.test(value)) return false;
  // eslint-disable-next-line no-control-regex -- control characters are what this refuses.
  if (/[\u0000-\u001f\u007f\\:?#]/u.test(value)) return false;
  if (value.startsWith("/") || /^[A-Za-z]:/u.test(value)) return false;
  const segments = value.split("/");
  return segments.every(
    (segment) =>
      segment.length > 0 && !segment.startsWith(".") && segment.toLowerCase() !== "node_modules",
  );
}

/** An uppercase-initial JavaScript identifier naming one exported component card. */
export function isComponentExportName(value: unknown): value is string {
  return typeof value === "string" && COMPONENT_EXPORT_NAME.test(value);
}
