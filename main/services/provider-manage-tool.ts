// Wave 2.3: On-demand custom LLM Provider & Model Settings tool (`aiden_manage_providers`).
//
// Read-only `list` runs directly; adding/editing/removing custom providers and
// updating pinned/hidden models or title provider raise a digest-pinned 1-click
// proposal card with masked API key entry (stored straight into safeStorage).

import { randomUUID } from "node:crypto";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import {
  inspectUrlForCredentials,
  type AppProposalDetailRow,
  type AppProposalRef,
  type AppProposalSecretField,
  type AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import type { CreateAppProposalInput } from "./app-proposals/service.js";
import { providerEditDigest } from "./app-proposals/provider-edit-digest.js";
import { customProviderId } from "./custom-provider-id.js";
import { normalizeProviderBaseUrl } from "./models.js";
import type { ProviderKind } from "../../renderer/shared/ipc-provider-contracts.js";
import type { ChatTitleProviderId } from "../../renderer/shared/ipc-settings-usage-contracts.js";
import type { HiddenModelsByProvider } from "../../renderer/shared/model-visibility.js";
import type { StoredProvider } from "./types.js";

export const AIDEN_MANAGE_PROVIDERS_TOOL_NAME = "aiden_manage_providers";

export interface ProviderManagePort {
  listProviders(): Promise<
    Array<{
      id: string;
      label: string;
      kind: ProviderKind;
      baseUrl: string;
      needsKey: boolean;
      hasKey: boolean;
      isBuiltin?: boolean;
      models: string[];
    }>
  >;
  getStoredProvider(id: string): Promise<StoredProvider | undefined>;
  getModelSettings(): Promise<{
    pinnedModels: string[];
    hiddenModelsByProvider: HiddenModelsByProvider;
    chatTitleProviderId?: ChatTitleProviderId;
  }>;
}

function makeCustomProviderId(label: string): string {
  const slug = label
    .toLowerCase()
    .replace(/[^a-z0-9]+/gu, "-")
    .replace(/^-+|-+$/gu, "")
    .slice(0, 32);
  return customProviderId(`${slug || "provider"}-${randomUUID().slice(0, 6)}`);
}

export function createAidenManageProvidersTool(options: {
  chatId: string;
  workspaceId?: string;
  port: ProviderManagePort;
  createProposal(
    input: CreateAppProposalInput,
  ): Promise<{ view: AppProposalView; ref: AppProposalRef }>;
  canPresent?(): void;
  present(ref: AppProposalRef): void;
}): AgentTool {
  const json = (value: unknown) => ({
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: null,
  });

  const tool: AgentTool = {
    name: AIDEN_MANAGE_PROVIDERS_TOOL_NAME,
    label: "Manage LLM providers",
    description:
      "List configured LLM providers/models or propose adding/editing/removing a custom provider (Ollama, LM Studio, OpenRouter, custom OpenAI/Anthropic-compatible) or updating pinned/hidden models via a 1-click card with masked API key input. Never pass raw API keys in arguments.",
    parameters: Type.Object(
      {
        action: Type.Union([
          Type.Literal("list"),
          Type.Literal("propose_add_custom"),
          Type.Literal("propose_edit_custom"),
          Type.Literal("propose_remove_custom"),
          Type.Literal("propose_settings"),
        ]),
        providerId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
        label: Type.Optional(Type.String({ minLength: 1, maxLength: 120 })),
        kind: Type.Optional(Type.Union([Type.Literal("openai"), Type.Literal("anthropic")])),
        baseUrl: Type.Optional(Type.String({ minLength: 1, maxLength: 2048 })),
        needsKey: Type.Optional(Type.Boolean()),
        defaultModel: Type.Optional(Type.String({ minLength: 1, maxLength: 200 })),
        pinnedModels: Type.Optional(Type.Array(Type.String({ maxLength: 300 }), { maxLength: 64 })),
        hiddenModelsByProvider: Type.Optional(
          Type.Record(
            Type.String(),
            Type.Array(Type.String({ maxLength: 200 }), { maxLength: 200 }),
          ),
        ),
        chatTitleProviderId: Type.Optional(
          Type.Union([
            Type.Literal("automatic"),
            Type.Literal("chat-model"),
            Type.Literal("apple-foundation-models"),
            Type.Null(),
          ]),
        ),
      },
      { additionalProperties: false },
    ),
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Provider management request was cancelled.");
      const args = rawArgs as {
        action: string;
        providerId?: string;
        label?: string;
        kind?: ProviderKind;
        baseUrl?: string;
        needsKey?: boolean;
        defaultModel?: string;
        pinnedModels?: string[];
        hiddenModelsByProvider?: Record<string, string[]>;
        chatTitleProviderId?: ChatTitleProviderId | null;
      };

      switch (args.action) {
        case "list": {
          const [providers, modelSettings] = await Promise.all([
            options.port.listProviders(),
            options.port.getModelSettings(),
          ]);
          return json({
            providers: providers.map((p) => ({
              ...p,
              baseUrl: inspectUrlForCredentials(p.baseUrl).maskedUrl,
            })),
            modelSettings,
          });
        }
        case "propose_remove_custom": {
          if (!args.providerId) throw new Error("Provide providerId to remove a custom provider.");
          options.canPresent?.();
          const existing = await options.port.getStoredProvider(args.providerId);
          if (!existing) throw new Error(`Custom provider "${args.providerId}" was not found.`);
          const inspected = inspectUrlForCredentials(existing.baseUrl);
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "provider.remove",
            title: `Remove provider: ${existing.label}`,
            summary: `Remove custom provider "${existing.label}" and its stored key.`,
            details: [
              { label: "Provider ID", value: existing.id, monospace: true },
              { label: "Endpoint", value: inspected.maskedUrl, monospace: true },
            ],
            payload: { providerId: existing.id },
            approveLabel: "Remove Provider",
            remoteSupported: false,
          });
          options.present(ref);
          return json({ status: "proposal_shown", proposalId: view.id, providerId: existing.id });
        }
        case "propose_add_custom":
        case "propose_edit_custom": {
          options.canPresent?.();
          const isEdit = args.action === "propose_edit_custom";
          const existing =
            isEdit && args.providerId
              ? await options.port.getStoredProvider(args.providerId)
              : undefined;
          if (isEdit && !existing) {
            throw new Error(`Custom provider "${args.providerId ?? ""}" was not found.`);
          }
          const label = args.label ?? existing?.label;
          const rawBaseUrl = args.baseUrl ?? existing?.baseUrl;
          const kind: ProviderKind = args.kind ?? existing?.kind ?? "openai";
          const needsKey = args.needsKey ?? existing?.needsKey ?? true;
          if (!label || !rawBaseUrl) {
            throw new Error("Custom providers require both label and baseUrl.");
          }
          const inspected = inspectUrlForCredentials(rawBaseUrl);
          if (inspected.hasCredentials) {
            throw new Error(
              `Provider baseUrl must not contain embedded credentials or secret tokens (${inspected.warnings.join(" ")}).`,
            );
          }
          const normalizedBaseUrl = normalizeProviderBaseUrl(rawBaseUrl);
          const endpointOrKindChanged =
            isEdit &&
            Boolean(existing) &&
            (normalizedBaseUrl !== existing!.baseUrl || kind !== existing!.kind);

          const providerId = existing?.id ?? makeCustomProviderId(label);
          const models = existing?.models ?? (args.defaultModel ? [args.defaultModel] : []);
          const provider: StoredProvider = {
            ...(existing ?? {}),
            id: providerId,
            label,
            kind,
            baseUrl: normalizedBaseUrl,
            needsKey,
            models,
            ...(args.defaultModel && models.includes(args.defaultModel)
              ? { defaultModel: args.defaultModel }
              : {}),
          };
          const keyRequired = !isEdit || endpointOrKindChanged;
          const secretFields: AppProposalSecretField[] = needsKey
            ? [
                {
                  key: "apiKey",
                  label: "API Key",
                  description: endpointOrKindChanged
                    ? "Endpoint or protocol changed — enter an API key for the new destination."
                    : isEdit
                      ? "Leave blank to keep existing key, or enter a new key."
                      : "Stored encrypted in OS Keychain (never shown in chat).",
                  required: keyRequired,
                },
              ]
            : [];
          const details: AppProposalDetailRow[] = [
            { label: "Name", value: label },
            { label: "Protocol", value: kind },
            { label: "Endpoint", value: normalizedBaseUrl, monospace: true },
            { label: "Authentication", value: needsKey ? "API key (Keychain)" : "No key required" },
          ];
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "provider.save",
            title: isEdit ? `Update provider: ${label}` : `Add provider: ${label}`,
            summary: `Save "${label}" and discover available models immediately.`,
            details,
            warnings: endpointOrKindChanged
              ? [
                  "Endpoint or protocol changed: any previously stored API key will be cleared for security.",
                ]
              : undefined,
            payload: {
              provider,
              ...(existing ? { editOfDigest: providerEditDigest(existing) } : {}),
              ...(needsKey ? { apiKeyField: "apiKey" } : {}),
              discoverModels: true,
            },
            secretFields,
            approveLabel: isEdit ? "Save Provider" : "Add & Discover Models",
            remoteSupported: false,
          });
          options.present(ref);
          return json({
            status: "proposal_shown",
            proposalId: view.id,
            providerId,
            requiresApiKey: needsKey,
          });
        }
        case "propose_settings": {
          options.canPresent?.();
          const details: AppProposalDetailRow[] = [];
          if (args.pinnedModels !== undefined) {
            details.push({
              label: "Pinned models",
              value: args.pinnedModels.length ? args.pinnedModels.join(", ") : "(none)",
              monospace: true,
            });
          }
          if (args.hiddenModelsByProvider !== undefined) {
            if (Object.values(args.hiddenModelsByProvider).some((ids) => ids.includes("*"))) {
              throw new Error('List the model IDs to hide; "*" is not supported.');
            }
            details.push({
              label: "Hidden models",
              value:
                Object.entries(args.hiddenModelsByProvider)
                  .map(([id, models]) => `${id}: ${models.join(", ") || "(none)"}`)
                  .join("\n") || "(no change)",
              monospace: true,
              multiline: true,
            });
          }
          if (args.chatTitleProviderId !== undefined) {
            if (
              args.chatTitleProviderId === "apple-foundation-models" &&
              process.platform !== "darwin"
            ) {
              throw new Error("Apple Foundation Models is only available on macOS.");
            }
            details.push({
              label: "Chat title provider",
              value: args.chatTitleProviderId ?? "Automatic",
            });
          }
          if (details.length === 0) {
            throw new Error(
              "Provide pinnedModels, hiddenModelsByProvider, or chatTitleProviderId.",
            );
          }
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "provider.settings",
            title: "Update Model Preferences",
            summary: "Apply model pinning, visibility, or title provider changes.",
            details,
            payload: {
              ...(args.pinnedModels !== undefined ? { pinnedModels: args.pinnedModels } : {}),
              ...(args.hiddenModelsByProvider !== undefined
                ? { hiddenModelsByProvider: args.hiddenModelsByProvider }
                : {}),
              ...(args.chatTitleProviderId !== undefined
                ? { chatTitleProviderId: args.chatTitleProviderId }
                : {}),
            },
            approveLabel: "Apply Preferences",
            remoteSupported: true,
          });
          options.present(ref);
          return json({ status: "proposal_shown", proposalId: view.id });
        }
        default:
          throw new Error("Unsupported aiden_manage_providers action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "List LLM providers or propose adding/editing custom providers and model preferences via 1-click cards.",
  );
}
