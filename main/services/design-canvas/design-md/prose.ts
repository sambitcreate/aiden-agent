/**
 * A DESIGN.md's guidance prose for the Styles frame (design mode v2 Phase 5b,
 * S237): the bodies of its Overview and Do's and Don'ts sections, as plain
 * paragraphs and list items.
 *
 * It reads the text the reader already read and linted; it never opens a
 * file. The output is the file's content (S11): plain, bounded text that the
 * renderer draws as text nodes only, with no links, images or HTML. Every pass
 * is linear in the input, so a hostile 64 KiB line can't make it backtrack.
 */
import { canonicalSection } from "./sections.js";

/** Main owns this type; `renderer/shared/design-canvas/styles-frame.ts` keeps a structural copy. */
export type ProseBlock = { type: "p" | "li"; text: string };
/** Per section: at most 4 KiB of text in all (cut with "…"), and 60 blocks. */
export const DESIGN_MD_PROSE_LIMITS = { bytes: 4096, blocks: 60 } as const;

export type DesignMdProse = { overview?: ProseBlock[]; dosAndDonts?: ProseBlock[] };
type SectionKey = keyof DesignMdProse;

/** The longest link destination taken as one; past it, the brackets stay text. */
const MAX_LINK_TARGET = 2048;
const ELLIPSIS = "…";

const FENCE = /^ {0,3}(`{3,}|~{3,})/u;
const HEADING = /^ {0,3}(#{1,6})(?:[ \t](.*))?$/u;
const THEMATIC_BREAK = /^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$/u;
const LIST_ITEM = /^[ \t]*(?:[-*+]|\d{1,9}[.)])[ \t]+(.*)$/u;
const WORD = /[\p{L}\p{N}]/u;
const SPACE = /\s/u;
const ASCII_PUNCTUATION = /[!-/:-@[-`{-~]/u;

function sectionKey(name: string): SectionKey | undefined {
  const folded = canonicalSection(name.trim());
  if (folded === "Overview") return "overview";
  // Do's and Don'ts, also without the apostrophes and with "&".
  const plain = folded.replace(/[’‘]/gu, "'").toLowerCase();
  return /^do'?s (?:and|&) don'?ts$/u.test(plain) ? "dosAndDonts" : undefined;
}

const isBlank = (char: string | undefined) => char === " " || char === "\t";

/** A heading's text: closing `#`s dropped. Scanned by hand, since a regex here backtracks on long runs of spaces. */
function headingText(raw: string | undefined): string {
  const text = (raw ?? "").trim();
  let end = text.length;
  while (end > 0 && text[end - 1] === "#") end--;
  if (end === text.length || (end > 0 && !isBlank(text[end - 1]))) return text;
  return text.slice(0, end).trim();
}

/**
 * `[text](url)` and `![alt](src)` keep their words. Two tables built once (the
 * next `]` from each place, and each `(`'s matching `)`), then one forward
 * pass, so the work stays linear whatever the brackets are.
 */
function dropLinks(text: string): string {
  const nextClose = new Int32Array(text.length + 1).fill(-1);
  for (let index = text.length - 1; index >= 0; index--) {
    nextClose[index] = text[index] === "]" ? index : nextClose[index + 1]!;
  }
  const matchingParen = new Int32Array(text.length).fill(-1);
  const opens: number[] = [];
  for (let index = 0; index < text.length; index++) {
    if (text[index] === "(") opens.push(index);
    else if (text[index] === ")" && opens.length > 0) matchingParen[opens.pop()!] = index;
  }
  let out = "";
  let index = 0;
  while (index < text.length) {
    const char = text[index]!;
    if (char === "\\" && index + 1 < text.length) {
      out += char + text[index + 1];
      index += 2;
      continue;
    }
    if (char === "[" || (char === "!" && text[index + 1] === "[")) {
      const open = char === "[" ? index : index + 1;
      const close = nextClose[open + 1] ?? -1;
      const end = close > open && text[close + 1] === "(" ? matchingParen[close + 1]! : -1;
      if (end > close && end - close <= MAX_LINK_TARGET) {
        out += text.slice(open + 1, close);
        index = end + 1;
        continue;
      }
    }
    out += char;
    index++;
  }
  return out;
}

const isWordAt = (text: string, index: number) =>
  index >= 0 && index < text.length && WORD.test(text[index]!);
const isSpaceAt = (text: string, index: number) =>
  index < 0 || index >= text.length || SPACE.test(text[index]!);

/**
 * Backticks go; a run of `*` goes unless spaces stand on both sides of it
 * (`5 * 3` stays); a run of `_` goes only at an emphasis boundary, a word on
 * one side and a space, punctuation or the edge on the other, so
 * `design_system` keeps its underscore. A backslash escape keeps its character.
 */
function dropEmphasis(text: string): string {
  let out = "";
  let index = 0;
  while (index < text.length) {
    const char = text[index]!;
    if (char === "\\" && index + 1 < text.length && ASCII_PUNCTUATION.test(text[index + 1]!)) {
      out += text[index + 1];
      index += 2;
      continue;
    }
    if (char === "`") {
      index++;
      continue;
    }
    if (char === "*" || char === "_") {
      let end = index;
      while (end < text.length && text[end] === char) end++;
      const before = index - 1;
      const keep =
        char === "*"
          ? isSpaceAt(text, before) && isSpaceAt(text, end)
          : isWordAt(text, before) === isWordAt(text, end);
      if (keep) out += text.slice(index, end);
      index = end;
      continue;
    }
    out += char;
    index++;
  }
  return out;
}

const inline = (text: string) => dropEmphasis(dropLinks(text)).replace(/\s+/gu, " ").trim();

/** The longest prefix of `text` within `bytes` UTF-8 bytes, ellipsis included, cut on a code point. */
function cutToBytes(text: string, bytes: number): string {
  const room = bytes - Buffer.byteLength(ELLIPSIS);
  if (room <= 0) return "";
  let used = 0;
  let end = 0;
  for (const char of text) {
    const size = Buffer.byteLength(char);
    if (used + size > room) break;
    used += size;
    end += char.length;
  }
  return `${text.slice(0, end)}${ELLIPSIS}`;
}

/** Raw lines into blocks, then the section's bounds. */
class SectionBody {
  readonly blocks: ProseBlock[] = [];
  private bytes = 0;
  private full = false;
  private pending: { type: ProseBlock["type"]; lines: string[] } | null = null;

  flush(): void {
    const pending = this.pending;
    this.pending = null;
    if (!pending || this.full) return;
    const text = inline(pending.lines.join(" "));
    if (!text) return;
    if (this.blocks.length >= DESIGN_MD_PROSE_LIMITS.blocks) {
      this.full = true;
      return;
    }
    const size = Buffer.byteLength(text);
    if (this.bytes + size <= DESIGN_MD_PROSE_LIMITS.bytes) {
      this.blocks.push({ type: pending.type, text });
      this.bytes += size;
      return;
    }
    const cut = cutToBytes(text, DESIGN_MD_PROSE_LIMITS.bytes - this.bytes);
    if (cut) this.blocks.push({ type: pending.type, text: cut });
    this.full = true;
  }

  line(raw: string): void {
    if (this.full) return;
    const line = raw.replace(/^ {0,3}(?:>[ \t]?)+/u, "");
    if (!line.trim() || THEMATIC_BREAK.test(line)) {
      this.flush();
      return;
    }
    const item = LIST_ITEM.exec(line);
    if (item) {
      this.flush();
      this.pending = { type: "li", lines: [item[1]!] };
      return;
    }
    if (!this.pending) this.pending = { type: "p", lines: [] };
    this.pending.lines.push(line);
  }

  /** A deeper heading inside the section is a paragraph of its own. */
  heading(text: string): void {
    this.flush();
    this.pending = { type: "p", lines: [text] };
    this.flush();
  }
}

export function proseSections(content: string): DesignMdProse {
  const lines = (content.charCodeAt(0) === 0xfeff ? content.slice(1) : content).split(
    /\r\n|\r|\n/u,
  );
  let index = 0;
  // YAML front matter, as 0.4.0 reads it: a first line of `---` up to the next `---`.
  if (lines[0]?.trimEnd() === "---") {
    const end = lines.findIndex(
      (line, at) => at > 0 && (line.trimEnd() === "---" || line.trimEnd() === "..."),
    );
    index = end < 0 ? lines.length : end + 1;
  }
  const prose: DesignMdProse = {};
  let current: { key: SectionKey; level: number; body: SectionBody } | null = null;
  let fence: { char: string; length: number } | null = null;
  const finish = () => {
    if (!current) return;
    current.body.flush();
    prose[current.key] = current.body.blocks;
    current = null;
  };
  for (; index < lines.length; index++) {
    const line = lines[index]!;
    if (fence) {
      const close = FENCE.exec(line);
      if (
        close &&
        close[1]![0] === fence.char &&
        close[1]!.length >= fence.length &&
        !line.slice(close[0].length).trim()
      ) {
        fence = null;
      }
      continue;
    }
    const open = FENCE.exec(line);
    if (open && !(open[1]![0] === "`" && line.slice(open[0].length).includes("`"))) {
      current?.body.flush();
      fence = { char: open[1]![0]!, length: open[1]!.length };
      continue;
    }
    const heading = HEADING.exec(line);
    if (heading) {
      const level = heading[1]!.length;
      const text = headingText(heading[2]);
      if (current && level > current.level) {
        current.body.heading(text);
        continue;
      }
      finish();
      const key = level <= 3 ? sectionKey(text) : undefined;
      if (key && !(key in prose)) current = { key, level, body: new SectionBody() };
      continue;
    }
    current?.body.line(line);
  }
  finish();
  // A captured section with nothing in it is left out, like one that isn't there.
  for (const key of Object.keys(prose) as SectionKey[])
    if (prose[key]!.length === 0) delete prose[key];
  return prose;
}
