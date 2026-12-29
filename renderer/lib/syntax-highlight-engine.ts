// Worker-side highlight.js engine with lazy grammar loading, line-length cap,
// balanced per-line HTML splitting, and incremental continuation tracking.
//
// IMPORTANT: Never import this module from main-thread renderer code. It is
// loaded inside `syntax-highlight.worker.ts` (and unit tests) so `highlight.js`
// core and all 39 grammar chunks stay off the main thread and out of the
// main-window initial JS bundle.

import type { HLJSApi, LanguageFn } from "highlight.js";
import type { HighlightLanguage } from "./syntax-highlight-languages";
import {
  MAX_TOKENIZE_LINE_LENGTH,
  type HighlightContinuationState,
  type HighlightWorkerRequest,
  type HighlightWorkerResponse,
} from "./syntax-highlight-protocol";

type GrammarModule = { default: LanguageFn };

interface HighlightModeNode {
  scope?: string;
  className?: string;
  begin?: unknown;
  end?: unknown;
  parent?: HighlightModeNode;
}

interface HighlightResultWithTop {
  value: string;
  _top?: HighlightModeNode;
}

const GRAMMARS: Record<HighlightLanguage, () => Promise<GrammarModule>> = {
  bash: () => import("highlight.js/lib/languages/bash"),
  c: () => import("highlight.js/lib/languages/c"),
  cpp: () => import("highlight.js/lib/languages/cpp"),
  csharp: () => import("highlight.js/lib/languages/csharp"),
  css: () => import("highlight.js/lib/languages/css"),
  dart: () => import("highlight.js/lib/languages/dart"),
  diff: () => import("highlight.js/lib/languages/diff"),
  dockerfile: () => import("highlight.js/lib/languages/dockerfile"),
  elixir: () => import("highlight.js/lib/languages/elixir"),
  go: () => import("highlight.js/lib/languages/go"),
  graphql: () => import("highlight.js/lib/languages/graphql"),
  haskell: () => import("highlight.js/lib/languages/haskell"),
  ini: () => import("highlight.js/lib/languages/ini"),
  java: () => import("highlight.js/lib/languages/java"),
  javascript: () => import("highlight.js/lib/languages/javascript"),
  json: () => import("highlight.js/lib/languages/json"),
  kotlin: () => import("highlight.js/lib/languages/kotlin"),
  less: () => import("highlight.js/lib/languages/less"),
  lua: () => import("highlight.js/lib/languages/lua"),
  makefile: () => import("highlight.js/lib/languages/makefile"),
  markdown: () => import("highlight.js/lib/languages/markdown"),
  objectivec: () => import("highlight.js/lib/languages/objectivec"),
  perl: () => import("highlight.js/lib/languages/perl"),
  php: () => import("highlight.js/lib/languages/php"),
  plaintext: () => import("highlight.js/lib/languages/plaintext"),
  powershell: () => import("highlight.js/lib/languages/powershell"),
  protobuf: () => import("highlight.js/lib/languages/protobuf"),
  python: () => import("highlight.js/lib/languages/python"),
  r: () => import("highlight.js/lib/languages/r"),
  ruby: () => import("highlight.js/lib/languages/ruby"),
  rust: () => import("highlight.js/lib/languages/rust"),
  scala: () => import("highlight.js/lib/languages/scala"),
  scss: () => import("highlight.js/lib/languages/scss"),
  shell: () => import("highlight.js/lib/languages/shell"),
  sql: () => import("highlight.js/lib/languages/sql"),
  swift: () => import("highlight.js/lib/languages/swift"),
  typescript: () => import("highlight.js/lib/languages/typescript"),
  xml: () => import("highlight.js/lib/languages/xml"),
  yaml: () => import("highlight.js/lib/languages/yaml"),
};

// Grammars that embed another grammar (shell sessions highlight their commands
// as bash; HTML highlights inline <script>/<style>).
const EMBEDDED: Partial<Record<HighlightLanguage, readonly HighlightLanguage[]>> = {
  shell: ["bash"],
  xml: ["javascript", "css"],
  markdown: ["xml"],
  php: ["xml"],
};

const MAX_CONTINUATION_CARRY_LINES = 4;

/** Escape raw text for safe insertion via `dangerouslySetInnerHTML`. */
export function escapeHtml(text: string): string {
  return text
    .replace(/&/gu, "&amp;")
    .replace(/</gu, "&lt;")
    .replace(/>/gu, "&gt;")
    .replace(/"/gu, "&quot;")
    .replace(/'/gu, "&#x27;");
}

/**
 * Split highlight.js HTML output on `\n` while balancing any `<span ...>` tags
 * that span across newlines so each line is self-contained valid HTML.
 */
export function splitHighlightedHtmlLines(html: string): string[] {
  const lines: string[] = [];
  const openTags: string[] = [];
  let current = "";
  let index = 0;

  while (index < html.length) {
    const ch = html[index];
    if (ch === "\n") {
      if (openTags.length > 0) {
        current += "</span>".repeat(openTags.length);
      }
      lines.push(current);
      current = openTags.join("");
      index += 1;
      continue;
    }

    if (ch === "<") {
      const closeIndex = html.indexOf(">", index);
      if (closeIndex !== -1) {
        const tag = html.slice(index, closeIndex + 1);
        if (tag.startsWith("<span")) {
          openTags.push(tag);
        } else if (tag === "</span>") {
          openTags.pop();
        }
        current += tag;
        index = closeIndex + 1;
        continue;
      }
    }

    current += ch;
    index += 1;
  }

  lines.push(current);
  return lines;
}

function modeStackSignature(top: HighlightModeNode | undefined): string {
  if (!top?.parent) return "";
  const parts: string[] = [];
  let cursor: HighlightModeNode | undefined = top;
  while (cursor?.parent) {
    const label = cursor.scope ?? cursor.className ?? String(cursor.begin ?? "");
    parts.push(`${label}:${String(cursor.end ?? "")}`);
    cursor = cursor.parent;
  }
  return parts.join("|");
}

export interface HighlightEngineOptions {
  grammarLoaders?: Partial<Record<HighlightLanguage, () => Promise<GrammarModule>>>;
  maxLineLength?: number;
}

export class HighlightEngine {
  private core: HLJSApi | undefined;
  private corePromise: Promise<HLJSApi> | undefined;
  private readonly registered = new Set<HighlightLanguage>();
  private readonly pending = new Map<HighlightLanguage, Promise<boolean>>();
  private readonly grammarLoaders: Record<HighlightLanguage, () => Promise<GrammarModule>>;
  private readonly maxLineLength: number;

  constructor(options: HighlightEngineOptions = {}) {
    this.grammarLoaders = { ...GRAMMARS, ...options.grammarLoaders };
    this.maxLineLength = options.maxLineLength ?? MAX_TOKENIZE_LINE_LENGTH;
  }

  private loadCore(): Promise<HLJSApi> {
    this.corePromise ??= import("highlight.js/lib/core")
      .then((module) => {
        this.core = module.default;
        return this.core;
      })
      .catch((error: unknown) => {
        this.corePromise = undefined;
        throw error;
      });
    return this.corePromise;
  }

  async ensureLanguage(language: HighlightLanguage): Promise<boolean> {
    if (this.registered.has(language) && this.core) return true;
    let promise = this.pending.get(language);
    if (!promise) {
      promise = this.register(language).then(
        () => true,
        () => {
          this.pending.delete(language);
          return false;
        },
      );
      this.pending.set(language, promise);
    }
    return promise;
  }

  private async register(language: HighlightLanguage): Promise<void> {
    const loader = this.grammarLoaders[language];
    if (!loader) throw new Error(`Unsupported highlight language: ${language}`);
    const embedded = EMBEDDED[language] ?? [];
    const [hljs, grammar] = await Promise.all([
      this.loadCore(),
      loader(),
      ...embedded.map((name) => this.ensureLanguage(name)),
    ]);
    if (!this.registered.has(language)) {
      hljs.registerLanguage(language, grammar.default);
      this.registered.add(language);
    }
  }

  private runHighlight(code: string, language: HighlightLanguage): HighlightResultWithTop {
    const hljs = this.core;
    if (!hljs) throw new Error("highlight.js core not initialized");
    return hljs.highlight(code, { language, ignoreIllegals: true }) as HighlightResultWithTop;
  }

  private computeNextContinuation(
    language: HighlightLanguage,
    previous: HighlightContinuationState | null,
    segmentLines: readonly string[],
    top: HighlightModeNode | undefined,
  ): HighlightContinuationState | null {
    const signature = modeStackSignature(top);
    if (!signature) return null;
    if (previous && previous.stackSignature === signature) {
      return previous;
    }

    // Find the smallest suffix of lines (up to MAX_CONTINUATION_CARRY_LINES)
    // that reproduces the same open mode stack so continuation state stays tiny.
    const combined = previous
      ? [...previous.carryPrefix.split("\n"), ...segmentLines]
      : [...segmentLines];
    const maxWindow = Math.min(combined.length, MAX_CONTINUATION_CARRY_LINES);
    for (let count = 1; count <= maxWindow; count += 1) {
      const candidate = combined.slice(combined.length - count).join("\n");
      if (candidate.length > this.maxLineLength) break;
      try {
        const probe = this.runHighlight(candidate, language);
        if (modeStackSignature(probe._top) === signature) {
          return { carryPrefix: candidate, stackSignature: signature };
        }
      } catch {
        break;
      }
    }

    const fallback = combined.slice(combined.length - maxWindow).join("\n");
    if (fallback.length <= this.maxLineLength * MAX_CONTINUATION_CARRY_LINES) {
      return { carryPrefix: fallback, stackSignature: signature };
    }
    return null;
  }

  async highlightLines(lines: readonly string[], language: HighlightLanguage): Promise<string[]> {
    const ready = await this.ensureLanguage(language);
    if (!ready) throw new Error(`Failed to load grammar: ${language}`);
    const result = this.highlightLinesWithContinuation(lines, language, null);
    return result.htmlLines;
  }

  async highlightBlock(code: string, language: HighlightLanguage): Promise<string> {
    const ready = await this.ensureLanguage(language);
    if (!ready) throw new Error(`Failed to load grammar: ${language}`);

    const lines = code.split("\n");
    const hasOversizedLine = lines.some((line) => line.length > this.maxLineLength);
    if (!hasOversizedLine) {
      return this.runHighlight(code, language).value;
    }

    const { htmlLines } = this.highlightLinesWithContinuation(lines, language, null);
    return htmlLines.join("\n");
  }

  async highlightIncremental(
    lines: readonly string[],
    language: HighlightLanguage,
    continuation: HighlightContinuationState | null,
  ): Promise<{ htmlLines: string[]; continuation: HighlightContinuationState | null }> {
    if (lines.length === 0) {
      return { htmlLines: [], continuation };
    }
    const ready = await this.ensureLanguage(language);
    if (!ready) throw new Error(`Failed to load grammar: ${language}`);
    return this.highlightLinesWithContinuation(lines, language, continuation);
  }

  private highlightLinesWithContinuation(
    lines: readonly string[],
    language: HighlightLanguage,
    initialContinuation: HighlightContinuationState | null,
  ): { htmlLines: string[]; continuation: HighlightContinuationState | null } {
    const output: string[] = [];
    let continuation = initialContinuation;
    let index = 0;

    while (index < lines.length) {
      if (lines[index]!.length > this.maxLineLength) {
        // Lines exceeding 1,000 characters bypass highlight.js regexes completely
        // and render safely as HTML-escaped plain text.
        output.push(escapeHtml(lines[index]!));
        index += 1;
        continue;
      }

      const segmentStart = index;
      while (index < lines.length && lines[index]!.length <= this.maxLineLength) {
        index += 1;
      }
      const segment = lines.slice(segmentStart, index);

      let prefixLineCount = 0;
      let input: string;
      if (continuation && continuation.carryPrefix.length > 0) {
        prefixLineCount = continuation.carryPrefix.split("\n").length;
        input = `${continuation.carryPrefix}\n${segment.join("\n")}`;
      } else {
        input = segment.join("\n");
      }

      const highlighted = this.runHighlight(input, language);
      const splitLines = splitHighlightedHtmlLines(highlighted.value);
      const segmentHtml = splitLines.slice(prefixLineCount);

      for (let i = 0; i < segment.length; i += 1) {
        output.push(segmentHtml[i] ?? escapeHtml(segment[i]!));
      }

      continuation = this.computeNextContinuation(
        language,
        continuation,
        segment,
        highlighted._top,
      );
    }

    return { htmlLines: output, continuation };
  }

  async handleRequest(request: HighlightWorkerRequest): Promise<HighlightWorkerResponse> {
    try {
      if (request.kind === "block") {
        const html = await this.highlightBlock(request.code, request.language);
        return { id: request.id, ok: true, kind: "block", html };
      }
      if (request.kind === "lines") {
        const htmlLines = await this.highlightLines(request.lines, request.language);
        return { id: request.id, ok: true, kind: "lines", htmlLines };
      }
      const { htmlLines, continuation } = await this.highlightIncremental(
        request.lines,
        request.language,
        request.continuation,
      );
      return { id: request.id, ok: true, kind: "incremental", htmlLines, continuation };
    } catch (error) {
      return {
        id: request.id,
        ok: false,
        error: error instanceof Error ? error.message : String(error),
      };
    }
  }
}
