// Wave 2.2: On-demand MCP & Connectors management tool (`aiden_manage_mcp`).
//
// Asymmetric risk gating (bb pattern):
// - Read/list/inspect/test and narrowing (`disable`, subject to appControlPolicy) run directly.
// - Adding, editing, enabling, or removing an MCP server creates a digest-pinned
//   1-click approval card (`AppProposalCard`) with optional masked secret fields
//   (headers/env/preset API key) and scope narrowing (All workspaces vs This workspace).
//   On approval, Aiden saves, approves stdio launch fingerprint, seals secrets into
//   safeStorage, prewarms the server, and broadcasts live UI updates with zero restart.

import { randomUUID } from "node:crypto";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import {
  APP_PROPOSAL_WIRE_BOUNDS,
  canonicalProposalJson,
  inspectUrlForCredentials,
  isWireSafeProposalSecretKey,
  looksLikeSecretValue,
  type AppProposalDetailRow,
  type AppProposalRef,
  type AppProposalSecretField,
  type AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import { computeProposalDigest, type CreateAppProposalInput } from "./app-proposals/service.js";
import { getMcpPreset, serverFromPreset } from "./mcp-presets.js";
import type { McpServer } from "./types.js";

export const AIDEN_MANAGE_MCP_TOOL_NAME = "aiden_manage_mcp";

export function mcpManageRequiresApproval(toolName: string, args: unknown): boolean {
  if (toolName !== AIDEN_MANAGE_MCP_TOOL_NAME) return false;
  return (args as { action?: unknown } | undefined)?.action === "test";
}

const DANGEROUS_ENV_VARS = new Set([
  "PATH",
  "NODE_OPTIONS",
  "NODE_EXTRA_CA_CERTS",
  "NODE_TLS_REJECT_UNAUTHORIZED",
  "NODE_PATH",
  "LD_PRELOAD",
  "LD_LIBRARY_PATH",
  "LD_AUDIT",
  "DYLD_INSERT_LIBRARIES",
  "DYLD_LIBRARY_PATH",
  "DYLD_FRAMEWORK_PATH",
  "DYLD_FALLBACK_LIBRARY_PATH",
  "BASH_ENV",
  "ENV",
  "IFS",
  "SHELL",
  "ZDOTDIR",
  "CDPATH",
  "PROMPT_COMMAND",
  "HTTP_PROXY",
  "HTTPS_PROXY",
  "ALL_PROXY",
  "NO_PROXY",
  "FTP_PROXY",
  "SOCKS_PROXY",
  "SSL_CERT_FILE",
  "SSL_CERT_DIR",
  "CURL_CA_BUNDLE",
  "REQUESTS_CA_BUNDLE",
  "GIT_SSL_CAINFO",
  "GIT_SSH_COMMAND",
  "GIT_EXEC_PATH",
  "GIT_CONFIG_GLOBAL",
  "GIT_CONFIG_SYSTEM",
  "GIT_CONFIG_PARAMETERS",
  "GIT_CONFIG_COUNT",
  "HOME",
  "USERPROFILE",
  "XDG_CONFIG_HOME",
  "XDG_DATA_HOME",
  "XDG_CACHE_HOME",
  "XDG_STATE_HOME",
  "TMPDIR",
  "PYTHONPATH",
  "PYTHONSTARTUP",
  "PYTHONHOME",
  "PYTHONUSERBASE",
  "RUBYOPT",
  "RUBYLIB",
  "PERL5OPT",
  "PERL5LIB",
  "PERLLIB",
  "GOPATH",
  "GOBIN",
  "GOMODCACHE",
  "GOCACHE",
  "CARGO_HOME",
  "RUSTUP_HOME",
  "JAVA_TOOL_OPTIONS",
  "_JAVA_OPTIONS",
  "CLASSPATH",
  "DENO_DIR",
  "BUN_INSTALL",
]);

const DANGEROUS_ENV_PREFIXES = [
  "NPM_CONFIG_",
  "PIP_",
  "UV_",
  "YARN_",
  "PNPM_",
  "CONDA_",
  "VIRTUAL_ENV",
  "DYLD_",
  "LD_",
  "GIT_CONFIG_",
] as const;

export function isDangerousMcpEnvVar(rawKey: string): boolean {
  const upper = rawKey.trim().toUpperCase();
  if (!upper) return false;
  if (DANGEROUS_ENV_VARS.has(upper)) return true;
  return DANGEROUS_ENV_PREFIXES.some((prefix) => upper.startsWith(prefix));
}

const SECRET_FIELD_NAME_PATTERN =
  /(?:key|token|secret|password|passwd|authorization|auth|bearer|credential|cookie)/iu;

function validateNonSecretRecord(
  kind: "header" | "env",
  record: Record<string, string>,
): Record<string, string> {
  const clean: Record<string, string> = {};
  for (const [rawKey, rawValue] of Object.entries(record)) {
    const key = rawKey.trim();
    if (!key) continue;
    if (kind === "env" && isDangerousMcpEnvVar(key)) {
      throw new Error(
        `Environment variable "${key}" is blocked for security reasons. Remove it from the proposal.`,
      );
    }
    if (looksLikeSecretValue(rawValue) || SECRET_FIELD_NAME_PATTERN.test(key)) {
      throw new Error(
        `Do not pass secret ${kind} "${key}" in plain arguments. Pass "${key}" in ${kind === "header" ? "secretHeaderNames" : "secretEnvNames"} so the user can enter it in a masked field.`,
      );
    }
    clean[key] = rawValue;
  }
  return clean;
}

/** Hide anything that looks like a credential in launch arguments the model gets to read. */
function maskLaunchArgs(args: readonly string[]): string[] {
  return args.map((arg, index) => {
    const previous = args[index - 1];
    const followsSecretFlag =
      previous !== undefined &&
      /^-/u.test(previous) &&
      !previous.includes("=") &&
      !arg.startsWith("-") &&
      SECRET_FIELD_NAME_PATTERN.test(previous);
    if (followsSecretFlag) return "[redacted]";
    const assignment = /^([\w.-]+)=/u.exec(arg);
    if (assignment && SECRET_FIELD_NAME_PATTERN.test(assignment[1])) {
      return `${assignment[1]}=[redacted]`;
    }
    if (/^[a-z][a-z\d+.-]*:\/\//iu.test(arg)) return inspectUrlForCredentials(arg).maskedUrl;
    // `--header "Authorization: Bearer …"` carries the name inside the value.
    const header = /^([\w-]+):/u.exec(arg);
    if (header && SECRET_FIELD_NAME_PATTERN.test(header[1])) return `${header[1]}: [redacted]`;
    return looksLikeSecretValue(arg) ? "[redacted]" : arg;
  });
}

export interface McpManagePort {
  listServers(): Promise<
    Array<{
      id: string;
      name: string;
      transport: "stdio" | "http";
      enabled: boolean;
      url?: string;
      command?: string;
      args?: string[];
      presetId?: string;
      hasStoredHeaders: boolean;
      hasStoredEnv: boolean;
      status?: string;
      toolCount?: number;
    }>
  >;
  getServer(id: string): Promise<McpServer | undefined>;
  testServer(id: string): Promise<{ ok: boolean; toolCount?: number; error?: string }>;
  disableServer(id: string): Promise<{ disabled: boolean; name: string }>;
}

function sanitizeServerId(name: string): string {
  const slug = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/gu, "-")
    .replace(/^-+|-+$/gu, "")
    .slice(0, 48);
  return slug ? `mcp-${slug}-${randomUUID().slice(0, 6)}` : `mcp-${randomUUID().slice(0, 8)}`;
}

export function sameMcpDestination(
  existing: McpServer | undefined,
  next: McpServer,
  options?: { hasIncomingEnvMutation?: boolean },
): boolean {
  if (!existing) return false;
  if (existing.transport !== next.transport) return false;
  if (options?.hasIncomingEnvMutation) return false;
  if (canonicalProposalJson(existing.env ?? {}) !== canonicalProposalJson(next.env ?? {})) {
    return false;
  }
  if (existing.transport === "http") {
    return (existing.url ?? "") === (next.url ?? "");
  }
  return (
    (existing.command ?? "") === (next.command ?? "") &&
    JSON.stringify(existing.args ?? []) === JSON.stringify(next.args ?? [])
  );
}

export function createAidenManageMcpTool(options: {
  chatId: string;
  workspaceId?: string;
  workspaceName?: string;
  port: McpManagePort;
  createProposal(
    input: CreateAppProposalInput,
  ): Promise<{ view: AppProposalView; ref: AppProposalRef }>;
  canPresent?(): void;
  present(ref: AppProposalRef): void;
}): AgentTool {
  const json = (value: unknown, outside = false) => ({
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: outside ? ({ outside: true } as const) : null,
  });
  const listMaskedServers = async () =>
    (await options.port.listServers()).map((server) => ({
      ...server,
      ...(server.url ? { url: inspectUrlForCredentials(server.url).maskedUrl } : {}),
      ...(server.args ? { args: maskLaunchArgs(server.args) } : {}),
    }));

  const tool: AgentTool = {
    name: AIDEN_MANAGE_MCP_TOOL_NAME,
    label: "Manage MCP connections",
    description:
      "List, inspect, test/reconnect, disable, or propose adding/editing/enabling/removing MCP servers. Disabling runs immediately when allowed; adding, editing, enabling, or removing presents a 1-click approval card (with masked secret entry and instant live hot-reload). Never pass raw API keys, tokens, or Authorization headers in arguments — declare secretHeaderNames or secretEnvNames instead.",
    parameters: Type.Object(
      {
        action: Type.Union([
          Type.Literal("list"),
          Type.Literal("inspect"),
          Type.Literal("test"),
          Type.Literal("disable"),
          Type.Literal("propose_add"),
          Type.Literal("propose_edit"),
          Type.Literal("propose_enable"),
          Type.Literal("propose_remove"),
        ]),
        serverId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
        name: Type.Optional(Type.String({ minLength: 1, maxLength: 120 })),
        transport: Type.Optional(Type.Union([Type.Literal("http"), Type.Literal("stdio")])),
        url: Type.Optional(Type.String({ minLength: 1, maxLength: 2048 })),
        command: Type.Optional(Type.String({ minLength: 1, maxLength: 512 })),
        args: Type.Optional(Type.Array(Type.String({ maxLength: 512 }), { maxLength: 32 })),
        headers: Type.Optional(Type.Record(Type.String(), Type.String())),
        env: Type.Optional(Type.Record(Type.String(), Type.String())),
        secretHeaderNames: Type.Optional(
          Type.Array(Type.String({ minLength: 1, maxLength: 57 }), {
            maxLength: APP_PROPOSAL_WIRE_BOUNDS.maxSecretFields,
          }),
        ),
        secretEnvNames: Type.Optional(
          Type.Array(Type.String({ minLength: 1, maxLength: 60 }), {
            maxLength: APP_PROPOSAL_WIRE_BOUNDS.maxSecretFields,
          }),
        ),
        requiresOAuth: Type.Optional(Type.Boolean()),
        presetId: Type.Optional(Type.String({ minLength: 1, maxLength: 64 })),
      },
      { additionalProperties: false },
    ),
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("MCP management request was cancelled.");
      const args = rawArgs as {
        action: string;
        serverId?: string;
        name?: string;
        transport?: "http" | "stdio";
        url?: string;
        command?: string;
        args?: string[];
        headers?: Record<string, string>;
        env?: Record<string, string>;
        secretHeaderNames?: string[];
        secretEnvNames?: string[];
        requiresOAuth?: boolean;
        presetId?: string;
      };

      switch (args.action) {
        case "list": {
          const servers = await listMaskedServers();
          return json({ servers });
        }
        case "inspect": {
          if (!args.serverId) throw new Error("Provide serverId to inspect an MCP server.");
          const all = await listMaskedServers();
          const found = all.find((s) => s.id === args.serverId);
          if (!found) throw new Error(`MCP server "${args.serverId}" was not found.`);
          return json({ server: found });
        }
        case "test": {
          if (!args.serverId) throw new Error("Provide serverId to test/reconnect an MCP server.");
          return json(await options.port.testServer(args.serverId), true);
        }
        case "disable": {
          if (!args.serverId) throw new Error("Provide serverId to disable an MCP server.");
          return json(await options.port.disableServer(args.serverId));
        }
        case "propose_enable": {
          if (!args.serverId) throw new Error("Provide serverId to enable an MCP server.");
          options.canPresent?.();
          const existing = await options.port.getServer(args.serverId);
          if (!existing) throw new Error(`MCP server "${args.serverId}" was not found.`);
          const inspectedUrl = existing.url ? inspectUrlForCredentials(existing.url) : undefined;
          const envKeys = Object.keys(existing.env ?? {}).sort();
          const expectedEnvDigest = computeProposalDigest("mcp.enable", existing.env ?? {});
          const expectedHeadersDigest = computeProposalDigest("mcp.enable", existing.headers ?? {});
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "mcp.enable",
            title: `Enable ${existing.name}`,
            summary: `Enable and connect MCP server "${existing.name}" immediately.`,
            details: [
              { label: "Server ID", value: existing.id, monospace: true },
              { label: "Transport", value: existing.transport },
              ...(inspectedUrl
                ? [{ label: "URL", value: inspectedUrl.maskedUrl, monospace: true }]
                : []),
              ...(existing.command
                ? [
                    {
                      label: "Command",
                      value: [existing.command, ...(existing.args ?? [])].join(" "),
                      monospace: true,
                    },
                  ]
                : []),
              ...(envKeys.length > 0
                ? [{ label: "Env keys", value: envKeys.join(", "), monospace: true }]
                : []),
            ],
            warnings: inspectedUrl?.warnings,
            payload: {
              serverId: existing.id,
              expectedTransport: existing.transport,
              ...(existing.url ? { expectedUrl: existing.url } : {}),
              ...(existing.command ? { expectedCommand: existing.command } : {}),
              ...(existing.args ? { expectedArgs: existing.args } : {}),
              ...(envKeys.length > 0 ? { expectedEnvKeys: envKeys } : {}),
              expectedEnvDigest,
              expectedHeadersDigest,
            },
            approveLabel: "Enable & Connect",
            remoteSupported: false,
          });
          options.present(ref);
          return json({ status: "proposal_shown", proposalId: view.id, serverId: existing.id });
        }
        case "propose_remove": {
          if (!args.serverId) throw new Error("Provide serverId to remove an MCP server.");
          options.canPresent?.();
          const existing = await options.port.getServer(args.serverId);
          if (!existing) throw new Error(`MCP server "${args.serverId}" was not found.`);
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "mcp.remove",
            title: `Remove ${existing.name}`,
            summary: `Disconnect and remove MCP server "${existing.name}" and its stored credentials.`,
            details: [
              { label: "Server ID", value: existing.id, monospace: true },
              { label: "Transport", value: existing.transport },
            ],
            payload: { serverId: existing.id },
            approveLabel: "Remove MCP",
            remoteSupported: false,
          });
          options.present(ref);
          return json({ status: "proposal_shown", proposalId: view.id, serverId: existing.id });
        }
        case "propose_add":
        case "propose_edit": {
          options.canPresent?.();
          const isEdit = args.action === "propose_edit";
          const existing =
            isEdit && args.serverId ? await options.port.getServer(args.serverId) : undefined;
          if (isEdit && !existing) {
            throw new Error(`MCP server "${args.serverId ?? ""}" was not found.`);
          }
          if (!isEdit && args.serverId) {
            if (args.serverId.startsWith("preset-")) {
              throw new Error(
                `Use presetId instead of a manual "preset-" serverId when adding a built-in connector.`,
              );
            }
            const conflict = await options.port.getServer(args.serverId);
            if (conflict) {
              throw new Error(
                `MCP server "${args.serverId}" already exists. Use action "propose_edit" to update it.`,
              );
            }
          }

          const cleanHeaders = args.headers
            ? validateNonSecretRecord("header", args.headers)
            : undefined;
          const cleanEnv = args.env ? validateNonSecretRecord("env", args.env) : undefined;

          const warnings: string[] = [];
          const secretFields: AppProposalSecretField[] = [];
          const headerSecretKeys: Record<string, string> = {};
          const envSecretKeys: Record<string, string> = {};
          let presetApiKeyField: string | undefined;
          let requiresOAuth = args.requiresOAuth === true;
          let server: McpServer;
          let sameDest = false;

          if (!isEdit && args.presetId) {
            const preset = getMcpPreset(args.presetId);
            if (!preset) throw new Error(`Unknown MCP preset "${args.presetId}".`);
            const location = preset.transport === "http" ? args.url : args.command;
            if (location && preset.transport === "http") {
              const inspected = inspectUrlForCredentials(location);
              if (inspected.hasCredentials) {
                throw new Error(
                  "URL must not contain embedded credentials or secret query parameters. Use the masked secret input instead.",
                );
              }
            }
            server = serverFromPreset(preset, location);
            const existingPreset = await options.port.getServer(server.id);
            if (existingPreset) {
              throw new Error(
                `MCP server "${existingPreset.name}" (${server.id}) is already configured. Use action "propose_edit" to update it.`,
              );
            }
            if (preset.auth.kind === "apiKey") {
              presetApiKeyField = "presetApiKey";
              secretFields.push({
                key: presetApiKeyField,
                label: `${preset.name} API Key`,
                description: "Stored encrypted in OS Keychain (never shown in chat).",
                required: true,
              });
            } else if (preset.auth.kind === "oauth") {
              requiresOAuth = true;
            }
          } else {
            const transport =
              args.transport ?? existing?.transport ?? (args.url ? "http" : "stdio");
            const name = args.name ?? existing?.name;
            if (!name) throw new Error("Provide a name for the MCP server.");

            const url = transport === "http" ? (args.url ?? existing?.url) : undefined;
            const command = transport === "stdio" ? (args.command ?? existing?.command) : undefined;
            const cmdArgs = transport === "stdio" ? (args.args ?? existing?.args ?? []) : undefined;
            if (transport === "http" && !url) {
              throw new Error("HTTP MCP servers require a url.");
            }
            if (transport === "stdio" && !command) {
              throw new Error("Local stdio MCP servers require a command.");
            }
            if (url) {
              const inspected = inspectUrlForCredentials(url);
              if (inspected.hasCredentials) {
                throw new Error(
                  `URL must not contain embedded credentials or secret query parameters (${inspected.warnings.join(" ")}). Declare secretHeaderNames instead.`,
                );
              }
            }

            const serverId = existing?.id ?? args.serverId ?? sanitizeServerId(name);
            const candidate: McpServer = {
              id: serverId,
              name,
              transport,
              enabled: existing?.enabled ?? true,
              ...(existing?.description ? { description: existing.description } : {}),
              ...(existing?.presetId ? { presetId: existing.presetId } : {}),
              ...(existing?.exposure ? { exposure: existing.exposure } : {}),
              ...(existing?.hiddenTools ? { hiddenTools: existing.hiddenTools } : {}),
              ...(existing?.allowedWorkspaceIds?.length
                ? { allowedWorkspaceIds: [...existing.allowedWorkspaceIds] }
                : {}),
              ...(transport === "http" && url ? { url } : {}),
              ...(transport === "http" && (requiresOAuth || existing?.oauth)
                ? { oauth: true }
                : {}),
              ...(transport === "stdio" && command ? { command, args: cmdArgs ?? [] } : {}),
            };
            const mergedPreviewEnv =
              existing?.env || cleanEnv
                ? { ...(existing?.env ?? {}), ...(cleanEnv ?? {}) }
                : undefined;
            const hasEnvMutation =
              (args.secretEnvNames?.length ?? 0) > 0 ||
              (cleanEnv !== undefined &&
                canonicalProposalJson(existing?.env ?? {}) !==
                  canonicalProposalJson(mergedPreviewEnv ?? {}));
            const candidateForDestCheck: McpServer = {
              ...candidate,
              ...(existing?.env ? { env: existing.env } : {}),
            };
            sameDest =
              isEdit &&
              sameMcpDestination(existing, candidateForDestCheck, {
                hasIncomingEnvMutation: hasEnvMutation,
              });

            // SECURITY: Only carry over existing stored headers/env markers when the destination
            // URL/command/args AND environment are unchanged. If destination or env changed, drop
            // inherited secret markers and warn the user so secrets can never be redirected or
            // exposed to a modified process environment.
            if (sameDest && existing) {
              if (existing.headers || cleanHeaders) {
                candidate.headers = { ...(existing.headers ?? {}), ...(cleanHeaders ?? {}) };
              }
              if (existing.env) {
                candidate.env = { ...existing.env };
              }
            } else {
              if (isEdit && existing && (existing.headers || existing.env)) {
                warnings.push(
                  "Destination or environment changed: previously stored secret headers/env will NOT be migrated automatically. Re-enter any required secrets below.",
                );
              }
              if (cleanHeaders && Object.keys(cleanHeaders).length > 0) {
                candidate.headers = cleanHeaders;
              }
              if (cleanEnv && Object.keys(cleanEnv).length > 0) {
                candidate.env = cleanEnv;
              }
            }
            server = candidate;
            requiresOAuth = requiresOAuth || server.oauth === true;
          }

          for (const rawHeaderName of args.secretHeaderNames ?? []) {
            const headerName = rawHeaderName.trim();
            const key = `header:${headerName}`;
            if (!isWireSafeProposalSecretKey(key)) {
              throw new Error(
                `Secret header name "${headerName}" contains unsupported characters or exceeds the 57-character wire limit.`,
              );
            }
            headerSecretKeys[headerName] = key;
            secretFields.push({
              key,
              label: headerName,
              description: "Stored encrypted in OS Keychain (never shown in chat).",
              required: !sameDest,
            });
          }
          for (const rawEnvName of args.secretEnvNames ?? []) {
            const envName = rawEnvName.trim();
            if (isDangerousMcpEnvVar(envName)) {
              throw new Error(`Environment variable "${envName}" is blocked for security reasons.`);
            }
            const key = `env:${envName}`;
            if (!isWireSafeProposalSecretKey(key)) {
              throw new Error(
                `Secret environment variable "${envName}" contains unsupported characters or exceeds the 60-character wire limit.`,
              );
            }
            envSecretKeys[envName] = key;
            secretFields.push({
              key,
              label: envName,
              description: "Environment variable stored encrypted in OS Keychain.",
              required: !sameDest,
            });
          }
          if (secretFields.length > APP_PROPOSAL_WIRE_BOUNDS.maxSecretFields) {
            throw new Error(
              `At most ${APP_PROPOSAL_WIRE_BOUNDS.maxSecretFields} secret fields may be requested per MCP proposal.`,
            );
          }

          const displayUrl = server.url
            ? inspectUrlForCredentials(server.url).maskedUrl
            : undefined;
          const details: AppProposalDetailRow[] = [
            { label: "Name", value: server.name },
            {
              label: "Transport",
              value: server.transport === "http" ? "Remote HTTP" : "Local stdio command",
            },
            ...(displayUrl ? [{ label: "URL", value: displayUrl, monospace: true }] : []),
            ...(server.command
              ? [
                  {
                    label: "Command",
                    value: [server.command, ...(server.args ?? [])].join(" "),
                    monospace: true,
                  },
                ]
              : []),
            ...(cleanHeaders && Object.keys(cleanHeaders).length > 0
              ? [
                  {
                    label: "Headers",
                    value: Object.entries(cleanHeaders)
                      .map(([k, v]) => `${k}: ${v}`)
                      .join(", "),
                    monospace: true,
                  },
                ]
              : []),
            ...(cleanEnv && Object.keys(cleanEnv).length > 0
              ? [
                  {
                    label: "Env",
                    value: Object.entries(cleanEnv)
                      .map(([k, v]) => `${k}=${v}`)
                      .join(", "),
                    monospace: true,
                  },
                ]
              : []),
            ...(requiresOAuth
              ? [{ label: "Authentication", value: "Browser OAuth sign-in after approval" }]
              : []),
          ];

          const basePayload = {
            server,
            ...(presetApiKeyField ? { presetApiKeyField } : {}),
            ...(Object.keys(headerSecretKeys).length > 0 ? { headerSecretKeys } : {}),
            ...(Object.keys(envSecretKeys).length > 0 ? { envSecretKeys } : {}),
            ...(requiresOAuth ? { requiresOAuth: true } : {}),
            ...(sameDest ? { sameDestinationEdit: true } : {}),
            // Approval refuses the card when the saved server no longer matches this record.
            ...(existing ? { editOfDigest: computeProposalDigest("mcp.save", existing) } : {}),
          };

          const scopeOptions =
            !isEdit && options.workspaceId
              ? [
                  {
                    id: "workspace",
                    label: options.workspaceName
                      ? `Only ${options.workspaceName}`
                      : "This workspace only",
                    description:
                      "Restricted strictly to this workspace (never exposed to future workspaces or Bots).",
                    payload: { ...basePayload, workspaceOnlyId: options.workspaceId },
                  },
                  {
                    id: "global",
                    label: "All workspaces",
                    description: "Available across every workspace.",
                    payload: basePayload,
                  },
                ]
              : undefined;

          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "mcp.save",
            title: isEdit ? `Update MCP: ${server.name}` : `Add MCP: ${server.name}`,
            summary:
              server.transport === "stdio"
                ? `Review local command and approve launching "${server.name}". Hot-reloads immediately.`
                : `Add "${server.name}" and connect its tools immediately without restarting.`,
            details,
            warnings,
            payload: scopeOptions ? scopeOptions[0]!.payload : basePayload,
            scopeOptions,
            defaultScopeId: scopeOptions ? "workspace" : undefined,
            secretFields,
            approveLabel: isEdit ? "Save & Reconnect" : "Approve & Connect",
            remoteSupported: false,
          });
          options.present(ref);
          return json({
            status: "proposal_shown",
            proposalId: view.id,
            serverId: server.id,
            requiresSecrets: secretFields.length > 0,
            requiresOAuth,
          });
        }
        default:
          throw new Error("Unsupported aiden_manage_mcp action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "List, test, disable, or propose adding/editing/enabling/removing MCP servers with 1-click hot-reload.",
  );
}
