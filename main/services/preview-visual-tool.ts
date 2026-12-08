import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import type { ChatUiVisualV1 } from "../../renderer/shared/aiden-ui/types.js";
import {
  MAX_INLINE_VISUAL_HEIGHT,
  MIN_INLINE_VISUAL_HEIGHT,
} from "../../renderer/shared/generative-ui-bridge.js";
import {
  MAX_HTML_ARTIFACT_TITLE_CHARS,
  PREVIEW_VISUAL_TOOL_NAME,
} from "../../renderer/shared/generative-ui.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import type { SnapshotVisual, VisualPreviewOutcome } from "./visual-snapshot-core.js";

export { PREVIEW_VISUAL_TOOL_NAME };

/** A version whose previews failed this often (timeout, failure, no window) is not tried again. */
export const MAX_FAILED_PREVIEWS_PER_VERSION = 2;

/** The width a preview is drawn at, as the phone snapshots are. */
const PREVIEW_WIDTH = { column: 720, wide: 1024 } as const;

/** A visual drawn in this reply, as the latest call with its title left it. */
export type DrawnVisual =
  | { kind: "html"; title: string; visualId: string; layout: "column" | "wide" }
  | {
      kind: "ui";
      title: string;
      visualId: string;
      layout: "column" | "wide";
      visual: ChatUiVisualV1;
    };

/**
 * What the reply has drawn so far, by title. A later draw with a title replaces
 * the earlier one (as the chat replaces it in place), and each draw counts as a
 * new version, so a preview is taken once per version.
 */
export function createDrawnVisuals() {
  const byTitle = new Map<string, { drawn: DrawnVisual; version: number }>();
  const inFlight = new Set<Promise<unknown>>();
  let versions = 0;
  return {
    record(drawn: DrawnVisual): void {
      byTitle.delete(drawn.title);
      versions += 1;
      byTitle.set(drawn.title, { drawn, version: versions });
    },
    find(title: string): { drawn: DrawnVisual; version: number } | undefined {
      return byTitle.get(title);
    },
    titles(): string[] {
      return [...byTitle.keys()];
    },
    /** A drawing call running now; a preview waits for it, so it sees what that call draws. */
    track<T>(drawing: Promise<T>): Promise<T> {
      inFlight.add(drawing);
      const done = () => inFlight.delete(drawing);
      drawing.then(done, done);
      return drawing;
    },
    /**
     * Resolves once no drawing call is running. It first lets the current
     * step's other calls start (a parallel batch may list the preview before
     * the draw it checks), then waits for every draw in flight.
     */
    async settled(): Promise<void> {
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
      while (inFlight.size > 0) await Promise.allSettled([...inFlight]);
    },
  };
}

export type DrawnVisuals = ReturnType<typeof createDrawnVisuals>;

export interface PreviewVisualToolOptions {
  drawn: DrawnVisuals;
  /**
   * Draws one visual now, off screen. Absent where there is no capture window
   * (the tool is still declared, so the tool list stays the same).
   */
  capture?: (visual: SnapshotVisual, signal?: AbortSignal) => Promise<VisualPreviewOutcome>;
  /** The model reads images; otherwise only the measurements come back. */
  supportsImages: boolean;
}

function snapshotVisualOf(drawn: DrawnVisual): SnapshotVisual {
  const wide = drawn.layout === "wide" ? { layout: "wide" as const } : {};
  return drawn.kind === "html"
    ? { kind: "html", visualId: drawn.visualId, title: drawn.title, ...wide }
    : { kind: "ui", visualId: drawn.visualId, title: drawn.title, visual: drawn.visual, ...wide };
}

function text(value: string): AgentToolResult<null> {
  return { content: [{ type: "text", text: value }], details: null };
}

function heightNotes(height: number): string[] {
  if (height >= MAX_INLINE_VISUAL_HEIGHT) {
    return [
      `Its content reaches the ${MAX_INLINE_VISUAL_HEIGHT}px limit, so the chat cuts it off there and the person scrolls inside it; make it shorter if the rest matters.`,
    ];
  }
  if (height <= MIN_INLINE_VISUAL_HEIGHT) {
    return [
      `It is only ${MIN_INLINE_VISUAL_HEIGHT}px tall, the least a visual takes; check that it is not empty or collapsed.`,
    ];
  }
  return [];
}

/**
 * `preview_visual`: the model's one look at a visual it drew in this reply.
 * Read-only: it draws the stored visual again off screen, as phones see it,
 * and returns the picture (to a model that reads images), its measured height
 * and any errors its page logged. Nothing is attached to the chat, and nothing
 * is sent anywhere else.
 */
export function createPreviewVisualTool(options: PreviewVisualToolOptions): AgentTool {
  /** Per title, the version last tried: whether it was seen and how many tries failed. */
  const attempts = new Map<string, { version: number; failures: number; looked: boolean }>();
  const inFlight = new Set<string>();
  return declareOnDemandSummary(
    declarePiRuntimeReplay(
      {
        name: PREVIEW_VISUAL_TOOL_NAME,
        label: "Preview Visual",
        description:
          "Look at a visual you drew in this reply with render_ui or render_artifact: returns a picture of it as drawn (light theme, at its layout's width), its measured height and any errors its page logged. Use it once for a complex visual (custom layout, canvas, many parts) to catch clipping, overlap or an empty chart, then fix it with one redraw under the same title. Do not preview the same version twice or loop on small details.",
        parameters: Type.Object({
          title: Type.String({
            description: "The title of the visual, exactly as you drew it in this reply.",
            minLength: 1,
            maxLength: MAX_HTML_ARTIFACT_TITLE_CHARS,
          }),
        }),
        execute: async (_toolCallId, params, signal): Promise<AgentToolResult<null>> => {
          const title = (params as { title?: unknown }).title;
          if (typeof title !== "string" || title.length === 0) {
            throw new Error("preview_visual needs the title of a visual drawn in this reply.");
          }
          // A drawing call still running in this step shows here once it lands.
          await options.drawn.settled();
          if (signal?.aborted) throw new Error("The preview was cancelled.");
          const found = options.drawn.find(title);
          if (!found) {
            const titles = options.drawn.titles();
            throw new Error(
              `No visual titled ${JSON.stringify(title)} was drawn in this reply. preview_visual sees only visuals drawn in this reply, after their render_ui or render_artifact call returned. ${
                titles.length
                  ? `Drawn so far: ${titles.map((item) => JSON.stringify(item)).join(", ")}.`
                  : "None has been drawn yet."
              }`,
            );
          }
          const { drawn, version } = found;
          const name = JSON.stringify(drawn.title);
          const tried = attempts.get(drawn.title);
          const sameVersion = tried?.version === version ? tried : undefined;
          if (sameVersion?.looked) {
            return text(
              `You already previewed this version of ${name}. Redraw it with the same title first if you want to check a change; otherwise continue your reply.`,
            );
          }
          if ((sameVersion?.failures ?? 0) >= MAX_FAILED_PREVIEWS_PER_VERSION) {
            return text(
              `Aiden already tried to preview this version of ${name} ${MAX_FAILED_PREVIEWS_PER_VERSION} times without a picture. The person still sees it; continue your reply without a preview.`,
            );
          }
          const flightKey = `${drawn.title}\0${version}`;
          if (inFlight.has(flightKey)) {
            return text(
              `A preview of ${name} is already running for this version. Wait for its result instead of calling preview_visual twice in parallel.`,
            );
          }
          if (!options.capture) {
            return text(
              `Aiden cannot draw previews in this session. The person still sees ${name}; continue without a preview.`,
            );
          }
          inFlight.add(flightKey);
          let outcome: Awaited<ReturnType<NonNullable<typeof options.capture>>>;
          try {
            outcome = await options.capture(snapshotVisualOf(drawn), signal);
          } finally {
            inFlight.delete(flightKey);
          }
          if (outcome.status === "cancelled") throw new Error("The preview was cancelled.");
          // A look, or a failed try, counts against this version.
          const latest = attempts.get(drawn.title);
          const record =
            latest?.version === version ? latest : { version, failures: 0, looked: false };
          attempts.set(drawn.title, record);
          if (outcome.status !== "captured") {
            record.failures += 1;
            const another =
              record.failures < MAX_FAILED_PREVIEWS_PER_VERSION
                ? "continue without a preview"
                : "continue your reply without a preview; this version will not be previewed again";
            switch (outcome.status) {
              case "unavailable":
                return text(
                  `Aiden cannot draw previews right now. The person still sees ${name}; ${another}.`,
                );
              case "timeout":
                return text(
                  outcome.queued
                    ? `Aiden's capture window stayed busy for ${Math.round(outcome.timeoutMs / 1000)} s, so ${name} was not previewed. The person still sees it; ${another}.`
                    : `Aiden could not capture ${name} within ${Math.round(outcome.timeoutMs / 1000)} s: it did not settle (its height kept changing, or a script kept it busy). The person still sees it. If it animates or grows on load, make it settle; otherwise ${another}.`,
                );
              case "failed":
                return text(
                  `Aiden could not capture ${name}: ${outcome.message} The person still sees it; ${another}.`,
                );
            }
          }
          record.looked = true;
          const { image } = outcome;
          const width = PREVIEW_WIDTH[drawn.layout];
          const lines = [
            `Preview of ${name} (${drawn.kind === "html" ? "render_artifact" : "render_ui"}, ${drawn.layout} layout), drawn ${width}px wide in the light theme${
              image.height ? `: ${image.height}px tall.` : "."
            } In the chat its width follows the window, so it can be somewhat narrower or wider.`,
            ...(image.height ? heightNotes(image.height) : []),
          ];
          if (drawn.kind === "html") {
            const errors = image.errors ?? [];
            lines.push(
              errors.length
                ? `Errors its page logged while drawing:\n${errors.map((error) => `- ${error}`).join("\n")}`
                : "Its page logged no errors while drawing.",
            );
          }
          lines.push(
            options.supportsImages
              ? "The picture follows. If something is clipped, overlapping, empty or unreadable, fix it with one redraw under the same title (it replaces the visual in place); otherwise continue your reply. Do not preview it again unless you redraw it."
              : "This model cannot view images, so only the measurements come back. Fix what they point to with one redraw under the same title, or continue your reply.",
          );
          return {
            content: [
              { type: "text", text: lines.join("\n") },
              ...(options.supportsImages
                ? [
                    {
                      type: "image" as const,
                      data: image.bytes.toString("base64"),
                      mimeType: image.mimeType,
                    },
                  ]
                : []),
            ],
            details: null,
          };
        },
      },
      "never",
    ),
    "Look at a visual you drew in this reply: its picture, height and errors; check a complex one once.",
  );
}
