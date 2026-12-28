import { Type, type TSchema } from "typebox";
import { ExactObject, SchemaRef, StringEnum, RawSchema } from "../schema-primitives.js";

export const ProviderCreationSchema = ExactObject(
  {
    label: Type.String({
      minLength: 1,
      maxLength: 120,
    }),
    baseUrl: Type.String({
      minLength: 1,
      maxLength: 2048,
      format: "uri",
    }),
    kind: RawSchema({
      enum: ["openai", "anthropic"],
    }),
    deployment: RawSchema({
      enum: ["local", "hosted"],
    }),
    needsKey: Type.Boolean(),
    apiKey: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 4096,
        writeOnly: true,
      }),
    ),
    models: Type.Array(SchemaRef("ProviderCreationModel"), {
      minItems: 1,
      maxItems: 32,
    }),
    confirmedForeground: Type.Literal(true),
  },
  {
    allOf: [
      {
        if: {
          properties: {
            needsKey: {
              const: true,
            },
          },
        },
        then: {
          required: ["apiKey"],
        },
        else: {
          not: {
            required: ["apiKey"],
          },
        },
      },
    ],
  },
);

export const ProviderCreationModelSchema = ExactObject({
  id: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
  vision: Type.Boolean(),
  reasoning: Type.Boolean(),
  toolCall: Type.Boolean(),
  contextLength: Type.Optional(
    Type.Integer({
      minimum: 1,
      maximum: 1000000000,
    }),
  ),
  outputLimit: Type.Optional(
    Type.Integer({
      minimum: 1,
      maximum: 1000000000,
    }),
  ),
  maxImages: Type.Optional(
    Type.Integer({
      minimum: 0,
      maximum: 100,
    }),
  ),
});

export const ProviderCreationReceiptSchema = ExactObject({
  id: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  models: Type.Array(
    Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    {
      minItems: 1,
      maxItems: 32,
    },
  ),
});

export const HealthSchema = ExactObject({
  ok: Type.Literal(true),
  protocolVersion: Type.Literal(1),
});

export const PairingBootstrapSchema = ExactObject(
  {
    protocolVersion: Type.Literal(1),
    instanceId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    endpoint: Type.String({
      format: "uri",
      pattern:
        "^https://(?:\\[(?:(?:[0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}|::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,6})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,5})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){1}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,4})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){2}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,3})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){3}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,2})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){4}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,1})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){5}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,0})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){6}::|(?:[0-9A-Fa-f]{1,4}:){6}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|::(?:[0-9A-Fa-f]{1,4}:){0,5}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0}::(?:[0-9A-Fa-f]{1,4}:){0,4}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){1}::(?:[0-9A-Fa-f]{1,4}:){0,3}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){2}::(?:[0-9A-Fa-f]{1,4}:){0,2}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){3}::(?:[0-9A-Fa-f]{1,4}:){0,1}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){4}::(?:[0-9A-Fa-f]{1,4}:){0,0}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3})\\]|(?:(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3})|(?=[A-Za-z0-9.-]{1,253}(?::(?:[1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5]))?/api/aiden/v1$)(?!(?:[A-Za-z0-9-]+\\.)*[0-9]+(?::[0-9]+)?/api/aiden/v1$)(?=[A-Za-z0-9.-]*[A-Za-z-])[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?(?:\\.[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?)*)(?::(?:[1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5]))?/api/aiden/v1$",
      maxLength: 2048,
    }),
    serverSpkiSha256: Type.String({
      pattern: "^sha256/[A-Za-z0-9+/]{43}=$",
    }),
    secret: Type.String({
      pattern: "^[A-Za-z0-9_-]{43}$",
    }),
    expiresAt: Type.String({
      format: "date-time",
    }),
  },
  {
    description: "Canonical bootstrap nested inside the locally displayed QR trust envelope.",
  },
);

export const PairingTrustSchema = RawSchema({
  type: "object",
  oneOf: [
    {
      required: ["mode", "caCertificateDerBase64"],
      properties: {
        mode: {
          const: "private-ca",
        },
        caCertificateDerBase64: {
          type: "string",
          contentEncoding: "base64",
          maxLength: 5464,
        },
      },
      additionalProperties: false,
    },
    {
      required: ["mode"],
      properties: {
        mode: {
          const: "system",
        },
      },
      additionalProperties: false,
    },
  ],
});

export const PairingPayloadSchema = ExactObject({
  kind: Type.Literal("aiden-pairing-v1"),
  bootstrap: SchemaRef("PairingBootstrap"),
  trust: SchemaRef("PairingTrust"),
});

export const ManualPairingBootstrapSchema = ExactObject({
  kind: Type.Literal("aiden-manual-pairing-v1"),
  protocolVersion: Type.Literal(1),
  sessionId: Type.String({
    pattern: "^pairing_[A-Za-z0-9_-]{32}$",
  }),
  expiresAt: Type.String({
    format: "date-time",
  }),
  salt: Type.String({
    pattern: "^[A-Za-z0-9_-]{22}$",
  }),
  nonce: Type.String({
    pattern: "^[A-Za-z0-9_-]{16}$",
  }),
  ciphertext: Type.String({
    minLength: 2,
    maxLength: 5462,
    pattern: "^[A-Za-z0-9_-]+$",
  }),
  tag: Type.String({
    pattern: "^[A-Za-z0-9_-]{22}$",
  }),
});

export const PairingExchangeRequestSchema = ExactObject({
  secret: Type.String({
    pattern: "^[A-Za-z0-9_-]{43}$",
  }),
  deviceName: Type.String({
    minLength: 1,
    maxLength: 80,
  }),
  deviceType: RawSchema({
    enum: ["iphone", "ipad", "android", "mac", "linux"],
  }),
  clientVersion: Type.String({
    minLength: 1,
    maxLength: 40,
  }),
  acceptsDisplayName: Type.Optional(
    Type.Boolean({
      description:
        "Opt in to the additive displayName response field; omitted by legacy strict clients.",
    }),
  ),
  acceptsBotCapabilities: Type.Optional(
    Type.Boolean({
      description:
        "Explicitly accepts the Bot capability vocabulary and the additive serverCapabilities projection. Bot grants are never issued when this field is absent or false.",
    }),
  ),
  acceptsProgressCapabilities: Type.Optional(
    Type.Boolean({
      description:
        "Explicitly accepts the task/agent progress capability vocabulary and the additive serverCapabilities projection. Progress grants are never issued when this field is absent or false. Already-paired devices negotiate the same vocabulary through POST /device/capabilities.",
    }),
  ),
});

export const PairingExchangeResponseSchema = ExactObject(
  {
    protocolVersion: Type.Literal(1),
    instanceId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    deviceId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    credential: Type.String({
      pattern: "^[A-Za-z0-9_-]{43}$",
    }),
    capabilities: Type.Array(
      RawSchema({
        enum: [
          "server:read",
          "chat:read",
          "chat:write",
          "approval:respond",
          "workspace:read",
          "workspace:browse",
          "workspace:manage",
          "files:read",
          "files:write",
          "git:read",
          "git:write",
          "schedule:read",
          "schedule:write",
          "bot:read",
          "bot:write",
          "tasks:read",
          "agents:read",
          "questions:respond",
          "skills:invoke",
          "app-controls:read",
          "app-controls:respond",
          "host:events",
          "runs:observe",
          "runs:control",
        ],
      }),
      {
        description: "Exact capabilities granted to this authenticated device.",
        uniqueItems: true,
      },
    ),
    displayName: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 80,
      }),
    ),
    endpoint: Type.String({
      format: "uri",
      pattern:
        "^https://(?:\\[(?:(?:[0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}|::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,6})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,5})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){1}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,4})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){2}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,3})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){3}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,2})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){4}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,1})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){5}::(?:[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0,0})?|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){6}::|(?:[0-9A-Fa-f]{1,4}:){6}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|::(?:[0-9A-Fa-f]{1,4}:){0,5}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){0}::(?:[0-9A-Fa-f]{1,4}:){0,4}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){1}::(?:[0-9A-Fa-f]{1,4}:){0,3}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){2}::(?:[0-9A-Fa-f]{1,4}:){0,2}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){3}::(?:[0-9A-Fa-f]{1,4}:){0,1}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}|[0-9A-Fa-f]{1,4}(?::[0-9A-Fa-f]{1,4}){4}::(?:[0-9A-Fa-f]{1,4}:){0,0}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3})\\]|(?:(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3})|(?=[A-Za-z0-9.-]{1,253}(?::(?:[1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5]))?/api/aiden/v1$)(?!(?:[A-Za-z0-9-]+\\.)*[0-9]+(?::[0-9]+)?/api/aiden/v1$)(?=[A-Za-z0-9.-]*[A-Za-z-])[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?(?:\\.[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?)*)(?::(?:[1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5]))?/api/aiden/v1$",
      maxLength: 2048,
    }),
    serverSpkiSha256: Type.String({
      pattern: "^sha256/[A-Za-z0-9+/]{43}=$",
    }),
  },
  {
    allOf: [
      {
        if: {
          properties: {
            capabilities: {
              contains: {
                const: "bot:write",
              },
            },
          },
        },
        then: {
          properties: {
            capabilities: {
              contains: {
                const: "bot:read",
              },
            },
          },
        },
      },
    ],
  },
);

export const PeerRouteSchema = ExactObject({
  endpoint: Type.String({
    format: "uri",
    maxLength: 2048,
    description: "HTTPS canonical .local or .ts.net endpoint. Never an IP literal.",
  }),
  serverSpkiSha256: Type.String({
    pattern: "^sha256/[A-Za-z0-9+/]{43}=$",
  }),
  caCertificateDerBase64: Type.Optional(
    Type.String({
      maxLength: 8192,
      description: "Required private CA DER for LAN; absent for system-trusted Tailscale.",
    }),
  ),
  addresses: Type.Optional(
    Type.Array(
      Type.String({
        format: "ipv4",
      }),
      {
        maxItems: 8,
        uniqueItems: true,
        description:
          "Optional LAN-only RFC1918 lookup hints. TLS still checks the canonical hostname, CA and pin before credentials are transmitted.",
      },
    ),
  ),
});

export const ServerSchema = ExactObject(
  {
    peerRoutes: Type.Optional(
      Type.Array(SchemaRef("PeerRoute"), {
        maxItems: 2,
        description:
          "Contract revision 31. Emitted only for authenticated mac/linux devices with peer-routes-v1. Route-specific trust learned over the authenticated channel; never present on health, discovery or phone projections.",
      }),
    ),
    protocolVersion: Type.Literal(1),
    instanceId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    name: Type.String({
      minLength: 1,
      maxLength: 80,
    }),
    appVersion: Type.String({
      minLength: 1,
      maxLength: 40,
    }),
    capabilities: Type.Array(
      RawSchema({
        enum: [
          "server:read",
          "chat:read",
          "chat:write",
          "approval:respond",
          "workspace:read",
          "workspace:browse",
          "workspace:manage",
          "files:read",
          "files:write",
          "git:read",
          "git:write",
          "schedule:read",
          "schedule:write",
          "bot:read",
          "bot:write",
          "tasks:read",
          "agents:read",
          "questions:respond",
          "skills:invoke",
          "app-controls:read",
          "app-controls:respond",
          "simulators:control",
          "host:events",
          "runs:observe",
          "runs:control",
          "simulators:mobile",
          "bot:cards",
          "bot:activity",
          "bot:messaging",
          "bot:handoffs",
          "bot:handoff-notes",
          "bot:handoff-on-mac",
          "bot:access-requests",
          "bot:plans",
          "bot:allowed",
          "bot:images",
          "bot:issues",
          "bot:watches",
          "bot:open-work",
          "bot:routine-models",
          "bot:peers",
          "bot:needs-you",
          "bot:last-active",
          "bot:memory-text",
          "schedule:cards",
          "chat:jobs",
          "attachments:raw",
          "chat:new-worktree",
          "bot:settings-changes",
          "bot:suggestions",
          "bot:templates",
          "approval:cards",
          "approvals:settings",
          "chat:continue-in-new-chat",
          "stream:snapshot-reasons",
          "approval:plain-words",
          "chat:agent-slider",
          "live:voice",
          "agents:worktrees",
          "agents:background-v1",
          "agents:control-v1",
          "agents:questions-v1",
          "agents:acceptance-v1",
          "agents:custom-v1",
          "agents:usage-v1",
          "agents:watchdog-v1",
          "agents:workflows-v1",
          "agents:workflow-resume-v1",
          "inbox:events",
          "runs:prompt-snapshot",
          "app-proposals:read",
          "push:alerts",
        ],
      }),
      {
        description: "Exact capabilities granted to the authenticated device.",
        uniqueItems: true,
      },
    ),
    serverCapabilities: Type.Optional(
      Type.Array(
        RawSchema({
          enum: [
            "server:read",
            "chat:read",
            "chat:write",
            "approval:respond",
            "workspace:read",
            "workspace:browse",
            "workspace:manage",
            "files:read",
            "files:write",
            "git:read",
            "git:write",
            "schedule:read",
            "schedule:write",
            "bot:read",
            "bot:write",
            "tasks:read",
            "agents:read",
            "questions:respond",
            "skills:invoke",
            "app-controls:read",
            "app-controls:respond",
            "simulators:control",
            "host:events",
            "runs:observe",
            "runs:control",
            "simulators:mobile",
            "bot:cards",
            "bot:activity",
            "bot:messaging",
            "bot:handoffs",
            "bot:handoff-notes",
            "bot:handoff-on-mac",
            "bot:access-requests",
            "bot:plans",
            "bot:allowed",
            "bot:images",
            "bot:issues",
            "bot:watches",
            "bot:open-work",
            "bot:routine-models",
            "bot:peers",
            "bot:needs-you",
            "bot:last-active",
            "bot:memory-text",
            "schedule:cards",
            "chat:jobs",
            "attachments:raw",
            "chat:new-worktree",
            "bot:settings-changes",
            "bot:suggestions",
            "bot:templates",
            "approval:cards",
            "approvals:settings",
            "chat:continue-in-new-chat",
            "stream:snapshot-reasons",
            "approval:plain-words",
            "chat:agent-slider",
            "live:voice",
            "agents:worktrees",
            "agents:background-v1",
            "agents:control-v1",
            "agents:questions-v1",
            "agents:acceptance-v1",
            "agents:custom-v1",
            "agents:usage-v1",
            "agents:watchdog-v1",
            "agents:workflows-v1",
            "agents:workflow-resume-v1",
            "inbox:events",
            "runs:prompt-snapshot",
            "app-proposals:read",
            "push:alerts",
          ],
        }),
        {
          description:
            "Server-supported inventory. Present only for devices that explicitly negotiated the Bot or progress capability vocabulary; it never grants authority.",
          uniqueItems: true,
        },
      ),
    ),
    features: Type.Array(
      Type.String({
        minLength: 1,
        maxLength: 64,
        pattern: "^[a-z0-9][a-z0-9-]{0,63}$",
      }),
      {
        description:
          "Bounded additive API feature advertisements independent of device grants or vocabulary opt-in. Clients recognize supported values and ignore other bounded values; feature tokens never grant authority. Contract revision 26: phones alone may see mobile-simulators-v1, which gates negotiating simulators:mobile. Contract revision 27 adds bot-memory-v1 (Bot memory routes) and bot-proactive-v1 (routine proposal answers, routine suggestions and the Bot routine notification feed), each announced only while its routes are wired.",
        maxItems: 32,
        uniqueItems: true,
      },
    ),
    deviceName: Type.Optional(
      Type.String({
        description:
          "Presentation-only label currently stored for the authenticated client device.",
        minLength: 1,
        maxLength: 80,
      }),
    ),
    connectionMode: RawSchema({
      enum: ["lan", "tailscale", "both"],
    }),
    minimumClientVersion: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 40,
      }),
    ),
    serverTime: Type.String({
      format: "date-time",
    }),
    host: Type.Optional(SchemaRef("ServerHost")),
  },
  {
    allOf: [
      {
        if: {
          properties: {
            capabilities: {
              contains: {
                const: "bot:write",
              },
            },
          },
        },
        then: {
          properties: {
            capabilities: {
              contains: {
                const: "bot:read",
              },
            },
          },
        },
      },
      {
        if: {
          required: ["serverCapabilities"],
          properties: {
            serverCapabilities: {
              contains: {
                const: "bot:write",
              },
            },
          },
        },
        then: {
          properties: {
            serverCapabilities: {
              contains: {
                const: "bot:read",
              },
            },
          },
        },
      },
    ],
  },
);

export const DeviceIdentityRequestSchema = ExactObject({
  name: Type.String({
    minLength: 1,
    maxLength: 80,
  }),
});

export const DeviceIdentityResponseSchema = ExactObject({
  name: Type.String({
    minLength: 1,
    maxLength: 80,
  }),
});

export const DeviceCapabilitiesUpdateRequestSchema = ExactObject({
  accepts: Type.Array(
    RawSchema({
      enum: [
        "tasks:read",
        "agents:read",
        "questions:respond",
        "skills:invoke",
        "app-controls:read",
        "app-controls:respond",
        "simulators:control",
        "host:events",
        "runs:observe",
        "runs:control",
        "simulators:mobile",
        "bot:cards",
        "bot:activity",
        "bot:messaging",
        "bot:handoffs",
        "bot:handoff-notes",
        "bot:handoff-on-mac",
        "bot:access-requests",
        "bot:plans",
        "bot:allowed",
        "bot:images",
        "bot:issues",
        "bot:watches",
        "bot:open-work",
        "bot:routine-models",
        "bot:peers",
        "bot:needs-you",
        "bot:last-active",
        "bot:memory-text",
        "schedule:cards",
        "chat:jobs",
        "attachments:raw",
        "chat:new-worktree",
        "bot:settings-changes",
        "bot:suggestions",
        "bot:templates",
        "approval:cards",
        "approvals:settings",
        "chat:continue-in-new-chat",
        "stream:snapshot-reasons",
        "approval:plain-words",
        "chat:agent-slider",
        "live:voice",
        "agents:worktrees",
        "agents:background-v1",
        "agents:control-v1",
        "agents:questions-v1",
        "agents:acceptance-v1",
        "agents:custom-v1",
        "agents:usage-v1",
        "agents:watchdog-v1",
        "agents:workflows-v1",
        "agents:workflow-resume-v1",
        "inbox:events",
        "runs:prompt-snapshot",
        "app-proposals:read",
        "push:alerts",
      ],
    }),
    {
      description:
        "Negotiable capability vocabulary the device accepts: the progress grants tasks:read and agents:read, and the desktop-only simulators:control. Only additive grants are negotiable after pairing; legacy and Bot grants are never modified by this route. simulators:control is refused with capability_denied unless the paired device type is mac or linux, and with not_found when the serving Mac has no simulator feature. Contract revision 19 adds the desktop-only host:events, runs:observe and runs:control grants under the same mac-or-linux rule; a host without the host feed or run registry answers not_found. Contract revision 24 lets iphone and ipad devices negotiate the phone-scoped runs:observe and runs:control subset while the server advertises phone-run-control-v1 (android devices since contract revision 31); host:events stays desktop-only. Contract revision 26 lets iphone and ipad devices negotiate simulators:mobile, the phone simulator viewer grant, while the server advertises mobile-simulators-v1; mac and linux devices are refused it with capability_denied, and a Mac without the simulator feature answers not_found. Contract revision 27 adds bot:cards, which any device type may negotiate while the server advertises bot-durable-session-v1: it grants no authority and only opts the device into the memory_update and routine_proposal Bot session entries. Contract revision 30 adds bot:activity, which any device type may negotiate while the server advertises bot-activity-v1: it grants no authority and only opts the device into the activity and queued Bot session frames and Bot detail chatActivity. Contract revision 37 adds bot:handoffs, which any device type may negotiate while the server lists it in serverCapabilities (a host without the hand-off routes answers not_found): it opts the device into the Bot session handoff field and frame, the paused session state, Bot paused flags and the bot_paused error code, and lets it call the hand-off answer, open-on-mac and pause routes, which still need bot:read and bot:write. Phones include it in their batched POST /device/capabilities, falling back to the hand-off group alone if a host refuses the batch. Contract revision 39 adds schedule:cards, which any device type may negotiate while the server lists it in serverCapabilities (a host without streams or the run registry answers not_found): it grants no authority and, together with schedule:read, opts the device into the schedule field on scheduled-task approvals. Phones include it in their batched POST /device/capabilities, falling back per-group if a host refuses the batch so an older host that rejects the name leaves every other grant in place. Contract revision 42 adds bot:issues, which any device type may negotiate while the server lists it in serverCapabilities (a host without the issue act route answers not_found): it grants no authority and opts the device into the Bot session issues list and frame, the summary issueCount, issue items in the routine notification feed, and the issue act route, which still needs bot:read and bot:write. Phones include it in their batched POST /device/capabilities, falling back per-group on refusal. Contract revision 43 adds bot:handoff-on-mac, negotiated like bot:handoff-notes beside bot:handoffs: it grants no authority and opts the device into onMac on hand-off cards whose step is on the Bot's own screen.",
      minItems: 1,
      maxItems: 23,
      uniqueItems: true,
    },
  ),
});

export const DeviceCapabilitiesUpdateResponseSchema = ExactObject({
  capabilities: Type.Array(
    RawSchema({
      enum: [
        "server:read",
        "chat:read",
        "chat:write",
        "approval:respond",
        "workspace:read",
        "workspace:browse",
        "workspace:manage",
        "files:read",
        "files:write",
        "git:read",
        "git:write",
        "schedule:read",
        "schedule:write",
        "bot:read",
        "bot:write",
        "tasks:read",
        "agents:read",
        "questions:respond",
        "skills:invoke",
        "app-controls:read",
        "app-controls:respond",
        "simulators:control",
        "host:events",
        "runs:observe",
        "runs:control",
        "simulators:mobile",
        "bot:cards",
        "bot:activity",
        "bot:messaging",
        "bot:handoffs",
        "bot:handoff-notes",
        "bot:handoff-on-mac",
        "bot:access-requests",
        "bot:plans",
        "bot:allowed",
        "bot:images",
        "bot:issues",
        "bot:watches",
        "bot:open-work",
        "bot:routine-models",
        "bot:peers",
        "bot:needs-you",
        "bot:last-active",
        "bot:memory-text",
        "schedule:cards",
        "chat:jobs",
        "attachments:raw",
        "chat:new-worktree",
        "bot:settings-changes",
        "bot:suggestions",
        "bot:templates",
        "approval:cards",
        "approvals:settings",
        "chat:continue-in-new-chat",
        "stream:snapshot-reasons",
        "approval:plain-words",
        "chat:agent-slider",
        "live:voice",
        "agents:worktrees",
        "agents:background-v1",
        "agents:control-v1",
        "agents:questions-v1",
        "agents:acceptance-v1",
        "agents:custom-v1",
        "agents:usage-v1",
        "agents:watchdog-v1",
        "agents:workflows-v1",
        "agents:workflow-resume-v1",
        "inbox:events",
        "runs:prompt-snapshot",
        "app-proposals:read",
        "push:alerts",
      ],
    }),
    {
      description: "Complete updated capability grants for the authenticated device.",
      uniqueItems: true,
    },
  ),
  lastEventLoopStall: Type.Optional(SchemaRef("EventLoopStall")),
});

export const SimulatorDeviceSchema = Type.Object(
  {
    id: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9][A-Za-z0-9._-]*$",
    }),
    name: Type.String({
      minLength: 1,
      maxLength: 120,
    }),
    platform: RawSchema({
      enum: ["ios", "android"],
      description:
        "An Android emulator's id is its adb serial while it runs and its AVD name while it is off. Phones view only ios devices and show android ones as Open on your Mac to view, because only iOS Simulators serve MJPEG.",
    }),
    version: Type.String({
      maxLength: 64,
    }),
    booted: Type.Boolean(),
    kind: RawSchema({
      enum: ["iphone", "ipad", "other"],
    }),
  },
  {
    additionalProperties: true,
  },
);

export const SimulatorListingSchema = ExactObject({
  sharing: Type.Boolean({
    description:
      "Whether the serving Mac's owner shares simulators with this device's audience: Share with paired Macs for desktops, Share with Aiden On The Go for phones (contract revision 26). devices is empty while false.",
  }),
  status: RawSchema({
    enum: [
      "disabled",
      "needs-consent",
      "installing",
      "starting",
      "ready",
      "stopped",
      "unavailable",
      "error",
    ],
  }),
  detail: Type.Optional(
    Type.String({
      maxLength: 300,
    }),
  ),
  devices: Type.Array(SchemaRef("SimulatorDevice"), {
    maxItems: 256,
  }),
  chatDeviceIds: Type.Optional(
    Type.Array(
      Type.String({
        minLength: 1,
        maxLength: 128,
        pattern: "^[A-Za-z0-9-]+$",
      }),
      {
        maxItems: 256,
        description:
          "Contract revision 26. Present only when the request named a chatId: the listed simulators the desktop attached to that chat.",
      },
    ),
  ),
  toolVersions: Type.Optional(
    ExactObject(
      {
        hub: Type.String({
          minLength: 1,
          maxLength: 64,
        }),
        agent: Type.String({
          minLength: 1,
          maxLength: 64,
        }),
      },
      {
        description:
          "Contract revision 26, phones only: the pinned helper versions on the serving Mac.",
      },
    ),
  ),
});

export const SimulatorDeviceRequestSchema = ExactObject({
  deviceId: Type.String({
    minLength: 1,
    maxLength: 128,
    pattern: "^[A-Za-z0-9][A-Za-z0-9._-]*$",
  }),
});

export const SimulatorActionRequestSchema = Type.Object(
  {
    deviceId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9][A-Za-z0-9._-]*$",
    }),
    type: Type.String({
      minLength: 1,
      maxLength: 64,
    }),
  },
  {
    additionalProperties: true,
    description:
      "One simulator control action. Fields beyond deviceId and type follow the desktop device-action vocabulary and are validated by the serving Mac, which always runs the action on its own simulators.",
  },
);

export const SimulatorOpenResponseSchema = ExactObject({
  device: SchemaRef("SimulatorDevice"),
});

export const SimulatorOkSchema = ExactObject({
  ok: Type.Literal(true),
});

export const SimulatorSettingsSchema = RawSchema({
  type: "object",
  description:
    "Simulator settings snapshot (appearance, content size, and similar) as reported by the serving Mac.",
  additionalProperties: true,
});

export const UsageTokensSchema = ExactObject({
  input: Type.Integer({
    minimum: 0,
  }),
  output: Type.Integer({
    minimum: 0,
  }),
  cacheRead: Type.Integer({
    minimum: 0,
  }),
  cacheWrite: Type.Integer({
    minimum: 0,
  }),
  cacheWrite1h: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
  reasoning: Type.Integer({
    minimum: 0,
  }),
  total: Type.Integer({
    minimum: 0,
  }),
});

export const UsageSummarySchema = ExactObject({
  range: RawSchema({
    enum: ["7d", "30d", "90d", "1y", "month", "all"],
  }),
  startDate: Type.String({
    format: "date",
  }),
  endDate: Type.String({
    format: "date",
  }),
  totals: ExactObject({
    requests: Type.Integer({
      minimum: 0,
    }),
    completedRequests: Type.Integer({
      minimum: 0,
    }),
    failedRequests: Type.Integer({
      minimum: 0,
    }),
    cancelledRequests: Type.Integer({
      minimum: 0,
    }),
    reportedTokenRequests: Type.Integer({
      minimum: 0,
    }),
    unmeteredRequests: Type.Integer({
      minimum: 0,
    }),
    localRequests: Type.Integer({
      minimum: 0,
    }),
    costedRequests: Type.Integer({
      minimum: 0,
    }),
    unpricedHostedRequests: Type.Integer({
      minimum: 0,
    }),
    hostedCostUsd: Type.Number({
      minimum: 0,
    }),
    activeDays: Type.Integer({
      minimum: 0,
    }),
    currentStreak: Type.Integer({
      minimum: 0,
    }),
    longestStreak: Type.Integer({
      minimum: 0,
    }),
    tokens: SchemaRef("UsageTokens"),
  }),
  days: Type.Array(
    RawSchema({
      type: "object",
    }),
  ),
  models: Type.Array(
    RawSchema({
      type: "object",
    }),
  ),
});

export const ProviderArtworkSchema = ExactObject({
  mimeType: Type.Literal("image/png"),
  dataBase64: Type.String({
    maxLength: 43696,
    pattern: "^iVBORw0KGgo[A-Za-z0-9+/]*={0,2}$",
  }),
});

export const ProviderSchema = ExactObject({
  id: Type.String(),
  label: Type.String(),
  artwork: Type.Optional(SchemaRef("ProviderArtwork")),
  models: Type.Array(
    ExactObject({
      id: Type.String(),
      label: Type.String(),
      supportsImages: Type.Boolean({
        description: "Whether this configured model accepts image input.",
      }),
      thinkingLevels: Type.Optional(
        Type.Array(
          RawSchema({
            enum: ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
          }),
          {
            maxItems: 8,
          },
        ),
      ),
      defaultThinkingLevel: Type.Optional(
        RawSchema({
          enum: ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
        }),
      ),
      thinkingCanDisable: Type.Optional(Type.Boolean()),
      hidden: Type.Optional(Type.Boolean()),
    }),
  ),
});

export const SpendingStatusSchema = ExactObject(
  {
    spending: RawSchema({
      oneOf: [
        {
          type: "null",
        },
        {
          $ref: "#/components/schemas/Spending",
        },
      ],
    }),
  },
  {
    description: "Contract revision 47 (spending-limits-v1).",
  },
);

export const SpendingSchema = ExactObject({
  period: StringEnum(["chat", "month"] as const, {
    description:
      "chat: the whole chat, its helpers included. month: the Bot's current month, its routines included.",
  }),
  state: StringEnum(["under", "nearing", "reached"] as const),
  limitUsd: Type.Number({
    exclusiveMinimum: 0,
    maximum: 100000,
  }),
  allowedUsd: Type.Number({
    exclusiveMinimum: 0,
    description: "The limit plus what Allow more added.",
  }),
  spentUsd: Type.Number({
    minimum: 0,
  }),
  allowMoreUsd: Type.Number({
    exclusiveMinimum: 0,
    description: "What one Allow more adds: the limit again.",
  }),
  periodStart: Type.Optional(
    Type.String({
      format: "date-time",
    }),
  ),
  periodEnd: Type.Optional(
    Type.String({
      format: "date-time",
      description: "When the Bot's month starts over.",
    }),
  ),
  revision: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
});

export const MemorySettingsSchema = ExactObject({
  enabled: Type.Boolean(),
  revision: Type.String(),
});

export const MemorySettingsMutationSchema = ExactObject({
  enabled: Type.Boolean(),
  confirmedForeground: Type.Literal(true),
});

export const ErrorCodeSchema = RawSchema({
  enum: [
    "invalid_request",
    "payload_too_large",
    "rate_limited",
    "authentication_required",
    "credential_revoked",
    "capability_denied",
    "pairing_closed",
    "pairing_expired",
    "pairing_already_used",
    "server_identity_changed",
    "not_found",
    "already_exists",
    "revision_conflict",
    "idempotency_conflict",
    "idempotency_capacity",
    "idempotency_in_flight",
    "bot_archived",
    "workspace_unavailable",
    "workspace_changing",
    "permission_confirmation_required",
    "handle_invalid",
    "handle_expired",
    "handle_wrong_device",
    "root_policy_changed",
    "filesystem_identity_changed",
    "path_outside_root",
    "handle_capacity",
    "turn_already_active",
    "stream_gone",
    "run_gone",
    "approval_already_resolved",
    "approval_resolved",
    "approval_expired",
    "question_already_resolved",
    "question_expired",
    "skill_unavailable",
    "operation_in_progress",
    "operation_stale",
    "git_capability_denied",
    "schedule_disabled",
    "schedule_run_in_progress",
    "server_interrupted",
    "internal_error",
    "memory_entry_not_found",
    "memory_over_budget",
    "memory_blocked",
    "routine_proposal_not_found",
    "bot_paused",
    "handoff_expired",
    "access_request_expired",
    "push_not_enabled",
    "plan_expired",
  ],
});

export const ErrorDetailsSchema = ExactObject({
  currentRevision: Type.Optional(
    Type.String({
      maxLength: 128,
    }),
  ),
  retryAfterSeconds: Type.Optional(
    Type.Integer({
      minimum: 0,
      maximum: 86400,
    }),
  ),
  chatId: Type.Optional(
    Type.String({
      maxLength: 128,
    }),
  ),
  minimumClientVersion: Type.Optional(
    Type.String({
      maxLength: 40,
    }),
  ),
  limit: Type.Optional(
    Type.Integer({
      minimum: 0,
      maximum: 1000000,
    }),
  ),
  field: Type.Optional(
    Type.String({
      maxLength: 120,
    }),
  ),
  decision: Type.Optional(
    RawSchema({
      enum: ["allow", "deny", "expired", "cancelled"],
      description:
        "Contract revision 19. The winning decision on approval_resolved from run control.",
    }),
  ),
  outcome: Type.Optional(
    RawSchema({
      enum: ["answered", "expired", "cancelled"],
      description:
        "Contract revision 19. The winning outcome on a run-control question_already_resolved.",
    }),
  ),
  resolvedAt: Type.Optional(
    Type.String({
      format: "date-time",
      description: "Contract revision 19. When the winning resolution committed.",
    }),
  ),
  reason: Type.Optional(
    RawSchema({
      enum: ["folder_missing", "worktree_missing"],
      description:
        "Contract revision 64, only to a device holding chat:continue-in-new-chat. On a turn's 409 workspace_unavailable: the chat's workspace folder (folder_missing) or its managed worktree's folder (worktree_missing) is gone. Never a path.",
    }),
  ),
  canContinueInNewChat: Type.Optional(
    Type.Boolean({
      description:
        "Contract revision 64, with reason. Whether POST /chats/{chatId}/fork with continueIn can continue this chat (it has an assistant reply to fork after).",
    }),
  ),
});

export const ErrorEnvelopeSchema = ExactObject({
  error: ExactObject({
    code: SchemaRef("ErrorCode"),
    message: Type.String({
      maxLength: 2000,
    }),
    requestId: Type.String({
      maxLength: 128,
    }),
    retryable: Type.Boolean(),
    details: Type.Optional(SchemaRef("ErrorDetails")),
  }),
});

export const PendingQuestionOptionSchema = ExactObject({
  label: Type.String({
    maxLength: 60,
  }),
  description: Type.String({
    maxLength: 2000,
  }),
});

export const PendingQuestionItemSchema = ExactObject({
  question: Type.String({
    maxLength: 1000,
  }),
  header: Type.String({
    maxLength: 16,
  }),
  multiSelect: Type.Boolean(),
  options: Type.Array(SchemaRef("PendingQuestionOption"), {
    minItems: 2,
    maxItems: 4,
  }),
});

export const PendingQuestionSchema = ExactObject({
  promptId: Type.String(),
  streamId: Type.String(),
  chatId: Type.String(),
  toolCallId: Type.String(),
  questions: Type.Array(SchemaRef("PendingQuestionItem"), {
    minItems: 1,
    maxItems: 4,
  }),
  expiresAt: Type.String({
    format: "date-time",
  }),
});

export const ReadAloudSourceSchema = ExactObject({
  chatId: Type.String({
    minLength: 1,
    maxLength: 128,
    pattern: "^[A-Za-z0-9._:-]+$",
  }),
  messageId: Type.String({
    minLength: 1,
    maxLength: 200,
  }),
  sourceRevision: Type.String({
    minLength: 1,
    maxLength: 200,
  }),
});

export const ReadAloudStartSchema = ExactObject({
  requestId: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
  source: SchemaRef("ReadAloudSource"),
  settingsRevision: Type.String({
    minLength: 1,
    maxLength: 200,
  }),
});

export const ReadAloudJobSchema = ExactObject({
  jobId: Type.String({
    minLength: 1,
    maxLength: 128,
    pattern: "^[A-Za-z0-9._:-]+$",
  }),
  chatId: RawSchema({
    anyOf: [
      {
        type: "string",
        minLength: 1,
        maxLength: 128,
        pattern: "^[A-Za-z0-9._:-]+$",
      },
      {
        type: "null",
      },
    ],
  }),
  kind: StringEnum(["read-aloud", "preview"] as const),
  phase: StringEnum([
    "preparing",
    "generating",
    "buffering",
    "paused",
    "completed",
    "cancelled",
    "failed",
  ] as const),
  totalSegments: Type.Integer({
    minimum: 1,
    maximum: 256,
  }),
  readySegments: Type.Integer({
    minimum: 0,
    maximum: 256,
  }),
  omissions: Type.Array(Type.String()),
  error: RawSchema({
    anyOf: [
      {
        type: "object",
        properties: {
          code: {
            type: "string",
          },
          message: {
            type: "string",
          },
          retryable: {
            type: "boolean",
          },
          generationMayHaveBeenBilled: {
            type: "boolean",
          },
        },
        required: ["code", "message", "retryable", "generationMayHaveBeenBilled"],
        additionalProperties: false,
      },
      {
        type: "null",
      },
    ],
  }),
});

export const ReadAloudStatusSchema = ExactObject({
  enabled: Type.Boolean(),
  ready: Type.Boolean(),
  settingsRevision: Type.String(),
  source: RawSchema({
    anyOf: [
      {
        $ref: "#/components/schemas/ReadAloudSource",
      },
      {
        type: "null",
      },
    ],
  }),
  job: RawSchema({
    anyOf: [
      {
        $ref: "#/components/schemas/ReadAloudJob",
      },
      {
        type: "null",
      },
    ],
  }),
});

export const ReadAloudStopSchema = ExactObject({
  requestId: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
});

export const ReadAloudStoppedSchema = ExactObject({
  ok: RawSchema({
    type: "boolean",
    const: true,
  }),
});

export const ReadAloudAudioSchema = ExactObject({
  bytesBase64: Type.String({
    maxLength: 87384,
    contentEncoding: "base64",
  }),
  mimeType: RawSchema({
    type: "string",
    const: "audio/wav",
  }),
  sampleRate: RawSchema({
    type: "integer",
    const: 24000,
  }),
  channels: RawSchema({
    type: "integer",
    const: 1,
  }),
  segmentBytes: Type.Integer({
    minimum: 1,
    maximum: 8388608,
  }),
  nextOffset: Type.Integer({
    minimum: 0,
    maximum: 8388608,
  }),
  complete: Type.Boolean(),
});

export const PairingRequestCreateSchema = ExactObject(
  {
    deviceName: Type.String({
      minLength: 1,
      maxLength: 80,
      description: "Trimmed; control and bidirectional-override characters are rejected.",
    }),
    deviceType: RawSchema({
      enum: ["mac", "linux"],
    }),
    publicKey: Type.String({
      pattern: "^[A-Za-z0-9_-]{43}$",
      description: "Requester's X25519 public key, 32 raw bytes as unpadded base64url.",
    }),
    clientVersion: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 40,
      }),
    ),
  },
  {
    description:
      "Contract revision 20 (pairing-requests-v1). deviceName is the requester's unauthenticated claim and is shown to the host user as such.",
  },
);

export const PairingRequestCreatedSchema = ExactObject({
  requestId: Type.String({
    pattern: "^pairreq_[A-Za-z0-9_-]{32}$",
  }),
  pollSecret: Type.String({
    pattern: "^[A-Za-z0-9_-]{43}$",
    description: "Sent back only in the Aiden-Pairing-Secret header, never in a URL.",
  }),
  expiresAt: Type.String({
    format: "date-time",
  }),
  hostCommitment: Type.String({
    pattern: "^[A-Za-z0-9_-]{43}$",
    description: 'SHA-256("aiden-pairing-commit-v1" || 0x00 || requestId || hostNonce).',
  }),
});

export const PairingRequestRevealSchema = ExactObject({
  requesterNonce: Type.String({
    pattern: "^[A-Za-z0-9_-]{43}$",
    description: "32 random bytes chosen by the requester.",
  }),
});

export const PairingRequestRevealedSchema = ExactObject({
  hostNonce: Type.String({
    pattern: "^[A-Za-z0-9_-]{43}$",
    description: "Must match hostCommitment; the requester aborts otherwise.",
  }),
});

export const PairingRequestStatusSchema = ExactObject(
  {
    requestId: Type.String({
      pattern: "^pairreq_[A-Za-z0-9_-]{32}$",
    }),
    state: RawSchema({
      enum: ["pending", "approved", "denied", "expired", "cancelled"],
    }),
    expiresAt: Type.String({
      format: "date-time",
    }),
    envelope: Type.Optional(SchemaRef("PairingRequestEnvelope")),
  },
  {
    if: {
      properties: {
        state: {
          const: "approved",
        },
      },
    },
    then: {
      required: ["envelope"],
    },
    else: {
      not: {
        required: ["envelope"],
      },
    },
  },
);

export const PairingRequestCancelledSchema = ExactObject({
  requestId: Type.String({
    pattern: "^pairreq_[A-Za-z0-9_-]{32}$",
  }),
  state: RawSchema({
    enum: ["pending", "approved", "denied", "expired", "cancelled"],
  }),
});

export const PairingRequestEnvelopeSchema = ExactObject(
  {
    kind: Type.Literal("aiden-pairing-request-v1"),
    protocolVersion: Type.Literal(1),
    requestId: Type.String({
      pattern: "^pairreq_[A-Za-z0-9_-]{32}$",
    }),
    expiresAt: Type.String({
      format: "date-time",
    }),
    hostPublicKey: Type.String({
      pattern: "^[A-Za-z0-9_-]{43}$",
    }),
    salt: Type.String({
      pattern: "^[A-Za-z0-9_-]{22}$",
    }),
    nonce: Type.String({
      pattern: "^[A-Za-z0-9_-]{16}$",
    }),
    ciphertext: Type.String({
      minLength: 2,
      maxLength: 10923,
      pattern: "^[A-Za-z0-9_-]+$",
    }),
    tag: Type.String({
      pattern: "^[A-Za-z0-9_-]{22}$",
    }),
  },
  {
    description:
      'The approved grant sealed to the requester\'s X25519 key with a fresh host ephemeral key. key = HKDF-SHA256(X25519(hostEphemeral, requesterPublicKey), salt, "aiden-pairing-request-v1\\n" + requestId + "\\n" + requesterPublicKey + "\\n" + hostPublicKey, 32); AES-256-GCM with AAD "aiden-pairing-request-v1\\n" + requestId + "\\n" + expiresAt. The plaintext is {kind: "aiden-pairing-grant-v1", requestId, trust, exchange} where trust is a PairingTrust and exchange is a PairingExchangeResponse.',
  },
);

export const EventLoopStallSchema = ExactObject(
  {
    detectedAt: Type.String({
      format: "date-time",
      minLength: 1,
      maxLength: 64,
    }),
    durationMs: Type.Number({
      exclusiveMinimum: 0,
    }),
    loadAverage: Type.Optional(
      Type.Number({
        exclusiveMinimum: 0,
      }),
    ),
    cpuCount: Type.Integer({
      minimum: 1,
    }),
  },
  {
    description:
      "Optional host-freeze summary reported on reconnect after a noticeable main-process event-loop stall.",
  },
);

export const HostHealthSchema = ExactObject(
  {
    ok: Type.Literal(true),
    protocolVersion: Type.Literal(1),
    instanceId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    displayName: Type.String({
      minLength: 1,
      maxLength: 80,
    }),
    platform: Type.Optional(
      RawSchema({
        enum: ["mac", "linux", "windows"],
      }),
    ),
    contractRevision: Type.Integer({
      minimum: 19,
    }),
    pairingRequests: Type.Boolean({
      description:
        "Whether this host accepts desktop pairing requests right now. Only a host at contract revision 20 or newer serves /pairing/requests, so requesters also check contractRevision.",
    }),
    lastEventLoopStall: Type.Optional(SchemaRef("EventLoopStall")),
  },
  {
    description:
      "Contract revision 19 opt-in host descriptor from GET /health?detail=host. Every field is non-secret and grants nothing.",
  },
);

export const ServerHostSchema = ExactObject(
  {
    platform: RawSchema({
      enum: ["darwin", "linux", "other"],
    }),
    kind: RawSchema({
      enum: ["desktop", "server"],
    }),
  },
  {
    description:
      "Contract revision 71: what kind of computer answers. desktop is the Aiden app; server is the headless aiden serve. Clients treat an unknown platform as other.",
  },
);

export const KeepAwakeStatusSchema = ExactObject(
  {
    revision: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    supported: Type.Boolean(),
    enabled: Type.Boolean(),
    active: Type.Optional(
      Type.Boolean({
        description:
          "Present only on supported hosts that can tell: whether the computer is being held awake now.",
      }),
    ),
  },
  {
    description:
      "Contract revision 71: whether this computer stays awake while Aiden works on scheduled tasks and Bots. enabled is always false where supported is false.",
    if: {
      properties: {
        supported: {
          const: false,
        },
      },
    },
    then: {
      properties: {
        enabled: {
          const: false,
        },
      },
      not: {
        required: ["active"],
      },
    },
  },
);

export const KeepAwakeUpdateSchema = ExactObject(
  {
    enabled: Type.Boolean(),
    confirmedForeground: Type.Literal(true),
  },
  {
    description:
      "Contract revision 71. confirmedForeground says the person turned the switch in the foreground; a request without it is refused with permission_confirmation_required.",
  },
);

export const CurrentRunPromptResponseSchema = ExactObject(
  {
    protocolVersion: Type.Literal(1),
    chatId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    runId: RawSchema({
      type: ["string", "null"],
      minLength: 1,
      maxLength: 128,
    }),
    state: RawSchema({
      oneOf: [
        {
          $ref: "#/components/schemas/RunState",
        },
        {
          type: "null",
        },
      ],
    }),
    approvals: Type.Array(
      RawSchema({
        type: "object",
      }),
    ),
    questions: Type.Array(
      RawSchema({
        type: "object",
      }),
    ),
  },
  {
    description:
      "Contract revision 74. Direct snapshot of pending approvals and questions on a chat's current run.",
  },
);

export const ServerPairingSchemas: Record<string, TSchema> = {
  ProviderCreation: ProviderCreationSchema,
  ProviderCreationModel: ProviderCreationModelSchema,
  ProviderCreationReceipt: ProviderCreationReceiptSchema,
  Health: HealthSchema,
  PairingBootstrap: PairingBootstrapSchema,
  PairingTrust: PairingTrustSchema,
  PairingPayload: PairingPayloadSchema,
  ManualPairingBootstrap: ManualPairingBootstrapSchema,
  PairingExchangeRequest: PairingExchangeRequestSchema,
  PairingExchangeResponse: PairingExchangeResponseSchema,
  PeerRoute: PeerRouteSchema,
  Server: ServerSchema,
  DeviceIdentityRequest: DeviceIdentityRequestSchema,
  DeviceIdentityResponse: DeviceIdentityResponseSchema,
  DeviceCapabilitiesUpdateRequest: DeviceCapabilitiesUpdateRequestSchema,
  DeviceCapabilitiesUpdateResponse: DeviceCapabilitiesUpdateResponseSchema,
  SimulatorDevice: SimulatorDeviceSchema,
  SimulatorListing: SimulatorListingSchema,
  SimulatorDeviceRequest: SimulatorDeviceRequestSchema,
  SimulatorActionRequest: SimulatorActionRequestSchema,
  SimulatorOpenResponse: SimulatorOpenResponseSchema,
  SimulatorOk: SimulatorOkSchema,
  SimulatorSettings: SimulatorSettingsSchema,
  UsageTokens: UsageTokensSchema,
  UsageSummary: UsageSummarySchema,
  ProviderArtwork: ProviderArtworkSchema,
  Provider: ProviderSchema,
  SpendingStatus: SpendingStatusSchema,
  Spending: SpendingSchema,
  MemorySettings: MemorySettingsSchema,
  MemorySettingsMutation: MemorySettingsMutationSchema,
  ErrorCode: ErrorCodeSchema,
  ErrorDetails: ErrorDetailsSchema,
  ErrorEnvelope: ErrorEnvelopeSchema,
  PendingQuestionOption: PendingQuestionOptionSchema,
  PendingQuestionItem: PendingQuestionItemSchema,
  PendingQuestion: PendingQuestionSchema,
  ReadAloudSource: ReadAloudSourceSchema,
  ReadAloudStart: ReadAloudStartSchema,
  ReadAloudJob: ReadAloudJobSchema,
  ReadAloudStatus: ReadAloudStatusSchema,
  ReadAloudStop: ReadAloudStopSchema,
  ReadAloudStopped: ReadAloudStoppedSchema,
  ReadAloudAudio: ReadAloudAudioSchema,
  PairingRequestCreate: PairingRequestCreateSchema,
  PairingRequestCreated: PairingRequestCreatedSchema,
  PairingRequestReveal: PairingRequestRevealSchema,
  PairingRequestRevealed: PairingRequestRevealedSchema,
  PairingRequestStatus: PairingRequestStatusSchema,
  PairingRequestCancelled: PairingRequestCancelledSchema,
  PairingRequestEnvelope: PairingRequestEnvelopeSchema,
  EventLoopStall: EventLoopStallSchema,
  HostHealth: HostHealthSchema,
  ServerHost: ServerHostSchema,
  KeepAwakeStatus: KeepAwakeStatusSchema,
  KeepAwakeUpdate: KeepAwakeUpdateSchema,
  CurrentRunPromptResponse: CurrentRunPromptResponseSchema,
};
