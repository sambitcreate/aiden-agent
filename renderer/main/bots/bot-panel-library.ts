import { matchItem, type MatchRange } from "../../lib/text-match";
import type { WorkspaceFileEntry } from "../../lib/types";

export type BotLibraryFilter = "all" | "media" | "files";
export type BotLibraryFileKind = "media" | "archive" | "spreadsheet" | "code" | "document" | "file";
export type BotLibraryBucketId = "today" | "this_week" | "older";
export type BotLibraryPreviewMode = "text" | "image" | "unavailable";

export interface BotLibraryItem {
  entry: WorkspaceFileEntry;
  /** NFC-normalized display name so decomposed macOS filenames match and highlight cleanly. */
  displayName: string;
  kind: BotLibraryFileKind;
  ranges: readonly MatchRange[];
  showParentPath: boolean;
}

export interface BotLibrarySection {
  id: BotLibraryBucketId;
  label: string;
  items: BotLibraryItem[];
}

const MEDIA_EXTENSIONS = new Set([
  "png",
  "jpg",
  "jpeg",
  "gif",
  "webp",
  "avif",
  "svg",
  "heic",
  "heif",
  "bmp",
  "ico",
  "tif",
  "tiff",
  "mp4",
  "mov",
  "webm",
  "mkv",
  "avi",
  "m4v",
  "mp3",
  "wav",
  "m4a",
  "ogg",
  "flac",
  "aac",
]);

const ARCHIVE_EXTENSIONS = new Set(["zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "dmg"]);
const SPREADSHEET_EXTENSIONS = new Set(["csv", "tsv", "xls", "xlsx", "numbers", "ods"]);
const CODE_EXTENSIONS = new Set([
  "ts",
  "tsx",
  "js",
  "jsx",
  "mjs",
  "cjs",
  "py",
  "rb",
  "go",
  "rs",
  "swift",
  "kt",
  "java",
  "c",
  "h",
  "cpp",
  "hpp",
  "cs",
  "sh",
  "zsh",
  "bash",
  "html",
  "css",
  "scss",
  "json",
  "yaml",
  "yml",
  "toml",
  "xml",
  "sql",
]);
const DOCUMENT_EXTENSIONS = new Set([
  "md",
  "mdx",
  "txt",
  "pdf",
  "doc",
  "docx",
  "rtf",
  "pages",
  "odt",
  "log",
]);

const PREVIEWABLE_IMAGE_EXTENSIONS = new Set(["png", "jpg", "jpeg", "gif", "webp", "bmp"]);
const VIDEO_EXTENSIONS = new Set(["mp4", "mov", "webm", "mkv", "avi", "m4v"]);
const AUDIO_EXTENSIONS = new Set(["mp3", "wav", "m4a", "ogg", "flac", "aac"]);
const NON_TEXT_BINARY_EXTENSIONS = new Set([
  "avif",
  "heic",
  "heif",
  "ico",
  "tif",
  "tiff",
  ...VIDEO_EXTENSIONS,
  ...AUDIO_EXTENSIONS,
  ...ARCHIVE_EXTENSIONS,
  "xls",
  "xlsx",
  "numbers",
  "ods",
  "pdf",
  "doc",
  "docx",
  "pages",
  "odt",
  "exe",
  "dll",
  "so",
  "dylib",
  "wasm",
  "bin",
  "db",
  "sqlite",
  "sqlite3",
  "pkg",
  "deb",
  "rpm",
  "appimage",
  "iso",
  "woff",
  "woff2",
  "ttf",
  "otf",
  "eot",
]);

function extensionOf(filename: string): string {
  const dot = filename.lastIndexOf(".");
  if (dot <= 0 || dot === filename.length - 1) return "";
  return filename.slice(dot + 1).toLowerCase();
}

export function classifyLibraryFile(filename: string): BotLibraryFileKind {
  const ext = extensionOf(filename);
  if (!ext) return "file";
  if (MEDIA_EXTENSIONS.has(ext)) return "media";
  if (ARCHIVE_EXTENSIONS.has(ext)) return "archive";
  if (SPREADSHEET_EXTENSIONS.has(ext)) return "spreadsheet";
  if (CODE_EXTENSIONS.has(ext)) return "code";
  if (DOCUMENT_EXTENSIONS.has(ext)) return "document";
  return "file";
}

export function isMediaLibraryFile(filename: string): boolean {
  return classifyLibraryFile(filename) === "media";
}

/**
 * Determines how the Library tab opens a file without sending binary media or
 * archives through the text-only reader.
 */
export function libraryFilePreviewMode(filename: string): BotLibraryPreviewMode {
  const ext = extensionOf(filename);
  if (!ext) return "text";
  if (PREVIEWABLE_IMAGE_EXTENSIONS.has(ext)) return "image";
  if (NON_TEXT_BINARY_EXTENSIONS.has(ext)) return "unavailable";
  return "text";
}

export function libraryUnavailablePreviewMessage(filename: string): string {
  const ext = extensionOf(filename);
  if (VIDEO_EXTENSIONS.has(ext)) return "Video preview isn’t available here.";
  if (AUDIO_EXTENSIONS.has(ext)) return "Audio preview isn’t available here.";
  if (ARCHIVE_EXTENSIONS.has(ext)) return "Archive preview isn’t available here.";
  return "Preview isn’t available for this file type.";
}

const BUCKET_LABELS: Record<BotLibraryBucketId, string> = {
  today: "Today",
  this_week: "This week",
  older: "Older",
};

const BUCKET_ORDER: readonly BotLibraryBucketId[] = ["today", "this_week", "older"];

function bucketFor(
  modifiedAt: number | undefined,
  startOfToday: number,
  sevenDaysAgo: number,
): BotLibraryBucketId {
  if (modifiedAt === undefined || !Number.isFinite(modifiedAt)) return "older";
  if (modifiedAt >= startOfToday) return "today";
  if (modifiedAt >= sevenDaysAgo) return "this_week";
  return "older";
}

/**
 * Filters, ranks, and chronologically groups a Bot's files for the Library tab.
 * Directories are excluded so the Library reads as a clean flat collection of
 * saved files and media, grouped into Today / This week / Older.
 */
export function buildLibrarySections(
  entries: readonly WorkspaceFileEntry[],
  options: { filter: BotLibraryFilter; query: string; now?: number },
): BotLibrarySection[] {
  const files = entries.filter((entry) => entry.kind === "file");
  const normalizedNames = files.map((entry) => entry.name.normalize("NFC"));
  const nameCounts = new Map<string, number>();
  for (const name of normalizedNames) {
    nameCounts.set(name, (nameCounts.get(name) ?? 0) + 1);
  }

  const trimmedQuery = options.query.trim();
  const matched: Array<{ item: BotLibraryItem; score: number; index: number }> = [];

  files.forEach((entry, index) => {
    const displayName = normalizedNames[index]!;
    const kind = classifyLibraryFile(displayName);
    if (options.filter === "media" && kind !== "media") return;
    if (options.filter === "files" && kind === "media") return;

    const showParentPath = Boolean(entry.parentPath) && (nameCounts.get(displayName) ?? 0) > 1;
    if (!trimmedQuery) {
      matched.push({
        item: { entry, displayName, kind, ranges: [], showParentPath },
        score: 0,
        index,
      });
      return;
    }

    const parentKeyword = entry.parentPath ? [entry.parentPath.normalize("NFC")] : [];
    const result = matchItem(displayName, parentKeyword, trimmedQuery);
    if (!result) return;
    matched.push({
      item: { entry, displayName, kind, ranges: result.ranges, showParentPath },
      score: result.score,
      index,
    });
  });

  if (trimmedQuery) {
    matched.sort((a, b) => b.score - a.score || a.index - b.index);
  } else {
    matched.sort((a, b) => {
      const aRaw = a.item.entry.modifiedAt;
      const bRaw = b.item.entry.modifiedAt;
      const aTime = aRaw !== undefined && Number.isFinite(aRaw) ? aRaw : undefined;
      const bTime = bRaw !== undefined && Number.isFinite(bRaw) ? bRaw : undefined;
      if (aTime !== undefined && bTime !== undefined && aTime !== bTime) return bTime - aTime;
      if (aTime !== undefined && bTime === undefined) return -1;
      if (aTime === undefined && bTime !== undefined) return 1;
      return a.index - b.index;
    });
  }

  const nowDate = new Date(options.now ?? Date.now());
  const startOfToday = new Date(
    nowDate.getFullYear(),
    nowDate.getMonth(),
    nowDate.getDate(),
  ).getTime();
  const sevenDaysAgo = new Date(
    nowDate.getFullYear(),
    nowDate.getMonth(),
    nowDate.getDate() - 6,
  ).getTime();

  const grouped = new Map<BotLibraryBucketId, BotLibraryItem[]>();
  for (const { item } of matched) {
    const bucket = bucketFor(item.entry.modifiedAt, startOfToday, sevenDaysAgo);
    const list = grouped.get(bucket);
    if (list) list.push(item);
    else grouped.set(bucket, [item]);
  }

  return BUCKET_ORDER.flatMap((id) => {
    const items = grouped.get(id);
    return items && items.length > 0 ? [{ id, label: BUCKET_LABELS[id], items }] : [];
  });
}
