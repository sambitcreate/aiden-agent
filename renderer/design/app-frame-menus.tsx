// A live app frame's header menus with design live on (design mode v2 Phase
// 3c): the device menu, which shows the viewport and changes it to a device
// size or a typed one (S92), and is the keyboard's way to resize a frame; and
// More (S93, S96, S98): Add view at width, Duplicate page as variant, Move
// page file to Trash… (confirmed in a popover first) and Remove from canvas.
// 5c (S244, S246): Explore 3 directions on every live app frame, and on a
// direction Adopt v<n>…, whose confirmation is an alertdialog on More or on
// the header's Adopt button.

import { Ellipsis, MonitorSmartphone } from "lucide-react";
import * as React from "react";
import {
  Button,
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
  focusMovedAway,
  Input,
  Popover,
  PopoverAnchor,
  PopoverContent,
} from "../components/ui";
import { returnFocus } from "../lib/focus-return";
import { focusRegionEntry } from "../lib/focus-regions";
import { ariaKeyShortcut, prettyAccelerator } from "../shared/keybindings";
import {
  APP_DEVICE_NAMES,
  APP_DEVICES,
  isAppDevice,
  type AppDevice,
} from "../shared/design-canvas/app-devices";
import {
  APP_DEFAULT_VIEWPORT,
  APP_FRAME_LIMITS,
  isAppViewportSide,
} from "../shared/design-canvas/app-frame";
import type { ReadyForDevStatus } from "../shared/design-canvas/ready-for-dev";
import type { DesignFrame } from "../shared/design-canvas/schema";
import {
  adoptAsksAiden,
  adoptMessage,
  toastAdoptLocked,
  type AdoptOpener,
  type AdoptState,
  type AppAdopt,
} from "./app-adopt";

export type AppViewportSize = { width: number; height: number };

/** The device whose size the viewport is exactly, if any. */
export function deviceOf(viewport: AppViewportSize): AppDevice | undefined {
  return APP_DEVICE_NAMES.find(
    (name) =>
      APP_DEVICES[name].width === viewport.width && APP_DEVICES[name].height === viewport.height,
  );
}

const RANGE = `${APP_FRAME_LIMITS.minViewport}–${APP_FRAME_LIMITS.maxViewport}`;

/** A typed side: whole digits only, in the viewport's range. */
function typedSide(value: string): number | null {
  if (!/^\d{1,4}$/u.test(value.trim())) return null;
  const side = Number(value.trim());
  return isAppViewportSide(side) ? side : null;
}

/**
 * Width and Height fields for a typed size, with Apply and Cancel. Apply stays
 * off until both are whole numbers in range; a field out of range says the range.
 */
export function AppViewportFields({
  initial,
  submitLabel,
  onSubmit,
  onCancel,
}: {
  initial: AppViewportSize;
  submitLabel: string;
  onSubmit(size: AppViewportSize): void;
  onCancel(): void;
}) {
  const id = React.useId();
  const [width, setWidth] = React.useState(String(initial.width));
  const [height, setHeight] = React.useState(String(initial.height));
  const w = typedSide(width);
  const h = typedSide(height);
  const field = (
    name: "Width" | "Height",
    value: string,
    set: (value: string) => void,
    valid: boolean,
  ) => (
    <label className="flex flex-col gap-1 text-small text-secondary" htmlFor={`${id}-${name}`}>
      {name}
      <Input
        id={`${id}-${name}`}
        inputMode="numeric"
        autoComplete="off"
        value={value}
        aria-invalid={valid ? undefined : true}
        aria-describedby={valid ? undefined : `${id}-${name}-help`}
        onChange={(event) => set(event.target.value)}
        className="w-24 tabular-nums"
      />
      {valid ? null : (
        <span id={`${id}-${name}-help`} className="text-small text-status-red">
          {RANGE}
        </span>
      )}
    </label>
  );
  return (
    <form
      className="flex flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault();
        if (w !== null && h !== null) onSubmit({ width: w, height: h });
      }}
    >
      <div className="flex gap-3">
        {field("Width", width, setWidth, w !== null)}
        {field("Height", height, setHeight, h !== null)}
      </div>
      <div className="flex justify-end gap-2">
        <Button type="button" size="small" variant="muted" onClick={onCancel}>
          Cancel
        </Button>
        <Button type="submit" size="small" disabled={w === null || h === null}>
          {submitLabel}
        </Button>
      </div>
    </form>
  );
}

/**
 * The device button: it names the frame's device, or its size, and opens the
 * four device sizes plus Custom…, a popover for a typed width and height. A
 * change keeps the frame's scale (S92).
 */
export function AppDeviceMenu({
  frame,
  compact = false,
  onViewport,
}: {
  frame: DesignFrame;
  /** A narrow frame shows the button as an icon only. */
  compact?: boolean;
  onViewport(viewport: AppViewportSize): void;
}) {
  const viewport = frame.viewport ?? APP_DEFAULT_VIEWPORT;
  const device = deviceOf(viewport);
  const size = `${viewport.width} × ${viewport.height}`;
  const spoken = `Viewport, ${device ? `${APP_DEVICES[device].label}, ` : ""}${viewport.width} by ${viewport.height}`;
  const trigger = React.useRef<HTMLButtonElement | null>(null);
  // Set when Custom… is chosen. The popover opens only once the menu has
  // closed: opened beside the modal menu, the menu's focus trap would take
  // focus back and the popover would dismiss itself as focus left it.
  const opening = React.useRef(false);
  const [custom, setCustom] = React.useState(false);
  const close = () => setCustom(false);
  return (
    <Popover open={custom} onOpenChange={(open) => (open ? undefined : close())}>
      <DropdownMenu>
        <PopoverAnchor asChild>
          <DropdownMenuTrigger asChild>
            <Button
              ref={trigger}
              size="small"
              variant="transparent"
              iconOnly={compact}
              aria-label={spoken}
              title="Viewport"
              disabled={frame.locked === true}
              className={compact ? undefined : "tabular-nums"}
            >
              {compact ? (
                <MonitorSmartphone aria-hidden />
              ) : device ? (
                APP_DEVICES[device].label
              ) : (
                size
              )}
            </Button>
          </DropdownMenuTrigger>
        </PopoverAnchor>
        <DropdownMenuContent
          align="end"
          className="min-w-48"
          onCloseAutoFocus={(event) => {
            if (!opening.current) return;
            opening.current = false;
            event.preventDefault();
            setCustom(true);
          }}
        >
          <DropdownMenuLabel>Viewport</DropdownMenuLabel>
          <DropdownMenuRadioGroup
            value={device ?? ""}
            onValueChange={(value) => {
              if (isAppDevice(value))
                onViewport({ width: APP_DEVICES[value].width, height: APP_DEVICES[value].height });
            }}
          >
            {APP_DEVICE_NAMES.map((name) => (
              <DropdownMenuRadioItem key={name} value={name}>
                <span className="flex-1">{APP_DEVICES[name].label}</span>
                <span className="ml-4 text-secondary tabular-nums">{`${APP_DEVICES[name].width} × ${APP_DEVICES[name].height}`}</span>
              </DropdownMenuRadioItem>
            ))}
          </DropdownMenuRadioGroup>
          <DropdownMenuSeparator />
          <DropdownMenuItem
            onSelect={() => {
              opening.current = true;
            }}
          >
            Custom…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <PopoverContent
        role="dialog"
        aria-label="Custom viewport"
        align="end"
        className="w-auto p-3"
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          returnFocus([trigger.current]);
        }}
      >
        {custom ? (
          <AppViewportFields
            initial={viewport}
            submitLabel="Apply"
            onCancel={close}
            onSubmit={(next) => {
              close();
              onViewport(next);
            }}
          />
        ) : null}
      </PopoverContent>
    </Popover>
  );
}

/** A view's size: a device, or a typed width and height. */
export type AppViewSize = { device: AppDevice } | AppViewportSize;

/** What a frame is as a direction (S345): its number, its original's route, and whether Adopt is off for locks. */
export type AppDirectionInfo = { n: number; originalRoute: string; locked: boolean };

/** The line a disabled Adopt shows, in the menu and on the header button (S348). */
export const ADOPT_LOCKED_REASON = "Unlock the frames first";

/** The Adopt dialog's state and actions, as the canvas's `useAppAdopt` gives them. */
export type AppMoreAdopt = { state: AdoptState } & Pick<
  AppAdopt,
  "confirmAdopt" | "askAidenToAdopt" | "closeAdopt"
>;

/**
 * The Adopt dialog's title (round 1, m3): what is being confirmed, such as
 * "Adopt v2 into /pricing?". The number and the route come from main's plan,
 * else from the direction on the canvas; an unknown number isn't made up (n3).
 */
function adoptTitle(n: number | undefined, originalRoute: string | undefined): string {
  if (n === undefined)
    return originalRoute ? `Adopt a direction into ${originalRoute}?` : "Adopt this direction?";
  return originalRoute ? `Adopt v${n} into ${originalRoute}?` : `Adopt v${n}?`;
}

/**
 * The body of the Adopt confirmation (S246, S343): its title, a status line
 * while main checks the files, then the plan in plain words, or the refusal
 * and Ask Aiden to adopt. Cancel is there in every state, so it keeps focus
 * from checking to ready. The text sits in one polite live region that stays
 * mounted from checking to ready or refused, so what arrives is said once
 * (round 1, m3).
 */
function AdoptDialogBody({
  state,
  title,
  titleId,
  originalRoute,
  textId,
  cancel,
  onConfirm,
  onAsk,
  onCancel,
}: {
  state: NonNullable<AdoptState>;
  title: string;
  titleId: string;
  /** The original's route as the canvas shows it, for a plan without one (n2). */
  originalRoute: string | undefined;
  textId: string;
  cancel: React.RefObject<HTMLButtonElement | null>;
  onConfirm(): void;
  onAsk(): void;
  onCancel(): void;
}) {
  const plan = state.status === "ready" || state.status === "adopting" ? state.plan : null;
  const directions = plan?.trashed ?? [];
  const viewsOf = plan?.original.route || originalRoute;
  return (
    <div className="flex flex-col gap-3">
      {/* Round 2 (n3): the shared dialog title's tokens (ui.tsx's AlertDialog and Dialog titles), so it reads as a title, not body text. */}
      <h2 id={titleId} className="break-words text-heading2 font-semibold text-primary">
        {title}
      </h2>
      <div id={textId} aria-live="polite" className="flex flex-col gap-2 text-regular text-primary">
        {state.status === "checking" ? (
          <p className="text-secondary">Checking the page files…</p>
        ) : state.status === "refused" ? (
          <p>{adoptMessage(state.error, state.at)}</p>
        ) : plan ? (
          <>
            {state.status === "ready" && state.changed ? (
              <p>The page's files changed. Check the list again.</p>
            ) : null}
            <p>
              <span className="break-all text-secondary">{plan.original.file}</span>
              {` gets v${plan.n}'s code.`}
            </p>
            <div>
              <p>To the Trash:</p>
              <ul className="flex flex-col">
                {directions.map((entry) => (
                  <li key={entry.file} className="break-all text-secondary">
                    {entry.file}
                  </li>
                ))}
              </ul>
            </div>
            <p>
              {`${plan.frames === 1 ? "1 frame leaves" : `${plan.frames} frames leave`} the canvas.`}
              {plan.views > 0 && viewsOf ? ` Views of ${viewsOf} stay.` : null}
            </p>
            <p>You can undo this.</p>
          </>
        ) : null}
      </div>
      <div className="flex flex-wrap justify-end gap-2">
        <Button ref={cancel} type="button" size="small" variant="muted" onClick={onCancel}>
          Cancel
        </Button>
        {state.status === "refused" ? (
          adoptAsksAiden(state.error) ? (
            <Button type="button" size="small" onClick={onAsk}>
              Ask Aiden to adopt
            </Button>
          ) : null
        ) : plan ? (
          <Button
            type="button"
            size="small"
            disabled={state.status === "adopting"}
            onClick={onConfirm}
          >
            {state.status === "adopting" ? "Adopting…" : `Adopt v${plan.n}`}
          </Button>
        ) : null}
      </div>
    </div>
  );
}

/**
 * More, at the end of a live app frame's header. Custom… and the Trash
 * confirmation open in a popover on the button, so focus goes back to it;
 * the Trash asks first, with focus on Cancel (the design guide's
 * destructive-but-restorable rule: no modal). `folded` holds what a narrow
 * frame's header has no room for (its Dark switch and Download).
 *
 * 5c: the Adopt confirmation shares that popover. Opened from More it mounts
 * only once the menu has closed (S348); opened from the header's Adopt button
 * it opens at once, under that button while it's on screen. It closes back
 * to whichever control opened it (S354), except after a confirmed Adopt,
 * which leaves focus with the canvas, and after Ask Aiden to adopt, which
 * leaves it in the composer.
 */
export function AppMoreMenu({
  frame,
  onAddView,
  onDuplicate,
  onTrash,
  onRemove,
  onCheckConsistency,
  onExplore,
  onToggleReady,
  onReconfirmReady,
  onHandoffPr,
  readyStatus,
  onAdopt,
  adopt,
  direction,
  headerTrigger,
  folded,
}: {
  frame: DesignFrame;
  onAddView(size: AppViewSize): void;
  onDuplicate(): void;
  onTrash(): void;
  onRemove(): void;
  /** 5a (S224): checks this frame against the design system; left out, no item. */
  onCheckConsistency?(): void;
  /**
   * 5c (S244): Explore 3 directions; left out, no item. It adds its chip at
   * once and answers whether focus should go to the composer, which happens
   * once the menu has closed (the open menu hides the rest of the window).
   */
  onExplore?(): boolean;
  /** H7: toggles Ready for Dev on this frame; left out, no item. */
  onToggleReady?(): void;
  /** H7: refreshes Ready for Dev on a stale frame; left out (or not stale), no item. */
  onReconfirmReady?(): void;
  /** H8: adds an "Implement & open PR" handoff chip and answers whether focus should go to the composer. */
  onHandoffPr?(): boolean;
  readyStatus?: ReadyForDevStatus;
  /**
   * 5c (S246): opens Adopt for this direction; left out (or no `direction`),
   * no item. Answers whether a dialog opened or took focus (round 1, m1).
   */
  onAdopt?(opener: AdoptOpener): boolean;
  adopt?: AppMoreAdopt;
  /** 5c (S345): set when this frame is a direction. */
  direction?: AppDirectionInfo | null;
  /** 5c (S343): the header's Adopt button, for the anchor and the focus return when it opened the dialog. */
  headerTrigger?: React.RefObject<HTMLButtonElement | null>;
  folded?: React.ReactNode;
}) {
  const name = frame.title || "frame";
  const locked = frame.locked === true;
  const trigger = React.useRef<HTMLButtonElement | null>(null);
  const cancel = React.useRef<HTMLButtonElement | null>(null);
  // The layer chosen in the menu, opened once the menu has closed (as in the device menu).
  const opening = React.useRef<"custom" | "trash" | "adopt" | null>(null);
  // A confirmed Trash or Adopt hands focus to the canvas (so ⌘Z undoes it at once), not back to More.
  const confirmed = React.useRef(false);
  // 5c (S244): Explore added its chip; the menu's close hands focus to the composer.
  const toComposer = React.useRef(false);
  // 5c (S354): who opened Adopt, kept here because adoptState is already null when the popover's close runs.
  const adoptOpener = React.useRef<AdoptOpener | null>(null);
  const [layer, setLayer] = React.useState<"custom" | "trash" | "adopt" | null>(null);
  const close = () => setLayer(null);
  const open = (next: "custom" | "trash" | "adopt") => {
    opening.current = next;
  };
  const route = frame.route ?? "/";
  const textId = React.useId();
  const titleId = React.useId();
  const adoptState = adopt?.state ?? null;
  const ownAdopt = adoptState !== null && adoptState.frameId === frame.id ? adoptState : null;
  // S348: from More, only once the menu has closed (`layer`); from the header, at once.
  const adoptOpen = ownAdopt !== null && (ownAdopt.opener === "header" || layer === "adopt");
  const latestAdoptState = React.useRef(adoptState);
  latestAdoptState.current = adoptState;

  React.useLayoutEffect(() => {
    // S351: a programmatic close (success, error, a reset, another frame's dialog) never leaves the layer behind.
    if (layer === "adopt" && ownAdopt === null) setLayer(null);
    // A header open clears this frame's other layers, so two never share the popover.
    if (ownAdopt?.opener === "header" && (layer === "custom" || layer === "trash")) setLayer(null);
  }, [layer, ownAdopt]);
  React.useLayoutEffect(() => {
    // Round 5: the opener follows the dialog while it's this frame's, so the close returns to the right control.
    if (ownAdopt) adoptOpener.current = ownAdopt.opener;
  }, [ownAdopt]);
  const focusRequest = ownAdopt?.focus;
  React.useEffect(() => {
    // S336: openAdopt on a set whose Adopt runs only asks its open dialog to take focus.
    if (focusRequest !== undefined && adoptOpen) cancel.current?.focus();
  }, [focusRequest, adoptOpen]);

  const popoverOpen = adoptOpen || layer === "custom" || layer === "trash";
  const kind: "adopt" | "custom" | "trash" | null = adoptOpen
    ? "adopt"
    : layer === "custom" || layer === "trash"
      ? layer
      : null;
  // S348: one virtual anchor, under whichever control opened the layer; More when the header button folded away.
  // Radix reads it in an effect, after this commit has detached a header button that folded away.
  const anchorTo = React.useRef<() => HTMLElement | null>(() => null);
  anchorTo.current = () => {
    const header = headerTrigger?.current ?? null;
    return kind === "adopt" && ownAdopt?.opener === "header" && header?.isConnected
      ? header
      : trigger.current;
  };
  const anchor = React.useMemo(
    () => ({
      get current() {
        return anchorTo.current();
      },
    }),
    [],
  );
  const adoptPlan = ownAdopt && "plan" in ownAdopt ? ownAdopt.plan : null;
  const adoptOriginalRoute = adoptPlan?.original.route || direction?.originalRoute;
  const adoptHeading = adoptTitle(adoptPlan?.n ?? direction?.n, adoptOriginalRoute);
  return (
    <Popover
      open={popoverOpen}
      onOpenChange={(next) => {
        if (next) return;
        if (kind === "adopt") adopt?.closeAdopt();
        close();
      }}
    >
      <PopoverAnchor virtualRef={anchor as React.RefObject<HTMLElement>} />
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            ref={trigger}
            iconOnly
            size="small"
            variant="transparent"
            aria-label={`More actions for ${name}`}
            title="More"
          >
            <Ellipsis aria-hidden />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent
          align="end"
          className="min-w-56"
          onCloseAutoFocus={(event) => {
            if (toComposer.current) {
              toComposer.current = false;
              // Round 1 (m2): with no composer on screen (the chat panel closed), Radix returns focus to More.
              const composer = focusRegionEntry("composer");
              if (composer) {
                event.preventDefault();
                composer.focus();
              }
              return;
            }
            const next = opening.current;
            if (!next) return;
            opening.current = null;
            event.preventDefault();
            setLayer(next);
          }}
        >
          {folded}
          <DropdownMenuSub>
            <DropdownMenuSubTrigger disabled={locked}>Add view at width</DropdownMenuSubTrigger>
            <DropdownMenuSubContent className="min-w-48">
              {APP_DEVICE_NAMES.map((device) => (
                <DropdownMenuItem key={device} onSelect={() => onAddView({ device })}>
                  <span className="flex-1">{APP_DEVICES[device].label}</span>
                  <span className="ml-4 text-secondary tabular-nums">{`${APP_DEVICES[device].width} × ${APP_DEVICES[device].height}`}</span>
                </DropdownMenuItem>
              ))}
              <DropdownMenuSeparator />
              <DropdownMenuItem onSelect={() => open("custom")}>Custom…</DropdownMenuItem>
            </DropdownMenuSubContent>
          </DropdownMenuSub>
          {onCheckConsistency ? (
            <DropdownMenuItem onSelect={onCheckConsistency}>Check consistency</DropdownMenuItem>
          ) : null}
          {onExplore ? (
            <DropdownMenuItem
              onSelect={() => {
                toComposer.current = onExplore();
              }}
            >
              Explore 3 directions
            </DropdownMenuItem>
          ) : null}
          {onToggleReady || onHandoffPr ? <DropdownMenuSeparator /> : null}
          {onToggleReady ? (
            <DropdownMenuCheckboxItem
              disabled={locked}
              checked={readyStatus !== undefined && readyStatus.state !== "none"}
              onCheckedChange={onToggleReady}
            >
              Ready for dev
            </DropdownMenuCheckboxItem>
          ) : null}
          {onReconfirmReady && readyStatus?.state === "stale" ? (
            <DropdownMenuItem disabled={locked} onSelect={onReconfirmReady}>
              Re-confirm ready for dev
            </DropdownMenuItem>
          ) : null}
          {onHandoffPr ? (
            <DropdownMenuItem
              onSelect={() => {
                toComposer.current = onHandoffPr();
              }}
            >
              Implement &amp; open PR
            </DropdownMenuItem>
          ) : null}
          {onAdopt && direction ? (
            <DropdownMenuItem
              // Round 1 (m4): still reachable by the arrow keys, so a keyboard or screen reader learns why it's off.
              aria-disabled={direction.locked || undefined}
              className="flex-col items-start gap-0 aria-disabled:opacity-45"
              onSelect={(event) => {
                if (direction.locked) {
                  // The menu stays open; the toast's live region is left out of the modal menu's hiding.
                  event.preventDefault();
                  toastAdoptLocked(frame.id);
                  return;
                }
                // The ticket is taken now, in openAdopt; the popover mounts once the menu has closed.
                // When nothing opened (m1), the menu returns focus to More as usual.
                if (!onAdopt("menu")) return;
                adoptOpener.current = "menu";
                open("adopt");
              }}
            >
              <span>{`Adopt v${direction.n}…`}</span>
              {direction.locked ? (
                <>
                  {" "}
                  <span className="text-small text-tertiary">{ADOPT_LOCKED_REASON}</span>
                </>
              ) : null}
            </DropdownMenuItem>
          ) : null}
          <DropdownMenuItem
            disabled={locked}
            aria-keyshortcuts={ariaKeyShortcut("Command+D")}
            onSelect={onDuplicate}
          >
            <span className="flex-1">Duplicate page as variant</span>
            <span aria-hidden className="text-tertiary">
              {prettyAccelerator("Command+D")}
            </span>
          </DropdownMenuItem>
          <DropdownMenuItem disabled={locked} color="status-red" onSelect={() => open("trash")}>
            Move page file to Trash…
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem disabled={locked} aria-keyshortcuts="Backspace" onSelect={onRemove}>
            <span className="flex-1">Remove from canvas</span>
            <span aria-hidden className="text-tertiary">
              {prettyAccelerator("Backspace")}
            </span>
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <PopoverContent
        role={kind === "trash" || kind === "adopt" ? "alertdialog" : "dialog"}
        // Round 1 (m3): Adopt is named by its visible title.
        aria-label={
          kind === "adopt"
            ? undefined
            : kind === "trash"
              ? "Move page file to Trash"
              : "Add view at width"
        }
        aria-labelledby={kind === "adopt" ? titleId : undefined}
        aria-describedby={kind === "trash" || kind === "adopt" ? textId : undefined}
        align="end"
        className={kind === "adopt" ? "w-80 p-3" : kind === "trash" ? "w-72 p-3" : "w-auto p-3"}
        onOpenAutoFocus={(event) => {
          if (kind !== "trash" && kind !== "adopt") return;
          event.preventDefault();
          cancel.current?.focus();
        }}
        onInteractOutside={(event) => {
          // Round 1 (n6): the header's Adopt button, pressed while its own dialog is open, keeps it open; its click only focuses it.
          const header = headerTrigger?.current;
          if (
            kind === "adopt" &&
            header &&
            event.target instanceof Node &&
            header.contains(event.target)
          )
            event.preventDefault();
        }}
        onCloseAutoFocus={(event) => {
          // Round 5: read and reset both signals first, so a later open never reuses a dirty one.
          const wasConfirmed = confirmed.current;
          const opener = adoptOpener.current;
          confirmed.current = false;
          adoptOpener.current = null;
          // Ask Aiden to adopt put focus in the composer: leave it there (S354).
          const moved = focusMovedAway(event);
          event.preventDefault();
          if (moved || wasConfirmed) return;
          // Another frame's Adopt dialog is taking focus.
          if (latestAdoptState.current !== null) return;
          returnFocus([
            opener === "header" ? (headerTrigger?.current ?? null) : null,
            trigger.current,
          ]);
        }}
      >
        {kind === "adopt" && ownAdopt ? (
          <AdoptDialogBody
            state={ownAdopt}
            title={adoptHeading}
            titleId={titleId}
            originalRoute={adoptOriginalRoute}
            textId={textId}
            cancel={cancel}
            onCancel={() => adopt?.closeAdopt()}
            onAsk={() => adopt?.askAidenToAdopt()}
            onConfirm={() => {
              adopt?.confirmAdopt(() => {
                confirmed.current = true;
              });
              // The confirm button turns into a disabled "Adopting…": focus stays on a live control.
              cancel.current?.focus();
            }}
          />
        ) : kind === "custom" ? (
          <AppViewportFields
            initial={frame.viewport ?? APP_DEFAULT_VIEWPORT}
            submitLabel="Add view"
            onCancel={close}
            onSubmit={(size) => {
              close();
              onAddView(size);
            }}
          />
        ) : kind === "trash" ? (
          <div className="flex flex-col gap-3">
            <p id={textId} className="text-regular text-primary">
              {`The file that serves ${route} goes to the Trash, and its frames leave the canvas. You can undo this.`}
            </p>
            <div className="flex justify-end gap-2">
              <Button ref={cancel} type="button" size="small" variant="muted" onClick={close}>
                Cancel
              </Button>
              <Button
                type="button"
                size="small"
                variant="destructive"
                onClick={() => {
                  confirmed.current = true;
                  close();
                  onTrash();
                }}
              >
                Move to Trash
              </Button>
            </div>
          </div>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}
