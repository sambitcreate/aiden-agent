export const ServerPairingPaths: Record<string, Record<string, unknown>> = {
  "/providers": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "createProvider",
      "x-aiden-capability": "workspace:manage",
      "x-aiden-additional-capabilities": ["server:read"],
      "x-aiden-feature": "providers-create-v1",
      description:
        "Contract revision 22 (providers-create-v1). Create a custom provider on the paired host without contacting its endpoint. Credentials are write-only and stored encrypted on the host. Creation is scoped to the authenticated device and Idempotency-Key. Replays never overwrite an existing connection or rotate its key.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/ProviderCreation",
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Created provider or recovered creation receipt",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ProviderCreationReceipt",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/health": {
    get: {
      operationId: "health",
      description:
        "Unauthenticated readiness. Without a query the body is exactly {ok, protocolVersion}. Contract revision 19 adds the opt-in detail=host query, which returns the non-secret host descriptor that desktop controllers use to identify and group hosts. Any other query is invalid_request.",
      security: [],
      parameters: [
        {
          name: "detail",
          in: "query",
          required: false,
          schema: {
            enum: ["host"],
          },
        },
      ],
      responses: {
        "200": {
          description: "Minimal readiness, or the host descriptor when detail=host",
          content: {
            "application/json": {
              schema: {
                oneOf: [
                  {
                    $ref: "#/components/schemas/Health",
                  },
                  {
                    $ref: "#/components/schemas/HostHealth",
                  },
                ],
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/pairing/manual-bootstrap": {
    post: {
      operationId: "pairingManualBootstrap",
      security: [],
      description:
        "Returns the active pairing trust envelope encrypted under the locally displayed 100-bit setup code. The code is never sent in this request.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              maxProperties: 0,
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Sealed pairing trust envelope",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ManualPairingBootstrap",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/pairing/exchange": {
    post: {
      operationId: "pairingExchange",
      security: [],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/PairingExchangeRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Issued device credential",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/PairingExchangeResponse",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/server": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getServer",
      "x-aiden-capability": "server:read",
      responses: {
        "200": {
          description: "Safe server projection",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/Server",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/device/identity": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    patch: {
      operationId: "updateDeviceIdentity",
      "x-aiden-capability": "server:read",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/DeviceIdentityRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated presentation-only client-device label",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/DeviceIdentityResponse",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/device/capabilities": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "updateDeviceCapabilities",
      "x-aiden-capability": "server:read",
      description:
        "Additive post-pairing negotiation. The request body is capped at 1,024 bytes (413 payload_too_large above that); phones batch all missing advertised opt-ins into bodies of at most 960 UTF-8 bytes and fall back per-group on refusal or unexpected server/transport errors. accepts may name only members of the negotiable vocabulary (AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES): the progress grants, simulators:control and simulators:mobile, host:events and runs:*, and the display and route opt-ins such as the bot:* opt-ins, schedule:cards, chat:jobs and attachments:raw. An empty list, duplicates, unknown names, bot:read, bot:write and the other legacy grants fail closed with 400 invalid_request; those grants remain pairing-bound. Each name must also be served by this host: an unwired feature or route answers 404 not_found, a bot:* opt-in is granted only where serverCapabilities lists it for this device (paired with acceptsBotCapabilities), a name the device type may not hold answers 403 capability_denied (only a paired mac or linux device may request simulators:control or host:events; only a phone or tablet may request simulators:mobile), and app-controls:* answers 403 until paired-device chat controls are allowed. Nothing is granted unless every name passes. The response is the device's updated grant list, projected like GET /server: for a device sent serverCapabilities, any grant the host no longer advertises to it is left out (and kept on the device), so it stays within serverCapabilities. Compatibility: an older Aiden cannot load a device record holding simulators:control, so downgrading the serving Mac after a desktop negotiates it requires re-pairing that desktop.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated capability grants, filtered to what this host serves this device",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/DeviceCapabilitiesUpdateResponse",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/device/push": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    put: {
      operationId: "registerDevicePush",
      "x-aiden-capability": "push:alerts",
      description:
        "Contract revision 76. Register or update encrypted mobile push alerts for this paired phone. Requires push:alerts and Idempotency-Key.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["platform", "token", "previewKey", "preferences"],
              properties: {
                platform: {
                  type: "string",
                  enum: ["ios", "android"],
                },
                apnsEnvironment: {
                  type: "string",
                  enum: ["production", "development"],
                },
                token: {
                  type: "string",
                  minLength: 16,
                  maxLength: 4096,
                },
                previewKey: {
                  type: "string",
                  minLength: 44,
                  maxLength: 44,
                },
                preferences: {
                  type: "object",
                  required: [
                    "needsAnswer",
                    "responseReady",
                    "runFailed",
                    "botNeedsMe",
                    "scheduledTasks",
                    "showMessageText",
                  ],
                  properties: {
                    needsAnswer: {
                      type: "boolean",
                    },
                    responseReady: {
                      type: "boolean",
                    },
                    runFailed: {
                      type: "boolean",
                    },
                    botNeedsMe: {
                      type: "boolean",
                    },
                    scheduledTasks: {
                      type: "boolean",
                    },
                    showMessageText: {
                      type: "boolean",
                    },
                  },
                  additionalProperties: false,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Push registration saved",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["enabled", "pairing", "updatedAt"],
                properties: {
                  enabled: {
                    type: "boolean",
                  },
                  pairing: {
                    type: "string",
                  },
                  updatedAt: {
                    type: "string",
                    format: "date-time",
                  },
                },
                additionalProperties: false,
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    delete: {
      operationId: "unregisterDevicePush",
      "x-aiden-capability": "push:alerts",
      description:
        "Contract revision 76. Remove push registration for this paired phone. Requires push:alerts and Idempotency-Key.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "200": {
          description: "Push registration removed",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["enabled"],
                properties: {
                  enabled: {
                    type: "boolean",
                  },
                },
                additionalProperties: false,
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/device/push/test": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "sendDeviceTestPush",
      "x-aiden-capability": "push:alerts",
      description:
        "Contract revision 76. Queue a test push notification to this paired phone. Requires push:alerts and Idempotency-Key; returns 409 push_not_enabled when no registration exists.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "202": {
          description: "Test push queued",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["queued"],
                properties: {
                  queued: {
                    type: "boolean",
                  },
                },
                additionalProperties: false,
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/device/push/live-activities/{runId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "runId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
      },
    ],
    put: {
      operationId: "registerLiveActivityPushToken",
      "x-aiden-capability": "push:alerts",
      description:
        "Contract revision 76. Register an iOS Live Activity push token for an active run. Requires push:alerts, an active iOS push registration (409 push_not_enabled if unregistered; 400 invalid_request if non-iOS), chat:read, runs:observe, authorized access to the run's chat, and Idempotency-Key.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["token"],
              properties: {
                token: {
                  type: "string",
                  minLength: 32,
                  maxLength: 512,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "204": {
          description: "Live Activity token recorded",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    delete: {
      operationId: "removeLiveActivityPushToken",
      "x-aiden-capability": "push:alerts",
      description:
        "Contract revision 76. Remove an iOS Live Activity push token for a run. Requires push:alerts and Idempotency-Key.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "204": {
          description: "Live Activity token removed",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/models": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listModels",
      "x-aiden-capability": "chat:read",
      responses: {
        "200": {
          description: "Configured provider/model projection",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["providers", "defaults"],
                properties: {
                  providers: {
                    type: "array",
                    items: {
                      $ref: "#/components/schemas/Provider",
                    },
                  },
                  defaults: {
                    type: "object",
                    description:
                      "providerId and modelId of the model a new chat starts on. Contract revision 70 adds thinkingLevel, only while agentSlider is present and the default is exactly the host's last provider and model: the host's last level fitted to that model's levels, absent when the fit has none.",
                    properties: {
                      thinkingLevel: {
                        type: "string",
                        enum: ["off", "low", "medium", "high", "xhigh", "max"],
                      },
                    },
                    additionalProperties: {
                      type: "string",
                    },
                  },
                  agentSlider: {
                    $ref: "#/components/schemas/AgentSlider",
                  },
                },
                additionalProperties: false,
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/usage": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getUsageSummary",
      "x-aiden-capability": "server:read",
      parameters: [
        {
          name: "range",
          in: "query",
          required: true,
          schema: {
            enum: ["7d", "30d", "90d", "1y", "month", "all"],
          },
          description: "Contract revision 71 adds month: the host's local calendar month so far.",
        },
      ],
      responses: {
        "200": {
          description: "Privacy-safe aggregate usage from this Aiden Agent installation",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/UsageSummary",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/memory/settings": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getMemorySettings",
      "x-aiden-capability": "workspace:read",
      responses: {
        "200": {
          description: "Global memory settings",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/MemorySettings",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    patch: {
      operationId: "updateMemorySettings",
      "x-aiden-capability": "workspace:manage",
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/MemorySettingsMutation",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated global memory settings",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/MemorySettings",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/simulators": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listSimulators",
      "x-aiden-capability": "simulators:control",
      "x-aiden-any-capability": ["simulators:control", "simulators:mobile"],
      parameters: [
        {
          name: "chatId",
          in: "query",
          required: false,
          description:
            "Contract revision 26. A chat the device can read; adds chatDeviceIds to the listing.",
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[A-Za-z0-9._:-]+$",
          },
        },
      ],
      description:
        "Requires the negotiated simulators:control grant on a paired mac or linux device, or since contract revision 26 the simulators:mobile grant on an iphone or ipad; other devices are refused with capability_denied. Returns not_found when the serving Mac has no simulator feature. Lists the serving Mac's iOS Simulators and Android Emulators. While the owner has not turned on Share with paired Macs, sharing is false and devices is empty. Phones also need the owner's Share with Aiden On The Go consent. Phones may open iOS Simulators only; Android Emulators are listed for them as Open on your Mac to view. The optional chatId query (the only query accepted) also requires chat:read and a visible chat; the response then carries chatDeviceIds and the Mac never starts its hub for it. Phones also receive toolVersions.",
      responses: {
        "200": {
          description: "Simulator listing",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SimulatorListing",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/simulators/open": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "openSimulator",
      "x-aiden-capability": "simulators:control",
      "x-aiden-any-capability": ["simulators:control", "simulators:mobile"],
      description:
        "Requires the negotiated simulators:control grant on a paired mac or linux device, or since contract revision 26 the simulators:mobile grant on an iphone or ipad; other devices are refused with capability_denied. Returns not_found when the serving Mac has no simulator feature. Boots a listed simulator and starts its stream on the serving Mac. Sharing must be on. Phones also need the owner's Share with Aiden On The Go consent. Phones may open only iOS Simulators; any other platform is capability_denied.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/SimulatorDeviceRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The opened simulator",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SimulatorOpenResponse",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/simulators/shutdown": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "shutdownSimulator",
      "x-aiden-capability": "simulators:control",
      "x-aiden-any-capability": ["simulators:control", "simulators:mobile"],
      description:
        "Requires the negotiated simulators:control grant on a paired mac or linux device, or since contract revision 26 the simulators:mobile grant on an iphone or ipad; other devices are refused with capability_denied. Returns not_found when the serving Mac has no simulator feature. Shuts down a listed simulator on the serving Mac. Phones also need the owner's Share with Aiden On The Go consent.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/SimulatorDeviceRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Shut down",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SimulatorOk",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/simulators/settings": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "getSimulatorSettings",
      "x-aiden-capability": "simulators:control",
      description:
        "Desktop-only. Requires the negotiated simulators:control grant on a paired mac or linux device; other devices are refused with capability_denied. Returns not_found when the serving Mac has no simulator feature. Reads a listed simulator's settings. Contract revision 26: phones holding simulators:mobile are refused with capability_denied.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/SimulatorDeviceRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Settings snapshot",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SimulatorSettings",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/simulators/action": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "runSimulatorAction",
      "x-aiden-capability": "simulators:control",
      description:
        "Desktop-only. Requires the negotiated simulators:control grant on a paired mac or linux device; other devices are refused with capability_denied. Returns not_found when the serving Mac has no simulator feature. Runs one control action on a listed simulator. Contract revision 26: phones holding simulators:mobile are refused with capability_denied.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/SimulatorActionRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated settings snapshot",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SimulatorSettings",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/simulators/hub/{hubPath}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "hubPath",
        in: "path",
        required: true,
        description:
          "An allowlisted hub path. It spans several segments, for example vendor/serve-sim/helper/{udid}/stream.avcc or vendor/serve-emu/api/fold. serve-emu paths other than its device list and health must name exactly one listed device as ?device=.",
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 512,
        },
      },
    ],
    get: {
      operationId: "relaySimulatorHub",
      "x-aiden-capability": "simulators:control",
      "x-aiden-any-capability": ["simulators:control", "simulators:mobile"],
      description:
        "Requires the negotiated simulators:control grant on a paired mac or linux device, or since contract revision 26 the simulators:mobile grant on an iphone or ipad; other devices are refused with capability_denied. Returns not_found when the serving Mac has no simulator feature. Relays an allowlisted path of the serving Mac's loopback simulator hub: the stream page assets and frame stream (GET or HEAD), and the per-device helper, serve-emu video and gesture, and device list WebSockets (GET with Upgrade). Location headers are never relayed. A device may hold at most 8 open relays; more are refused with handle_capacity. Device-scoped paths must name a simulator in the current listing. WebSocket upgrades authenticate the same bearer credential and reject any Origin header. The hub's exec route is never relayed. Relayed streams close when the owner turns sharing off or revokes the device. Phones also need the owner's Share with Aiden On The Go consent. Phones reach only vendor/serve-sim/helper/{udid}/stream.mjpeg, .../config, .../health and the helper WebSocket vendor/serve-sim/helper/ws?device={udid}; every other hub path, including every serve-emu route, is capability_denied for them.",
      responses: {
        "101": {
          description:
            "WebSocket upgrade for a listed simulator's helper stream or a listed emulator's stream",
        },
        "200": {
          description: "Relayed hub content",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    post: {
      operationId: "captureSimulatorScreenshot",
      "x-aiden-capability": "simulators:control",
      description:
        "Desktop-only. Requires the negotiated simulators:control grant on a paired mac or linux device; other devices are refused with capability_denied. Returns not_found when the serving Mac has no simulator feature. Only hubPath vendor/serve-sim/api/screenshot, vendor/serve-emu/api/screenshot, and vendor/serve-emu/api/fold accept POST. The iOS screenshot body names one listed simulator; the Android screenshot names its emulator in ?device= and takes no body; the fold body names a posture. The relay rebuilds each body from those fields alone and bounds the request to 1 KiB. serve-emu stream tuning (PUT and PATCH) is never relayed. Contract revision 26: phones holding simulators:mobile are refused with capability_denied.",
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              oneOf: [
                {
                  type: "object",
                  required: ["udid"],
                  properties: {
                    udid: {
                      type: "string",
                      minLength: 1,
                      maxLength: 128,
                      pattern: "^[A-Za-z0-9][A-Za-z0-9._-]*$",
                    },
                  },
                  additionalProperties: false,
                },
                {
                  type: "object",
                  required: ["posture"],
                  properties: {
                    posture: {
                      enum: ["closed", "opened"],
                    },
                  },
                  additionalProperties: false,
                },
              ],
            },
          },
        },
      },
      responses: {
        "200": {
          description: "PNG screenshot, or the emulator's fold state",
          content: {
            "image/png": {
              schema: {
                type: "string",
                format: "binary",
              },
            },
            "application/json": {
              schema: {
                type: "object",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/read-aloud": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getReadAloudSettingsStatus",
      "x-aiden-capability": "chat:read",
      description:
        "Requires tts-v1. Playback only; settings and credentials remain desktop-owned. No automatic synthesis retry.",
      responses: {
        "200": {
          description: "ReadAloudStatus",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ReadAloudStatus",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/host/events": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "hostEvents",
      description:
        "Contract revision 19 host feed (host-events-v1), granted to paired mac and linux devices only. The first event is a snapshot of every chat summary, workspace (with an optional credential-free repository identity) and, for bot:read devices, Bot. Later events upsert or remove one chat, workspace or Bot, or report a run.state change. Event ids are <epoch>:<sequence>; a missing, foreign-epoch or expired cursor (more than 1,000 events or 8 MiB behind) receives a fresh snapshot instead of a replay. A snapshot larger than 256 KiB arrives as consecutive snapshot frames: every frame but the last carries partial: true and no SSE id, and only the final frame carries the id, so an interrupted snapshot is retried whole on resume. A heartbeat comment is sent every 15 seconds. The feed never reads transcripts. Since revision 52, right after a runs:observe device's snapshot the host also sends that device a run.state (with attentionSummary) for each run still waiting; those entries take sequences every other device skips, and each pass uses at most half the journal's event and byte retention.",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "host:events",
      parameters: [
        {
          name: "Last-Event-ID",
          in: "header",
          required: false,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[\\x21-\\x7e]{1,128}$",
          },
        },
        {
          name: "after",
          in: "query",
          required: false,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[\\x21-\\x7e]{1,128}$",
          },
        },
      ],
      "x-aiden-sse-event": {
        $ref: "#/components/schemas/HostFeedEvent",
      },
      responses: {
        "200": {
          description: "Resumable event stream",
          content: {
            "text/event-stream": {
              schema: {
                type: "string",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/pairing/requests": {
    post: {
      operationId: "createPairingRequest",
      security: [],
      description:
        "Contract revision 20 (pairing-requests-v1). Unauthenticated; no bearer credential or Aiden-Protocol-Version header. Requests carrying an Origin header are refused. A mac or linux desktop asks this host to pair. Accepted only while the host's Accept connection requests setting is on (403 pairing_closed otherwise); iphone and ipad requesters receive 403 capability_denied. At most 5 requests per source and 20 overall per minute, 8 open requests overall and 2 per source (429 rate_limited with details.retryAfterSeconds). The request expires 120 s after creation.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/PairingRequestCreate",
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Created connection request",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/PairingRequestCreated",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/pairing/requests/{requestId}/reveal": {
    post: {
      operationId: "revealPairingRequest",
      security: [],
      description:
        "Contract revision 20 (pairing-requests-v1). Unauthenticated; no bearer credential or Aiden-Protocol-Version header. Requests carrying an Origin header are refused. One-shot commit/reveal step: the requester sends its nonce and receives the host nonce committed to by hostCommitment. The host shows its approval prompt only after this call. A second reveal is 409 pairing_already_used; an unknown request or a wrong or missing secret is 404 not_found.",
      parameters: [
        {
          name: "requestId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^pairreq_[A-Za-z0-9_-]{32}$",
          },
        },
        {
          $ref: "#/components/parameters/PairingRequestSecret",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/PairingRequestReveal",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Host nonce",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/PairingRequestRevealed",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/pairing/requests/{requestId}": {
    get: {
      operationId: "pollPairingRequest",
      security: [],
      description:
        "Contract revision 20 (pairing-requests-v1). Unauthenticated; no bearer credential or Aiden-Protocol-Version header. Requests carrying an Origin header are refused. Long-poll for at most 25 s; answers early on any state change. Only approved carries the sealed grant envelope. Terminal records are kept for 60 s, then 404 not_found. An unknown request or a wrong or missing secret is 404 not_found.",
      parameters: [
        {
          name: "requestId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^pairreq_[A-Za-z0-9_-]{32}$",
          },
        },
        {
          $ref: "#/components/parameters/PairingRequestSecret",
        },
      ],
      responses: {
        "200": {
          description: "Current request state",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/PairingRequestStatus",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    delete: {
      operationId: "cancelPairingRequest",
      security: [],
      description:
        "Contract revision 20 (pairing-requests-v1). Unauthenticated; no bearer credential or Aiden-Protocol-Version header. Requests carrying an Origin header are refused. Requester cancel. A denied, expired or cancelled request reports its state unchanged. Cancelling an approved request revokes its device and reports cancelled, even after the envelope was fetched. The cancel is acknowledged only once the revocation is recorded; otherwise it fails with internal_error and can be retried.",
      parameters: [
        {
          name: "requestId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^pairreq_[A-Za-z0-9_-]{32}$",
          },
        },
        {
          $ref: "#/components/parameters/PairingRequestSecret",
        },
      ],
      responses: {
        "200": {
          description: "State after cancellation",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/PairingRequestCancelled",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/spending/bots": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listBotSpending",
      "x-aiden-capability": "bot:read",
      description:
        "Contract revision 71. This spending period's spend for each Bot the device can see, read from the spending ledger (never the usage store). 404 on hosts without a spending ledger.",
      parameters: [
        {
          name: "period",
          in: "query",
          required: false,
          description: "Optional. Left out, it means current.",
          schema: {
            enum: ["current"],
          },
        },
      ],
      responses: {
        "200": {
          description: "Spend by Bot",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotSpendingList",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/server/keep-awake": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getKeepAwake",
      "x-aiden-capability": "schedule:read",
      description:
        "Contract revision 71. The keep-awake setting from scheduled task settings. 404 on hosts that don't offer it (aiden serve).",
      responses: {
        "200": {
          description: "Keep-awake status",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/KeepAwakeStatus",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    patch: {
      operationId: "updateKeepAwake",
      "x-aiden-capability": "schedule:write",
      description:
        "Contract revision 71. Turns keep-awake on or off. Refused with 400 where the computer can't keep itself awake.",
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/KeepAwakeUpdate",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated keep-awake status",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/KeepAwakeStatus",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
};
