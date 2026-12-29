import { boundedUnicodePrefix } from "../../renderer/shared/unicode-prefix.js";
import { createHash } from "node:crypto";
import { normalizeAppearanceConfig, THEME_PRESETS } from "../../renderer/shared/appearance.js";
import {
  APPEARANCE_COLOR_CONTROL_IDS,
  parseAppControlOperation,
  resolveAppControlPolicy,
  newChatModelValue,
  REMOTE_APP_CONTROL_IDS,
  type AppControlId,
  type AppControlOperation,
  type AppControlPolicy,
  type AppControlReceipt,
  type AppControlSnapshot,
  type AppControlTopic,
  type AppControlValue,
} from "../../renderer/shared/app-controls.js";
import type { AppSettings } from "./types.js";
import { isModelHidden } from "../../renderer/shared/model-visibility.js";
import { isNonChatModel } from "../../renderer/shared/model-eligibility.js";
import { settingsPathLabel } from "../../renderer/shared/settings-section.js";

export interface AppControlContext {
  actor: string;
  workspaceId?: string;
  target: string;
  isCurrent(): boolean;
  /** Supplied by the interactive adapter, never by model parameters. */
  humanGesture: boolean;
  allowedControls?: ReadonlySet<AppControlId>;
  remote?: boolean;
  authorize?(): Promise<void>;
}
export interface AppControlState {
  settings: AppSettings;
  workspace?: { id: string; name: string; memoryEnabled?: boolean };
  /** False on platforms without a customizable Dock icon (Linux/Windows). Defaults true. */
  dockIconSupported?: boolean;
  /**
   * Models a new chat may use, as `provider::model` with a display label. Set
   * only by hosts that own a new-chat model (the desktop); the row is hidden
   * otherwise. `options` is what a card offers; `selectable` is every value
   * the agent may choose.
   */
  newChatModels?: { options: { value: string; label: string }[]; selectable: ReadonlySet<string> };
}
export interface StoredAppOperation {
  createdAt: number;
  key: string;
  operation: AppControlOperation;
  receipt: AppControlReceipt;
}
export interface AppControlReadHint {
  topic?: AppControlTopic;
  control?: AppControlId;
}
export interface AppControlDependencies {
  read(workspaceId?: string, hint?: AppControlReadHint): Promise<AppControlState>;
  /** Must check the control revision and owner inside its durable transaction. */
  commit(
    operation: AppControlOperation,
    context: AppControlContext,
  ): Promise<void | { effective: AppControlReceipt["effective"]; warning?: string }>;
  loadOperations(): Promise<StoredAppOperation[]>;
  saveOperations(operations: StoredAppOperation[]): Promise<void>;
  onChanged(): void;
  /**
   * Refuses a change that can't take effect cleanly right now, before any
   * intent is stored, so a retry with a fresh operation is not blocked.
   */
  admit?(operation: AppControlOperation): Promise<void> | void;
}
/**
 * The models a new chat may use: every visible chat model of a provider that
 * is ready to answer (has models and a key when it needs one). Embedding,
 * reranking and other non-chat models are left out, as in the model picker.
 * A card offers pinned and recent models first, then the rest, at most 20.
 */
export function newChatModelChoices(
  providers: readonly {
    id: string;
    label: string;
    models: string[];
    hasKey: boolean;
    needsKey: boolean;
    modelMetadata?: Record<string, { type?: unknown } | undefined>;
  }[],
  settings: Pick<AppSettings, "hiddenModelsByProvider" | "pinnedModels" | "recentModels">,
): NonNullable<AppControlState["newChatModels"]> {
  const labels = new Map<string, string>();
  for (const provider of providers) {
    if (provider.models.length === 0 || (provider.needsKey && !provider.hasKey)) continue;
    for (const model of provider.models) {
      if (isModelHidden(settings.hiddenModelsByProvider, provider.id, model)) continue;
      if (isNonChatModel({ model, metadataType: provider.modelMetadata?.[model]?.type })) continue;
      labels.set(newChatModelValue(provider.id, model), `${provider.label} · ${model}`);
    }
  }
  const ordered = [
    ...new Set([
      ...(settings.pinnedModels ?? []),
      ...(settings.recentModels ?? []),
      ...labels.keys(),
    ]),
  ];
  return {
    options: ordered
      .filter((value) => labels.has(value))
      .slice(0, 20)
      .map((value) => ({ value, label: labels.get(value)! })),
    selectable: new Set(labels.keys()),
  };
}
export function appControlPolicy(settings: AppSettings): AppControlPolicy {
  return resolveAppControlPolicy(settings);
}
function appControlValueWithAppearance(
  state: AppControlState,
  control: AppControlId,
  appearance?: ReturnType<typeof normalizeAppearanceConfig>,
): AppControlValue {
  if (!control.startsWith("appearance.")) {
    switch (control) {
      case "memory.enabled":
        return state.settings.memoryEnabled !== false;
      case "memory.workspace":
        return state.workspace?.memoryEnabled !== false;
      case "webSearch.enabled":
        return state.settings.webSearch?.enabled === true;
      case "skills.enabled":
        return state.settings.skillsEnabled !== false;
      case "models.newChat":
        return state.settings.lastProviderId && state.settings.lastModel
          ? newChatModelValue(state.settings.lastProviderId, state.settings.lastModel)
          : "";
    }
  }
  const app = appearance ?? normalizeAppearanceConfig(state.settings.appearance);
  switch (control) {
    case "appearance.mode":
      return app.mode;
    case "appearance.chatWidth":
      return app.chatWidth;
    case "appearance.reduceMotion":
      return app.reduceMotion;
    case "appearance.theme":
      return appearanceThemeValue(app);
    case "appearance.uiFontSize":
      return String(app.uiFontSize);
    case "appearance.codeFontSize":
      return String(app.codeFontSize);
    case "appearance.light.accent":
      return app.light.accent.toLowerCase();
    case "appearance.light.background":
      return app.light.background.toLowerCase();
    case "appearance.light.foreground":
      return app.light.foreground.toLowerCase();
    case "appearance.dark.accent":
      return app.dark.accent.toLowerCase();
    case "appearance.dark.background":
      return app.dark.background.toLowerCase();
    case "appearance.dark.foreground":
      return app.dark.foreground.toLowerCase();
    case "appearance.light.uiFont":
      return app.light.uiFont;
    case "appearance.dark.uiFont":
      return app.dark.uiFont;
    case "appearance.light.codeFont":
      return app.light.codeFont;
    case "appearance.dark.codeFont":
      return app.dark.codeFont;
    case "appearance.light.contrast":
      return String(app.light.contrast);
    case "appearance.dark.contrast":
      return String(app.dark.contrast);
    case "appearance.light.translucentSidebar":
      return app.light.translucentSidebar;
    case "appearance.dark.translucentSidebar":
      return app.dark.translucentSidebar;
    case "appearance.dockIcon":
      return app.dockIcon;
    case "appearance.diffMarkers":
      return app.diffMarkers;
    case "appearance.inlineVisuals":
      return app.inlineVisuals;
    case "appearance.workDetails":
      return app.workDetails;
    case "appearance.workDetailsCollapseTiming":
      return app.workDetailsCollapseTiming;
    case "appearance.workspacePathFormat":
      return app.workspacePathFormat;
    case "appearance.busySendBehavior":
      return app.busySendBehavior;
    case "appearance.pointerCursors":
      return app.pointerCursors;
    case "appearance.fontSmoothing":
      return app.fontSmoothing;
    case "appearance.showWorkspacePaths":
      return app.showWorkspacePaths;
    case "appearance.autoHideComposerContext":
      return app.autoHideComposerContext;
    case "appearance.showComposerContextUsage":
      return app.showComposerContextUsage;
    default:
      return "";
  }
}
export function appControlValue(state: AppControlState, control: AppControlId): AppControlValue {
  return appControlValueWithAppearance(state, control);
}
/** The shared preset when light and dark use the same one; otherwise the theme is custom. */
function appearanceThemeValue(appearance: ReturnType<typeof normalizeAppearanceConfig>): string {
  return appearance.light.preset !== "custom" && appearance.light.preset === appearance.dark.preset
    ? appearance.light.preset
    : "custom";
}
function revisionFor(
  control: AppControlId,
  value: AppControlValue,
  policy: AppControlPolicy,
  workspaceId: string | undefined,
): string {
  return createHash("sha256")
    .update(
      JSON.stringify([
        control,
        value,
        policy,
        control === "memory.workspace" ? workspaceId : "host",
      ]),
    )
    .digest("base64url");
}
export function appControlRevision(state: AppControlState, control: AppControlId): string {
  return revisionFor(
    control,
    appControlValue(state, control),
    appControlPolicy(state.settings),
    state.workspace?.id,
  );
}
const GROUPS: Record<
  AppControlTopic,
  { title: string; controls: [AppControlId, string, string][] }
> = {
  appearance: {
    title: "Appearance",
    controls: [
      ["appearance.mode", "Color mode", "Light, dark, or match the system."],
      [
        "appearance.theme",
        "Color theme",
        "Theme preset for light and dark, or customize colors below.",
      ],
      [
        "appearance.chatWidth",
        "Chat width",
        "Width of conversations in Aiden Agent on your computer.",
      ],
      [
        "appearance.reduceMotion",
        "Reduce motion",
        "Prefer less motion in Aiden Agent on your computer.",
      ],
      ["appearance.uiFontSize", "UI font size", "Base interface font size in pixels (12–18)."],
      ["appearance.codeFontSize", "Code font size", "Monospace code font size in pixels (10–18)."],
      ["appearance.light.accent", "Light accent", "Custom accent hex color for Light mode."],
      [
        "appearance.light.background",
        "Light background",
        "Custom background hex color for Light mode.",
      ],
      ["appearance.light.foreground", "Light foreground", "Custom text hex color for Light mode."],
      ["appearance.dark.accent", "Dark accent", "Custom accent hex color for Dark mode."],
      [
        "appearance.dark.background",
        "Dark background",
        "Custom background hex color for Dark mode.",
      ],
      ["appearance.dark.foreground", "Dark foreground", "Custom text hex color for Dark mode."],
    ],
  },
  "appearance-details": {
    title: "Appearance Details",
    controls: [
      ["appearance.light.uiFont", "Light UI font", "Interface font family in Light mode."],
      ["appearance.dark.uiFont", "Dark UI font", "Interface font family in Dark mode."],
      ["appearance.light.codeFont", "Light code font", "Code font family in Light mode."],
      ["appearance.dark.codeFont", "Dark code font", "Code font family in Dark mode."],
      ["appearance.light.contrast", "Light contrast", "Surface contrast in Light mode (0–100)."],
      ["appearance.dark.contrast", "Dark contrast", "Surface contrast in Dark mode (0–100)."],
      [
        "appearance.light.translucentSidebar",
        "Light translucent sidebar",
        "Use macOS sidebar vibrancy in Light mode.",
      ],
      [
        "appearance.dark.translucentSidebar",
        "Dark translucent sidebar",
        "Use macOS sidebar vibrancy in Dark mode.",
      ],
      ["appearance.dockIcon", "Dock icon", "App icon style in the macOS Dock."],
      ["appearance.diffMarkers", "Diff markers", "Show code diff changes with color or symbols."],
      ["appearance.inlineVisuals", "Inline visuals", "When Aiden draws inline visuals in chat."],
      ["appearance.workDetails", "Work details", "How much tool and thinking detail to display."],
      [
        "appearance.workDetailsCollapseTiming",
        "Collapse work details",
        "When completed work details collapse.",
      ],
      [
        "appearance.workspacePathFormat",
        "Workspace path format",
        "Which part of long workspace paths to keep visible.",
      ],
      [
        "appearance.busySendBehavior",
        "Send while busy",
        "Queue or steer when sending while Aiden is replying.",
      ],
      ["appearance.pointerCursors", "Pointer cursors", "Use hand pointer on interactive controls."],
      ["appearance.fontSmoothing", "Font smoothing", "Use antialiased font smoothing."],
      ["appearance.showWorkspacePaths", "Show workspace paths", "Show folder paths in sidebar."],
      [
        "appearance.autoHideComposerContext",
        "Auto-hide composer context",
        "Hide composer context chips when not active.",
      ],
      [
        "appearance.showComposerContextUsage",
        "Show context usage",
        "Show token context usage in the composer.",
      ],
    ],
  },
  memory: {
    title: "Memory",
    controls: [
      ["memory.enabled", "Memory", "Use saved memory. Turning this off does not delete facts."],
      [
        "memory.workspace",
        "Workspace memory",
        "Memory for this workspace; the global gate also applies.",
      ],
    ],
  },
  "web-search": {
    title: "Web Search",
    controls: [
      [
        "webSearch.enabled",
        "Web Search",
        "Allow configured web searches. This switch makes no network request.",
      ],
    ],
  },
  skills: {
    title: "Skills",
    controls: [
      ["skills.enabled", "Skills", "Allow skill discovery and use, including built-in skills."],
    ],
  },
  models: {
    title: "Models",
    controls: [
      [
        "models.newChat",
        "Model for new chats",
        "Used when you start a chat. Chats with messages keep their own model.",
      ],
    ],
  },
};
const OPTIONS: Partial<Record<AppControlId, { value: string; label: string }[]>> = {
  "appearance.mode": [
    { value: "system", label: "System" },
    { value: "light", label: "Light" },
    { value: "dark", label: "Dark" },
  ],
  "appearance.chatWidth": [
    { value: "narrow", label: "Narrow" },
    { value: "default", label: "Default" },
    { value: "wide", label: "Wide" },
    { value: "full", label: "Full" },
  ],
  "appearance.reduceMotion": [
    { value: "system", label: "System" },
    { value: "on", label: "On" },
    { value: "off", label: "Off" },
  ],
  "appearance.uiFontSize": ["12", "13", "14", "15", "16", "17", "18"].map((v) => ({
    value: v,
    label: `${v}px`,
  })),
  "appearance.codeFontSize": ["10", "11", "12", "13", "14", "15", "16", "17", "18"].map((v) => ({
    value: v,
    label: `${v}px`,
  })),
  "appearance.light.uiFont": [
    { value: "system", label: "System" },
    { value: "rounded", label: "Rounded" },
    { value: "humanist", label: "Humanist" },
  ],
  "appearance.dark.uiFont": [
    { value: "system", label: "System" },
    { value: "rounded", label: "Rounded" },
    { value: "humanist", label: "Humanist" },
  ],
  "appearance.light.codeFont": [
    { value: "sf-mono", label: "SF Mono" },
    { value: "menlo", label: "Menlo" },
    { value: "monaco", label: "Monaco" },
  ],
  "appearance.dark.codeFont": [
    { value: "sf-mono", label: "SF Mono" },
    { value: "menlo", label: "Menlo" },
    { value: "monaco", label: "Monaco" },
  ],
  "appearance.light.contrast": ["0", "25", "45", "60", "75", "100"].map((v) => ({
    value: v,
    label: `${v}%`,
  })),
  "appearance.dark.contrast": ["0", "25", "45", "60", "75", "100"].map((v) => ({
    value: v,
    label: `${v}%`,
  })),
  "appearance.dockIcon": [
    { value: "aiden", label: "Aiden" },
    { value: "monochrome", label: "Monochrome" },
  ],
  "appearance.diffMarkers": [
    { value: "color", label: "Color" },
    { value: "symbols", label: "Symbols" },
  ],
  "appearance.inlineVisuals": [
    { value: "automatic", label: "Automatic" },
    { value: "on_request", label: "On request" },
    { value: "off", label: "Off" },
  ],
  "appearance.workDetails": [
    { value: "compact", label: "Compact" },
    { value: "standard", label: "Standard" },
    { value: "detailed", label: "Detailed" },
    { value: "verbose", label: "Verbose" },
  ],
  "appearance.workDetailsCollapseTiming": [
    { value: "completion", label: "On completion" },
    { value: "next-input", label: "On next message" },
  ],
  "appearance.workspacePathFormat": [
    { value: "middle", label: "Middle" },
    { value: "end", label: "End" },
    { value: "start", label: "Start" },
  ],
  "appearance.busySendBehavior": [
    { value: "queue", label: "Queue" },
    { value: "steer", label: "Steer" },
  ],
};

function optionsWithCurrentValue(
  base: { value: string; label: string }[],
  current: AppControlValue,
): { value: string; label: string }[] {
  const str = String(current);
  return base.some((o) => o.value === str) ? base : [{ value: str, label: `${str}%` }, ...base];
}
function themeOptions(state: AppControlState) {
  const options = THEME_PRESETS.map((preset) => ({ value: preset.id, label: preset.label }));
  // "Custom" is shown as the current value but cannot be chosen from a card.
  return appControlValue(state, "appearance.theme") === "custom"
    ? [...options, { value: "custom", label: "Custom" }]
    : options;
}
function newChatModelOptions(state: AppControlState) {
  const options = state.newChatModels?.options ?? [];
  const current = appControlValue(state, "models.newChat");
  return current && !options.some((option) => option.value === current)
    ? [{ value: String(current), label: String(current).replace("::", " · ") }, ...options]
    : options;
}
export class AppControlsService {
  private tail: Promise<unknown> = Promise.resolve();
  constructor(private readonly deps: AppControlDependencies) {}
  async snapshot(topic: AppControlTopic, context: AppControlContext): Promise<AppControlSnapshot> {
    await context.authorize?.();
    if (!context.isCurrent()) throw new Error("Control target is no longer available.");
    const state = await this.deps.read(context.workspaceId, { topic });
    if (!context.isCurrent()) throw new Error("Control target is no longer available.");
    const policy = appControlPolicy(state.settings);
    const group = GROUPS[topic];
    const appearance =
      topic === "appearance" || topic === "appearance-details"
        ? normalizeAppearanceConfig(state.settings.appearance)
        : undefined;
    return {
      version: 1,
      title: group.title,
      target: context.target,
      policy,
      rows: group.controls
        .filter(
          ([id]) =>
            (id !== "memory.workspace" || state.workspace) &&
            (id !== "models.newChat" || state.newChatModels !== undefined) &&
            (id !== "appearance.dockIcon" || state.dockIconSupported !== false) &&
            (!context.remote || REMOTE_APP_CONTROL_IDS.has(id)),
        )
        .map(([id, label, description]) => {
          const value = appControlValueWithAppearance(state, id, appearance);
          return {
            id,
            label,
            description,
            scope:
              id === "memory.workspace"
                ? `Workspace — ${boundedUnicodePrefix(state.workspace!.name, 220)}`
                : context.target,
            value,
            revision: revisionFor(id, value, policy, state.workspace?.id),
            ...(OPTIONS[id]
              ? {
                  options:
                    id === "appearance.light.contrast" || id === "appearance.dark.contrast"
                      ? optionsWithCurrentValue(OPTIONS[id]!, value)
                      : OPTIONS[id]!,
                }
              : {}),
            ...(APPEARANCE_COLOR_CONTROL_IDS.has(id) ? { kind: "color" as const } : {}),
            ...(id === "appearance.theme" ? { options: themeOptions(state) } : {}),
            ...(id === "models.newChat" ? { options: newChatModelOptions(state) } : {}),
            ...(policy === "disabled" ||
            (context.allowedControls && !context.allowedControls.has(id))
              ? {
                  disabledReason:
                    policy === "disabled"
                      ? "App controls are disabled in Settings."
                      : "This device is not allowed to change this control.",
                }
              : {}),
          };
        }),
    };
  }
  async apply(input: unknown, context: AppControlContext): Promise<AppControlReceipt> {
    const operation = parseAppControlOperation(input);
    const run = this.tail.then(async () => {
      await context.authorize?.();
      if (!context.isCurrent()) throw new Error("Control target is no longer available.");
      const state = await this.deps.read(context.workspaceId, { control: operation.control });
      const policy = appControlPolicy(state.settings);
      if (operation.control === "appearance.dockIcon" && state.dockIconSupported === false)
        throw new Error("Dock icon preference is only available on macOS.");
      if (context.remote && state.settings.remoteAppControlsEnabled !== true)
        throw new Error("Chat controls from paired devices are disabled in Settings.");
      if (
        policy === "disabled" ||
        (context.allowedControls && !context.allowedControls.has(operation.control))
      )
        throw new Error("This control is not authorized.");
      const requiresCapabilityConfirmation =
        !operation.control.startsWith("appearance.") && operation.value === true;
      if (
        !context.humanGesture &&
        (policy === "ask" ||
          requiresCapabilityConfirmation ||
          operation.control === "memory.workspace")
      )
        throw new Error("Show this control for an explicit foreground confirmation.");
      if (operation.control === "memory.workspace" && !state.workspace)
        throw new Error("Select an existing workspace first.");
      if (
        operation.control === "models.newChat" &&
        !state.newChatModels?.selectable.has(String(operation.value))
      )
        throw new Error(
          `That model is not available for new chats. Check ${settingsPathLabel("providers")}.`,
        );
      const key = `${context.actor}:${context.workspaceId ?? "host"}:${operation.operationId}`;
      const operations = (await this.deps.loadOperations()).filter(
        (item) =>
          item.receipt.status === "outcome_unknown" ||
          item.createdAt > Date.now() - 30 * 24 * 60 * 60 * 1000,
      );
      const existing = operations.find((item) => item.key === key);
      if (existing) {
        if (JSON.stringify(existing.operation) !== JSON.stringify(operation))
          throw new Error("Operation ID was already used for another change.");
        return existing.receipt;
      }
      if (operation.expectedRevision !== appControlRevision(state, operation.control))
        throw new Error("Settings changed. Refresh this control before trying again.");
      await this.deps.admit?.(operation);
      if (!context.isCurrent()) throw new Error("Control target is no longer available.");
      if (operations.length >= 500)
        throw new Error(
          "Control operation history is full. Completed operations expire after 30 days.",
        );
      const receipt: AppControlReceipt = {
        status: "outcome_unknown",
        operationId: operation.operationId,
        control: operation.control,
        value: operation.value,
        scope:
          operation.control === "memory.workspace"
            ? `Workspace — ${boundedUnicodePrefix(state.workspace!.name, 220)}`
            : context.target,
        effective:
          operation.control.startsWith("appearance.") || operation.control === "models.newChat"
            ? "now"
            : "next_turn",
      };
      const stored = { key, operation, receipt, createdAt: Date.now() };
      operations.push(stored);
      // Persist intent before entering any effect. A crash or uncertain commit never retries automatically.
      await this.deps.saveOperations(operations);
      if (!context.isCurrent()) return receipt;
      if (appControlValue(state, operation.control) === operation.value)
        receipt.status = "already_set";
      else {
        await context.authorize?.();
        if (!context.isCurrent()) return receipt;
        const application = await this.deps.commit(operation, context);
        if (application) {
          receipt.effective = application.effective;
          receipt.warning = application.warning;
        }
        const observed = await this.deps.read(context.workspaceId, { control: operation.control });
        if (appControlValue(observed, operation.control) !== operation.value)
          throw new Error("Preference could not be verified. Refresh its current value.");
        receipt.status = "applied";
      }
      await this.deps.saveOperations(operations);
      this.deps.onChanged();
      return receipt;
    });
    this.tail = run.catch(() => undefined);
    return run;
  }
}
