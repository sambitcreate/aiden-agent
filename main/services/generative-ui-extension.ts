import { createHash, randomUUID } from "node:crypto";
import { realpathSync, statSync } from "node:fs";
import * as path from "node:path";
import { isPathInside } from "../shared/path-containment.js";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import type {
  ChatHtmlArtifactV1,
  HtmlArtifactLayout,
} from "../../renderer/shared/chat-artifacts.js";
import {
  CHAT_ARTIFACT_VERSION,
  isHtmlArtifactLayout,
} from "../../renderer/shared/chat-artifacts.js";
import {
  HTML_ARTIFACT_MIME_TYPE,
  MAX_HTML_ARTIFACT_BYTES,
  MAX_HTML_ARTIFACT_BYTES_PER_CHAT,
  MAX_HTML_ARTIFACTS_PER_CHAT,
  MAX_HTML_ARTIFACTS_PER_RESPONSE,
  MAX_HTML_ARTIFACT_TITLE_CHARS,
} from "../../renderer/shared/generative-ui.js";
import type { PiAgentRuntimeExtension } from "./pi-agent-runtime-harness.js";
import type {
  GenerativeUiArtifactRecoveryChat,
  GenerativeUiArtifactStore,
} from "./generative-ui-artifact-store.js";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandLoadNotes, declareOnDemandSummary } from "./on-demand-tools.js";
import {
  htmlArtifactByteLength,
  requireGenerativeUiTitle,
  validateGenerativeUiHtml,
} from "./generative-ui-html.js";
import {
  createSubagentFileMutatorClient,
  SubagentFileMutatorError,
} from "./subagents/subagent-file-mutator-io.js";
import {
  GENERATIVE_UI_GUIDE_MODULES,
  generativeUiGuide,
  isGenerativeUiGuideModule,
  visualizeGuideLoadNotes,
  type GenerativeUiGuideModule,
} from "./generative-ui-guide.js";
import type { InlineVisualsMode } from "../../renderer/shared/appearance.js";
import { createRenderUiTool, type RenderUiToolOptions } from "./aiden-ui-tool.js";
import {
  checkGenerativeUiScripts,
  describeGenerativeUiScriptCheck,
} from "./generative-ui-script-check.js";
import { displayedAssistantHtmlUsage } from "./generative-ui-usage.js";
import { visualRoutingRule } from "./visual-routing.js";
import {
  createDrawnVisuals,
  createPreviewVisualTool,
  type PreviewVisualToolOptions,
} from "./preview-visual-tool.js";

export { displayedAssistantHtmlUsage };

export const GENERATIVE_UI_EXTENSION_ID = "aiden.gui.generative-ui";
export const VISUALIZE_GUIDE_TOOL_NAME = "visualize_guide" as const;
import {
  PREVIEW_VISUAL_TOOL_NAME,
  RENDER_ARTIFACT_TOOL_NAME,
  RENDER_UI_TOOL_NAME,
} from "../../renderer/shared/generative-ui.js";

export const GENERATIVE_UI_TOOL_NAME = RENDER_ARTIFACT_TOOL_NAME;
export { PREVIEW_VISUAL_TOOL_NAME };

const WINDOWS_ABSOLUTE_PATH = /^[a-z]:[\\/]/iu;
const HTML_EXTENSIONS = new Set([".html", ".htm"]);

export interface GenerativeUiExtensionScope {
  usageSource?: string;
  interactionSurface?: string;
  assistantMode: boolean;
  /** Only needed for `path` rendering; inline HTML works in every chat. */
  workspaceRoot?: string;
  permission: string;
  excluded: boolean;
  /** The user's Settings → Appearance choice; automatic when absent. */
  inlineVisuals?: InlineVisualsMode;
}

/**
 * Whether the chat declares the inline-visual tools. "On request" declares
 * them on every turn, so the tool list stays the same across turns; a turn
 * that did not use /visualize refuses the calls instead
 * (`generativeUiUnavailableReason`).
 */
export function shouldEnableGenerativeUiExtension(scope: GenerativeUiExtensionScope): boolean {
  const mode = scope.inlineVisuals ?? "automatic";
  if (mode === "off") return false;
  return (
    scope.usageSource === "chat" &&
    scope.interactionSurface !== "telegram" &&
    !scope.assistantMode &&
    !scope.excluded
  );
}

/** Refused in an On request turn without /visualize; such a turn draws nothing to preview. */
const ON_REQUEST_DRAWING_TOOLS: ReadonlySet<string> = new Set([
  RENDER_ARTIFACT_TOOL_NAME,
  RENDER_UI_TOOL_NAME,
  PREVIEW_VISUAL_TOOL_NAME,
]);

/**
 * Why a drawing tool cannot run in this turn, or undefined when it can. With
 * inline visuals set to On request, only a turn the person started with
 * /visualize may draw.
 */
export function generativeUiUnavailableReason(
  name: string,
  turn: { onRequest: boolean; visualize: boolean },
): string | undefined {
  if (!turn.onRequest || turn.visualize || !ON_REQUEST_DRAWING_TOOLS.has(name)) return undefined;
  return `${name} is not available in this turn: inline visuals are set to On request and this message did not use /visualize. Answer in text; the person can send /visualize to ask for a visual.`;
}

/** The staging store calls a turn makes before it may draw. */
export type GenerativeUiTurnStore = Pick<
  GenerativeUiArtifactStore,
  "availability" | "usageByChat" | "reconcilePersisted"
>;

/**
 * Checks the chat's staged visuals before a turn. A turn that may draw fails
 * when staging is unreadable or a staged visual could not be recovered, so it
 * never draws over a broken store. With inline visuals On request, a turn
 * without /visualize refuses the drawing tools anyway, so it reports the
 * problem instead of failing and the plain reply still runs. A reconcile
 * failure on such a turn comes back as `reconcileError`, the error a drawing
 * turn would have thrown, so the caller can log it.
 */
export async function prepareGenerativeUiTurnStore(
  store: GenerativeUiTurnStore,
  chat: GenerativeUiArtifactRecoveryChat,
  turn: { onRequest: boolean; visualize: boolean },
): Promise<{
  pending: { bytes: number; count: number };
  unavailableReason?: string;
  reconcileError?: unknown;
}> {
  const mayDraw = !turn.onRequest || turn.visualize;
  const availability = store.availability();
  if (!availability.available) {
    const reason = `${availability.reason} Open Aiden's developer log to locate the staging file that needs repair.`;
    if (mayDraw) throw new Error(reason);
    return { pending: { bytes: 0, count: 0 }, unavailableReason: reason };
  }
  let reconcileError: { error: unknown } | undefined;
  if ((await store.usageByChat(chat.id)).count > 0) {
    try {
      await store.reconcilePersisted(chat);
    } catch (error) {
      if (mayDraw) throw error;
      reconcileError = { error };
    }
  }
  const pending = await store.usageByChat(chat.id);
  if (pending.count > 0) {
    const reason =
      "A previous visual artifact could not be recovered. Delete this chat to discard it before continuing.";
    if (mayDraw) throw new Error(reason);
    return {
      pending,
      unavailableReason: reason,
      ...(reconcileError ? { reconcileError: reconcileError.error } : {}),
    };
  }
  return { pending };
}

export interface GenerativeUiExtensionOptions {
  /** Absent in chats without workspace access: only inline `html` renders. */
  workspaceRoot?: string;
  artifactNamespace?: string;
  existingChatHtmlBytes?: number;
  existingChatHtmlCount?: number;
  preferArtifactThisTurn?: boolean;
  /**
   * Inline visuals are set to On request: the drawing tools stay declared, and
   * a turn without /visualize (`preferArtifactThisTurn`) refuses them.
   */
  onRequest?: boolean;
  onArtifact: (
    artifact: ChatHtmlArtifactV1,
    html: string,
    context: { toolCallId: string; layout: HtmlArtifactLayout },
  ) => boolean | void | Promise<boolean | void>;
  beforeArtifact?: () => void | Promise<void>;
  /** Registers render_ui (Aiden's native catalog) when the host can present it. */
  onUiVisual?: RenderUiToolOptions["onUiVisual"];
  existingChatUiCount?: number;
  /** The turn came from a paired device, which shows each visual as a snapshot (a turn note, not system). */
  audience?: "remote";
  /**
   * The design canvas is offered this turn: screens and pages to iterate on go
   * as live app routes or component cards there, so inline visuals stay small in-reply
   * charts and widgets.
   */
  designCanvas?: boolean;
  /**
   * design_mode is offered this turn (design mode is off): whole pages, app
   * screens and several directions go to the canvas, so inline visuals point
   * there instead of drawing them.
   */
  designModeOffered?: boolean;
  /** workspace_artifact is offered this turn: a page to keep goes there (see `visualRoutingRule`). */
  workspaceArtifacts?: boolean;
  /** The image tools are offered this turn: pictures come from them (see `visualRoutingRule`). */
  images?: boolean;
  /**
   * Draws a visual of this reply off screen for preview_visual. Without it the
   * tool is still declared and says previews are unavailable.
   */
  capturePreview?: PreviewVisualToolOptions["capture"];
  /** The model reads images, so preview_visual returns the picture too. */
  supportsImages?: boolean;
}

const ON_REQUEST_VISUALS_NOTE =
  " Inline visuals are set to On request: draw one only in a turn where the person used /visualize. In other turns render_artifact, render_ui and preview_visual are refused, so answer in text.";

/** The same tool, with each run tracked so a preview waits for a draw still running. */
function trackedDrawing(declared: AgentTool, drawn: ReturnType<typeof createDrawnVisuals>) {
  return {
    ...declared,
    execute: (...args: Parameters<AgentTool["execute"]>) => drawn.track(declared.execute(...args)),
  } satisfies AgentTool;
}

/** The same tool, refusing to run when `turn` does not allow it. The host refuses first, in its tool-call check. */
function refusedOffRequest<T extends AgentTool>(
  declared: T,
  turn: { onRequest: boolean; visualize: boolean },
): T {
  const reason = generativeUiUnavailableReason(declared.name, turn);
  if (!reason) return declared;
  return {
    ...declared,
    execute: async () => {
      throw new Error(reason);
    },
  };
}
function resolveWorkspaceHtml(root: string, suppliedPath: string): { relative: string } {
  if (
    suppliedPath.length === 0 ||
    suppliedPath.length > 4096 ||
    suppliedPath.includes("\0") ||
    suppliedPath.includes("\\") ||
    path.isAbsolute(suppliedPath) ||
    WINDOWS_ABSOLUTE_PATH.test(suppliedPath)
  ) {
    throw new Error("render_artifact path must be a relative workspace HTML file.");
  }
  const absolute = path.resolve(root, suppliedPath);
  const relative = path.relative(root, absolute);
  if (!isPathInside(root, absolute, { allowRoot: false })) {
    throw new Error(`Path "${suppliedPath}" is outside the workspace folder.`);
  }
  const extension = path.extname(absolute).toLowerCase();
  if (!HTML_EXTENSIONS.has(extension)) {
    throw new Error(`${suppliedPath} is not an .html or .htm file.`);
  }
  return { relative };
}

function resolveWorkspaceRoot(workspaceRoot: string) {
  const canonicalRoot = realpathSync(path.resolve(workspaceRoot));
  const rootIdentity = statSync(canonicalRoot, { bigint: true });
  if (!rootIdentity.isDirectory()) throw new Error("The workspace root is not a directory.");
  return {
    canonicalRoot,
    identity: Object.freeze({
      canonicalPath: canonicalRoot,
      device: rootIdentity.dev.toString(10),
      inode: rootIdentity.ino.toString(10),
    }),
  };
}

/** Guide modules render_artifact (raw HTML) needs; its load answer carries them. */
const RENDER_ARTIFACT_GUIDE_MODULES = [
  "design",
  "html",
  "charts",
  "interactive",
] as const satisfies readonly GenerativeUiGuideModule[];

/** Guide modules that apply to workspace artifact pages (Aiden UI Markup). */
const ARTIFACT_GUIDE_MODULES = ["catalog"] as const satisfies readonly GenerativeUiGuideModule[];

/**
 * The `visualize_guide` tool. With inline visuals off it is still offered
 * beside `workspace_artifact`, whose pages use the same markup; it then serves
 * only the markup catalog and never mentions chat visual tools.
 */
export function createVisualizeGuideTool(options: { inlineVisuals?: boolean } = {}): AgentTool {
  const inlineVisuals = options.inlineVisuals !== false;
  const modules: readonly GenerativeUiGuideModule[] = inlineVisuals
    ? GENERATIVE_UI_GUIDE_MODULES
    : ARTIFACT_GUIDE_MODULES;
  return declareOnDemandSummary(
    declarePiRuntimeReplay(
      {
        name: VISUALIZE_GUIDE_TOOL_NAME,
        label: "Visualize Guide",
        description: inlineVisuals
          ? "Read Aiden's design guidance for inline visuals before your first render_artifact call in a conversation. Request only the modules you need."
          : 'Read the Aiden UI Markup guide (components, data, state and buttons) before your first workspace_artifact page in a conversation. Request the "catalog" module.',
        parameters: Type.Object({
          modules: Type.Array(Type.Union(modules.map((module) => Type.Literal(module))), {
            minItems: 1,
            maxItems: modules.length,
          }),
        }),
        execute: async (_toolCallId, params): Promise<AgentToolResult<null>> => {
          const requested = (params as { modules?: unknown }).modules;
          if (
            !Array.isArray(requested) ||
            requested.length === 0 ||
            !requested.every(
              (module) => isGenerativeUiGuideModule(module) && modules.includes(module),
            )
          ) {
            throw new Error(
              `visualize_guide modules must be one or more of: ${modules.join(", ")}.`,
            );
          }
          return {
            content: [
              {
                type: "text",
                text: generativeUiGuide(requested as GenerativeUiGuideModule[], { inlineVisuals }),
              },
            ],
            details: null,
          };
        },
      },
      "never",
    ),
    inlineVisuals
      ? "Read how to build inline visuals and artifact pages; call it before your first render_ui or render_artifact in a chat."
      : "Read the markup guide for workspace_artifact pages; call it before your first page in a chat.",
  );
}

/**
 * What this turn adds to the chat-level visual guidance: /visualize, and a
 * paired device that shows each visual as a still image. Both change from one
 * message to the next, so they ride after the prompt (the host's turn note)
 * rather than in system, where they would rewrite the cached prefix. "" when
 * neither applies.
 */
export function generativeUiTurnNote(turn: {
  visualize: boolean;
  designCanvas: boolean;
  designModeOffered?: boolean;
  audience?: "remote";
}): string {
  const notes: string[] = [];
  if (turn.visualize) {
    notes.push(
      turn.designCanvas || turn.designModeOffered
        ? "The user invoked /visualize for this message; prefer render_artifact when a chart or diagram would help."
        : "The user invoked /visualize for this message; prefer render_artifact when a chart, diagram, dashboard, or interactive mockup would help.",
    );
  }
  if (turn.audience === "remote") {
    notes.push(
      "This message was sent from a paired device such as a phone. There the user sees each visual as a still image (a snapshot of the column layout) with its text description, so its controls do nothing until they open the chat on this computer: make the first view carry the answer, keep text legible at phone width, and prefer the column layout.",
    );
  }
  return notes.join(" ");
}

export function createGenerativeUiExtensionRuntime(options: GenerativeUiExtensionOptions): {
  extension: PiAgentRuntimeExtension;
  turnNote: string;
} {
  const workspace = options.workspaceRoot ? resolveWorkspaceRoot(options.workspaceRoot) : undefined;
  const existingChatHtmlBytes = options.existingChatHtmlBytes ?? 0;
  const existingChatHtmlCount = options.existingChatHtmlCount ?? 0;
  if (
    !Number.isSafeInteger(existingChatHtmlBytes) ||
    existingChatHtmlBytes < 0 ||
    !Number.isSafeInteger(existingChatHtmlCount) ||
    existingChatHtmlCount < 0
  ) {
    throw new Error("Invalid existing chat HTML artifact usage.");
  }
  const artifactNamespace = options.artifactNamespace ?? randomUUID();
  let displayedCount = 0;
  let displayedBytes = 0;
  let serial = Promise.resolve();
  const titlesInGeneration = new Map<
    string,
    { mediaId: string; size: number; toolCallId: string }
  >();
  /** What this reply has drawn, for preview_visual. */
  const drawn = createDrawnVisuals();
  const designCanvas = options.designCanvas === true;
  const designModeOffered = !designCanvas && options.designModeOffered === true;
  const routing = visualRoutingRule({
    inline: true,
    // Keep the routing rule a pure function of the chat's declared tools (never
    // `options.audience`), so a paired-device turn shares the desktop's cached
    // system prompt; workspace_artifact calls on a remote turn are refused by
    // chatTurnToolRefusal.
    workspaceArtifact: options.workspaceArtifacts === true,
    designCanvas: designCanvas ? "on" : designModeOffered ? "offered" : "off",
    images: options.images === true,
  });

  const tool: AgentTool = declareOnDemandSummary(
    declarePiRuntimeReplay(
      {
        name: GENERATIVE_UI_TOOL_NAME,
        label: "Render Artifact",
        description:
          "Render an interactive HTML/CSS/JS visualization inline in the current Aiden chat, inside the reply at the point you call it. " +
          (designCanvas
            ? "Use this only for small charts, diagrams, or widgets that support the reply; pages, screens, and UI mockups go on the design canvas as live app routes or component cards instead. "
            : designModeOffered
              ? "Use this for charts, diagrams, dashboards, interactive explainers, or a small UI sketch instead of huge Markdown tables; for whole pages, app screens or several design directions, ask to open design mode with design_mode instead. "
              : "Use this for charts, diagrams, dashboards, interactive explainers, or UI mockups instead of huge Markdown tables. ") +
          "Provide either `html` (preferred) or a workspace-relative `.html` path. Vanilla HTML/CSS/JS only. Chart.js (`Chart`), Plotly (`Plotly`), and KaTeX (`katex`) are injected by Aiden—do not load CDN scripts or call network APIs. Do not use this for ordinary prose or raster images (use display_image).",
        parameters: Type.Object({
          title: Type.String({
            description: "Short visible title for the artifact frame.",
            minLength: 1,
            maxLength: MAX_HTML_ARTIFACT_TITLE_CHARS,
          }),
          layout: Type.Optional(
            Type.Union([Type.Literal("column"), Type.Literal("wide")], {
              description:
                "Set before html. column (default): the reading column, about 690px wide, for charts, cards, diagrams, and small tools. wide: spans the whole chat pane (up to about 1280px) and follows the window size, " +
                (designCanvas
                  ? "for multi-panel charts and wide tables."
                  : designModeOffered
                    ? "for dashboards, multi-panel layouts, and wide tables."
                    : "for dashboards, UI mockups, multi-panel layouts, and wide tables."),
            }),
          ),
          html: Type.Optional(
            Type.String({
              description: "Complete HTML document or fragment. Mutually exclusive with path.",
              minLength: 1,
              maxLength: MAX_HTML_ARTIFACT_BYTES,
            }),
          ),
          path: Type.Optional(
            Type.String({
              description:
                "Workspace-relative .html file to copy into Aiden-owned storage. Needs workspace access; otherwise pass html.",
              minLength: 1,
              maxLength: 4096,
            }),
          ),
        }),
        execute: async (toolCallId, params, signal): Promise<AgentToolResult<null>> => {
          const previous = serial;
          let release!: () => void;
          serial = new Promise<void>((resolve) => {
            release = resolve;
          });
          await previous;
          try {
            if (signal?.aborted) throw new Error("Artifact rendering was cancelled.");
            const input = params as {
              title?: unknown;
              html?: unknown;
              path?: unknown;
              layout?: unknown;
            };
            const title = requireGenerativeUiTitle(input.title);
            if (input.layout !== undefined && !isHtmlArtifactLayout(input.layout)) {
              throw new Error('render_artifact layout must be "column" or "wide".');
            }
            const layout: HtmlArtifactLayout = input.layout ?? "column";
            const hasHtml = typeof input.html === "string" && input.html.length > 0;
            const hasPath = typeof input.path === "string" && input.path.length > 0;
            if (hasHtml === hasPath) {
              throw new Error("render_artifact requires exactly one of html or path.");
            }
            let html: string;
            let sourceLabel = "inline HTML";
            if (hasPath) {
              if (!workspace) {
                throw new Error(
                  "render_artifact path requires workspace access; pass html instead.",
                );
              }
              const resolved = resolveWorkspaceHtml(workspace.canonicalRoot, input.path as string);
              const relative = resolved.relative.split(path.sep).join("/");
              const reader = createSubagentFileMutatorClient({
                workspaceRoot: workspace.identity,
              });
              try {
                html = await reader.readHtml(randomUUID(), relative, signal);
              } catch (error) {
                if (error instanceof SubagentFileMutatorError && error.failure === "cancelled") {
                  throw new Error("Artifact rendering was cancelled.");
                }
                throw new Error(`Path "${resolved.relative}" could not be read safely.`);
              } finally {
                await reader.close();
              }
              sourceLabel = resolved.relative;
            } else {
              html = input.html as string;
            }
            validateGenerativeUiHtml(html);
            const scriptCheck = describeGenerativeUiScriptCheck(
              checkGenerativeUiScripts(html),
              "call render_artifact again with the same title to replace it",
            );
            const size = htmlArtifactByteLength(html);
            const replacing = titlesInGeneration.get(title);
            const nextBytes = displayedBytes - (replacing?.size ?? 0) + size;
            if (!replacing) {
              if (displayedCount >= MAX_HTML_ARTIFACTS_PER_RESPONSE) {
                throw new Error(
                  `Up to ${MAX_HTML_ARTIFACTS_PER_RESPONSE} HTML artifacts can be rendered in one response.`,
                );
              }
              if (existingChatHtmlCount + displayedCount >= MAX_HTML_ARTIFACTS_PER_CHAT) {
                throw new Error(
                  `This chat has reached its ${MAX_HTML_ARTIFACTS_PER_CHAT}-artifact limit.`,
                );
              }
            }
            if (
              nextBytes > MAX_HTML_ARTIFACTS_PER_RESPONSE * MAX_HTML_ARTIFACT_BYTES ||
              existingChatHtmlBytes + nextBytes > MAX_HTML_ARTIFACT_BYTES_PER_CHAT
            ) {
              throw new Error("HTML artifacts reached this response or chat's storage limit.");
            }
            await options.beforeArtifact?.();
            if (signal?.aborted) throw new Error("Artifact rendering was cancelled.");
            const mediaId =
              replacing?.mediaId ??
              createHash("sha256")
                .update(artifactNamespace)
                .update("\0")
                .update(toolCallId)
                .digest("hex");
            const id = createHash("sha256").update(html).digest("hex");
            const artifact: ChatHtmlArtifactV1 = {
              version: CHAT_ARTIFACT_VERSION,
              kind: "html",
              id,
              title,
              mimeType: HTML_ARTIFACT_MIME_TYPE,
              size,
              mediaId,
            };
            // A same-title replace stays where the visual first appeared.
            const placementCallId = replacing?.toolCallId ?? toolCallId;
            const presented =
              (await options.onArtifact(artifact, html, {
                toolCallId: placementCallId,
                layout,
              })) !== false;
            if (presented && !replacing) {
              displayedCount += 1;
              displayedBytes = nextBytes;
              titlesInGeneration.set(title, { mediaId, size, toolCallId });
            } else if (presented && replacing) {
              displayedBytes = nextBytes;
              titlesInGeneration.set(title, { ...replacing, size });
            }
            if (presented) drawn.record({ kind: "html", title, visualId: mediaId, layout });
            return {
              content: [
                {
                  type: "text",
                  text: !replacing
                    ? `Rendered artifact "${title}" inline from ${sourceLabel} (${size} bytes).${scriptCheck}`
                    : presented
                      ? `Replaced the artifact "${title}" in place from ${sourceLabel} (${size} bytes); the person now sees this version.${scriptCheck}`
                      : `Aiden could not show this version of the artifact "${title}" from ${sourceLabel} (${size} bytes); the person still sees the version rendered earlier in this reply.`,
                },
              ],
              details: null,
            };
          } finally {
            release();
          }
        },
      },
      "never",
    ),
    options.onUiVisual
      ? "Draw custom HTML/JS inside your reply; use only for what render_ui cannot draw, such as canvas drawing, simulations, 3D or Plotly."
      : "Draw an HTML/JS chart, diagram or widget inside your reply; use when a visual answers better than prose.",
  );

  const guideTool = createVisualizeGuideTool();
  const onUiVisual = options.onUiVisual;
  const previewTool = createPreviewVisualTool({
    drawn,
    ...(options.capturePreview ? { capture: options.capturePreview } : {}),
    supportsImages: options.supportsImages === true,
  });

  return {
    turnNote: generativeUiTurnNote({
      visualize: options.preferArtifactThisTurn === true,
      designCanvas,
      designModeOffered,
      ...(options.audience ? { audience: options.audience } : {}),
    }),
    extension: {
      id: GENERATIVE_UI_EXTENSION_ID,
      systemPrompt:
        (options.onUiVisual
          ? "Aiden can draw inline visuals in this chat. Prefer render_ui, which composes Aiden's own native components (charts, stats, tables, comparisons, checklists, steps, simple filters and tabs); use render_artifact (sandboxed HTML) only for custom drawing or scripting. "
          : "Aiden can draw inline visuals in this chat with render_artifact. ") +
        'Use one when a comparison, trend, structure, process, or interactive what-if is clearer as a visual than as prose — not for plain answers or raster images (use display_image), and usually at most one per reply. Each visual appears inside your reply in the Aiden Agent chat, at the point you call the tool, on the chat\'s own background (no frame or border), with its height following its content. It defaults to the reading column (about 690px wide); pass layout "wide" (before the markup or html) when it needs room, such as ' +
        (designCanvas
          ? "a multi-panel chart or wide table"
          : designModeOffered
            ? "a dashboard, multi-panel layout, or wide table"
            : "a dashboard, UI mockup, multi-panel layout, or wide table") +
        ", and it will span the chat pane and follow the window size. Either way its width changes with the window, so build it fluid. Before your first visual in a conversation, call visualize_guide with the modules you need (catalog for render_ui; design, html, charts, interactive for render_artifact). Keep the reply complete without the visual: state the key takeaway in a sentence. After drawing a complex visual you may check it once with preview_visual (its picture and measured height); fix what it shows with one redraw, and do not loop. Never load remote scripts or call network APIs from a visual, and do not claim inline visuals are unavailable while these tools are present." +
        (routing ? ` ${routing}` : "") +
        (designCanvas
          ? " Keep inline visuals to small charts, diagrams or widgets that support your reply."
          : "") +
        (options.onRequest ? ON_REQUEST_VISUALS_NOTE : ""),
      tools: (onUiVisual
        ? [
            trackedDrawing(
              declareOnDemandLoadNotes(
                tool,
                visualizeGuideLoadNotes(RENDER_ARTIFACT_GUIDE_MODULES),
              ),
              drawn,
            ),
            trackedDrawing(
              declareOnDemandLoadNotes(
                createRenderUiTool({
                  namespace: `${artifactNamespace}:ui`,
                  existingChatUiCount: options.existingChatUiCount ?? 0,
                  onUiVisual: async (visual, context) => {
                    const presented = (await onUiVisual(visual, context)) !== false;
                    if (presented) {
                      drawn.record({
                        kind: "ui",
                        title: visual.title,
                        visualId: visual.id,
                        layout: visual.layout === "wide" ? "wide" : "column",
                        visual,
                      });
                    }
                    return presented;
                  },
                }),
                visualizeGuideLoadNotes(["catalog"]),
              ),
              drawn,
            ),
            previewTool,
            guideTool,
          ]
        : [
            trackedDrawing(
              declareOnDemandLoadNotes(
                tool,
                visualizeGuideLoadNotes(RENDER_ARTIFACT_GUIDE_MODULES),
              ),
              drawn,
            ),
            previewTool,
            guideTool,
          ]
      ).map((declared) =>
        refusedOffRequest(declared, {
          onRequest: options.onRequest === true,
          visualize: options.preferArtifactThisTurn === true,
        }),
      ),
    },
  };
}

export function createGenerativeUiExtension(
  options: GenerativeUiExtensionOptions,
): PiAgentRuntimeExtension {
  return createGenerativeUiExtensionRuntime(options).extension;
}
