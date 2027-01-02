import * as React from "react";
import { ChevronLeft } from "lucide-react";
import {
  settingsTabFor,
  settingsTabLabel,
  type SettingsPageEntry,
  type SettingsSection,
} from "../../lib/settings-section";
import { cn } from "../../lib/ui-utils";
import { Button, Text } from "../ui";
import { Tabs, tabIds } from "../ui-primitives";

/** The spot on the page to scroll into view, such as `links` on Appearance or `botBubbles` on Bots. A new `request` scrolls again. */
export const SettingsAnchorContext = React.createContext<{
  section: SettingsSection;
  request: number;
} | null>(null);

/** Changes each time the person opens the section, choosing it again in the sidebar included. A page with its own subpage returns to its overview. */
export const SettingsOpenContext = React.createContext<number>(0);

export interface SettingsDirtyRegistry {
  setDirty: (id: string, dirty: boolean) => void;
}

/** Tracks active inline manual-save settings forms with unsaved edits so SettingsView can prompt before navigating away. */
export const SettingsDirtyContext = React.createContext<SettingsDirtyRegistry | null>(null);

/** Registers an inline manual-save settings form's dirty state with SettingsView. */
export function useSettingsDirtyState(dirty: boolean): void {
  const registry = React.useContext(SettingsDirtyContext);
  const id = React.useId();
  React.useEffect(() => {
    if (!registry) return;
    registry.setDirty(id, dirty);
  }, [registry, id, dirty]);
  React.useEffect(() => {
    if (!registry) return;
    return () => {
      registry.setDirty(id, false);
    };
  }, [registry, id]);
}

export type SettingsFocusTarget = (() => HTMLElement | null) | HTMLElement | null;

export interface SettingsSubpageEntry {
  /** Logical identifier for this subpage level (e.g. connector id, "models", "providers", provider id). */
  id: string;
  /** Element or resolver to restore focus to when this subpage closes. */
  returnFocus?: SettingsFocusTarget;
}

export interface SettingsSubpageContextValue {
  /** Active subpage stack; empty when showing the parent page/tab overview. */
  stack: readonly SettingsSubpageEntry[];
  /** Top entry on the stack, or null when on the parent overview. */
  current: SettingsSubpageEntry | null;
  /** True whenever a subpage is active (either via stack or a mounted SettingsSubpage). */
  active: boolean;
  /** Push a subpage onto the stack, capturing the active element if no returnFocus is given. */
  push: (id: string, options?: { returnFocus?: SettingsFocusTarget }) => void;
  /** Pop the top subpage from the stack and restore focus to its opener or fallback. */
  pop: (options?: { fallbackFocus?: SettingsFocusTarget; restoreFocus?: boolean }) => void;
  /** Clear the entire subpage stack, optionally moving focus to a target (e.g. after removal). */
  reset: (options?: { focusTarget?: SettingsFocusTarget }) => void;
  /** Registers a mounted SettingsSubpage so the shell hides parent heading and tabs. */
  registerSubpage: (headingRef?: React.RefObject<HTMLHeadingElement | null>) => () => void;
  /** True while a pop transition is restoring focus to a trigger in the newly revealed view. */
  hasPendingFocusRestore: () => boolean;
}

function resolveFocusTarget(target: SettingsFocusTarget | undefined): HTMLElement | null {
  if (!target) return null;
  const element = typeof target === "function" ? target() : target;
  return element && element.isConnected ? element : null;
}

function assignRef<T>(ref: React.Ref<T> | undefined, value: T | null) {
  if (!ref) return;
  if (typeof ref === "function") ref(value);
  else (ref as React.RefObject<T | null>).current = value;
}

interface PendingFocusRequest {
  primary?: SettingsFocusTarget;
  fallback?: SettingsFocusTarget;
}

function useSubpageStackController(options?: {
  section?: SettingsSection;
  defaultFallbackHeadingRef?: React.RefObject<HTMLHeadingElement | null>;
}): SettingsSubpageContextValue {
  const openRequest = React.useContext(SettingsOpenContext);
  const section = options?.section;
  const defaultFallbackHeadingRef = options?.defaultFallbackHeadingRef;

  const [stack, setStack] = React.useState<readonly SettingsSubpageEntry[]>([]);
  const stackRef = React.useRef<readonly SettingsSubpageEntry[]>(stack);

  const [mountedSubpageCount, setMountedSubpageCount] = React.useState(0);
  const activeSubpageHeadingRef = React.useRef<React.RefObject<HTMLHeadingElement | null> | null>(
    null,
  );
  const pendingFocusRef = React.useRef<PendingFocusRequest | null>(null);
  const [focusGeneration, setFocusGeneration] = React.useState(0);

  // Automatically clear active subpage state when SettingsOpenContext increments or section changes.
  const [seenOpenRequest, setSeenOpenRequest] = React.useState(openRequest);
  const [seenSection, setSeenSection] = React.useState(section);
  if (openRequest !== seenOpenRequest || section !== seenSection) {
    setSeenOpenRequest(openRequest);
    setSeenSection(section);
    if (stack.length > 0) {
      setStack([]);
    }
  }

  React.useLayoutEffect(() => {
    stackRef.current = stack;
  }, [stack]);

  const prevResetRef = React.useRef({ openRequest, section });
  React.useLayoutEffect(() => {
    if (
      prevResetRef.current.openRequest !== openRequest ||
      prevResetRef.current.section !== section
    ) {
      prevResetRef.current = { openRequest, section };
      pendingFocusRef.current = null;
    }
  }, [openRequest, section]);

  React.useEffect(() => {
    const pending = pendingFocusRef.current;
    if (!pending) return;
    pendingFocusRef.current = null;
    const primary = resolveFocusTarget(pending.primary);
    if (primary) {
      primary.focus({ preventScroll: true });
      return;
    }
    const fallback = resolveFocusTarget(pending.fallback);
    if (fallback) {
      fallback.focus({ preventScroll: true });
      return;
    }
    if (stackRef.current.length > 0) {
      const subpageHeading = activeSubpageHeadingRef.current?.current;
      if (subpageHeading?.isConnected) {
        subpageHeading.focus({ preventScroll: true });
        return;
      }
    }
    const parentHeading = defaultFallbackHeadingRef?.current;
    if (parentHeading?.isConnected) {
      parentHeading.focus({ preventScroll: true });
    }
  }, [stack, focusGeneration, defaultFallbackHeadingRef]);

  const push = React.useCallback(
    (id: string, pushOptions?: { returnFocus?: SettingsFocusTarget }) => {
      const captured =
        pushOptions?.returnFocus !== undefined
          ? pushOptions.returnFocus
          : document.activeElement instanceof HTMLElement
            ? document.activeElement
            : null;
      pendingFocusRef.current = null;
      setStack((previous) => {
        const next = [...previous, { id, returnFocus: captured }];
        stackRef.current = next;
        return next;
      });
    },
    [],
  );

  const pop = React.useCallback(
    (popOptions?: { fallbackFocus?: SettingsFocusTarget; restoreFocus?: boolean }) => {
      const currentStack = stackRef.current;
      if (currentStack.length === 0) return;
      const popped = currentStack[currentStack.length - 1]!;
      if (popOptions?.restoreFocus !== false) {
        pendingFocusRef.current = {
          primary: popped.returnFocus,
          fallback: popOptions?.fallbackFocus,
        };
        setFocusGeneration((n) => n + 1);
      } else {
        pendingFocusRef.current = null;
      }
      const next = currentStack.slice(0, -1);
      stackRef.current = next;
      setStack(next);
    },
    [],
  );

  const reset = React.useCallback((resetOptions?: { focusTarget?: SettingsFocusTarget }) => {
    if (resetOptions?.focusTarget) {
      pendingFocusRef.current = { primary: resetOptions.focusTarget };
      setFocusGeneration((n) => n + 1);
    } else {
      pendingFocusRef.current = null;
    }
    stackRef.current = [];
    setStack([]);
  }, []);

  const registerSubpage = React.useCallback(
    (headingRef?: React.RefObject<HTMLHeadingElement | null>) => {
      if (headingRef) activeSubpageHeadingRef.current = headingRef;
      setMountedSubpageCount((count) => count + 1);
      return () => {
        if (headingRef && activeSubpageHeadingRef.current === headingRef) {
          activeSubpageHeadingRef.current = null;
        }
        setMountedSubpageCount((count) => Math.max(0, count - 1));
      };
    },
    [],
  );

  const hasPendingFocusRestore = React.useCallback(() => pendingFocusRef.current !== null, []);

  const current = stack.length > 0 ? stack[stack.length - 1]! : null;
  const active = stack.length > 0 || mountedSubpageCount > 0;

  return React.useMemo(
    () => ({
      stack,
      current,
      active,
      push,
      pop,
      reset,
      registerSubpage,
      hasPendingFocusRestore,
    }),
    [stack, current, active, push, pop, reset, registerSubpage, hasPendingFocusRestore],
  );
}

/** Shell-managed subpage stack context provided by SettingsPage. */
export const SettingsSubpageContext = React.createContext<SettingsSubpageContextValue | null>(null);

/** Access the shell-managed subpage stack (with a standalone local fallback when rendered outside SettingsPage). */
export function useSettingsSubpage(): SettingsSubpageContextValue {
  const parent = React.useContext(SettingsSubpageContext);
  const fallback = useSubpageStackController();
  return parent ?? fallback;
}

/** Shared Settings page hierarchy. FieldSet and Field supply its grouped cards and rows. */
export function SettingsPage({
  title,
  description,
  descriptionId,
  heading = true,
  headingRef,
  section,
  children,
}: React.PropsWithChildren<{
  title: string;
  description: string;
  descriptionId?: string;
  heading?: boolean;
  headingRef?: React.Ref<HTMLHeadingElement>;
  section?: SettingsSection;
}>) {
  const localHeadingRef = React.useRef<HTMLHeadingElement | null>(null);
  const mergedHeadingRef = React.useCallback(
    (node: HTMLHeadingElement | null) => {
      localHeadingRef.current = node;
      assignRef(headingRef, node);
    },
    [headingRef],
  );
  const subpage = useSubpageStackController({
    section,
    defaultFallbackHeadingRef: localHeadingRef,
  });

  return (
    <SettingsSubpageContext.Provider value={subpage}>
      <div className="settings-page">
        {heading && !subpage.active ? (
          <SettingsPageHeading
            title={title}
            description={description}
            descriptionId={descriptionId}
            headingRef={mergedHeadingRef}
          />
        ) : null}
        {children}
      </div>
    </SettingsSubpageContext.Provider>
  );
}

/** Shared heading layout for settings destinations, with an optional hint, leading slot, details, or trailing actions. */
export function SettingsPageHeading({
  as: Wrapper = "div",
  title,
  description,
  descriptionId,
  descriptionAs = "p",
  descriptionClassName,
  hint,
  hintContainerAs: HintContainer = "span",
  hintGap = "gap-1.5",
  actions,
  leading,
  titleClassName,
  headingId,
  headingRef,
  children,
}: {
  as?: "header" | "div";
  title: string;
  titleClassName?: string;
  /** Gives the heading an id and lets the page move focus to it, e.g. after its subpage closes. */
  headingId?: string;
  /** Ref for moving focus to the heading programmatically, e.g. on subpages. */
  headingRef?: React.Ref<HTMLHeadingElement>;
  description: React.ReactNode;
  descriptionId?: string;
  descriptionAs?: "p" | "span";
  descriptionClassName?: string;
  hint?: React.ReactNode;
  hintContainerAs?: "span" | "div";
  hintGap?: "gap-1" | "gap-1.5";
  actions?: React.ReactNode;
  leading?: React.ReactNode;
  children?: React.ReactNode;
}) {
  const focusableHeading = Boolean(headingId || headingRef);
  const heading = (
    <Text
      as="h1"
      variant="heading1"
      ref={headingRef as React.Ref<HTMLElement> | undefined}
      {...(headingId ? { id: headingId } : {})}
      {...(focusableHeading ? { tabIndex: -1 } : {})}
      className={cn("block", focusableHeading && "outline-none", titleClassName)}
    >
      {title}
    </Text>
  );
  return (
    <Wrapper
      className={cn(
        "settings-page-heading flex items-start justify-between gap-4",
        leading && "items-center",
      )}
    >
      {leading}
      <div className="min-w-0 flex-1">
        {hint ? (
          <HintContainer className={`flex items-center ${hintGap}`}>
            {heading}
            {hint}
          </HintContainer>
        ) : (
          heading
        )}
        <Text
          id={descriptionId}
          as={descriptionAs}
          variant="small"
          color="secondary"
          className={cn("mt-0.5 block", descriptionClassName)}
        >
          {description}
        </Text>
        {children}
      </div>
      {actions}
    </Wrapper>
  );
}

/** Shared shell-managed subpage layout: Back button, single focusable h1 heading, optional description, leading icon, metadata, and trailing actions. */
export function SettingsSubpage({
  backLabel,
  backAriaLabel,
  onBack,
  title,
  description,
  leading,
  meta,
  actions,
  truncateTitle = false,
  autoFocus = true,
  headingRef,
  className,
  children,
}: React.PropsWithChildren<{
  backLabel: string;
  backAriaLabel?: string;
  onBack: () => void;
  title: string;
  description?: React.ReactNode;
  leading?: React.ReactNode;
  meta?: React.ReactNode;
  actions?: React.ReactNode;
  truncateTitle?: boolean;
  autoFocus?: boolean;
  headingRef?: React.Ref<HTMLHeadingElement>;
  className?: string;
}>) {
  const context = React.useContext(SettingsSubpageContext);
  const registerSubpage = context?.registerSubpage;
  const hasPendingFocusRestore = context?.hasPendingFocusRestore;
  const containerRef = React.useRef<HTMLDivElement>(null);
  const localHeadingRef = React.useRef<HTMLHeadingElement | null>(null);
  const mergedHeadingRef = React.useCallback(
    (node: HTMLHeadingElement | null) => {
      localHeadingRef.current = node;
      assignRef(headingRef, node);
    },
    [headingRef],
  );

  React.useLayoutEffect(() => {
    if (!registerSubpage) return;
    return registerSubpage(localHeadingRef);
  }, [registerSubpage]);

  React.useLayoutEffect(() => {
    if (!autoFocus) return;
    const viewport = containerRef.current?.closest<HTMLElement>("[data-scroll-restoration-id]");
    if (viewport) viewport.scrollTop = 0;
  }, [autoFocus]);

  React.useEffect(() => {
    if (!autoFocus) return;
    if (hasPendingFocusRestore?.()) return;
    localHeadingRef.current?.focus({ preventScroll: true });
  }, [autoFocus, hasPendingFocusRestore]);

  return (
    <div ref={containerRef} className={cn("flex flex-col gap-5", className)}>
      <Button
        variant="transparent"
        size="small"
        className="-ml-2 self-start text-secondary"
        aria-label={backAriaLabel}
        onClick={onBack}
      >
        <ChevronLeft aria-hidden="true" className="size-4" />
        {backLabel}
      </Button>

      <header
        className={cn(
          "settings-page-heading mb-0!",
          (leading || actions) && "flex items-center gap-4",
        )}
      >
        {leading ? <div className="shrink-0">{leading}</div> : null}
        <div className="min-w-0 flex-1">
          <h1
            ref={mergedHeadingRef}
            tabIndex={-1}
            className={cn("outline-none", truncateTitle && "truncate")}
          >
            {title}
          </h1>
          {description ? <p className={cn(truncateTitle && "truncate")}>{description}</p> : null}
          {meta}
        </div>
        {actions ? <div className="shrink-0">{actions}</div> : null}
      </header>

      {children}
    </div>
  );
}

/** A merged page's tab strip and selected panel. A page with one tab renders only its content. */
export function SettingsPageTabs({
  page,
  section,
  onSelect,
  children,
}: React.PropsWithChildren<{
  page: SettingsPageEntry;
  section: SettingsSection;
  onSelect: (section: SettingsSection) => void;
}>) {
  const idBase = React.useId();
  const subpage = React.useContext(SettingsSubpageContext);
  const subpageActive = subpage?.active === true;
  if (page.tabs.length < 2) return children;
  // An anchor (Bot bubbles on Bots) shows the tab that holds it.
  const tab = settingsTabFor(page, section);
  const ids = tabIds(idBase, tab);
  return (
    <>
      {subpageActive ? null : (
        <Tabs
          className="mb-7"
          aria-label={page.title}
          idBase={idBase}
          value={tab}
          onValueChange={onSelect}
          items={page.tabs.map((tab) => ({ value: tab, label: settingsTabLabel(tab) }))}
        />
      )}
      <div
        role={subpageActive ? undefined : "tabpanel"}
        id={subpageActive ? undefined : ids.panel}
        aria-labelledby={subpageActive ? undefined : ids.tab}
      >
        {children}
      </div>
    </>
  );
}
