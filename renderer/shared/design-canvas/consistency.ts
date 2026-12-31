// A consistency check's results (design mode v2 Phase 5a, S224): the scan
// groups of the checked frames merged by app root, property and value,
// judged against that app root's token set, plus the code drifts. Pure.
//
// Which frames were checked, their app root, route and title come from the
// canvas document, never from a page (S223); this file only merges what the
// check runner already scoped.

import type { CodeDrift } from "./code-drift.js";
import {
  SCAN_PROPERTY_CLASS,
  judgeColor,
  judgeLength,
  scanPx,
  tokenColorToHex,
  tokenSourcesLine,
  type Judgement,
  type ScanExample,
  type ScanGroup,
  type ScanProperty,
  type TokenSet,
  type TokenSource,
} from "./design-tokens.js";

export const CONSISTENCY_LIMITS = {
  frames: 12,
  concurrent: 4,
  groups: 80,
  drifts: 40,
  examples: 3,
} as const;

export type CheckedFrame = {
  frameId: string;
  appRoot: string;
  route: string;
  title: string;
  groups: ScanGroup[];
  truncated: boolean;
  /** The set this frame is judged against (its own variables and scheme); the app root's set when absent. */
  tokenSet?: TokenSet;
};
export type SkippedReason =
  | "not-live"
  | "zoomed-out"
  | "stopped"
  | "error"
  | "over-limit"
  | "no-reply"
  | "not-app";
export type SkippedFrame = { frameId: string; title: string; reason: SkippedReason };
export type OffScaleExample = ScanExample & { frameId: string; route: string };
export type OffScaleGroup = {
  appRoot: string;
  property: ScanProperty;
  value: string;
  count: number;
  source: TokenSource;
  nearest?: { name: string; text: string };
  examples: OffScaleExample[];
};
export type ConsistencyDrift = CodeDrift & { appRoot: string; designMdPath: string };
export type ConsistencyResults = {
  checkedAt: number;
  checked: number;
  skipped: SkippedFrame[];
  groups: OffScaleGroup[];
  drifts: ConsistencyDrift[];
  notAsVariables: number;
  truncated: boolean;
  /** Where each checked app root's tokens came from (S221's words), one root's line alone, several by name. */
  sources: string;
  /** Each checked frame's route, from the canvas document, so a frame with only drifts is named by its own route. */
  frameRoutes?: Readonly<Record<string, string>>;
};

function judge(
  property: ScanProperty,
  value: string,
  set: TokenSet,
): { judgement: Judgement; source: TokenSource } | null {
  const cls = SCAN_PROPERTY_CLASS[property];
  const scale = set.scales[cls];
  if (cls === "color") {
    const hex = tokenColorToHex(value);
    return hex ? { judgement: judgeColor(hex, scale), source: scale.source } : null;
  }
  const px = scanPx(value);
  return px === null ? null : { judgement: judgeLength(px, scale), source: scale.source };
}

/** An off-scale group's identity (S281): where, what, and how it was judged. */
export function offScaleKey(
  group: Pick<OffScaleGroup, "appRoot" | "property" | "value" | "source"> & {
    nearest?: { name: string; text: string };
  },
): string {
  return [
    group.appRoot,
    group.property,
    group.value,
    group.source,
    group.nearest?.name ?? "",
    group.nearest?.text ?? "",
  ].join("\u0000");
}

/** The check's results: merged, judged, sorted by count and capped (S224). */
export function consistencyResults(input: {
  frames: readonly CheckedFrame[];
  skipped: readonly SkippedFrame[];
  tokenSets: ReadonlyMap<string, TokenSet>;
  drifts: ReadonlyMap<string, { path: string; drifts: CodeDrift[]; notAsVariables: number }>;
  now: number;
}): ConsistencyResults {
  // Each frame's groups are judged against that frame's set (its own variables
  // and scheme), then the off-scale ones merge by (appRoot, property, value)
  // and judgement (S281): a value whose nearest token differs by frame is a
  // row per judgement, each with only its own frames' counts and examples.
  const merged = new Map<string, OffScaleGroup>();
  let truncated = false;
  for (const frame of input.frames) {
    if (frame.truncated) truncated = true;
    const set = frame.tokenSet ?? input.tokenSets.get(frame.appRoot);
    if (!set) continue;
    for (const group of frame.groups) {
      const judged = judge(group.property, group.value, set);
      if (!judged || judged.judgement.on) continue;
      const nearest = judged.judgement.nearest;
      const key = offScaleKey({
        appRoot: frame.appRoot,
        property: group.property,
        value: group.value,
        source: judged.source,
        nearest,
      });
      let entry = merged.get(key);
      if (!entry) {
        entry = {
          appRoot: frame.appRoot,
          property: group.property,
          value: group.value,
          count: 0,
          source: judged.source,
          ...(nearest ? { nearest: { name: nearest.name, text: nearest.text } } : {}),
          examples: [],
        };
        merged.set(key, entry);
      }
      entry.count += group.count;
      for (const example of group.examples) {
        if (entry.examples.length >= CONSISTENCY_LIMITS.examples) break;
        entry.examples.push({ ...example, frameId: frame.frameId, route: frame.route });
      }
    }
  }
  const offScale = [...merged.values()];
  // A stable sort keeps the scan order between equal counts.
  offScale.sort((a, b) => b.count - a.count);
  if (offScale.length > CONSISTENCY_LIMITS.groups) truncated = true;

  const drifts: ConsistencyDrift[] = [];
  let notAsVariables = 0;
  for (const [appRoot, entry] of input.drifts) {
    notAsVariables += entry.notAsVariables;
    for (const drift of entry.drifts) drifts.push({ ...drift, appRoot, designMdPath: entry.path });
  }
  if (drifts.length > CONSISTENCY_LIMITS.drifts) truncated = true;
  return {
    checkedAt: input.now,
    checked: input.frames.length,
    skipped: [...input.skipped],
    groups: offScale.slice(0, CONSISTENCY_LIMITS.groups),
    drifts: drifts.slice(0, CONSISTENCY_LIMITS.drifts),
    notAsVariables,
    truncated,
    sources: sourcesOf(input.tokenSets),
    frameRoutes: Object.fromEntries(input.frames.map((frame) => [frame.frameId, frame.route])),
  };
}

function sourcesOf(sets: ReadonlyMap<string, TokenSet>): string {
  const lines = [...sets].map(([root, set]) =>
    sets.size > 1 ? `${root}: ${tokenSourcesLine(set)}` : tokenSourcesLine(set),
  );
  return lines.join("; ");
}

/** What `design_drift_checked` counts (S227): the off-scale groups plus the drifts. */
export function driftCount(results: ConsistencyResults): number {
  return results.groups.length + results.drifts.length;
}

const plural = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;

/** The one polite announcement when a check completes. */
export function consistencyAnnouncement(results: ConsistencyResults): string {
  if (results.checked === 0) return "Consistency: No frames could be checked.";
  const frames = plural(results.checked, "frame", "frames");
  if (driftCount(results) === 0) return `Consistency: No problems found on ${frames}.`;
  return `Consistency: ${plural(results.groups.length, "off-scale value", "off-scale values")} and ${plural(results.drifts.length, "drift", "drifts")} on ${frames}.`;
}
