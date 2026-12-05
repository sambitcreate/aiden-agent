// The elements the person pointed at with Inspect, as chips above the
// composer (design mode v2 Phase 4a, S123). Each chip is one unit: its remove
// button, or Backspace or Delete while it has focus, takes it out, and focus
// moves to the chip that took its place, the one before it, or the composer.
// Chips use the soft accent fill with no border, like the composer's
// mentions (docs/design-guide.md). Phase 4b (S161): error chips use the soft
// danger fill with a warning sign, and text-edit chips the accent fill with a
// type mark. Phase 5a (S226): drift and consistency chips use the soft warning
// fill with a ruler. Phase 5b (S242): token chips use the soft accent fill
// with a palette, and draft chips the accent fill with a new-file mark.
// Phase 5c (S244, S250): directions chips use the accent fill with a split
// mark, and adopt chips the accent fill with a merge mark.

import {
  Component,
  FilePlus,
  GitPullRequest,
  Merge,
  Palette,
  Ruler,
  ScanSearch,
  Split,
  TriangleAlert,
  Type,
  X,
} from "lucide-react";
import * as React from "react";
import {
  designChipDetail,
  designChipLabels,
  type DesignChip,
} from "../shared/design-canvas/element-chips";

function ChipIcon({ chip }: { chip: DesignChip }) {
  if (chip.kind === "error")
    return <TriangleAlert aria-hidden="true" className="size-3.5 shrink-0 text-status-red" />;
  if (chip.kind === "text-edit")
    return <Type aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />;
  if (chip.kind === "drift" || chip.kind === "consistency")
    return <Ruler aria-hidden="true" className="size-3.5 shrink-0 text-status-warning" />;
  if (chip.kind === "token")
    return <Palette aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />;
  if (chip.kind === "draft")
    return <FilePlus aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />;
  if (chip.kind === "directions")
    return <Split aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />;
  if (chip.kind === "adopt")
    return <Merge aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />;
  if (chip.kind === "components")
    return <Component aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />;
  if (chip.kind === "handoff") {
    const tone =
      chip.readyState === "ready"
        ? "text-status-green"
        : chip.readyState === "stale"
          ? "text-status-warning"
          : "text-accent-text";
    return <GitPullRequest aria-hidden="true" className={`size-3.5 shrink-0 ${tone}`} />;
  }
  return <ScanSearch aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />;
}
import { removeDesignElementChip, useDesignElementChips } from "./element-chip-store";

export function DesignElementChips({
  chatId,
  disabled,
  onFocusComposer,
}: {
  chatId: string;
  /** Removing is not possible right now (a send is on its way, say). */
  disabled: boolean;
  /** Puts focus back in the composer once the last chip is gone. */
  onFocusComposer(): void;
}) {
  const chips = useDesignElementChips(chatId);
  const listRef = React.useRef<HTMLUListElement>(null);
  const [announcement, setAnnouncement] = React.useState("");
  // The index whose chip takes focus after a removal re-renders the row.
  const focusAfterRemove = React.useRef<number | null>(null);

  React.useLayoutEffect(() => {
    const index = focusAfterRemove.current;
    if (index === null) return;
    focusAfterRemove.current = null;
    const buttons = listRef.current?.querySelectorAll<HTMLButtonElement>(
      "button[data-element-chip-remove]",
    );
    if (!buttons || buttons.length === 0) {
      onFocusComposer();
      return;
    }
    buttons[Math.min(index, buttons.length - 1)]?.focus({ preventScroll: true });
  }, [chips, onFocusComposer]);

  // S283: labels are worked out across the row, so split drift chips read apart.
  const labels = designChipLabels(chips);
  const remove = (index: number) => {
    const chip = chips[index];
    if (!chip) return;
    focusAfterRemove.current = index;
    const text = `Removed ${labels[index]}`;
    // The same words twice are still said twice.
    setAnnouncement((previous) => (previous === text ? `${text}\u00a0` : text));
    removeDesignElementChip(chatId, chip.id);
  };

  return (
    <>
      {chips.length > 0 ? (
        <ul
          ref={listRef}
          aria-label="Design elements for Aiden"
          className="mb-1.5 flex flex-wrap gap-2 px-1.5"
        >
          {chips.map((chip, index) => {
            const label = labels[index]!;
            return (
              <li
                key={chip.id}
                // S123: the selector and file:line, so two chips with one name tell apart; 4b: the message or the change;
                // 5b: a token's value and DESIGN.md, a draft's target.
                title={[label, designChipDetail(chip)].filter(Boolean).join(" · ")}
                data-chip-kind={chip.kind}
                className={`flex min-h-10 min-w-0 max-w-full items-center gap-1.5 rounded-control pl-2 pr-0 text-small text-primary ${
                  chip.kind === "error"
                    ? "bg-status-red-surface"
                    : chip.kind === "drift" ||
                        chip.kind === "consistency" ||
                        (chip.kind === "handoff" && chip.readyState === "stale")
                      ? "bg-status-warning-surface"
                      : chip.kind === "handoff" && chip.readyState === "ready"
                        ? "bg-status-green-surface"
                        : "bg-status-accent-surface"
                }`}
              >
                <ChipIcon chip={chip} />
                <span className="max-w-[16rem] truncate font-medium">{label}</span>
                <button
                  type="button"
                  data-element-chip-remove=""
                  disabled={disabled}
                  aria-label={`Remove ${label}`}
                  onClick={() => remove(index)}
                  onKeyDown={(event) => {
                    if (
                      (event.key === "Backspace" || event.key === "Delete") &&
                      !event.metaKey &&
                      !event.ctrlKey &&
                      !event.altKey
                    ) {
                      event.preventDefault();
                      remove(index);
                    }
                  }}
                  className="grid size-10 shrink-0 place-items-center rounded-control text-tertiary transition-colors hover:bg-list-hover hover:text-primary outline-none focus-visible:bg-list-selection focus-visible:text-primary focus-visible:ring-2 focus-visible:ring-focus-ring"
                >
                  <X aria-hidden="true" className="size-3.5" />
                </button>
              </li>
            );
          })}
        </ul>
      ) : null}
      <span className="sr-only" role="status" aria-live="polite">
        {announcement}
      </span>
    </>
  );
}
