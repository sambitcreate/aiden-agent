// Bounded, zero-dependency PDF inspector and text extractor.
//
// Sniffs `%PDF-` headers, distinguishes open-password-protected PDFs from
// permissions-only PDFs (empty open password), and extracts page-delimited
// UTF-8 text within strict page, inflation, and character caps.

import { createCipheriv, createHash } from "node:crypto";
import { inflateRawSync, inflateSync } from "node:zlib";

export const DEFAULT_MAX_PDF_TEXT_CHARS = 100_000;
export const DEFAULT_MAX_PDF_PAGES = 200;
export const DEFAULT_MAX_PDF_INFLATED_BYTES = 16 * 1024 * 1024;
export const DEFAULT_MAX_PDF_STREAM_INFLATED_BYTES = 4 * 1024 * 1024;
const MAX_PDF_HEADER_SCAN_BYTES = 1024;
const PDF_TRUNCATION_SUFFIX = "\n… [truncated]";

const PDF_STANDARD_PADDING = Buffer.from([
  0x28, 0xbf, 0x4e, 0x5e, 0x4e, 0x75, 0x8a, 0x41, 0x64, 0x00, 0x4e, 0x56, 0xff, 0xfa, 0x01, 0x08,
  0x2e, 0x2e, 0x00, 0xb6, 0xd0, 0x68, 0x3e, 0x80, 0x2f, 0x0c, 0xa9, 0xfe, 0x64, 0x53, 0x69, 0x7a,
]);

export interface PdfEncryptionCheck {
  encrypted: boolean;
  requiresOpenPassword: boolean;
}

export type PdfTextExtractionResult =
  | { status: "ok"; text: string; pageCount: number; truncated: boolean }
  | { status: "no-text"; pageCount: number }
  | { status: "encrypted" }
  | { status: "error"; message: string };

export interface PdfTextExtractionOptions {
  maxChars?: number;
  maxPages?: number;
  maxInflatedBytes?: number;
}

/**
 * True when the bytes carry a `%PDF-` signature within the first 1024 bytes
 * (matching PDF 1.7 Section 7.5.2 and OpenCode's PDF magic-byte sniffing).
 */
export function isPdfMagicBytes(bytes: Uint8Array): boolean {
  const limit = Math.min(bytes.byteLength, MAX_PDF_HEADER_SCAN_BYTES);
  for (let i = 0; i + 4 < limit; i += 1) {
    if (
      bytes[i] === 0x25 && // %
      bytes[i + 1] === 0x50 && // P
      bytes[i + 2] === 0x44 && // D
      bytes[i + 3] === 0x46 && // F
      bytes[i + 4] === 0x2d // -
    ) {
      return true;
    }
  }
  return false;
}

function md5(chunks: readonly Uint8Array[]): Buffer {
  const hash = createHash("md5");
  for (const chunk of chunks) hash.update(chunk);
  return hash.digest();
}

function rc4(key: Uint8Array, data: Uint8Array): Buffer {
  const s = new Uint8Array(256);
  for (let i = 0; i < 256; i += 1) s[i] = i;
  let j = 0;
  for (let i = 0; i < 256; i += 1) {
    j = (j + s[i]! + key[i % key.length]!) & 0xff;
    const tmp = s[i]!;
    s[i] = s[j]!;
    s[j] = tmp;
  }
  const out = Buffer.allocUnsafe(data.length);
  let i = 0;
  j = 0;
  for (let k = 0; k < data.length; k += 1) {
    i = (i + 1) & 0xff;
    j = (j + s[i]!) & 0xff;
    const tmp = s[i]!;
    s[i] = s[j]!;
    s[j] = tmp;
    out[k] = data[k]! ^ s[(s[i]! + s[j]!) & 0xff]!;
  }
  return out;
}

/** Decode a PDF literal string `(...)` starting at `start` (the opening `(`). */
function parsePdfLiteralString(
  source: string,
  start: number,
): { bytes: Buffer; nextIndex: number } | undefined {
  if (source[start] !== "(") return undefined;
  const out: number[] = [];
  let depth = 0;
  let i = start;
  while (i < source.length) {
    const ch = source[i]!;
    if (ch === "(") {
      if (depth > 0) out.push(0x28);
      depth += 1;
      i += 1;
      continue;
    }
    if (ch === ")") {
      depth -= 1;
      i += 1;
      if (depth === 0) return { bytes: Buffer.from(out), nextIndex: i };
      out.push(0x29);
      continue;
    }
    if (ch === "\\") {
      i += 1;
      if (i >= source.length) break;
      const esc = source[i]!;
      if (esc === "n") {
        out.push(0x0a);
        i += 1;
      } else if (esc === "r") {
        out.push(0x0d);
        i += 1;
      } else if (esc === "t") {
        out.push(0x09);
        i += 1;
      } else if (esc === "b") {
        out.push(0x08);
        i += 1;
      } else if (esc === "f") {
        out.push(0x0c);
        i += 1;
      } else if (esc === "(" || esc === ")" || esc === "\\") {
        out.push(esc.charCodeAt(0));
        i += 1;
      } else if (esc === "\r") {
        i += source[i + 1] === "\n" ? 2 : 1;
      } else if (esc === "\n") {
        i += 1;
      } else if (esc >= "0" && esc <= "7") {
        let octal = esc;
        i += 1;
        for (let k = 0; k < 2 && i < source.length; k += 1) {
          const digit = source[i]!;
          if (digit >= "0" && digit <= "7") {
            octal += digit;
            i += 1;
          } else {
            break;
          }
        }
        out.push(parseInt(octal, 8) & 0xff);
      } else {
        out.push(esc.charCodeAt(0) & 0xff);
        i += 1;
      }
      continue;
    }
    out.push(source.charCodeAt(i) & 0xff);
    i += 1;
  }
  return undefined;
}

/** Decode a PDF hex string `<...>` starting at `start` (the opening `<`). */
function parsePdfHexString(
  source: string,
  start: number,
): { bytes: Buffer; nextIndex: number } | undefined {
  if (source[start] !== "<" || source[start + 1] === "<") return undefined;
  const end = source.indexOf(">", start + 1);
  if (end === -1) return undefined;
  const hex = source.slice(start + 1, end).replace(/\s+/gu, "");
  const padded = hex.length % 2 === 1 ? `${hex}0` : hex;
  if (!/^[0-9a-fA-F]*$/u.test(padded)) return undefined;
  return { bytes: Buffer.from(padded, "hex"), nextIndex: end + 1 };
}

/** Extract a balanced `<< ... >>` dictionary starting at `start`. */
function extractPdfDictionary(source: string, start: number): string | undefined {
  if (source[start] !== "<" || source[start + 1] !== "<") return undefined;
  let depth = 0;
  let i = start;
  while (i < source.length) {
    if (source[i] === "(") {
      const lit = parsePdfLiteralString(source, i);
      if (!lit) return undefined;
      i = lit.nextIndex;
      continue;
    }
    if (source[i] === "<" && source[i + 1] === "<") {
      depth += 1;
      i += 2;
      continue;
    }
    if (source[i] === ">" && source[i + 1] === ">") {
      depth -= 1;
      i += 2;
      if (depth === 0) return source.slice(start, i);
      continue;
    }
    i += 1;
  }
  return undefined;
}

function parseDictStringEntry(dict: string, key: string): Buffer | undefined {
  const regex = new RegExp(`/${key}(?![A-Za-z0-9_])\\s*`, "u");
  const match = regex.exec(dict);
  if (!match) return undefined;
  const valueStart = match.index + match[0].length;
  if (dict[valueStart] === "(") return parsePdfLiteralString(dict, valueStart)?.bytes;
  if (dict[valueStart] === "<" && dict[valueStart + 1] !== "<") {
    return parsePdfHexString(dict, valueStart)?.bytes;
  }
  return undefined;
}

function parseDictIntEntry(dict: string, key: string): number | undefined {
  const regex = new RegExp(`/${key}(?![A-Za-z0-9_])\\s+(-?\\d+)`, "u");
  const match = regex.exec(dict);
  if (!match) return undefined;
  const parsed = Number.parseInt(match[1]!, 10);
  return Number.isSafeInteger(parsed) ? parsed : undefined;
}

function parseDictBoolEntry(dict: string, key: string): boolean | undefined {
  const regex = new RegExp(`/${key}(?![A-Za-z0-9_])\\s+(true|false)`, "u");
  const match = regex.exec(dict);
  if (!match) return undefined;
  return match[1] === "true";
}

function parseDictNameEntry(dict: string, key: string): string | undefined {
  const regex = new RegExp(`/${key}(?![A-Za-z0-9_])\\s*/([A-Za-z0-9_.-]+)`, "u");
  const match = regex.exec(dict);
  return match?.[1];
}

function parseTrailerFirstId(source: string): Buffer | undefined {
  const idMatches = [...source.matchAll(/\/ID\s*\[\s*([(<])/gu)];
  const last = idMatches[idMatches.length - 1];
  if (!last || last.index === undefined) return undefined;
  const valueStart = last.index + last[0].length - 1;
  if (source[valueStart] === "<") return parsePdfHexString(source, valueStart)?.bytes;
  if (source[valueStart] === "(") return parsePdfLiteralString(source, valueStart)?.bytes;
  return undefined;
}

function findObjectBody(source: string, objNum: number, genNum: number): string | undefined {
  const marker = new RegExp(`(?:^|[\\r\\n\\s])${objNum}\\s+${genNum}\\s+obj\\b`, "u");
  const match = marker.exec(source);
  if (!match) return undefined;
  const bodyStart = match.index + match[0].length;
  const endObj = source.indexOf("endobj", bodyStart);
  if (endObj === -1) return undefined;
  return source.slice(bodyStart, endObj);
}

/** ISO 32000-2 Algorithm 2.B (PDF 2.0 / R=6) hash verification for empty user password. */
function computeR6UserHash(password: Buffer, salt: Buffer): Buffer {
  let k = createHash("sha256").update(password).update(salt).digest();
  let e = Buffer.alloc(0);
  for (let round = 0; ; round += 1) {
    const k1 = Buffer.concat([password, k]);
    const repeated = Buffer.allocUnsafe(k1.length * 64);
    for (let i = 0; i < 64; i += 1) k1.copy(repeated, i * k1.length);
    const cipher = createCipheriv("aes-128-cbc", k.subarray(0, 16), k.subarray(16, 32));
    cipher.setAutoPadding(false);
    e = Buffer.concat([cipher.update(repeated), cipher.final()]);
    let mod3 = 0;
    for (let i = 0; i < 16; i += 1) {
      mod3 = (mod3 * 256 + e[i]!) % 3;
    }
    const algo = mod3 === 0 ? "sha256" : mod3 === 1 ? "sha384" : "sha512";
    k = createHash(algo).update(e).digest();
    if (round >= 63 && e[e.length - 1]! <= round - 31) break;
    if (round > 512) break;
  }
  return k.subarray(0, 32);
}

function emptyPasswordAuthenticatesStandard(
  encryptDict: string,
  fileId: Buffer | undefined,
): boolean {
  const filter = parseDictNameEntry(encryptDict, "Filter");
  if (filter && filter !== "Standard") return false;
  const revision = parseDictIntEntry(encryptDict, "R");
  const oEntry = parseDictStringEntry(encryptDict, "O");
  const uEntry = parseDictStringEntry(encryptDict, "U");
  const pEntry = parseDictIntEntry(encryptDict, "P");
  if (revision === undefined || !uEntry) return false;

  if (revision === 5) {
    if (uEntry.length < 40) return false;
    const validationSalt = uEntry.subarray(32, 40);
    const computed = createHash("sha256").update(validationSalt).digest();
    return computed.equals(uEntry.subarray(0, 32));
  }

  if (revision === 6) {
    if (uEntry.length < 40) return false;
    const validationSalt = uEntry.subarray(32, 40);
    const computed = computeR6UserHash(Buffer.alloc(0), validationSalt);
    return computed.equals(uEntry.subarray(0, 32));
  }

  if (revision !== 2 && revision !== 3 && revision !== 4) return false;
  if (!oEntry || oEntry.length < 32 || pEntry === undefined) return false;

  const version = parseDictIntEntry(encryptDict, "V") ?? 1;
  const keyBits = version === 1 ? 40 : (parseDictIntEntry(encryptDict, "Length") ?? 40);
  const keyLength = Math.max(5, Math.min(16, Math.floor(keyBits / 8)));
  const encryptMetadata = parseDictBoolEntry(encryptDict, "EncryptMetadata") ?? true;

  const pBuf = Buffer.alloc(4);
  pBuf.writeInt32LE(pEntry | 0, 0);
  const hashInputs: Uint8Array[] = [PDF_STANDARD_PADDING, oEntry.subarray(0, 32), pBuf];
  if (fileId) hashInputs.push(fileId);
  if (revision >= 4 && !encryptMetadata) {
    hashInputs.push(Buffer.from([0xff, 0xff, 0xff, 0xff]));
  }
  let key = md5(hashInputs);
  if (revision >= 3) {
    for (let i = 0; i < 50; i += 1) {
      key = md5([key.subarray(0, keyLength)]);
    }
  }
  const encryptionKey = key.subarray(0, keyLength);

  if (revision === 2) {
    if (uEntry.length < 32) return false;
    const computed = rc4(encryptionKey, PDF_STANDARD_PADDING);
    return computed.equals(uEntry.subarray(0, 32));
  }

  // R = 3 or 4: Algorithm 5
  if (uEntry.length < 16) return false;
  let data = md5(fileId ? [PDF_STANDARD_PADDING, fileId] : [PDF_STANDARD_PADDING]);
  const derivedKey = Buffer.allocUnsafe(keyLength);
  for (let i = 0; i < 20; i += 1) {
    for (let j = 0; j < keyLength; j += 1) {
      derivedKey[j] = encryptionKey[j]! ^ i;
    }
    data = rc4(derivedKey, data);
  }
  return data.subarray(0, 16).equals(uEntry.subarray(0, 16));
}

/**
 * Inspect a PDF for encryption and determine whether an open (user) password is
 * required. Permissions-only PDFs (empty open password) return
 * `{ encrypted: true, requiresOpenPassword: false }` so they are admitted.
 */
export function detectPdfEncryption(bytes: Uint8Array): PdfEncryptionCheck {
  if (!isPdfMagicBytes(bytes)) {
    return { encrypted: false, requiresOpenPassword: false };
  }
  const latin1 = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("latin1");
  const encryptMatches = [...latin1.matchAll(/\/Encrypt(?![A-Za-z0-9_])\s*/gu)];
  if (encryptMatches.length === 0) {
    return { encrypted: false, requiresOpenPassword: false };
  }

  const last = encryptMatches[encryptMatches.length - 1]!;
  const valueStart = last.index! + last[0].length;
  let encryptDict: string | undefined;

  if (latin1[valueStart] === "<" && latin1[valueStart + 1] === "<") {
    encryptDict = extractPdfDictionary(latin1, valueStart);
  } else {
    const refMatch = /^(\d+)\s+(\d+)\s+R\b/u.exec(latin1.slice(valueStart, valueStart + 40));
    if (refMatch) {
      const objBody = findObjectBody(
        latin1,
        Number.parseInt(refMatch[1]!, 10),
        Number.parseInt(refMatch[2]!, 10),
      );
      if (objBody) {
        const dictStart = objBody.indexOf("<<");
        if (dictStart !== -1) encryptDict = extractPdfDictionary(objBody, dictStart);
      }
    }
  }

  if (!encryptDict) {
    // Presence of `/Encrypt` without a readable dictionary is treated conservatively as locked.
    return { encrypted: true, requiresOpenPassword: true };
  }

  const fileId = parseTrailerFirstId(latin1);
  const openWithEmptyPassword = emptyPasswordAuthenticatesStandard(encryptDict, fileId);
  return {
    encrypted: true,
    requiresOpenPassword: !openWithEmptyPassword,
  };
}

interface PdfObjectRecord {
  num: number;
  gen: number;
  dict: string;
  streamRaw?: Buffer;
}

function parsePdfObjects(bytes: Uint8Array, latin1: string): Map<string, PdfObjectRecord> {
  const objects = new Map<string, PdfObjectRecord>();
  const objRegex = /(?:^|[\r\n])(\d+)\s+(\d+)\s+obj\b/gu;
  let match: RegExpExecArray | null;
  let count = 0;
  const maxObjects = 20_000;

  while ((match = objRegex.exec(latin1)) !== null) {
    if (++count > maxObjects) break;
    const num = Number.parseInt(match[1]!, 10);
    const gen = Number.parseInt(match[2]!, 10);
    const bodyStart = match.index + match[0].length;
    const endObj = latin1.indexOf("endobj", bodyStart);
    if (endObj === -1) break;
    const body = latin1.slice(bodyStart, endObj);

    const dictStart = body.indexOf("<<");
    const dict = dictStart !== -1 ? (extractPdfDictionary(body, dictStart) ?? "") : "";

    let streamRaw: Buffer | undefined;
    const streamMatch = /\bstream(?:\r\n|\n|\r)/u.exec(body);
    if (streamMatch) {
      const dataStart = bodyStart + streamMatch.index + streamMatch[0].length;
      const endStreamIdx = latin1.indexOf("endstream", dataStart);
      if (endStreamIdx !== -1 && endStreamIdx <= endObj) {
        let dataEnd = endStreamIdx;
        if (dataEnd > dataStart && bytes[dataEnd - 1] === 0x0a) dataEnd -= 1;
        if (dataEnd > dataStart && bytes[dataEnd - 1] === 0x0d) dataEnd -= 1;
        streamRaw = Buffer.from(
          bytes.buffer,
          bytes.byteOffset + dataStart,
          Math.max(0, dataEnd - dataStart),
        );
      }
    }

    objects.set(`${num} ${gen}`, { num, gen, dict, streamRaw });
    objRegex.lastIndex = endObj + 6;
  }
  return objects;
}

function decodePdfStream(
  record: PdfObjectRecord,
  remainingInflatedBudget: number,
): { buffer: Buffer; bytesUsed: number } | undefined {
  if (!record.streamRaw) return undefined;
  const limit = Math.min(remainingInflatedBudget, DEFAULT_MAX_PDF_STREAM_INFLATED_BYTES);
  if (limit <= 0) return undefined;

  const filterMatch = /\/Filter\s*(?:\/([A-Za-z0-9]+)|\[([^\]]+)\])/u.exec(record.dict);
  if (!filterMatch) {
    if (record.streamRaw.byteLength > limit) {
      const slice = record.streamRaw.subarray(0, limit);
      return { buffer: slice, bytesUsed: slice.byteLength };
    }
    return { buffer: record.streamRaw, bytesUsed: record.streamRaw.byteLength };
  }

  const filters = filterMatch[1]
    ? [filterMatch[1]]
    : [...(filterMatch[2] ?? "").matchAll(/\/([A-Za-z0-9]+)/gu)].map((m) => m[1]!);

  if (filters.length === 1 && filters[0] === "FlateDecode") {
    try {
      const inflated = inflateSync(record.streamRaw, { maxOutputLength: limit });
      return { buffer: inflated, bytesUsed: inflated.byteLength };
    } catch {
      try {
        const inflated = inflateRawSync(record.streamRaw, { maxOutputLength: limit });
        return { buffer: inflated, bytesUsed: inflated.byteLength };
      } catch {
        return undefined;
      }
    }
  }
  return undefined;
}

function parseRefList(text: string): string[] {
  return [...text.matchAll(/(\d+)\s+(\d+)\s+R\b/gu)].map((m) => `${m[1]} ${m[2]}`);
}

function collectPageObjects(
  objects: Map<string, PdfObjectRecord>,
  maxPages: number,
): PdfObjectRecord[] {
  // Find Catalog -> Pages root
  let pagesRootKey: string | undefined;
  for (const record of objects.values()) {
    if (/\/Type\s*\/Catalog\b/u.test(record.dict)) {
      const pagesMatch = /\/Pages\s+(\d+)\s+(\d+)\s+R\b/u.exec(record.dict);
      if (pagesMatch) {
        pagesRootKey = `${pagesMatch[1]} ${pagesMatch[2]}`;
        break;
      }
    }
  }

  const pages: PdfObjectRecord[] = [];
  const visited = new Set<string>();

  const walk = (key: string) => {
    if (pages.length >= maxPages || visited.has(key)) return;
    visited.add(key);
    const obj = objects.get(key);
    if (!obj) return;
    if (/\/Type\s*\/Page\b(?!s)/u.test(obj.dict)) {
      pages.push(obj);
      return;
    }
    const kidsMatch = /\/Kids\s*\[([^\]]*)\]/u.exec(obj.dict);
    if (kidsMatch) {
      for (const childKey of parseRefList(kidsMatch[1]!)) {
        walk(childKey);
      }
    }
  };

  if (pagesRootKey) {
    walk(pagesRootKey);
  }

  if (pages.length === 0) {
    for (const record of objects.values()) {
      if (pages.length >= maxPages) break;
      if (/\/Type\s*\/Page\b(?!s)/u.test(record.dict)) {
        pages.push(record);
      }
    }
  }

  return pages;
}

type ToUnicodeMap = Map<number, string>;

function decodeHexToUnicode(hex: string): string {
  const clean = hex.replace(/\s+/gu, "");
  if (clean.length === 0) return "";
  const padded = clean.length % 2 === 1 ? `${clean}0` : clean;
  const buf = Buffer.from(padded, "hex");
  if (buf.length >= 2 && buf.length % 2 === 0) {
    let out = "";
    for (let i = 0; i < buf.length; i += 2) {
      out += String.fromCharCode((buf[i]! << 8) | buf[i + 1]!);
    }
    return out;
  }
  return buf.toString("latin1");
}

function parseToUnicodeCMap(cmapText: string): ToUnicodeMap {
  const map: ToUnicodeMap = new Map();
  for (const section of cmapText.matchAll(/beginbfchar([\s\S]*?)endbfchar/gu)) {
    for (const pair of section[1]!.matchAll(/<([0-9a-fA-F]+)>\s*<([0-9a-fA-F]+)>/gu)) {
      const code = Number.parseInt(pair[1]!, 16);
      if (Number.isSafeInteger(code)) {
        map.set(code, decodeHexToUnicode(pair[2]!));
      }
    }
  }
  for (const section of cmapText.matchAll(/beginbfrange([\s\S]*?)endbfrange/gu)) {
    for (const range of section[1]!.matchAll(
      /<([0-9a-fA-F]+)>\s*<([0-9a-fA-F]+)>\s*<([0-9a-fA-F]+)>/gu,
    )) {
      const start = Number.parseInt(range[1]!, 16);
      const end = Number.parseInt(range[2]!, 16);
      const destStart = Number.parseInt(range[3]!, 16);
      if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || end - start > 4096) {
        continue;
      }
      for (let code = start; code <= end; code += 1) {
        map.set(code, String.fromCodePoint(destStart + (code - start)));
      }
    }
  }
  return map;
}

function collectPageFontCMaps(
  page: PdfObjectRecord,
  objects: Map<string, PdfObjectRecord>,
  budget: { remaining: number },
): Map<string, ToUnicodeMap> {
  const maps = new Map<string, ToUnicodeMap>();
  let resourcesDict = "";
  const inlineRes = /\/Resources\s*<</u.exec(page.dict);
  if (inlineRes) {
    resourcesDict =
      extractPdfDictionary(page.dict, inlineRes.index + inlineRes[0].length - 2) ?? "";
  } else {
    const resRef = /\/Resources\s+(\d+)\s+(\d+)\s+R\b/u.exec(page.dict);
    if (resRef) {
      resourcesDict = objects.get(`${resRef[1]} ${resRef[2]}`)?.dict ?? "";
    }
  }
  if (!resourcesDict) return maps;

  let fontDict = "";
  const inlineFont = /\/Font\s*<</u.exec(resourcesDict);
  if (inlineFont) {
    fontDict =
      extractPdfDictionary(resourcesDict, inlineFont.index + inlineFont[0].length - 2) ?? "";
  } else {
    const fontRef = /\/Font\s+(\d+)\s+(\d+)\s+R\b/u.exec(resourcesDict);
    if (fontRef) {
      fontDict = objects.get(`${fontRef[1]} ${fontRef[2]}`)?.dict ?? "";
    }
  }
  if (!fontDict) return maps;

  for (const fontEntry of fontDict.matchAll(/\/([A-Za-z0-9_.-]+)\s+(\d+)\s+(\d+)\s+R\b/gu)) {
    const fontName = fontEntry[1]!;
    const fontObj = objects.get(`${fontEntry[2]} ${fontEntry[3]}`);
    if (!fontObj) continue;
    const toUnicodeRef = /\/ToUnicode\s+(\d+)\s+(\d+)\s+R\b/u.exec(fontObj.dict);
    if (!toUnicodeRef) continue;
    const cmapObj = objects.get(`${toUnicodeRef[1]} ${toUnicodeRef[2]}`);
    if (!cmapObj) continue;
    const decoded = decodePdfStream(cmapObj, budget.remaining);
    if (!decoded) continue;
    budget.remaining -= decoded.bytesUsed;
    const parsed = parseToUnicodeCMap(decoded.buffer.toString("latin1"));
    if (parsed.size > 0) maps.set(fontName, parsed);
  }
  return maps;
}

function decodePdfTextBytes(bytes: Buffer, cmap?: ToUnicodeMap): string {
  if (bytes.length >= 2 && bytes[0] === 0xfe && bytes[1] === 0xff) {
    let out = "";
    for (let i = 2; i + 1 < bytes.length; i += 2) {
      out += String.fromCharCode((bytes[i]! << 8) | bytes[i + 1]!);
    }
    return out;
  }
  if (cmap && cmap.size > 0) {
    let out = "";
    // Try 2-byte codes if any 2-byte mapping exists, else 1-byte
    let hasTwoByte = false;
    for (const key of cmap.keys()) {
      if (key > 0xff) {
        hasTwoByte = true;
        break;
      }
    }
    if (hasTwoByte && bytes.length % 2 === 0) {
      for (let i = 0; i + 1 < bytes.length; i += 2) {
        const code = (bytes[i]! << 8) | bytes[i + 1]!;
        const mapped = cmap.get(code);
        out += mapped !== undefined ? mapped : String.fromCharCode(code);
      }
      return out;
    }
    for (let i = 0; i < bytes.length; i += 1) {
      const code = bytes[i]!;
      const mapped = cmap.get(code);
      out += mapped !== undefined ? mapped : String.fromCharCode(code);
    }
    return out;
  }
  return bytes.toString("latin1");
}

function extractTextFromContentStream(
  content: string,
  fontCMaps: Map<string, ToUnicodeMap>,
): string {
  const chunks: string[] = [];
  let inText = false;
  let currentFont: string | undefined;
  let i = 0;
  const len = content.length;
  const operands: Array<
    | { kind: "string"; bytes: Buffer }
    | { kind: "array"; items: Array<Buffer | number> }
    | { kind: "name"; name: string }
    | { kind: "number"; value: number }
  > = [];

  const isWhitespace = (ch: string) =>
    ch === " " || ch === "\t" || ch === "\r" || ch === "\n" || ch === "\f" || ch === "\0";
  const isDelimiter = (ch: string) =>
    isWhitespace(ch) ||
    ch === "(" ||
    ch === ")" ||
    ch === "<" ||
    ch === ">" ||
    ch === "[" ||
    ch === "]" ||
    ch === "{" ||
    ch === "}" ||
    ch === "/" ||
    ch === "%";

  const emitString = (bytes: Buffer) => {
    const decoded = decodePdfTextBytes(bytes, currentFont ? fontCMaps.get(currentFont) : undefined);
    if (decoded) chunks.push(decoded);
  };

  while (i < len) {
    const ch = content[i]!;
    if (isWhitespace(ch)) {
      i += 1;
      continue;
    }
    if (ch === "%") {
      while (i < len && content[i] !== "\n" && content[i] !== "\r") i += 1;
      continue;
    }
    if (ch === "(") {
      const lit = parsePdfLiteralString(content, i);
      if (!lit) break;
      operands.push({ kind: "string", bytes: lit.bytes });
      i = lit.nextIndex;
      continue;
    }
    if (ch === "<") {
      if (content[i + 1] === "<") {
        // Skip inline dictionary
        const dict = extractPdfDictionary(content, i);
        i = dict ? i + dict.length : i + 2;
        continue;
      }
      const hex = parsePdfHexString(content, i);
      if (!hex) {
        i += 1;
        continue;
      }
      operands.push({ kind: "string", bytes: hex.bytes });
      i = hex.nextIndex;
      continue;
    }
    if (ch === "[") {
      i += 1;
      const items: Array<Buffer | number> = [];
      while (i < len && content[i] !== "]") {
        if (isWhitespace(content[i]!)) {
          i += 1;
          continue;
        }
        if (content[i] === "(") {
          const lit = parsePdfLiteralString(content, i);
          if (!lit) break;
          items.push(lit.bytes);
          i = lit.nextIndex;
          continue;
        }
        if (content[i] === "<" && content[i + 1] !== "<") {
          const hex = parsePdfHexString(content, i);
          if (!hex) {
            i += 1;
            continue;
          }
          items.push(hex.bytes);
          i = hex.nextIndex;
          continue;
        }
        const numStart = i;
        while (i < len && !isDelimiter(content[i]!)) i += 1;
        const num = Number(content.slice(numStart, i));
        if (Number.isFinite(num)) items.push(num);
        else if (i === numStart) i += 1;
      }
      if (content[i] === "]") i += 1;
      operands.push({ kind: "array", items });
      continue;
    }
    if (ch === "/") {
      i += 1;
      const nameStart = i;
      while (i < len && !isDelimiter(content[i]!)) i += 1;
      operands.push({ kind: "name", name: content.slice(nameStart, i) });
      continue;
    }

    const tokenStart = i;
    while (i < len && !isDelimiter(content[i]!)) i += 1;
    if (i === tokenStart) {
      i += 1;
      continue;
    }
    const token = content.slice(tokenStart, i);
    const asNumber = Number(token);
    if (token.length > 0 && /^-?(?:\d+\.?\d*|\.\d+)$/u.test(token) && Number.isFinite(asNumber)) {
      operands.push({ kind: "number", value: asNumber });
      continue;
    }

    // Operator dispatch
    switch (token) {
      case "BT":
        inText = true;
        break;
      case "ET":
        if (inText && chunks.length > 0 && !chunks[chunks.length - 1]!.endsWith("\n")) {
          chunks.push("\n");
        }
        inText = false;
        break;
      case "Tf": {
        const nameOp = operands.find((op) => op.kind === "name");
        if (nameOp && nameOp.kind === "name") currentFont = nameOp.name;
        break;
      }
      case "Tj": {
        if (inText) {
          const last = operands[operands.length - 1];
          if (last?.kind === "string") emitString(last.bytes);
        }
        break;
      }
      case "TJ": {
        if (inText) {
          const last = operands[operands.length - 1];
          if (last?.kind === "array") {
            for (const item of last.items) {
              if (typeof item === "number") {
                if (item <= -120) chunks.push(" ");
              } else {
                emitString(item);
              }
            }
          }
        }
        break;
      }
      case "'":
      case '"': {
        if (inText) {
          chunks.push("\n");
          const last = operands[operands.length - 1];
          if (last?.kind === "string") emitString(last.bytes);
        }
        break;
      }
      case "T*": {
        if (inText && chunks.length > 0) chunks.push("\n");
        break;
      }
      case "Td":
      case "TD": {
        if (inText && chunks.length > 0) {
          const ty = operands[operands.length - 1];
          if (ty?.kind === "number" && Math.abs(ty.value) > 0.5) {
            chunks.push("\n");
          } else {
            chunks.push(" ");
          }
        }
        break;
      }
      case "Tm": {
        if (inText && chunks.length > 0 && !chunks[chunks.length - 1]!.endsWith("\n")) {
          chunks.push("\n");
        }
        break;
      }
      default:
        break;
    }
    operands.length = 0;
  }

  return chunks
    .join("")
    .replace(/\r\n?/gu, "\n")
    .replace(/[ \t]+\n/gu, "\n")
    .replace(/\n{3,}/gu, "\n\n")
    .trim();
}

function truncatePdfText(text: string, maxChars: number): string {
  if (text.length <= maxChars) return text;
  let end = Math.max(0, maxChars - PDF_TRUNCATION_SUFFIX.length);
  const finalCodeUnit = text.charCodeAt(end - 1);
  if (finalCodeUnit >= 0xd800 && finalCodeUnit <= 0xdbff) end -= 1;
  return `${text.slice(0, end)}${PDF_TRUNCATION_SUFFIX}`;
}

/**
 * Extract page-delimited UTF-8 text from a PDF buffer within strict bounds.
 */
export function extractPdfTextBounded(
  bytes: Uint8Array,
  options: PdfTextExtractionOptions = {},
): PdfTextExtractionResult {
  const maxChars = options.maxChars ?? DEFAULT_MAX_PDF_TEXT_CHARS;
  const maxPages = options.maxPages ?? DEFAULT_MAX_PDF_PAGES;
  const maxInflatedBytes = options.maxInflatedBytes ?? DEFAULT_MAX_PDF_INFLATED_BYTES;

  if (!isPdfMagicBytes(bytes)) {
    return { status: "error", message: "Not a valid PDF file." };
  }
  const encryption = detectPdfEncryption(bytes);
  if (encryption.requiresOpenPassword) {
    return { status: "encrypted" };
  }

  try {
    const latin1 = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("latin1");
    const objects = parsePdfObjects(bytes, latin1);
    const pages = collectPageObjects(objects, maxPages);
    const budget = { remaining: maxInflatedBytes };
    const pageSections: string[] = [];
    let totalChars = 0;
    let truncated = false;

    for (let pageIdx = 0; pageIdx < pages.length; pageIdx += 1) {
      const page = pages[pageIdx]!;
      const fontCMaps = collectPageFontCMaps(page, objects, budget);
      const contentRefs: string[] = [];

      const singleRef = /\/Contents\s+(\d+)\s+(\d+)\s+R\b/u.exec(page.dict);
      if (singleRef) {
        contentRefs.push(`${singleRef[1]} ${singleRef[2]}`);
      } else {
        const arrayRef = /\/Contents\s*\[([^\]]*)\]/u.exec(page.dict);
        if (arrayRef) {
          contentRefs.push(...parseRefList(arrayRef[1]!));
        }
      }

      const pageTextParts: string[] = [];
      for (const ref of contentRefs) {
        const streamObj = objects.get(ref);
        if (!streamObj) continue;
        const decoded = decodePdfStream(streamObj, budget.remaining);
        if (!decoded) continue;
        budget.remaining -= decoded.bytesUsed;
        const extracted = extractTextFromContentStream(
          decoded.buffer.toString("latin1"),
          fontCMaps,
        );
        if (extracted) pageTextParts.push(extracted);
      }

      const pageText = pageTextParts.join("\n").trim();
      if (pageText) {
        const section = `--- Page ${pageIdx + 1} ---\n${pageText}`;
        pageSections.push(section);
        totalChars += section.length + 2;
        if (totalChars >= maxChars) {
          truncated = true;
          break;
        }
      }
    }

    if (pageSections.length === 0) {
      return { status: "no-text", pageCount: pages.length };
    }

    const joined = pageSections.join("\n\n");
    const finalText =
      joined.length > maxChars || truncated ? truncatePdfText(joined, maxChars) : joined;
    return {
      status: "ok",
      text: finalText,
      pageCount: pages.length,
      truncated: joined.length > maxChars || truncated,
    };
  } catch (error) {
    return {
      status: "error",
      message: error instanceof Error ? error.message : "Failed to extract text from PDF.",
    };
  }
}

export function formatExtractedPdfForPrompt(name: string, result: PdfTextExtractionResult): string {
  if (result.status === "ok") {
    return `Attached PDF (extracted text): ${name}\n\`\`\`\n${result.text}\n\`\`\``;
  }
  if (result.status === "no-text") {
    return `[PDF attachment notice: "${name}" contains no selectable text (it may be a scanned or image-only PDF). OCR is not run locally; switch to a PDF-capable model such as Claude, Gemini, or GPT to inspect its pages visually.]`;
  }
  if (result.status === "encrypted") {
    return `[PDF attachment notice: "${name}" is password-protected and cannot be read. Ask the user to attach an unlocked copy.]`;
  }
  return `[PDF attachment notice: Aiden could not extract text from "${name}". Switch to a PDF-capable model to inspect it directly.]`;
}
