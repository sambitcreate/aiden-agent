import * as React from "react";
import { cn } from "../lib/ui-utils";
import {
  ComposerBannerGroupContext,
  ComposerBannerSurfaceContext,
  type ComposerBannerGroup,
  type ComposerBannerSurface,
} from "./composer-banner";

/**
 * Fixed top-to-bottom priority order for composer banners.
 *
 * - `environment`: workspace, host availability, spending, or onboarding conditions (top)
 * - `status`: session progress, side questions, expiry/recovery notices, consent prompts (middle)
 * - `attention`: pending approvals, interactive handoffs, and composer-adjacent cards (bottom)
 */
export const COMPOSER_BANNER_GROUPS = ["environment", "status", "attention"] as const;

export interface ComposerBannerSlotProps {
  group: ComposerBannerGroup;
  /**
   * Keep this slot mounted even when `ComposerBannerStack` has `exclusivePrompt={true}`.
   * `attention` slots stay visible by default; `environment` and `status` slots are
   * suppressed during an exclusive prompt unless this flag is set.
   */
  keepDuringExclusivePrompt?: boolean;
  /**
   * Explicitly suppress this slot when `exclusivePrompt={true}`, even if it belongs to
   * the `attention` group.
   */
  suppressDuringExclusivePrompt?: boolean;
  children?: React.ReactNode;
}

const ComposerBannerStackContext = React.createContext(false);

const NESTED_SLOT_ERROR =
  "ComposerBannerSlot must be a direct child of ComposerBannerStack (or inside a React.Fragment); nested slots cannot be priority-ordered or suppressed.";

/**
 * Declarative slot for mounting either a `ComposerBanner` or a custom interactive card
 * (`LazyChatApprovalCard`, `ComposerFloatingRow`, `NeedsYouSlotBody`, etc.) into a
 * fixed priority group inside `ComposerBannerStack`.
 *
 * Must be placed as a direct child of `ComposerBannerStack` (or inside a `React.Fragment`).
 * Nesting a slot inside a wrapper element, custom component, or another slot throws instead
 * of silently demoting its priority group or `exclusivePrompt` rules.
 */
export function ComposerBannerSlot({ group, children }: ComposerBannerSlotProps) {
  if (React.useContext(ComposerBannerStackContext)) {
    throw new Error(NESTED_SLOT_ERROR);
  }
  return (
    <ComposerBannerGroupContext.Provider value={group}>
      {children}
    </ComposerBannerGroupContext.Provider>
  );
}

interface CollectedSlot {
  key: string;
  group: ComposerBannerGroup;
  keepDuringExclusivePrompt?: boolean;
  suppressDuringExclusivePrompt?: boolean;
  children: React.ReactNode;
}

function hasRenderableChild(node: React.ReactNode): boolean {
  if (node === null || node === undefined || typeof node === "boolean") return false;
  if (Array.isArray(node)) return node.some(hasRenderableChild);
  return true;
}

function assertNoNestedSlot(node: React.ReactNode): void {
  React.Children.forEach(node, (child) => {
    if (!React.isValidElement(child)) return;
    if (child.type === ComposerBannerSlot) {
      throw new Error(NESTED_SLOT_ERROR);
    }
    const props = child.props as { children?: React.ReactNode } | null;
    if (props?.children !== undefined) {
      assertNoNestedSlot(props.children);
    }
  });
}

function collectSlots(children: React.ReactNode, out: CollectedSlot[], prefix = "slot"): void {
  React.Children.forEach(children, (child, index) => {
    if (child === null || child === undefined || typeof child === "boolean") return;
    if (React.isValidElement(child)) {
      if (child.type === React.Fragment) {
        const fragmentProps = child.props as { children?: React.ReactNode };
        collectSlots(fragmentProps.children, out, `${prefix}-${child.key ?? index}`);
        return;
      }
      if (child.type === ComposerBannerSlot) {
        const slotProps = child.props as ComposerBannerSlotProps;
        assertNoNestedSlot(slotProps.children);
        if (!hasRenderableChild(slotProps.children)) return;
        out.push({
          key: child.key !== null ? String(child.key) : `${prefix}-${index}`,
          group: slotProps.group,
          keepDuringExclusivePrompt: slotProps.keepDuringExclusivePrompt,
          suppressDuringExclusivePrompt: slotProps.suppressDuringExclusivePrompt,
          children: slotProps.children,
        });
        return;
      }
      assertNoNestedSlot(child);
      // Bare elements default to the `status` group so callers can also pass plain banners.
      out.push({
        key: child.key !== null ? String(child.key) : `${prefix}-${index}`,
        group: "status",
        children: child,
      });
    }
  });
}

function isSlotSuppressed(slot: CollectedSlot, exclusivePrompt: boolean): boolean {
  if (!exclusivePrompt) return false;
  if (slot.suppressDuringExclusivePrompt) return true;
  if (slot.keepDuringExclusivePrompt) return false;
  return slot.group !== "attention";
}

export interface ComposerBannerStackProps extends React.HTMLAttributes<HTMLDivElement> {
  /**
   * - `"attached"`: centers on `aiden-dock-inset chat-content-column` and joins
   *   consecutive attached `ComposerBanner` siblings edge to edge.
   * - `"detached"`: card-spaced layout for floating/modal windows without outer column inset.
   */
  layout?: ComposerBannerSurface;
  /**
   * When true (for example while an active questionnaire replaces the composer),
   * secondary notice groups (`environment` and `status`) are automatically suppressed
   * unless a slot opts in with `keepDuringExclusivePrompt`.
   */
  exclusivePrompt?: boolean;
}

/**
 * Priority-ordered stack of notices and interactive cards mounted above a composer.
 *
 * Does not set `position: relative`, preserving `ComposerFloatingRow` `bottom-full`
 * anchoring against `ScrollArea`'s footer container, and uses `justify-end` so vertical
 * overflow exits through the top (`environment` -> `status`) while keeping `attention`
 * cards anchored above the composer.
 */
export function ComposerBannerStack({
  layout = "attached",
  exclusivePrompt = false,
  className,
  children,
  ...props
}: ComposerBannerStackProps) {
  const slots: CollectedSlot[] = [];
  collectSlots(children, slots);

  const visibleByGroup: Record<ComposerBannerGroup, CollectedSlot[]> = {
    environment: [],
    status: [],
    attention: [],
  };
  let visibleCount = 0;

  for (const slot of slots) {
    if (isSlotSuppressed(slot, exclusivePrompt)) continue;
    visibleByGroup[slot.group].push(slot);
    visibleCount += 1;
  }

  if (visibleCount === 0) return null;

  return (
    <ComposerBannerStackContext.Provider value={true}>
      <ComposerBannerSurfaceContext.Provider value={layout}>
        <div
          data-composer-banner-stack=""
          data-layout={layout}
          data-exclusive-prompt={exclusivePrompt ? "true" : undefined}
          className={cn(
            "flex min-h-0 flex-col justify-end empty:hidden",
            layout === "attached"
              ? "composer-banner-stack-attached aiden-dock-inset chat-content-column"
              : "gap-2",
            className,
          )}
          {...props}
        >
          {COMPOSER_BANNER_GROUPS.map((group) =>
            visibleByGroup[group].map((slot) => (
              <ComposerBannerGroupContext.Provider key={`${group}:${slot.key}`} value={group}>
                {slot.children}
              </ComposerBannerGroupContext.Provider>
            )),
          )}
        </div>
      </ComposerBannerSurfaceContext.Provider>
    </ComposerBannerStackContext.Provider>
  );
}
