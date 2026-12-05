// The side panel's Checks tab (design mode v2 Phase 5a, S225, S226, S262,
// S263): a consistency check's code drifts, off-scale values and the frames it
// couldn't check, with ways to show each one and to hand them to Aiden.
//
// Everything here is text from the check's results, which were bounded and
// parsed at the bridge (S223); token names and values are shown, never run.
// Grouped surfaces follow the Settings design system: soft fills, inset
// separators, trailing controls, no borders, and status only as a soft fill.

import * as React from "react";
import { Button } from "../components/ui";
import { driftKey } from "../shared/design-canvas/code-drift";
import {
  DRIFT_FIELDS,
  GROUP_FIELDS,
  splitSuffixes,
  uniqueNames,
} from "../shared/design-canvas/split-names";
import {
  offScaleKey,
  type ConsistencyDrift,
  type ConsistencyResults,
  type OffScaleExample,
  type OffScaleGroup,
  type SkippedReason,
} from "../shared/design-canvas/consistency";
import { tokenColorToHex, type ScanProperty } from "../shared/design-canvas/design-tokens";

export type DesignConsistencyPanelProps = {
  results: ConsistencyResults | null;
  running: boolean;
  /** The canvas's name for a checked frame, for "Show 13px padding on Pricing". */
  titleOf(frameId: string): string;
  onCheck(): void;
  onShow(example: OffScaleExample, group: OffScaleGroup): void;
  onDrift(drift: ConsistencyDrift, direction: "code" | "design-md"): void;
  onFixAll(): void;
  onAddGroup(group: OffScaleGroup): void;
};

/** The order and names of the off-scale property groups; padding and gap share Spacing. */
const PROPERTY_GROUPS: ReadonlyArray<{ title: string; properties: readonly ScanProperty[] }> = [
  { title: "Colour", properties: ["color"] },
  { title: "Background", properties: ["backgroundColor"] },
  { title: "Font size", properties: ["fontSize"] },
  { title: "Line height", properties: ["lineHeight"] },
  { title: "Spacing", properties: ["padding", "gap"] },
  { title: "Radius", properties: ["radius"] },
];

export const PROPERTY_WORDS: Record<ScanProperty, string> = {
  padding: "padding",
  gap: "gap",
  radius: "radius",
  fontSize: "font size",
  lineHeight: "line height",
  color: "colour",
  backgroundColor: "background",
};

const REASON_WORDS: Record<SkippedReason, string> = {
  "not-live": "Not live",
  "zoomed-out": "Zoomed out",
  stopped: "App stopped",
  error: "Showing an error",
  "over-limit": "Over 12 frames",
  "no-reply": "The page didn't answer",
  "not-app": "Not an app frame",
};

const plural = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;

const groupWords = (group: OffScaleGroup) => `${group.value} ${PROPERTY_WORDS[group.property]}`;

/** The tab's fixed button names, which no row's action may take. */
const FIXED_ACTIONS = ["Check again", "Check this page", "Checking…", "Fix all with Aiden"];

export function DesignConsistencyPanel({
  results,
  running,
  titleOf,
  onCheck,
  onShow,
  onDrift,
  onFixAll,
  onAddGroup,
}: DesignConsistencyPanelProps) {
  const found = results ? results.groups.length + results.drifts.length : 0;
  const offScaleId = React.useId();
  // Split rows (S280, S281, S284) add the fields of their key that differ
  // from the rows sharing their name; then every action's rendered name is
  // made unique (S286), in the order the rows show.
  const drifts = results?.drifts ?? [];
  const groups = PROPERTY_GROUPS.flatMap(({ properties }) =>
    (results?.groups ?? []).filter((group) => properties.includes(group.property)),
  );
  const driftSuffixes = splitSuffixes(drifts, (drift) => drift.token, DRIFT_FIELDS);
  const groupSuffixes = splitSuffixes(groups, groupWords, GROUP_FIELDS);
  const named = (name: string, words: readonly string[]) =>
    words.length > 0 ? `${name} (${words.join(", ")})` : name;
  const actions: string[] = [];
  const at = (name: string) => actions.push(name) - 1;
  const driftActions = drifts.map((drift, index) => {
    const name = named(drift.token, driftSuffixes[index]!);
    return { code: at(`Update code: ${name}`), designMd: at(`Update DESIGN.md: ${name}`) };
  });
  const groupActions = new Map(
    groups.map((group, index) => {
      const what = named(groupWords(group), groupSuffixes[index]!);
      const show = group.examples[0]
        ? at(`Show ${what} on ${titleOf(group.examples[0].frameId)}`)
        : undefined;
      return [group, { show, add: at(`Add to chat: ${what}`) }] as const;
    }),
  );
  const actionNames = uniqueNames(actions, FIXED_ACTIONS);
  return (
    <section
      aria-label="Consistency checks"
      aria-busy={running || undefined}
      className="flex flex-col gap-4 py-1"
    >
      {results ? (
        <div className="flex flex-col gap-2">
          <p className="text-small text-secondary">
            {results.checked === 0
              ? "No frames on this page could be checked."
              : found === 0
                ? `No problems found on ${plural(results.checked, "frame", "frames")}.`
                : `${plural(results.groups.length, "off-scale value", "off-scale values")} and ${plural(results.drifts.length, "drift", "drifts")} on ${plural(results.checked, "frame", "frames")}.`}
          </p>
          {results.sources ? <p className="text-small text-tertiary">{results.sources}</p> : null}
          {results.truncated ? (
            <p className="text-small text-tertiary">
              Some frames had more than the check reads; the rest weren't checked.
            </p>
          ) : null}
          <div className="flex flex-wrap gap-2">
            <CheckButton running={running} label="Check again" onCheck={onCheck} />
            {found > 0 ? (
              <Button variant="accent" size="small" onClick={onFixAll}>
                Fix all with Aiden
              </Button>
            ) : null}
          </div>
        </div>
      ) : (
        <div className="flex flex-col items-start gap-3 px-1 py-4">
          <p className="text-small text-secondary">
            Check this page&apos;s live app frames against DESIGN.md and the app&apos;s own scale:
            values off the scale, and CSS variables that disagree with DESIGN.md.
          </p>
          <CheckButton running={running} label="Check this page" onCheck={onCheck} />
        </div>
      )}
      {results && results.drifts.length > 0 ? (
        <Group title="Code drift">
          {results.drifts.map((drift, index) => (
            <Row key={`${drift.appRoot}\u0000${driftKey(drift)}`}>
              <span className="flex min-w-0 items-baseline gap-1.5">
                <span className="min-w-0 break-all font-mono text-small text-primary">
                  {drift.token}
                </span>
                <span className="shrink-0 rounded-pill bg-status-warning-surface px-1.5 text-mini text-status-warning">
                  Drift
                </span>
              </span>
              <span className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5 font-mono text-small text-secondary">
                <Value text={drift.designValue} />
                <span aria-hidden>≠</span>
                <span className="sr-only">differs from</span>
                <Value text={drift.liveValue} />
                <span className="min-w-0 break-all text-tertiary">{drift.cssVar}</span>
              </span>
              <Actions>
                <Button
                  variant="muted"
                  size="small"
                  aria-label={actionNames[driftActions[index]!.code]}
                  onClick={() => onDrift(drift, "code")}
                >
                  Update code
                </Button>
                <Button
                  variant="muted"
                  size="small"
                  aria-label={actionNames[driftActions[index]!.designMd]}
                  onClick={() => onDrift(drift, "design-md")}
                >
                  Update DESIGN.md
                </Button>
              </Actions>
            </Row>
          ))}
        </Group>
      ) : null}
      {results && results.groups.length > 0 ? (
        <section aria-labelledby={offScaleId} className="flex flex-col gap-2">
          <h3 id={offScaleId} className="px-1 text-small-strong text-secondary">
            Off scale
          </h3>
          {PROPERTY_GROUPS.map(({ title, properties }) => {
            const groups = results.groups.filter((group) => properties.includes(group.property));
            if (groups.length === 0) return null;
            return (
              <Group key={title} title={title} level={4}>
                {groups.map((group) => {
                  return (
                    <Row key={offScaleKey(group)}>
                      <span className="flex min-w-0 flex-wrap items-baseline gap-x-1.5 font-mono text-small text-primary">
                        <Value text={group.value} />
                        {properties.length > 1 ? (
                          <span className="font-sans text-tertiary">
                            {PROPERTY_WORDS[group.property]}
                          </span>
                        ) : null}
                        <span className="font-sans text-secondary">{`used ${group.count}×`}</span>
                      </span>
                      {group.nearest ? (
                        <span className="min-w-0 break-all text-small text-secondary">{`Nearest: ${group.nearest.name} (${group.nearest.text})`}</span>
                      ) : null}
                      <Actions>
                        {group.examples[0] ? (
                          <Button
                            variant="muted"
                            size="small"
                            aria-label={actionNames[groupActions.get(group)!.show!]}
                            onClick={() => onShow(group.examples[0]!, group)}
                          >
                            Show
                          </Button>
                        ) : null}
                        <Button
                          variant="muted"
                          size="small"
                          aria-label={actionNames[groupActions.get(group)!.add]}
                          onClick={() => onAddGroup(group)}
                        >
                          Add to chat
                        </Button>
                      </Actions>
                    </Row>
                  );
                })}
              </Group>
            );
          })}
        </section>
      ) : null}
      {results && results.notAsVariables > 0 ? (
        <p className="px-1 text-small text-tertiary">
          {`${plural(results.notAsVariables, "DESIGN.md token isn't", "DESIGN.md tokens aren't")} used as a CSS variable, so ${results.notAsVariables === 1 ? "it isn't" : "they aren't"} compared.`}
        </p>
      ) : null}
      {results && results.skipped.length > 0 ? (
        <Group title="Not checked">
          {results.skipped.map((frame) => (
            <Row key={frame.frameId} inline>
              <span className="min-w-0 flex-1 truncate text-small text-primary">{frame.title}</span>
              <span className="shrink-0 text-small text-secondary">
                {REASON_WORDS[frame.reason]}
              </span>
            </Row>
          ))}
        </Group>
      ) : null}
    </section>
  );
}

function CheckButton({
  running,
  label,
  onCheck,
}: {
  running: boolean;
  label: string;
  onCheck(): void;
}) {
  return (
    <Button
      variant="muted"
      size="small"
      aria-disabled={running || undefined}
      className={running ? "opacity-60" : undefined}
      onClick={() => (running ? undefined : onCheck())}
    >
      {running ? "Checking…" : label}
    </Button>
  );
}

/** A titled grouped surface, rows separated by inset lines. */
function Group({
  title,
  level = 3,
  children,
}: {
  title: string;
  level?: 3 | 4;
  children: React.ReactNode;
}) {
  const id = React.useId();
  const Heading = level === 3 ? "h3" : "h4";
  return (
    <section aria-labelledby={id} className="flex flex-col gap-1.5">
      <Heading
        id={id}
        className={
          level === 3 ? "px-1 text-small-strong text-secondary" : "px-1 text-small text-tertiary"
        }
      >
        {title}
      </Heading>
      <ul className="flex flex-col rounded-card bg-well">{children}</ul>
    </section>
  );
}

/**
 * A row, separated by an inset line. A finding stacks its lines and its actions
 * below them, so names and values keep the panel's whole width (Settings'
 * narrow-row rule); `inline` keeps a short label and its value on one line.
 */
function Row({ inline = false, children }: { inline?: boolean; children: React.ReactNode }) {
  return (
    <li className="group px-3">
      <div
        className={
          inline
            ? "flex min-h-10 items-center gap-2 border-t border-separator py-2 group-first:border-t-0"
            : "flex min-w-0 flex-col gap-1 border-t border-separator py-2.5 group-first:border-t-0"
        }
      >
        {children}
      </div>
    </li>
  );
}

function Actions({ children }: { children: React.ReactNode }) {
  return <div className="flex flex-wrap gap-1.5 pt-1">{children}</div>;
}

/** A value, with a swatch for a colour; the swatch is hidden from assistive tech and the hex is the text. */
function Value({ text }: { text: string }) {
  const hex = tokenColorToHex(text);
  return (
    <span className="inline-flex min-w-0 items-center gap-1">
      {/* The inset hairline keeps a colour close to the card's own visible. */}
      {hex ? (
        <span
          aria-hidden
          data-swatch=""
          className="inline-block size-3 shrink-0 rounded-[3px] shadow-[inset_0_0_0_1px_var(--border-separator)]"
          style={{ background: hex }}
        />
      ) : null}
      <span className="min-w-0 truncate">{text}</span>
    </span>
  );
}
