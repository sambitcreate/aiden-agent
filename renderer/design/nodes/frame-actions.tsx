// The buttons at the end of a page's, artifact's or image's title row: Open
// full window and Download. Download saves a PNG, a PDF or the original file;
// the PDF's paper and layout are set in the same menu and kept on the frame.
// A live app frame (Phase 3a, D16) has a Dark switch and Download (PNG or
// PDF) only: no full window, no paper or layout, no original file. With
// design live on (3c, S92, S93), its device button comes first and More
// last; a narrow frame folds Dark and Download into More. A direction (5c,
// S246) shows a small Adopt button first, which a narrow frame also folds
// into More (where Adopt v<n>… already is).

import { Download, Maximize2, Moon } from "lucide-react";
import * as React from "react";
import {
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuCheckboxItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "../../components/ui";
import { Tooltip } from "../../components/ui-primitives";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { toastAdoptLocked } from "../app-adopt";
import { ADOPT_LOCKED_REASON, AppDeviceMenu, AppMoreMenu } from "../app-frame-menus";
import { useFrameFeedback } from "../app-frame-feedback";
import {
  designExportFormats,
  type DesignExportFormat,
} from "../../shared/design-canvas/frame-export";
import { latestSaveEpochMs, readyForDevStatus } from "../../shared/design-canvas/ready-for-dev";
import type { DesignFrame, DesignPaper, DesignPrintMode } from "../../shared/design-canvas/schema";
import {
  useDesignNodeActions,
  useDesignNodeAdoptState,
  useDesignNodeDirectionInfo,
  useDesignNodeSelector,
} from "./design-node-context";

const FORMAT_LABELS: Readonly<Record<DesignExportFormat, string>> = {
  png: "PNG image",
  pdf: "PDF",
  source: "Original file",
};

export function FrameActions({
  frame,
  compact = false,
}: {
  frame: DesignFrame;
  /** A narrow frame's header (3c). */ compact?: boolean;
}) {
  const {
    update,
    setViewport,
    openFullWindow,
    download,
    addAppView,
    duplicateAppPage,
    trashAppPage,
    remove,
    checkConsistency,
    exploreDirections,
    adoptDirection,
    adoptActions,
    toggleReadyForDev,
    reconfirmReadyForDev,
    handoffToPr,
  } = useDesignNodeActions();
  const { designLive } = useAppCapabilities();
  const feedback = useFrameFeedback(frame.id);
  const formats = designExportFormats(frame);
  const app = frame.kind === "app";
  const appLastSavedAt = useDesignNodeSelector((state) =>
    app ? (state.appLastSavedAt?.(frame.appRoot) ?? null) : null,
  );
  const openComments = useDesignNodeSelector((state) =>
    app ? (state.unresolvedCommentCount?.(frame.id) ?? 0) : 0,
  );
  const readyStatus = app
    ? readyForDevStatus(frame, {
        lastSavedAtMs: latestSaveEpochMs(feedback.lastChangedEpochMs, appLastSavedAt),
        openComments,
      })
    : undefined;
  const pdf = formats.includes("pdf") && !app;
  const dark = frame.colorScheme === "dark";
  const name = frame.title || "frame";
  // Clicks here are the buttons', never a press that drags or selects the frame.
  const stop = (event: React.SyntheticEvent) => event.stopPropagation();
  const live = app && designLive;
  // A narrow live frame's header keeps the device button and More; Dark and Download move into More.
  const fold = live && compact;
  const toggleDark = () =>
    update(frame.id, { colorScheme: dark ? undefined : "dark" }, { record: true });
  // 5c (S246, S345): a direction's Adopt, from the latest document; the header button folds into More when narrow.
  const direction = useDesignNodeDirectionInfo(frame.id, live);
  const activeAdoptDirection = live ? adoptDirection : undefined;
  const adoptState = useDesignNodeAdoptState(Boolean(activeAdoptDirection && adoptActions));
  const headerTrigger = React.useRef<HTMLButtonElement | null>(null);
  const reasonId = React.useId();
  // The name starts with the visible word, so speaking "Adopt" presses it (WCAG 2.5.3).
  const adoptName = direction ? `Adopt v${direction.n} into ${direction.originalRoute}` : "";
  const adoptButton =
    direction && activeAdoptDirection && !compact ? (
      direction.locked ? (
        <>
          {/* Round 1 (m4): aria-disabled keeps the button focusable and hoverable, so its name and the reason stay reachable.
              Round 2 (mi3): a press closes the tooltip, so it says the reason as the menu item does. */}
          <Tooltip content={ADOPT_LOCKED_REASON}>
            <Button
              ref={headerTrigger}
              size="small"
              variant="muted"
              aria-label={adoptName}
              aria-disabled="true"
              aria-describedby={reasonId}
              className="opacity-45"
              onClick={() => toastAdoptLocked(frame.id)}
            >
              Adopt
            </Button>
          </Tooltip>
          <span id={reasonId} className="sr-only">
            {ADOPT_LOCKED_REASON}
          </span>
        </>
      ) : (
        <Button
          ref={headerTrigger}
          size="small"
          variant="muted"
          aria-label={adoptName}
          onClick={() => activeAdoptDirection(frame.id, "header")}
        >
          Adopt
        </Button>
      )
    ) : null;
  return (
    <div className="flex items-center gap-0.5" onDoubleClick={stop} onPointerDown={stop}>
      {adoptButton}
      {live ? (
        <AppDeviceMenu
          frame={frame}
          compact={compact}
          onViewport={(viewport) => setViewport(frame.id, viewport)}
        />
      ) : null}
      {fold ? null : app ? (
        <Button
          iconOnly
          size="small"
          variant="transparent"
          aria-label={`Show ${name} dark`}
          aria-pressed={dark}
          title="Dark"
          onClick={toggleDark}
        >
          <Moon aria-hidden />
        </Button>
      ) : (
        <Button
          iconOnly
          size="small"
          variant="transparent"
          aria-label={`Open ${name} in a full window`}
          title="Open full window"
          onClick={() => openFullWindow(frame.id)}
        >
          <Maximize2 aria-hidden />
        </Button>
      )}
      {formats.length > 0 && !fold ? (
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              iconOnly
              size="small"
              variant="transparent"
              aria-label={`Download ${name}`}
              title="Download"
            >
              <Download aria-hidden />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="min-w-44">
            {formats.map((format) => (
              <DropdownMenuItem key={format} onSelect={() => download(frame.id, format)}>
                {FORMAT_LABELS[format]}
              </DropdownMenuItem>
            ))}
            {pdf ? (
              <>
                <DropdownMenuSeparator />
                <DropdownMenuLabel>PDF paper</DropdownMenuLabel>
                <DropdownMenuRadioGroup
                  value={frame.paper ?? "letter"}
                  onValueChange={(value) =>
                    update(frame.id, { paper: value === "a4" ? "a4" : undefined }, { record: true })
                  }
                >
                  <DropdownMenuRadioItem value={"letter" satisfies DesignPaper}>
                    Letter
                  </DropdownMenuRadioItem>
                  <DropdownMenuRadioItem value={"a4" satisfies DesignPaper}>
                    A4
                  </DropdownMenuRadioItem>
                </DropdownMenuRadioGroup>
                <DropdownMenuLabel>PDF layout</DropdownMenuLabel>
                <DropdownMenuRadioGroup
                  value={frame.printMode ?? "flow"}
                  onValueChange={(value) =>
                    update(
                      frame.id,
                      { printMode: value === "fixed" ? "fixed" : undefined },
                      { record: true },
                    )
                  }
                >
                  <DropdownMenuRadioItem value={"flow" satisfies DesignPrintMode}>
                    Flow to the paper
                  </DropdownMenuRadioItem>
                  <DropdownMenuRadioItem value={"fixed" satisfies DesignPrintMode}>
                    Fixed at design width
                  </DropdownMenuRadioItem>
                </DropdownMenuRadioGroup>
              </>
            ) : null}
          </DropdownMenuContent>
        </DropdownMenu>
      ) : null}
      {live ? (
        <AppMoreMenu
          frame={frame}
          onAddView={(size) => addAppView(frame.id, size)}
          onDuplicate={() => duplicateAppPage(frame.id)}
          onTrash={() => trashAppPage(frame.id)}
          onRemove={() => remove(frame.id)}
          {...(checkConsistency ? { onCheckConsistency: () => checkConsistency(frame.id) } : {})}
          {...(exploreDirections ? { onExplore: () => exploreDirections(frame.id) } : {})}
          {...(toggleReadyForDev ? { onToggleReady: () => toggleReadyForDev(frame.id) } : {})}
          {...(reconfirmReadyForDev
            ? { onReconfirmReady: () => reconfirmReadyForDev(frame.id) }
            : {})}
          {...(handoffToPr ? { onHandoffPr: () => handoffToPr(frame.id) } : {})}
          {...(readyStatus ? { readyStatus } : {})}
          {...(activeAdoptDirection && adoptActions
            ? {
                onAdopt: (opener: "menu" | "header") => activeAdoptDirection(frame.id, opener),
                adopt: { state: adoptState ?? null, ...adoptActions },
              }
            : {})}
          direction={direction}
          headerTrigger={headerTrigger}
          folded={
            fold ? (
              <>
                <DropdownMenuCheckboxItem checked={dark} onCheckedChange={toggleDark}>
                  Dark
                </DropdownMenuCheckboxItem>
                {formats.length > 0 ? (
                  <DropdownMenuSub>
                    <DropdownMenuSubTrigger>Download</DropdownMenuSubTrigger>
                    <DropdownMenuSubContent className="min-w-44">
                      {formats.map((format) => (
                        <DropdownMenuItem key={format} onSelect={() => download(frame.id, format)}>
                          {FORMAT_LABELS[format]}
                        </DropdownMenuItem>
                      ))}
                    </DropdownMenuSubContent>
                  </DropdownMenuSub>
                ) : null}
                <DropdownMenuSeparator />
              </>
            ) : undefined
          }
        />
      ) : null}
    </div>
  );
}
