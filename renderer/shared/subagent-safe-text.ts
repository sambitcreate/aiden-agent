import { decodeHTMLStrict } from "entities";
import { toString as markdownToString } from "mdast-util-to-string";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import remarkParse from "remark-parse";
import { unified } from "unified";
import {
  colonBlockNameIsLabel,
  containsHighConfidenceSecretCore,
  containsHighConfidenceSecretIncludingEncodingsCore,
  containsObfuscatedAssignmentKey,
  CONTROL_SPLIT_REDACTION,
  controlVariants,
  decodePercentLayers,
  ENCODED_TEXT_REDACTION,
  ENCODING_ESCAPE,
  isWrappedSecretTail,
  lineIsPathOrVersion,
  MARKDOWN_CONTENT_REDACTION,
  mayRequireRendererMarkdownCheck,
  nonMarkdownPolicyIsUnsafe,
  nonMarkdownPolicyIsUnsafeForSettled,
  redactMultilineCredentialBlocks,
  redactSecretNamedSameLineValues,
  redactSensitiveNextLineBlocks,
  registerSubagentHtmlEntityDecoder,
  sanitizeCredentialText,
  sanitizeVariant,
  settledSanitizeVariant,
  stripGeneratedRedactions,
  type SubagentTextSanitization,
  UNSETTLED_TEXT_REDACTION,
} from "./subagent-safe-text-core.js";

registerSubagentHtmlEntityDecoder(decodeHTMLStrict);

export {
  containsHighConfidenceSecretCore as containsHighConfidenceSecret,
  containsHighConfidenceSecretIncludingEncodingsCore as containsHighConfidenceSecretIncludingEncodings,
  isWrappedSecretTail,
  lineIsPathOrVersion,
  redactMultilineCredentialBlocks,
  redactSecretNamedSameLineValues,
  redactSensitiveNextLineBlocks,
  sanitizeCredentialText,
  type SubagentTextSanitization,
};

const DISALLOWED_SNAPSHOT_MARKDOWN_NODES = new Set([
  "image",
  "imageReference",
  "inlineMath",
  "math",
]);

let snapshotMarkdownParser: { parse(value: string): unknown } | undefined;

function getSnapshotMarkdownParser() {
  return (snapshotMarkdownParser ??= unified().use(remarkParse).use(remarkGfm).use(remarkMath));
}

function markdownContainsNodeType(value: unknown, types: ReadonlySet<string>): boolean {
  if (!value || typeof value !== "object") return false;
  const node = value as { children?: unknown[]; type?: unknown };
  if (typeof node.type === "string" && types.has(node.type)) return true;
  return Array.isArray(node.children)
    ? node.children.some((child) => markdownContainsNodeType(child, types))
    : false;
}

function markdownContainsUnsafeMetadata(value: unknown): boolean {
  if (!value || typeof value !== "object") return false;
  const node = value as {
    children?: unknown[];
    title?: unknown;
    url?: unknown;
  };
  for (const candidate of [node.url, node.title]) {
    if (typeof candidate !== "string") continue;
    const decoded = decodePercentLayers(candidate);
    if (decoded.exhausted) return true;
    const comparable = stripGeneratedRedactions(decoded.value);
    if (nonMarkdownPolicyIsUnsafe(comparable, true)) return true;
  }
  return Array.isArray(node.children)
    ? node.children.some((child) => markdownContainsUnsafeMetadata(child))
    : false;
}

function rendererMarkdownIsUnsafe(value: string): boolean {
  if (!mayRequireRendererMarkdownCheck(value)) return false;
  try {
    const tree = getSnapshotMarkdownParser().parse(value);
    // V1 inspector output never needs active remote resources. Math is also
    // rejected because KaTeX can turn TeX commands into visible identifier
    // characters that are absent from the source string.
    if (
      markdownContainsNodeType(tree, DISALLOWED_SNAPSHOT_MARKDOWN_NODES) ||
      markdownContainsUnsafeMetadata(tree)
    ) {
      return true;
    }
    // Generated placeholders are already policy output. Remove their rendered
    // form—and an assignment that owns one—before comparing production-visible
    // text with the raw sanitizer.
    const renderedText = stripGeneratedRedactions(
      markdownToString(tree, { includeImageAlt: true }),
    );
    return nonMarkdownPolicyIsUnsafe(renderedText, true);
  } catch {
    return true;
  }
}

function sanitizeWithPolicyFacts(
  value: string,
  includeEnvironment: boolean,
): SubagentTextSanitization {
  const { compact, hadControls, spaced } = controlVariants(value);
  const safe = settledSanitizeVariant(spaced, includeEnvironment);
  const directReplacement = safe !== spaced;
  if (nonMarkdownPolicyIsUnsafeForSettled(safe, includeEnvironment, !directReplacement)) {
    // The encoded-text marker is for credentials hidden by an encoding or a
    // look-alike key. Plain text whose filter output never settles gets the
    // generic marker instead, but only when nothing in it is still encoded:
    // if renormalizing or percent-decoding changes it, an encoding is why.
    const settled = controlVariants(safe);
    const stillEncoded =
      settled.spaced !== safe ||
      ENCODING_ESCAPE.test(safe) ||
      decodePercentLayers(safe).value !== safe;
    const unsettledPlainText =
      !stillEncoded &&
      !containsObfuscatedAssignmentKey(settled.spaced) &&
      sanitizeVariant(settled.spaced, includeEnvironment) !== settled.spaced;
    return {
      text: unsettledPlainText ? UNSETTLED_TEXT_REDACTION : ENCODED_TEXT_REDACTION,
      privacyReplacement: true,
    };
  }
  if (hadControls) {
    const compactSafe = sanitizeVariant(compact, includeEnvironment);
    if (compactSafe !== compact || nonMarkdownPolicyIsUnsafe(compactSafe, includeEnvironment)) {
      return { text: CONTROL_SPLIT_REDACTION, privacyReplacement: true };
    }
    if (includeEnvironment && rendererMarkdownIsUnsafe(compactSafe)) {
      return { text: MARKDOWN_CONTENT_REDACTION, privacyReplacement: true };
    }
  }
  if (includeEnvironment && rendererMarkdownIsUnsafe(safe)) {
    return { text: MARKDOWN_CONTENT_REDACTION, privacyReplacement: true };
  }
  return { text: safe, privacyReplacement: directReplacement };
}

/** Strip high-confidence credentials and absolute filesystem paths at trust boundaries. */
export function sanitizeSubagentText(value: string): string {
  return sanitizeWithPolicyFacts(value, false).text;
}

/**
 * Renderer snapshots are stricter than model-facing reports: even ordinary
 * environment assignments are hidden because no environment data belongs in
 * persisted or IPC-visible child state.
 */
export function sanitizeSubagentSnapshotText(value: string): string {
  return sanitizeWithPolicyFacts(value, true).text;
}

/**
 * Project renderer-safe snapshot text while reporting producer-owned privacy
 * provenance. Literal redaction-marker prose does not set the replacement fact.
 */
export function sanitizeSubagentSnapshotTextWithFacts(value: string): SubagentTextSanitization {
  return sanitizeWithPolicyFacts(value, true);
}

const LABEL_LINE_BREAK = /(?<![A-Za-z0-9_])([A-Z]{2,64}):[ \t]*(?:\r\n?|\n)[ \t]*/gu;

/**
 * Collapse text onto one line for single-line previews. A bare all-caps label
 * that ends its line, such as `JSON:` or `TASK:`, is joined to what follows
 * with a dash instead of `: `. On one line, `JSON: value` reads as a setting
 * and would be hidden, although the multi-line text treats it as a label.
 */
export function collapseSubagentTextToSingleLine(value: string): string {
  return value
    .replace(LABEL_LINE_BREAK, (whole, name: string) =>
      colonBlockNameIsLabel(name) ? `${name} — ` : whole,
    )
    .replace(/\s+/gu, " ");
}
