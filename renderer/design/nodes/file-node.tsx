// A workspace HTML page on the design canvas. Live, it runs in a sandboxed
// iframe (scripts, never same-origin) laid out at its design width and scaled
// to the frame's box. Not live, it shows its last snapshot. The page takes
// pointer and wheel input only once the person enters the frame.

import type { NodeProps } from "@xyflow/react";
import * as React from "react";
import { CanvasNodeChrome } from "../../canvas";
import { FrameActions } from "./frame-actions";
import { FrameTitle } from "./frame-title";
import { LayoutGuide } from "./layout-guide";
import { ReadyForDevBadge } from "./ready-for-dev-badge";
import { cn } from "../../lib/ui-utils";
import {
  parseDesignBridgeMessage,
  postToDesignPage,
  type DesignBridgeCommand,
  type DesignBridgeMessage,
} from "../../shared/design-canvas/bridge-messages";
import { PageTextBar } from "./page-text-bar";
import {
  designTweakState,
  withDesignTweakQuery,
  type DesignTweakState,
} from "../../shared/design-canvas/tweaks";
import type { DesignFrame } from "../../shared/design-canvas/schema";
import { designUrl } from "../../shared/design-canvas/url";
import type { DesignNode } from "../canvas-adapter-core";
import { useFrameSnapshot } from "../frame-snapshots";
import {
  deliverFrameEvent,
  deliverFrameReply,
  registerFrameProbe,
  type FrameProbe,
} from "../frame-probe";
import { pageGeometry } from "../frame-geometry";
import {
  DESIGN_DEFAULT_WIDTH,
  DESIGN_FRAME_HEADER_PX,
  useDesignNodeActions,
  useDesignNodeEntered,
  useDesignNodeFileLastChangedAt,
  useDesignNodeFrameVersion,
  useDesignNodeGrant,
  useDesignNodeLive,
  useDesignNodePageEditing,
  useDesignNodeUnresolvedCommentCount,
  useDesignNodeVisible,
  withVersion,
} from "./design-node-context";
import { DesignNodeResizer, FrameSkeleton, MissingFrame, useRetiringFrame } from "./frame-parts";

/**
 * After the iframe loads, how long its page has to report in. A missing file
 * is answered as plain text with no bridge script, so it never does.
 */
export const DESIGN_FRAME_READY_TIMEOUT_MS = 2000;

const SANDBOX = "allow-scripts";

export type FileFrameProps = {
  frame: DesignFrame;
  grant: string | null;
  selected?: boolean;
  live: boolean;
  entered: boolean;
  /** Bumped each time the file changes on disk; reloads the page in place. */
  version: number;
  onEnter(): void;
  onMissing(): void;
  onRemove(): void;
  /** The editable title the canvas draws; a plain title without it. */
  titleSlot?: React.ReactNode;
  /** Buttons at the end of the title row. */
  actions?: React.ReactNode;
  /** False while the enclosing design canvas region is hidden. */
  canvasVisible?: boolean;
  /** Editing words inside the entered page; without it, a double-click there edits nothing. */
  onEditMessage?(message: Extract<DesignBridgeMessage, { type: "edit-start" | "edit-end" }>): void;
  /** H7: wall-clock epoch ms when this file last changed on disk. */
  lastSavedAtMs?: number | null;
  /** H7: count of unresolved comments anchored to this frame. */
  openComments?: number;
};

export function FileFrame({
  frame,
  grant,
  selected = false,
  live,
  canvasVisible = true,
  entered,
  version,
  onEnter,
  onMissing,
  onRemove,
  titleSlot,
  actions,
  onEditMessage,
  lastSavedAtMs,
  openComments = 0,
}: FileFrameProps) {
  const designWidth = frame.designWidth ?? DESIGN_DEFAULT_WIDTH;
  const scale = frame.w / designWidth;
  const contentHeight = Math.max(0, frame.h - DESIGN_FRAME_HEADER_PX);
  const address = grant && frame.path ? withVersion(designUrl(grant, frame.path), version) : null;
  // The Dark switch and tweaks ride on the address the page first loads
  // with, so it never draws untweaked; later changes are posted to the page
  // instead, so a change never reloads it.
  const tweaks = designTweakState(frame);
  const tweakKey = JSON.stringify(tweaks);
  const [boot, setBoot] = React.useState(() => ({ address, tweakKey }));
  if (boot.address !== address) setBoot({ address, tweakKey });
  const src =
    address === null
      ? null
      : withDesignTweakQuery(address, JSON.parse(boot.tweakKey) as DesignTweakState);
  const tweaksRef = React.useRef(tweaks);
  const editable = entered && onEditMessage !== undefined;
  const editRef = React.useRef({ editable, onEditMessage });
  React.useLayoutEffect(() => {
    tweaksRef.current = tweaks;
    editRef.current = { editable, onEditMessage };
  });

  const [docHeight, setDocHeight] = React.useState<number | null>(null);
  const [missingVersion, setMissingVersion] = React.useState<number | null>(null);
  const missing = missingVersion === version;
  const iframeRef = React.useRef<HTMLIFrameElement | null>(null);
  const contentRef = React.useRef<HTMLDivElement | null>(null);
  const reportedFor = React.useRef<string | null>(null);
  const missingTimer = React.useRef<ReturnType<typeof setTimeout> | null>(null);
  const onMissingRef = React.useRef(onMissing);
  React.useLayoutEffect(() => {
    onMissingRef.current = onMissing;
  }, [onMissing]);

  const canShow = src !== null && !missing;
  const retiring = useRetiringFrame({
    frameId: frame.id,
    version,
    live,
    canvasVisible,
    showing: canShow,
    content: contentRef,
  });
  const showIframe = canShow && (live || retiring);
  const { snapshot } = useFrameSnapshot(frame.id, version);

  const clearMissingTimer = () => {
    if (missingTimer.current === null) return;
    clearTimeout(missingTimer.current);
    missingTimer.current = null;
  };

  // 4a (S122, S128): which load of the page is on screen; every "ready" is a new one.
  const pageLoads = React.useRef(0);
  const frameId = frame.id;
  const designWidthRef = React.useRef(designWidth);
  designWidthRef.current = designWidth;
  React.useEffect(() => {
    if (!showIframe) return;
    const receive = (event: MessageEvent) => {
      const guest = iframeRef.current?.contentWindow;
      // A detached frame has no window; a sourceless message must never match.
      if (!guest || event.source !== guest) return;
      const message = parseDesignBridgeMessage(event.data);
      if (message && (message.type === "edit-start" || message.type === "edit-end")) {
        editRef.current.onEditMessage?.(message);
        return;
      }
      if (message?.type === "scroll") {
        deliverFrameEvent(frameId, { type: "scroll", x: message.x, y: message.y });
        return;
      }
      if (
        message &&
        (message.type === "inspected" ||
          message.type === "measured" ||
          message.type === "picked" ||
          message.type === "anchors")
      ) {
        deliverFrameReply(
          frameId,
          `${iframeRef.current?.getAttribute("src") ?? ""}#${pageLoads.current}`,
          message,
        );
        return;
      }
      if (!message || (message.type !== "ready" && message.type !== "resize")) return;
      if (message.type === "ready") {
        pageLoads.current += 1;
        deliverFrameEvent(frameId, {
          type: "ready",
          pageKey: `${iframeRef.current?.getAttribute("src") ?? ""}#${pageLoads.current}`,
        });
      }
      reportedFor.current = iframeRef.current?.getAttribute("src") ?? null;
      clearMissingTimer();
      if (message.type === "ready") {
        postToDesignPage(guest, { type: "set-tweaks", ...tweaksRef.current });
        postToDesignPage(guest, { type: "edit-enable", on: editRef.current.editable });
      }
      setDocHeight(Math.round(message.docHeight));
    };
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  }, [showIframe, frameId]);

  // 4a: the canvas's line to this page, while it is on screen.
  React.useLayoutEffect(() => {
    if (!showIframe) return;
    const geometry = () => pageGeometry(iframeRef.current, designWidthRef.current);
    const probe: FrameProbe = {
      frameId,
      kind: "file",
      get pageKey() {
        return `${iframeRef.current?.getAttribute("src") ?? ""}#${pageLoads.current}`;
      },
      post: (command) => {
        // The app bridge's own commands (4b, S184) mean nothing to a design page.
        if (command.type === "expect-update" || command.type === "edit-begin") return;
        postToDesignPage(iframeRef.current?.contentWindow, command as DesignBridgeCommand);
      },
      pagePoint: (clientX, clientY) => geometry()?.pagePoint(clientX, clientY) ?? null,
      screenRect: (page) => geometry()?.screenRect(page, frameId) ?? null,
    };
    return registerFrameProbe(probe);
  }, [showIframe, frameId]);

  React.useEffect(() => {
    if (!showIframe) return;
    postToDesignPage(iframeRef.current?.contentWindow, {
      type: "set-tweaks",
      ...(JSON.parse(tweakKey) as DesignTweakState),
    });
  }, [showIframe, tweakKey]);

  React.useEffect(() => {
    if (!showIframe) return;
    postToDesignPage(iframeRef.current?.contentWindow, { type: "edit-enable", on: editable });
  }, [showIframe, editable]);

  // A new address (a newer version, another grant) has to report in again.
  React.useEffect(() => {
    reportedFor.current = null;
    return clearMissingTimer;
  }, [src]);
  React.useEffect(() => {
    if (!showIframe) clearMissingTimer();
  }, [showIframe]);

  const onLoad = () => {
    if (src === null || reportedFor.current === src) return;
    clearMissingTimer();
    const loadedVersion = version;
    missingTimer.current = setTimeout(() => {
      missingTimer.current = null;
      setMissingVersion(loadedVersion);
      onMissingRef.current();
    }, DESIGN_FRAME_READY_TIMEOUT_MS);
  };

  let body: React.ReactNode;
  if (missing) body = <MissingFrame path={frame.path} onRemove={onRemove} />;
  else if (showIframe) {
    body = (
      <div
        className={cn("h-full w-full overflow-hidden", entered && "nodrag nowheel")}
        style={{ pointerEvents: entered ? undefined : "none" }}
      >
        <iframe
          // Main keeps a design frame on its own host, so another grant gets a new frame.
          key={grant ?? ""}
          ref={iframeRef}
          data-frame-id={frame.id}
          title={frame.title}
          sandbox={SANDBOX}
          src={src}
          referrerPolicy="no-referrer"
          tabIndex={entered ? 0 : -1}
          onLoad={onLoad}
          className="block border-0 bg-background"
          style={{
            width: `${designWidth}px`,
            height: `${scale > 0 ? contentHeight / scale : 0}px`,
            transform: `scale(${scale})`,
            transformOrigin: "0 0",
            // A page that follows prefers-color-scheme follows the Dark switch too.
            colorScheme: frame.dark ? "dark" : "light",
          }}
        />
      </div>
    );
  } else if (snapshot) {
    body = (
      <img
        src={snapshot}
        alt={frame.title}
        draggable={false}
        className="block h-full w-full object-cover object-top"
      />
    );
  } else {
    body = <FrameSkeleton title={frame.title} />;
  }

  return (
    <div className="h-full w-full" onDoubleClick={missing ? undefined : onEnter}>
      <CanvasNodeChrome
        title={frame.title}
        titleSlot={titleSlot}
        selected={selected}
        flush
        status={
          <>
            <ReadyForDevBadge
              frame={frame}
              lastSavedAtMs={lastSavedAtMs}
              openComments={openComments}
            />
            <span>{docHeight === null ? `${designWidth}` : `${designWidth} × ${docHeight}`}</span>
          </>
        }
        toolbar={actions}
      >
        <div ref={contentRef} className="relative h-full w-full overflow-hidden rounded-b-button">
          {body}
          {frame.guide ? <LayoutGuide guide={frame.guide} scale={scale} /> : null}
        </div>
      </CanvasNodeChrome>
    </div>
  );
}

export const FileNode = React.memo(function FileNode({
  id,
  data,
  selected,
}: NodeProps<DesignNode>) {
  const {
    enter,
    markMissing,
    remove,
    onPageEdit,
    pageEditCommand,
    pageEditFinish,
    pageEditComment,
  } = useDesignNodeActions();
  const { frame } = data;
  const grant = useDesignNodeGrant();
  const live = useDesignNodeLive(id);
  const canvasVisible = useDesignNodeVisible();
  const entered = useDesignNodeEntered(id);
  const version = useDesignNodeFrameVersion(frame);
  const lastSavedAtMs = useDesignNodeFileLastChangedAt(frame.path);
  const openComments = useDesignNodeUnresolvedCommentCount(id);
  const pageEditingElement = useDesignNodePageEditing(id);
  return (
    <>
      <DesignNodeResizer selected={selected} />
      <FileFrame
        frame={frame}
        grant={grant}
        selected={selected}
        live={live}
        canvasVisible={canvasVisible}
        entered={entered}
        version={version}
        onEnter={() => enter(id)}
        onMissing={() => markMissing(id, version)}
        onRemove={() => remove(id)}
        titleSlot={<FrameTitle frame={frame} />}
        actions={<FrameActions frame={frame} />}
        onEditMessage={(message) => onPageEdit(id, message)}
        lastSavedAtMs={lastSavedAtMs}
        openComments={openComments}
      />
      {pageEditingElement ? (
        <PageTextBar
          tag={pageEditingElement.tag}
          onCommand={pageEditCommand}
          onDone={() => pageEditFinish(false)}
          onComment={pageEditComment}
        />
      ) : null}
    </>
  );
});
