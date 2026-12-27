// Wave 6.2: On-demand System Proposals tool (`aiden_system_proposals`).
//
// Proposes digest-pinned 1-click cards for:
// - Spending limits (`system.spending`, remoteSupported: true)
// - Global & app keyboard shortcuts (`system.shortcut`, host-only, live OS re-registration)
// - Web Search provider & masked API key config (`system.web_search`, remoteSupported when no custom endpoint)
// - App update status check + downloaded update restart (`system.update_restart`, host-only)

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import {
  parseSpendingLimitsSettings,
  type SpendingLimitsSettings,
} from "../../renderer/shared/spending.js";
import {
  COMMANDS,
  COMMAND_IDS,
  type CommandId,
  type KeybindingMutation,
} from "../../renderer/shared/keybindings.js";
import {
  getWebSearchProviderDefinition,
  isWebSearchProviderId,
  type WebSearchProviderId,
} from "./web-search-provider-registry-core.js";
import {
  inspectUrlForCredentials,
  type AppProposalDetailRow,
  type AppProposalRef,
  type AppProposalSecretField,
  type AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import type { CreateAppProposalInput } from "./app-proposals/service.js";

export const AIDEN_SYSTEM_PROPOSALS_TOOL_NAME = "aiden_system_proposals";

const COMMAND_ID_SET: ReadonlySet<string> = new Set(COMMAND_IDS);
export const COMMAND_BY_ID: ReadonlyMap<CommandId, (typeof COMMANDS)[number]> = new Map(
  COMMANDS.map((c) => [c.id, c]),
);
const ENDPOINT_PROVIDERS: ReadonlySet<WebSearchProviderId> = new Set(["searxng", "firecrawl"]);
/* eslint-disable no-control-regex -- rejecting control chars in endpoint URLs */
const CONTROL_CHAR_PATTERN = /[\u0000-\u001f\u007f]/u;
/* eslint-enable no-control-regex */

export interface SystemStatusSnapshot {
  spendingLimits: SpendingLimitsSettings;
  globalShortcuts: Array<{
    commandId: string;
    title: string;
    binding: string | null;
    state: string;
  }>;
  webSearch: {
    enabled: boolean;
    mode: string;
    selectedProvider?: string;
    activeRouteProviders?: string[];
    configuredProviders: string[];
  };
  appUpdate: {
    supported: boolean;
    status: string;
    version?: string;
    currentVersion: string;
  };
}

export interface SystemProposalsPort {
  getStatus(): Promise<SystemStatusSnapshot>;
  getSpendingLimits(): Promise<SpendingLimitsSettings>;
  previewShortcutMutation(mutation: KeybindingMutation): Promise<{
    normalizedBinding: string | null;
    commandTitle: string;
    isGlobal: boolean;
    displacedCommands?: string[];
  }>;
  getWebSearchProviderState(providerId: WebSearchProviderId): Promise<{
    visible: boolean;
    adapterAvailable: boolean;
    hasCredential: boolean;
    currentEndpoint?: string;
  }>;
  checkAppUpdate(
    triggerCheck: boolean,
    signal?: AbortSignal,
  ): Promise<{
    supported: boolean;
    status: string;
    version?: string;
    currentVersion: string;
    canInstallNow: boolean;
    needsPassword?: boolean;
  }>;
}

const SYSTEM_PROPOSALS_PARAMETERS = Type.Object(
  {
    action: Type.Union([
      Type.Literal("get_status"),
      Type.Literal("propose_spending_limit"),
      Type.Literal("propose_shortcut"),
      Type.Literal("propose_web_search_config"),
      Type.Literal("check_app_update"),
    ]),
    // Spending limits
    chatUsd: Type.Optional(
      Type.Union([Type.Number({ minimum: 0.01, maximum: 100_000 }), Type.Null()]),
    ),
    botMonthUsd: Type.Optional(
      Type.Union([Type.Number({ minimum: 0.01, maximum: 100_000 }), Type.Null()]),
    ),
    routineRunUsd: Type.Optional(
      Type.Union([Type.Number({ minimum: 0.01, maximum: 100_000 }), Type.Null()]),
    ),
    monthStartDay: Type.Optional(Type.Integer({ minimum: 1, maximum: 28 })),
    // Shortcut
    commandId: Type.Optional(Type.String({ minLength: 1, maxLength: 80 })),
    binding: Type.Optional(Type.String({ minLength: 1, maxLength: 80 })),
    disabled: Type.Optional(Type.Boolean()),
    reset: Type.Optional(Type.Boolean()),
    replaceConflict: Type.Optional(Type.Boolean()),
    // Web search
    webSearchEnabled: Type.Optional(Type.Boolean()),
    providerId: Type.Optional(Type.String({ minLength: 1, maxLength: 64 })),
    endpoint: Type.Optional(Type.String({ minLength: 1, maxLength: 512 })),
    setActiveProvider: Type.Optional(Type.Boolean()),
    requestApiKey: Type.Optional(Type.Boolean()),
    // Update check
    triggerCheck: Type.Optional(Type.Boolean()),
  },
  { additionalProperties: false },
);

function jsonResult(value: unknown) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: null,
  };
}

function formatUsd(value: number | undefined): string {
  return value === undefined ? "No limit" : `$${value.toFixed(2)}`;
}

function isLoopbackHost(hostname: string): boolean {
  const lower = hostname.toLowerCase();
  return lower === "localhost" || lower === "127.0.0.1" || lower === "::1" || lower === "[::1]";
}

export function createAidenSystemProposalsTool(options: {
  chatId: string;
  workspaceId?: string;
  port: SystemProposalsPort;
  createProposal(
    input: CreateAppProposalInput,
  ): Promise<{ view: AppProposalView; ref: AppProposalRef }>;
  canPresent?(): void;
  present(ref: AppProposalRef): void;
}): AgentTool {
  const tool: AgentTool = {
    name: AIDEN_SYSTEM_PROPOSALS_TOOL_NAME,
    label: "System settings & updates",
    description:
      "Inspect or propose 1-click approval cards for spending limits, keyboard shortcuts (live OS re-registration), Web Search providers (with masked API key entry), and checking/restarting for Aiden updates.",
    parameters: SYSTEM_PROPOSALS_PARAMETERS,
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("System action was cancelled.");
      const args = rawArgs as {
        action: string;
        chatUsd?: number | null;
        botMonthUsd?: number | null;
        routineRunUsd?: number | null;
        monthStartDay?: number;
        commandId?: string;
        binding?: string;
        disabled?: boolean;
        reset?: boolean;
        replaceConflict?: boolean;
        webSearchEnabled?: boolean;
        providerId?: string;
        endpoint?: string;
        setActiveProvider?: boolean;
        requestApiKey?: boolean;
        triggerCheck?: boolean;
      };

      switch (args.action) {
        case "get_status": {
          const status = await options.port.getStatus();
          if (signal?.aborted) throw new Error("System action was cancelled.");
          return jsonResult(status);
        }

        case "propose_spending_limit": {
          options.canPresent?.();
          if (
            args.chatUsd === undefined &&
            args.botMonthUsd === undefined &&
            args.routineRunUsd === undefined &&
            args.monthStartDay === undefined
          ) {
            throw new Error(
              "Provide at least one spending limit field (chatUsd, botMonthUsd, routineRunUsd, or monthStartDay).",
            );
          }
          const current = await options.port.getSpendingLimits();
          if (signal?.aborted) throw new Error("System action was cancelled.");
          const nextRaw: Record<string, unknown> = { ...current };
          for (const key of ["chatUsd", "botMonthUsd", "routineRunUsd"] as const) {
            if (args[key] === null) delete nextRaw[key];
            else if (args[key] !== undefined) nextRaw[key] = args[key];
          }
          if (args.monthStartDay !== undefined) nextRaw.monthStartDay = args.monthStartDay;
          const parsed = parseSpendingLimitsSettings(nextRaw);
          if (!parsed) {
            throw new Error(
              "Invalid spending limits. Amounts must be between $0.01 and $100,000, and monthStartDay must be 1–28.",
            );
          }
          const details: AppProposalDetailRow[] = [
            { label: "Per chat limit", value: formatUsd(parsed.chatUsd) },
            { label: "Per Bot monthly limit", value: formatUsd(parsed.botMonthUsd) },
            { label: "Per routine run limit", value: formatUsd(parsed.routineRunUsd) },
            ...(parsed.monthStartDay !== undefined
              ? [{ label: "Month reset day", value: `Day ${parsed.monthStartDay}` }]
              : []),
          ];
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "system.spending",
            title: "Update Spending Limits",
            summary: "Apply these API spending caps across chats, Bots, and routines.",
            details,
            payload: { spendingLimits: parsed },
            approveLabel: "Save Limits",
            remoteSupported: true,
          });
          if (signal?.aborted) throw new Error("System action was cancelled.");
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id });
        }

        case "propose_shortcut": {
          options.canPresent?.();
          const commandId = args.commandId?.trim() ?? "";
          if (!COMMAND_ID_SET.has(commandId)) {
            throw new Error(`Unknown shortcut command "${commandId}".`);
          }
          const typedCommandId = commandId as CommandId;
          let mutation: KeybindingMutation;
          if (args.reset === true) {
            mutation = { commandId: typedCommandId, reset: true };
          } else if (args.disabled !== undefined) {
            mutation = { commandId: typedCommandId, disabled: args.disabled };
          } else if (args.binding?.trim()) {
            mutation = {
              commandId: typedCommandId,
              binding: args.binding.trim(),
              ...(args.replaceConflict ? { replace: true } : {}),
            };
          } else {
            throw new Error("Provide binding, disabled, or reset: true for propose_shortcut.");
          }
          const preview = await options.port.previewShortcutMutation(mutation);
          if (signal?.aborted) throw new Error("System action was cancelled.");
          const def = COMMAND_BY_ID.get(typedCommandId);
          const details: AppProposalDetailRow[] = [
            { label: "Command", value: preview.commandTitle || def?.title || typedCommandId },
            { label: "Command ID", value: typedCommandId, monospace: true },
            {
              label: "New shortcut",
              value: preview.normalizedBinding ?? "Disabled",
              monospace: Boolean(preview.normalizedBinding),
            },
            { label: "Scope", value: preview.isGlobal ? "Global OS hotkey" : "In-app shortcut" },
          ];
          const warnings: string[] = [];
          if (preview.displacedCommands && preview.displacedCommands.length > 0) {
            warnings.push(
              `This will unbind conflicting command(s): ${preview.displacedCommands.join(", ")}.`,
            );
          }
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "system.shortcut",
            title: `Update Shortcut: ${preview.commandTitle || typedCommandId}`,
            summary: preview.isGlobal
              ? "Re-register this global OS shortcut immediately on approval."
              : "Update this keyboard shortcut immediately on approval.",
            details,
            ...(warnings.length > 0 ? { warnings } : {}),
            payload: { mutation },
            approveLabel: "Apply Shortcut",
            remoteSupported: false,
          });
          if (signal?.aborted) throw new Error("System action was cancelled.");
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id });
        }

        case "propose_web_search_config": {
          options.canPresent?.();
          if (args.endpoint !== undefined && args.providerId === undefined) {
            throw new Error("Specify providerId (searxng or firecrawl) when setting an endpoint.");
          }

          let providerId: WebSearchProviderId | undefined;
          let providerLabel: string | undefined;
          let normalizedEndpoint: string | undefined;
          let hasCustomEndpoint = false;
          const secretFields: AppProposalSecretField[] = [];
          const details: AppProposalDetailRow[] = [];
          const warnings: string[] = [];

          if (args.webSearchEnabled !== undefined) {
            details.push({
              label: "Web Search",
              value: args.webSearchEnabled ? "Enabled" : "Disabled",
            });
          }

          if (args.providerId !== undefined) {
            if (!isWebSearchProviderId(args.providerId)) {
              throw new Error(`Unknown Web Search provider "${args.providerId}".`);
            }
            providerId = args.providerId;
            const def = getWebSearchProviderDefinition(providerId);
            if (!def) {
              throw new Error(`Unknown Web Search provider "${providerId}".`);
            }
            if (def.releaseState === "blocked") {
              throw new Error(
                `Web Search provider "${providerId}" is not available (${def.releaseState}).`,
              );
            }

            // Validate endpoint synchronously BEFORE keychain/settings I/O.
            if (args.endpoint !== undefined) {
              if (!ENDPOINT_PROVIDERS.has(providerId)) {
                throw new Error(
                  `Web Search provider "${providerId}" does not accept a custom endpoint.`,
                );
              }
              const trimmed = args.endpoint.trim();
              if (!trimmed || CONTROL_CHAR_PATTERN.test(trimmed)) {
                throw new Error("Web Search endpoint contains invalid characters.");
              }
              const credCheck = inspectUrlForCredentials(trimmed);
              if (credCheck.hasCredentials) {
                throw new Error(
                  "Do not embed API keys or credentials inside the endpoint URL. Use the masked API key field instead.",
                );
              }
              let parsedUrl: URL;
              try {
                parsedUrl = new URL(trimmed);
              } catch {
                throw new Error("Web Search endpoint must be a valid http(s) URL.");
              }
              if (parsedUrl.protocol !== "https:" && parsedUrl.protocol !== "http:") {
                throw new Error("Web Search endpoint must use http:// or https://.");
              }
              if (parsedUrl.search || parsedUrl.hash) {
                throw new Error(
                  "Web Search endpoint must not contain query parameters or fragments.",
                );
              }
              normalizedEndpoint = trimmed;
              if (parsedUrl.protocol === "http:" && !isLoopbackHost(parsedUrl.hostname)) {
                warnings.push(
                  "Plaintext http:// endpoint on a non-loopback host sends search requests unencrypted.",
                );
              }
            }

            const state = await options.port.getWebSearchProviderState(providerId);
            if (signal?.aborted) throw new Error("System action was cancelled.");
            if (!state.visible || !state.adapterAvailable) {
              throw new Error(
                `Web Search provider "${providerId}" is not available in this build.`,
              );
            }
            if (
              normalizedEndpoint !== undefined ||
              Boolean(state.currentEndpoint?.trim()) ||
              def.credentialKind === "endpoint-and-api-key"
            ) {
              hasCustomEndpoint = true;
            }
            if (
              def.credentialKind === "endpoint-and-api-key" &&
              !normalizedEndpoint &&
              !state.currentEndpoint
            ) {
              throw new Error(
                `Web Search provider "${def.label}" requires an endpoint URL before setting an API key.`,
              );
            }

            // A saved key belongs to its endpoint, so a new endpoint starts without one.
            const endpointChanged =
              normalizedEndpoint !== undefined &&
              normalizedEndpoint.replace(/\/+$/u, "") !==
                state.currentEndpoint?.replace(/\/+$/u, "");
            const losesCredential = state.hasCredential && endpointChanged;
            const hasCredential = state.hasCredential && !endpointChanged;
            if (losesCredential) {
              warnings.push(
                "The saved API key only works with the current endpoint. Enter a key for the new one.",
              );
            }

            providerLabel = def.label;
            details.push({ label: "Provider", value: `${def.label} (${providerId})` });
            if (args.setActiveProvider) {
              details.push({ label: "Routing", value: `Fixed (${def.label})` });
            }
            if (normalizedEndpoint) {
              details.push({ label: "Endpoint", value: normalizedEndpoint, monospace: true });
            }

            const supportsApiKey =
              def.credentialKind === "api-key" ||
              def.credentialKind === "optional-api-key" ||
              def.credentialKind === "endpoint-and-api-key" ||
              def.credentialKind === "api-key-and-zone";
            if (
              supportsApiKey &&
              (args.requestApiKey === true ||
                losesCredential ||
                (!hasCredential &&
                  (def.credentialKind === "api-key" ||
                    def.credentialKind === "endpoint-and-api-key" ||
                    def.credentialKind === "api-key-and-zone")))
            ) {
              secretFields.push({
                key: "apiKey",
                label: `${def.label} API Key`,
                description: "Stored encrypted in Aiden's keychain. Never sent to the chat model.",
                required: !hasCredential && def.credentialKind !== "optional-api-key",
                placeholder: hasCredential ? "Leave blank to keep saved key" : "Paste API key",
              });
            }
          }

          // Provider-less mutations (or enablement changes that preserve the active route)
          // stay host-only whenever the current Web Search route uses a custom endpoint.
          if (
            !hasCustomEndpoint &&
            (providerId === undefined ||
              (args.webSearchEnabled !== undefined && !args.setActiveProvider))
          ) {
            const status = await options.port.getStatus();
            if (signal?.aborted) throw new Error("System action was cancelled.");
            const activeProviders =
              status.webSearch.activeRouteProviders ??
              (status.webSearch.selectedProvider ? [status.webSearch.selectedProvider] : []);
            for (const candidate of activeProviders) {
              if (!isWebSearchProviderId(candidate)) continue;
              const candidateDef = getWebSearchProviderDefinition(candidate);
              if (candidateDef?.credentialKind === "endpoint-and-api-key") {
                hasCustomEndpoint = true;
                break;
              }
              if (ENDPOINT_PROVIDERS.has(candidate)) {
                const candidateState = await options.port.getWebSearchProviderState(candidate);
                if (signal?.aborted) throw new Error("System action was cancelled.");
                if (candidateState.currentEndpoint?.trim()) {
                  hasCustomEndpoint = true;
                  break;
                }
              }
            }
          }

          if (details.length === 0 && secretFields.length === 0) {
            throw new Error(
              "Provide webSearchEnabled, providerId, endpoint, or requestApiKey to propose a Web Search change.",
            );
          }

          if (signal?.aborted) throw new Error("System action was cancelled.");
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "system.web_search",
            title: providerLabel
              ? `Configure Web Search: ${providerLabel}`
              : args.webSearchEnabled === false
                ? "Disable Web Search"
                : "Update Web Search Settings",
            summary:
              secretFields.length > 0
                ? "Save your API key securely to keychain and update Web Search settings."
                : "Apply these Web Search settings immediately.",
            details,
            ...(warnings.length > 0 ? { warnings } : {}),
            ...(secretFields.length > 0 ? { secretFields } : {}),
            payload: {
              ...(args.webSearchEnabled !== undefined ? { enabled: args.webSearchEnabled } : {}),
              ...(providerId ? { providerId } : {}),
              ...(normalizedEndpoint !== undefined ? { endpoint: normalizedEndpoint } : {}),
              ...(args.setActiveProvider ? { setActiveProvider: true } : {}),
            },
            approveLabel: "Save Web Search",
            // Keep proposed or existing custom endpoints host-only to prevent remote SSRF or private-endpoint key changes.
            remoteSupported: !hasCustomEndpoint,
          });
          if (signal?.aborted) throw new Error("System action was cancelled.");
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id });
        }

        case "check_app_update": {
          const update = await options.port.checkAppUpdate(args.triggerCheck === true, signal);
          if (signal?.aborted) throw new Error("System action was cancelled.");
          if (update.canInstallNow && update.status === "ready" && update.version) {
            options.canPresent?.();
            const warnings = [
              "Approving restarts Aiden (saving open work first) to install the downloaded update.",
            ];
            if (update.needsPassword) {
              warnings.push("Linux will prompt for your system password to install the package.");
            }
            const { view, ref } = await options.createProposal({
              chatId: options.chatId,
              workspaceId: options.workspaceId,
              kind: "system.update_restart",
              title: `Update & Restart to ${update.version}`,
              summary: "A verified update is downloaded and ready to install.",
              details: [
                { label: "Current version", value: update.currentVersion, monospace: true },
                { label: "Ready version", value: update.version, monospace: true },
              ],
              warnings,
              payload: { expectedVersion: update.version },
              approveLabel: "Update & Restart",
              remoteSupported: false,
            });
            if (signal?.aborted) throw new Error("System action was cancelled.");
            options.present(ref);
            return jsonResult({ ...update, status: "proposal_shown", proposalId: view.id });
          }
          return jsonResult(update);
        }

        default:
          throw new Error("Unsupported aiden_system_proposals action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "Inspect or propose 1-click cards for spending limits, keyboard shortcuts, Web Search providers/keys, and app updates.",
  );
}
