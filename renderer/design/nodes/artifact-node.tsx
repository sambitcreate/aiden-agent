// An HTML artifact from the chat, drawn with the chat's own artifact preview.
// Aiden places these while design mode is on; drawing a visual again under
// the same title swaps the frame's media, so the frame shows the new one.

import type { NodeProps } from "@xyflow/react";
import * as React from "react";
import { CanvasNodeChrome } from "../../canvas";
import { FrameActions } from "./frame-actions";
import { LayoutGuide } from "./layout-guide";
import { FrameTitle } from "./frame-title";
import { HtmlArtifactIframe } from "../../components/html-artifact-frame";
import { readDesignArtifactTheme } from "../artifact-theme";
import { chatsApi } from "../../lib/ipc";
import { cn } from "../../lib/ui-utils";
import type { DesignNode } from "../canvas-adapter-core";
import { useFrameSnapshot } from "../frame-snapshots";
import {
  useDesignNodeActions,
  useDesignNodeEntered,
  useDesignNodeLive,
  useDesignNodeVisible,
} from "./design-node-context";
import { DesignNodeResizer, FrameSkeleton, MissingFrame, useRetiringFrame } from "./frame-parts";

/** A snapshot belongs to one visual: a frame's new media is a new snapshot version. */
function mediaVersion(mediaId: string | undefined): number {
  let hash = 0;
  for (const char of mediaId ?? "") hash = (hash * 31 + char.charCodeAt(0)) >>> 0;
  return hash;
}

export const ArtifactNode = React.memo(function ArtifactNode({
  id,
  data,
  selected,
}: NodeProps<DesignNode>) {
  const { chatId, enter, remove } = useDesignNodeActions();
  const { frame } = data;
  const live = useDesignNodeLive(id);
  const entered = useDesignNodeEntered(id);
  const canvasVisible = useDesignNodeVisible();
  // Keyed by media, so a swapped visual loads afresh instead of keeping the old one.
  const [loaded, setLoaded] = React.useState<{ mediaId: string; src: string } | null>(null);
  const src = loaded && loaded.mediaId === frame.mediaId ? loaded.src : null;
  // The visual its chat no longer has (that chat was deleted, say), by media and owner.
  const [gone, setGone] = React.useState<string | null>(null);
  const version = mediaVersion(frame.mediaId);
  const contentRef = React.useRef<HTMLDivElement | null>(null);
  const retiring = useRetiringFrame({
    frameId: id,
    version,
    live,
    canvasVisible,
    showing: src !== null,
    content: contentRef,
  });
  const { snapshot } = useFrameSnapshot(id, version);
  const wanted = (live || retiring) && frame.mediaId !== undefined;
  const dark = frame.dark === true;
  const darkRef = React.useRef(dark);
  React.useLayoutEffect(() => {
    darkRef.current = dark;
  }, [dark]);
  // A new reader when the switch changes, so the live visual is themed again in place.
  const readTheme = React.useCallback(() => readDesignArtifactTheme(dark), [dark]);

  // A visual belongs to the chat that made it, which may be another chat of this workspace.
  const ownerChatId = frame.chatId ?? chatId;
  const goneKey = `${ownerChatId}/${frame.mediaId ?? ""}`;
  const missing = gone === goneKey;
  React.useEffect(() => {
    if (!wanted || src !== null || missing || !frame.mediaId) return;
    const mediaId = frame.mediaId;
    const key = `${ownerChatId}/${mediaId}`;
    let cancelled = false;
    void chatsApi
      .htmlArtifactSrcdoc(ownerChatId, mediaId, readDesignArtifactTheme(darkRef.current))
      .then(
        (preview) => {
          if (cancelled) return;
          if (preview) setLoaded({ mediaId, src: preview.src });
          else setGone(key);
        },
        () => {
          if (!cancelled) setGone(key);
        },
      );
    return () => {
      cancelled = true;
    };
  }, [wanted, src, missing, ownerChatId, frame.mediaId]);

  let body: React.ReactNode;
  if (missing) {
    body = (
      <MissingFrame
        label="Visual no longer available"
        path={undefined}
        onRemove={() => remove(id)}
      />
    );
  } else if (wanted && src) {
    body = (
      <div
        className={cn("h-full w-full", entered && "nodrag nowheel")}
        style={{ pointerEvents: entered ? undefined : "none" }}
      >
        <HtmlArtifactIframe src={src} title={frame.title} readTheme={readTheme} />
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
  } else body = <FrameSkeleton title={frame.title} />;

  return (
    <>
      <DesignNodeResizer selected={selected} />
      <div className="h-full w-full" onDoubleClick={() => enter(id)}>
        <CanvasNodeChrome
          title={frame.title}
          titleSlot={<FrameTitle frame={frame} />}
          selected={selected}
          flush
          toolbar={<FrameActions frame={frame} />}
        >
          <div ref={contentRef} className="relative h-full w-full overflow-hidden rounded-b-button">
            {body}
            {frame.guide ? <LayoutGuide guide={frame.guide} scale={1} /> : null}
          </div>
        </CanvasNodeChrome>
      </div>
    </>
  );
});
