export const BotsPaths: Record<string, Record<string, unknown>> = {
  "/bots": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listBots",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read"],
      parameters: [
        {
          name: "includeArchived",
          in: "query",
          required: false,
          schema: {
            type: "boolean",
            default: false,
          },
        },
      ],
      responses: {
        "200": {
          description:
            "Bounded Bot summaries and authoritative favorite order; instructions are omitted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotList",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    post: {
      operationId: "createBot",
      "x-aiden-provider-model-must-be-currently-available": true,
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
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
              $ref: "#/components/schemas/BotCreateRequest",
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Main-owned Bot created",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotDetail",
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
  "/bots/{botId}": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getBot",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read"],
      responses: {
        "200": {
          description: "Bot identity, editable guidance, avatar, and safe access view",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotDetail",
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
      operationId: "updateBotIdentity",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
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
              $ref: "#/components/schemas/BotIdentityPatch",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated authoritative Bot detail",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotDetail",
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
      operationId: "deleteBot",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
      ],
      responses: {
        "204": {
          description:
            "Bot permanently erased: chat, memory, instructions, routines, files and photo",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/bot-presets": {
    get: {
      operationId: "listBotPresets",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read"],
      responses: {
        "200": {
          description: "Starter Bot presets",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPresetList",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/from-preset": {
    post: {
      operationId: "createBotFromPreset",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "201": {
          description: "Existing preset Bot returned, or one created from the preset",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPresetCreateResult",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotPresetCreateRequest",
            },
          },
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/session": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getBotSession",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read"],
      parameters: [],
      responses: {
        "200": {
          description:
            "The Bot's one durable conversation: newest entries, in-flight partial and state",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotSession",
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
  "/bots/{botId}/session/entries": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getBotSessionEntries",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read"],
      description:
        "Revision 67. The entries just older than `before`, oldest first, projected exactly as this device's session is (the same opt-ins decide what shows). `before` must be an entry the device's current session holds; one it does not (another epoch, or an id it was never sent) is 409 operation_stale, and the client reads the session again. Pages fit the session's byte limit, so a page may hold fewer than `limit` entries; `hasOlder` is truthful. A host older than revision 67 answers 404.",
      parameters: [
        {
          name: "before",
          in: "query",
          required: true,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[A-Za-z0-9._:-]{1,128}$",
          },
        },
        {
          name: "limit",
          in: "query",
          required: false,
          schema: {
            type: "integer",
            minimum: 1,
            maximum: 200,
            default: 50,
          },
        },
      ],
      responses: {
        "200": {
          description: "One page of older entries",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotSessionEntriesPage",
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
  "/bots/{botId}/session/events": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "streamBotSessionEvents",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read"],
      parameters: [
        {
          name: "Last-Event-ID",
          in: "header",
          required: false,
          description:
            "Revision 73. Optional <epoch>:<seq> cursor from an in-memory live snapshot for bounded ring-journal resume; malformed, foreign-epoch, overflowed, or audience-changed cursors fall back transparently to a full snapshot.",
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[\\x21-\\x7e]{1,128}$",
          },
        },
      ],
      responses: {
        "200": {
          description:
            "Server-sent events: snapshot first, then partial, entry, state and closed frames",
          content: {
            "text/event-stream": {
              schema: {
                $ref: "#/components/schemas/BotSessionEvent",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      "x-aiden-event-stream": true,
      "x-aiden-event-epoch-seq": true,
    },
  },
  "/bots/{botId}/messages": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "sendBotMessage",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "chat:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "200": {
          description: "Message accepted (or deduped by Idempotency-Key)",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotMessageReceipt",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotMessageRequest",
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/attachments": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "uploadBotAttachment",
      description:
        "Contract revision 33, only on hosts announcing bot-attachments-v1. Stages one image or text file for this device's next message to the Bot. Since contract revision 50, a device holding attachments:raw may send one picture as its raw bytes instead, as on POST /chats/{chatId}/attachments. The reference is single-use, expires after ten minutes and is spent only by POST /bots/{botId}/messages for the same Bot and device.",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "chat:write"],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/AttachmentUpload",
            },
          },
          "image/png": {
            schema: {
              $ref: "#/components/schemas/RawAttachmentUpload",
            },
          },
          "image/jpeg": {
            schema: {
              $ref: "#/components/schemas/RawAttachmentUpload",
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Short-lived, single-use attachment reference",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/AttachmentReference",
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
  "/bots/{botId}/attachments/{attachmentId}": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    delete: {
      operationId: "removeBotAttachment",
      description:
        "Contract revision 33, only on hosts announcing bot-attachments-v1. Drops a staged upload the person removed before sending; an unknown reference is already gone.",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "chat:write"],
      parameters: [
        {
          name: "attachmentId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^att_[A-Za-z0-9_-]{43}$",
          },
        },
      ],
      responses: {
        "204": {
          description: "Temporary attachment removed",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/bots/{botId}/resume": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "resumeBotSession",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "200": {
          description: "Bot session state after resume",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotSessionState",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotResumeRequest",
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/dismiss": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "dismissBotSession",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "200": {
          description: "Bot session state after dismiss",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotSessionState",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              additionalProperties: false,
              maxProperties: 0,
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/queued/{submissionId}/withdraw": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        name: "submissionId",
        in: "path",
        required: true,
        description: "A queued message's submissionId, as the session's queued list names it.",
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 64,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "withdrawBotQueuedMessage",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "chat:write", "bot:activity"],
      description:
        "Revision 67. Take back one of the person's queued messages before its turn starts, as the host's own Remove does. Requires Idempotency-Key; a repeat replays the original receipt. withdrawn: it will not run. started: its turn already began, so it stays in the chat. gone: the host no longer has it, or it is a routine's input or the Bot's self-introduction, which are not the person's to take back. Needs bot:activity, the grant that shows the queue. A host older than revision 67, or one without Bot chat activity, answers 404.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              additionalProperties: false,
              maxProperties: 0,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "What became of the queued message",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotQueuedWithdrawReceipt",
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
  "/bots/{botId}/stop": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "stopBotSession",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "200": {
          description: "Bot session state after stop",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotSessionState",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              additionalProperties: false,
              maxProperties: 0,
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/questions/{waitId}/answer": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        name: "waitId",
        in: "path",
        required: true,
        description:
          "The waitId of the question the Bot is waiting on (BotSession.question.waitId).",
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 64,
          pattern: "^[A-Za-z0-9-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "answerBotQuestion",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      description:
        "Answers the Bot's quick-reply question. The Idempotency-Key is the request UUID: a repeat with the same key returns the same receipt. Another key for a question that is no longer waiting returns 409 question_expired.",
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
              $ref: "#/components/schemas/QuestionRespondRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description:
            "The answer was recorded for this question. A repeat with the same Idempotency-Key returns the same receipt.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotQuestionAnswerReceipt",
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
  "/bots/{botId}/handoffs/{waitId}/answer": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        name: "waitId",
        in: "path",
        required: true,
        description:
          "The waitId of the hand-off the Bot is waiting on (BotSession.handoff.waitId).",
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 64,
          pattern: "^[A-Za-z0-9-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "answerBotHandoff",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:handoffs"],
      description:
        "Contract revision 37. Done or Skip on the Bot's waiting hand-off. The Idempotency-Key is the request UUID: a repeat with the same key returns the same receipt. A hand-off that is no longer waiting returns 409 handoff_expired; an answer it does not accept returns 400 invalid_request, as does done on a sign_in hand-off, which is finished on the Mac. A host without the hand-off routes answers not_found; a device without bot:handoffs gets capability_denied.",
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
              $ref: "#/components/schemas/BotHandoffAnswerRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description:
            "The answer settled the hand-off. A repeat with the same Idempotency-Key returns the same receipt.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotHandoffAnswerReceipt",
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
  "/bots/{botId}/handoffs/{waitId}/open-on-mac": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        name: "waitId",
        in: "path",
        required: true,
        description:
          "The waitId of the hand-off the Bot is waiting on (BotSession.handoff.waitId).",
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 64,
          pattern: "^[A-Za-z0-9-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "openBotHandoffOnMac",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:handoffs"],
      description:
        "Contract revision 37. Brings the Bot's waiting hand-off forward on the Mac: its chat, and for a sign-in, or (contract revision 43) a step on the Bot's own browser or computer, that browser or computer. The body is an empty object. Idempotent per Idempotency-Key: a repeat returns the same receipt and never opens it twice. A hand-off that is no longer waiting returns 409 handoff_expired.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              additionalProperties: false,
              maxProperties: 0,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The Mac was asked to show the hand-off.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotHandoffOpenOnMacReceipt",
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
  "/bots/{botId}/spending": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getBotSpending",
      "x-aiden-capability": "bot:read",
      "x-aiden-feature": "spending-limits-v1",
      description:
        "Contract revision 47. What the Bot's monthly limit (its own or the default; the month starts on the owner's chosen day) allows and what it has spent, in US dollars. Only pay-as-you-go keys count; sign-ins and models on the Mac count as $0. spending is null when no limit applies. state is nearing from 80% of the allowed amount and reached at it.",
      responses: {
        "200": {
          description: "The spending status",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SpendingStatus",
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
  "/bots/{botId}/spending/allow-more": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "allowMoreBotSpending",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      "x-aiden-feature": "spending-limits-v1",
      description:
        "Contract revision 47. Allow more: adds the limit once more while the status is nearing or reached; a status still under its limit is returned unchanged. The body is an empty object. If-Match carries the status revision, so a repeated or crossed tap gets 409 revision_conflict (with currentRevision) instead of a second allowance. 404 when no limit applies.",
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
              type: "object",
              additionalProperties: false,
              maxProperties: 0,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The spending status after Allow more",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SpendingStatus",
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
  "/bots/{botId}/issues/{issueId}/act": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        name: "issueId",
        in: "path",
        required: true,
        description: "The id of the issue card the device is answering (BotSession.issues[].id).",
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "actOnBotIssue",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:issues"],
      description:
        "Contract revision 42. Carries out one action a Bot issue card offers. The Idempotency-Key is the request UUID: a repeat with the same key returns the same receipt and runs the host action once. done means the host carried it out and settled the card (open_chat and open_settings answer done without settling). not_open means the issue is gone or already settled. An unknown action kind, or an action the card never offered (409 operation_stale), records nothing for its key.",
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
              $ref: "#/components/schemas/BotIssueActRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The action ran, or nothing was open under that issue id.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotIssueActReceipt",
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
  "/bots/{botId}/pause": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "pauseBot",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:handoffs"],
      description:
        "Contract revision 37. Pauses the Bot: it takes no new turns, routines skip, and a running turn is closed and left interrupted. The body is an empty object. Idempotent per Idempotency-Key; pausing a paused Bot keeps the first pause. Writes to a paused Bot then return 409 bot_paused to devices holding bot:handoffs and 409 operation_stale to every other device.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              additionalProperties: false,
              maxProperties: 0,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The Bot's session state after the pause (paused).",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotSessionState",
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
      operationId: "unpauseBot",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:handoffs"],
      description:
        "Contract revision 37. Clears the pause. No body. An interrupted turn then waits for Resume. Idempotent per Idempotency-Key.",
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "200": {
          description: "The Bot's session state after the pause was cleared.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotSessionState",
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
  "/bots/{botId}/routines": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listBotRoutines",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read"],
      parameters: [],
      responses: {
        "200": {
          description: "Routines of this Bot",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutineList",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    post: {
      operationId: "createBotRoutine",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "201": {
          description: "Routine created",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutine",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotRoutineCreateRequest",
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/routines/{routineId}": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        $ref: "#/components/parameters/RoutineId",
      },
    ],
    patch: {
      operationId: "updateBotRoutine",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
      ],
      responses: {
        "200": {
          description: "Routine updated",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutine",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotRoutineUpdateRequest",
            },
          },
        },
      },
    },
    delete: {
      operationId: "deleteBotRoutine",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
      ],
      responses: {
        "204": {
          description: "Routine deleted",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/bots/{botId}/connection-requests": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "requestBotConnection",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "200": {
          description: "Mac notified to finish connecting the app",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConnectionRequestReceipt",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotConnectionRequest",
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/memory": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getBotMemory",
      description:
        "Contract revision 27 (bot-memory-v1). What the Bot remembers: its own notes (memory) and what it knows about the person (user). Reading it is a chat read. readable false means a memory file could not be read; only the clear edit is offered then.",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read"],
      parameters: [],
      responses: {
        "200": {
          description: "The Bot's memory",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotMemory",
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
  "/bots/{botId}/memory/edits": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "editBotMemory",
      description:
        "Contract revision 27 (bot-memory-v1). Replace or remove one entry by its content-addressed id, or clear both stores. A stale entry id is memory_entry_not_found (404); a replacement over the store's budget is memory_over_budget (422); one that looks like a password or an instruction to the Bot is memory_blocked (422); an empty or too long text is invalid_request (422).",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:write"],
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
              $ref: "#/components/schemas/BotMemoryEditRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The edit applied",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotMemoryEditResponse",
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
  "/bots/{botId}/routine-proposals/{proposalId}/respond": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        $ref: "#/components/parameters/ProposalId",
      },
    ],
    post: {
      operationId: "respondBotRoutineProposal",
      description:
        "Contract revision 27 (bot-proactive-v1). Accept creates the routine the Bot suggested (once, whichever device answers); dismiss records Not now. A repeated answer returns the settled status unchanged. An unknown proposal is routine_proposal_not_found (404).",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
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
              $ref: "#/components/schemas/BotRoutineProposalRespondRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The settled answer",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutineProposalRespondResult",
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
  "/bots/{botId}/routine-suggestions": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listBotRoutineSuggestions",
      description:
        "Contract revision 27 (bot-proactive-v1). Starter routines for a Bot with none: a Daily check-in that opens the routine editor prefilled. Empty once the Bot has any routine. Nothing is created until the person saves the routine.",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read"],
      parameters: [],
      responses: {
        "200": {
          description: "Routine suggestions",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutineSuggestionList",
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
  "/bots/routine-notifications": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listBotRoutineNotifications",
      description:
        "Contract revision 27 (bot-proactive-v1). Finished runs of Bot routines that notify: a visible reply or a failure (silent, skipped and duplicate runs are left out), newest first, at most 100. Previews are redacted. Clients poll on foreground and post one local notification per id; there is no push.",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read"],
      parameters: [
        {
          name: "since",
          in: "query",
          required: false,
          description:
            "Only notifications that became visible after this host time. Pass the previous response's now, the last completed millisecond included in that poll.",
          schema: {
            type: "string",
            format: "date-time",
          },
        },
      ],
      responses: {
        "200": {
          description: "Bot routine notifications",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutineNotificationList",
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
  "/bot-conversations": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listBotConversations",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read"],
      parameters: [
        {
          name: "cursor",
          in: "query",
          required: false,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
          },
        },
        {
          name: "query",
          in: "query",
          required: false,
          schema: {
            type: "string",
            maxLength: 200,
          },
        },
        {
          name: "botId",
          in: "query",
          required: false,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 160,
            pattern: "^[A-Za-z0-9._:-]+$",
          },
        },
        {
          name: "limit",
          in: "query",
          required: false,
          schema: {
            type: "integer",
            minimum: 1,
            maximum: 50,
            default: 30,
          },
        },
      ],
      responses: {
        "200": {
          description: "Newest-first bounded Bot conversation page",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConversationPage",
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
  "/bots/{botId}/chats": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "createBotChat",
      "x-aiden-canonical-chat-per-bot": true,
      "x-aiden-provider-model-must-be-currently-available": true,
      "x-aiden-provider-model-required-only-when-creating": true,
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "chat:write"],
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
              $ref: "#/components/schemas/BotChatCreateRequest",
            },
          },
        },
      },
      responses: {
        "201": {
          description:
            "Existing canonical Bot chat returned, or one authoritative chat created when absent; 201 is retained for v1 client compatibility",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotChatCreateResponse",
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
  "/bot-capabilities": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getBotCapabilityCatalog",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read"],
      parameters: [
        {
          $ref: "#/components/parameters/BotIdQuery",
        },
      ],
      responses: {
        "200": {
          description:
            "Safe opaque Bot capability catalog; no paths, credentials, headers, or fingerprints",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotCapabilityCatalog",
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
  "/bots/{botId}/capabilities": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    patch: {
      operationId: "updateBotAccess",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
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
              $ref: "#/components/schemas/BotAccessUpdateRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Authoritative Bot access policy after a revision-checked update",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotAccessView",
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
  "/bot-conversations/{chatId}/files": {
    parameters: [
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listBotConversationFiles",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "files:read",
      "x-aiden-capabilities": ["bot:read", "files:read"],
      responses: {
        "200": {
          description:
            "Bounded file index authorized against the Bot chat and current policy epoch",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/FileIndex",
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
  "/bot-conversations/{chatId}/files/{fileId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        name: "fileId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          pattern: "^file_[A-Za-z0-9_-]{43}$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "readBotConversationFile",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "files:read",
      "x-aiden-capabilities": ["bot:read", "files:read"],
      responses: {
        "200": {
          description:
            "Readable text document authorized against the Bot chat and current policy epoch",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/FileDocument",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    put: {
      operationId: "writeBotConversationFile",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "files:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "files:write"],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["content", "expectedVersion"],
              properties: {
                content: {
                  type: "string",
                  maxLength: 5242880,
                },
                expectedVersion: {
                  type: "string",
                  minLength: 1,
                  maxLength: 128,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Authoritative saved Bot-chat document",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/FileDocument",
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
  "/bots/{botId}/avatar": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    put: {
      operationId: "putBotAvatar",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotAvatarUploadRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Canonical normalized Bot avatar metadata",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotAvatarAsset",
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
      operationId: "deleteBotAvatar",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write"],
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
      ],
      responses: {
        "200": {
          description: "Bot detail after returning to the semantic avatar fallback",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotDetail",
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
  "/bots/{botId}/avatar/{assetRevision}": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/AssetRevision",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getBotAvatarContent",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read"],
      responses: {
        "200": {
          description: "Authenticated canonical Bot avatar content",
          headers: {
            "Cache-Control": {
              required: true,
              schema: {
                const: "no-store",
              },
            },
            "X-Content-Type-Options": {
              required: true,
              schema: {
                const: "nosniff",
              },
            },
          },
          content: {
            "image/png": {
              schema: {
                type: "string",
                contentEncoding: "binary",
                maxLength: 4194304,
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
  "/bots/{botId}/session/images/{entryId}": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        name: "entryId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,128}$",
        },
        description: "The id of a shared_image entry in the Bot's current session.",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getBotSessionImage",
      description:
        "Contract revision 45: the bytes of an image the Bot shared, while it is in the Bot's current conversation. 404 not_found once it is gone.",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:images"],
      responses: {
        "200": {
          description: "Authenticated shared image content",
          headers: {
            "Cache-Control": {
              required: true,
              schema: {
                const: "no-store",
              },
            },
            "X-Content-Type-Options": {
              required: true,
              schema: {
                const: "nosniff",
              },
            },
          },
          content: {
            "image/png": {
              schema: {
                type: "string",
                contentEncoding: "binary",
                maxLength: 8388608,
              },
            },
            "image/jpeg": {
              schema: {
                type: "string",
                contentEncoding: "binary",
                maxLength: 8388608,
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
  "/bots/{botId}/open-work": {
    get: {
      operationId: "botOpenWorkSnapshot",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:open-work"],
      responses: {
        "200": {
          description: "Open work response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotOpenWorkSnapshot",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      "x-aiden-capability": "bot:read",
    },
    post: {
      operationId: "botOpenWorkMutate",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:write", "bot:open-work"],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotOpenWorkMutation",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Open work response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotOpenWorkResult",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      "x-aiden-capability": "bot:write",
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/open-work/{itemId}/evidence/{kind}": {
    get: {
      operationId: "botOpenWorkEvidence",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "itemId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "kind",
          in: "path",
          required: true,
          schema: {
            type: "string",
            enum: ["source", "result"],
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:open-work"],
      responses: {
        "200": {
          description: "Open work response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotOpenWorkEvidence",
              },
            },
          },
        },
        "404": {
          description: "No retained evidence belongs to this work item",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      "x-aiden-capability": "bot:read",
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/watches": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listBotConnectorWatches",
      description:
        "Contract revision54; requires negotiated bot:watches. Source discovery is explicit. Mutations carry a stable UUID mutationId and existing-resource expectedRevision in JSON. No credentials, raw tools or executable configuration are accepted.",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "bot:watches"],
      responses: {
        "200": {
          description: "Connector watch result",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConnectorWatchList",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    post: {
      operationId: "createBotConnectorWatch",
      description:
        "Contract revision54; requires negotiated bot:watches. Source discovery is explicit. Mutations carry a stable UUID mutationId and existing-resource expectedRevision in JSON. No credentials, raw tools or executable configuration are accepted.",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:watches", "bot:write"],
      responses: {
        "201": {
          description: "Connector watch result",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConnectorWatch",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotConnectorWatchCreateRequest",
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/watches/sources": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "discoverBotConnectorWatchSources",
      description:
        "Contract revision54; requires negotiated bot:watches. Source discovery is explicit. Mutations carry a stable UUID mutationId and existing-resource expectedRevision in JSON. No credentials, raw tools or executable configuration are accepted.",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:watches", "bot:write"],
      responses: {
        "200": {
          description: "Connector watch result",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConnectorWatchSourceList",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              additionalProperties: false,
              properties: {},
              required: [],
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/watches/test": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "testBotConnectorWatch",
      description:
        "Contract revision54; requires negotiated bot:watches. Source discovery is explicit. Mutations carry a stable UUID mutationId and existing-resource expectedRevision in JSON. No credentials, raw tools or executable configuration are accepted.",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:watches", "bot:write"],
      responses: {
        "200": {
          description: "Connector watch result",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConnectorWatchTestResult",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotConnectorWatchTestRequest",
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/watches/{watchId}": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "watchId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          format: "uuid",
          pattern: "^[0-9a-fA-F-]{36}$",
          maxLength: 36,
        },
      },
    ],
    patch: {
      operationId: "updateBotConnectorWatch",
      description:
        "Contract revision54; requires negotiated bot:watches. Source discovery is explicit. Mutations carry a stable UUID mutationId and existing-resource expectedRevision in JSON. No credentials, raw tools or executable configuration are accepted.",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:watches", "bot:write"],
      responses: {
        "200": {
          description: "Connector watch result",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConnectorWatch",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotConnectorWatchUpdateRequest",
            },
          },
        },
      },
    },
    delete: {
      operationId: "deleteBotConnectorWatch",
      description:
        "Contract revision54; requires negotiated bot:watches. Source discovery is explicit. Mutations carry a stable UUID mutationId and existing-resource expectedRevision in JSON. No credentials, raw tools or executable configuration are accepted.",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:watches", "bot:write"],
      responses: {
        "200": {
          description: "Connector watch result",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConnectorWatchRemoval",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotConnectorWatchIdentityRequest",
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/watches/{watchId}/enabled": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "watchId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          format: "uuid",
          pattern: "^[0-9a-fA-F-]{36}$",
          maxLength: 36,
        },
      },
    ],
    post: {
      operationId: "enableBotConnectorWatch",
      description:
        "Contract revision54; requires negotiated bot:watches. Source discovery is explicit. Mutations carry a stable UUID mutationId and existing-resource expectedRevision in JSON. No credentials, raw tools or executable configuration are accepted.",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:watches", "bot:write"],
      responses: {
        "200": {
          description: "Connector watch result",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConnectorWatch",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotConnectorWatchEnableRequest",
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/watches/{watchId}/run": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "watchId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          format: "uuid",
          pattern: "^[0-9a-fA-F-]{36}$",
          maxLength: 36,
        },
      },
    ],
    post: {
      operationId: "runBotConnectorWatch",
      description:
        "Contract revision54; requires negotiated bot:watches. Source discovery is explicit. Mutations carry a stable UUID mutationId and existing-resource expectedRevision in JSON. No credentials, raw tools or executable configuration are accepted.",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:watches", "bot:write"],
      responses: {
        "200": {
          description: "Connector watch result",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotConnectorWatchRunResult",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotConnectorWatchIdentityRequest",
            },
          },
        },
      },
    },
  },
  "/bots/{botId}/routine-models/{routineId}": {
    get: {
      operationId: "botRoutineModelSettings",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "routineId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:routine-models"],
      responses: {
        "200": {
          description: "Routine model response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutineModelSettings",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    post: {
      operationId: "botRoutineModelSave",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "routineId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:routine-models", "bot:write"],
      responses: {
        "200": {
          description: "Routine model response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutineModelResult",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotRoutineModelSave",
            },
          },
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/routine-models/{routineId}/catalog": {
    get: {
      operationId: "botRoutineModelCatalog",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "routineId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:routine-models", "bot:write"],
      responses: {
        "200": {
          description: "Routine model response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutineModelCatalog",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/routine-models/{routineId}/runs": {
    get: {
      operationId: "botRoutineModelRuns",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "routineId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:routine-models"],
      responses: {
        "200": {
          description: "Routine model response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutineModelRuns",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/routine-resume-status": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "botExecutionResumeStatus",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:write", "bot:routine-models"],
      responses: {
        "200": {
          description:
            "Passive status for the person choosing Resume; it never acknowledges a charge or starts work.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotExecutionResumeStatus",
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
  "/bots/{botId}/routine-models": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "botRoutineModelDirectory",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "chat:read", "bot:routine-models"],
      responses: {
        "200": {
          description:
            "Owned routine identities only; no executable source configuration or private grants.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotRoutineModelDirectory",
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
  "/bots/{botId}/peers": {
    get: {
      operationId: "botPeerSettings",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "bot:peers"],
      "x-aiden-capability": "bot:read",
      responses: {
        "200": {
          description: "Bot messaging owner response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPeerSettings",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    post: {
      operationId: "botPeerMutate",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "bot:peers", "bot:write"],
      "x-aiden-capability": "bot:write",
      responses: {
        "200": {
          description: "Bot messaging owner response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPeerMutationResult",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotPeerMutation",
            },
          },
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/peers/catalog": {
    get: {
      operationId: "botPeerCatalog",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "bot:peers"],
      "x-aiden-capability": "bot:read",
      responses: {
        "200": {
          description: "Bot messaging owner response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPeerCatalog",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/peer-exchanges": {
    get: {
      operationId: "botPeerExchanges",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "bot:peers", "chat:read"],
      "x-aiden-capability": "bot:read",
      responses: {
        "200": {
          description: "Bot messaging owner response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPeerExchangeList",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/peer-exchanges/{exchangeId}": {
    get: {
      operationId: "botPeerExchange",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "exchangeId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "bot:peers", "chat:read"],
      "x-aiden-capability": "bot:read",
      responses: {
        "200": {
          description: "Bot messaging owner response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPeerExchangeDetail",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/peer-exchanges/{exchangeId}/stop": {
    post: {
      operationId: "botPeerStop",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "exchangeId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "bot:peers", "chat:read", "bot:write"],
      "x-aiden-capability": "bot:write",
      responses: {
        "200": {
          description: "Bot messaging owner response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPeerStopResult",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotPeerStopMutation",
            },
          },
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/{botId}/peer-exchanges/{exchangeId}/evidence/{kind}": {
    get: {
      operationId: "botPeerEvidence",
      parameters: [
        {
          name: "botId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "exchangeId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,160}$",
            minLength: 1,
            maxLength: 160,
          },
        },
        {
          name: "kind",
          in: "path",
          required: true,
          schema: {
            enum: ["source", "result"],
          },
        },
      ],
      "x-aiden-capabilities": ["bot:read", "bot:peers", "chat:read"],
      "x-aiden-capability": "bot:read",
      responses: {
        "200": {
          description: "Bot messaging owner response",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPeerEvidence",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
  },
  "/bots/messaging": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    put: {
      operationId: "updateBotMessaging",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:write", "bot:messaging"],
      parameters: [],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/BotMessagingSettings",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Authoritative Bot messaging settings",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotMessagingSettings",
              },
            },
          },
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
      summary: "Set whether Bots can message each other",
      description:
        "Revision 54. Requires bot:write and negotiated bot:messaging. Exact boolean enabled. Changes gate new sends only; accepted deliveries finish. No inference or catalog access.",
    },
  },
  "/bots/{botId}/allowed": {
    parameters: [
      {
        name: "botId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listBotAllowed",
      "x-aiden-capability": "bot:read",
      "x-aiden-capabilities": ["bot:read", "bot:allowed"],
      description:
        "Revision 57. Combined rules and selected folders, sorted newest date then ID, with opaque device-and-Bot-bound cursors. Pages of 50 share a complete immutable snapshot for 2 minutes. Cache: 64 snapshots globally, 4 per device, aggregate 8 MiB; over-capacity complete views are refused, never truncated. Unknown Bot is 404. Foreign, expired or evicted cursors are refreshable 400 invalid_request; restart without cursor.",
      parameters: [
        {
          name: "cursor",
          in: "query",
          required: false,
          schema: {
            type: "string",
            pattern: "^cur_[A-Za-z0-9_-]{43}$",
          },
        },
      ],
      responses: {
        "200": {
          description:
            "The first or requested immutable page, at most 50 rows. No private targets or authorization metadata.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotAllowedList",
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
  "/bots/{botId}/allowed/{entryId}/remove": {
    parameters: [
      {
        name: "botId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "entryId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 80,
          pattern: "^[A-Za-z0-9_-]+$",
        },
      },
    ],
    post: {
      operationId: "removeBotAllowed",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:allowed"],
      description:
        "Revision 57. Remove only this Bot entry. Exact empty JSON body, no query. Naturally idempotent; no Idempotency-Key required. Success including an already-gone entry invalidates this device/Bot snapshots and returns a fresh first page; load its subsequent pages. Never republishes consent or removes another Bot folder/root.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {},
              required: [],
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description:
            "The first or requested immutable page, at most 50 rows. No private targets or authorization metadata.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotAllowedList",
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
  "/bots/{botId}/plans/{planId}/respond": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        name: "planId",
        in: "path",
        required: true,
        description: "The exact plan ID returned by the Bot session.",
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 64,
          pattern: "^[A-Za-z0-9-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "respondBotPlan",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:plans"],
      description:
        "Revision 56. Respond to an exact plan with approve, not_now or stop. Requires Idempotency-Key. Duplicate success replays its original receipt. Unknown decision is 400 invalid_request. A settled, missing or expired plan is 409 plan_expired, a pre-effect refusal that leaves no durable rejected key. Transient errors permit retry with the same key and exact plan identity; first answer wins. Unwired hosts return 404. not_now returns stopped; other statuses come from the exact host plan.",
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
              $ref: "#/components/schemas/BotPlanRespondRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description:
            "The host authorized and settled the answer, or replayed its original receipt.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotPlanRespondReceipt",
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
  "/bots/{botId}/access-requests/{waitId}/answer": {
    parameters: [
      {
        $ref: "#/components/parameters/BotId",
      },
      {
        name: "waitId",
        in: "path",
        required: true,
        description: "The current access request waitId.",
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 64,
          pattern: "^[A-Za-z0-9-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "answerBotAccessRequest",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:access-requests"],
      description:
        "Revision 55. Answer an offered access choice. Requires Idempotency-Key; a repeat replays the receipt even after the card settles or a response is lost. An unoffered choice is 400 invalid_request. A settled or expired request is 409 access_request_expired. Unwired hosts return 404.",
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
              $ref: "#/components/schemas/BotAccessAnswerRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description:
            "The host authorized and settled the answer, or replayed its original receipt.",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BotAccessAnswerReceipt",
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
  "/bots/{botId}/settings-changes/{changeId}/respond": {
    parameters: [
      {
        name: "botId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "changeId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
    ],
    post: {
      operationId: "respondBotSettingsChange",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:settings-changes"],
      description:
        "Revision 61. Apply or Dismiss a held update_bot card, or Undo an applied-change receipt: exactly {decision}. Edit happens on the Mac. 409 revision_conflict with the Mac's message when the Bot's settings moved; an Undo the Mac cannot make answers 200 with status undo_refused. Returns {changeId, status, message?}. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                decision: {
                  type: "string",
                  enum: ["apply", "dismiss", "undo"],
                },
              },
              required: ["decision"],
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The answer.",
          content: {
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
  "/bots/{botId}/skill-proposals/{proposalId}/respond": {
    parameters: [
      {
        name: "botId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "proposalId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
    ],
    post: {
      operationId: "respondBotSkillProposal",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:suggestions"],
      description:
        "Revision 61. Add or Not now on a skill suggestion: exactly {decision}. 404 not_found when it is no longer waiting. Returns {proposalId, status}. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                decision: {
                  type: "string",
                  enum: ["add", "dismiss"],
                },
              },
              required: ["decision"],
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The answer.",
          content: {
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
  "/bots/{botId}/lessons/{lessonId}/respond": {
    parameters: [
      {
        name: "botId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "lessonId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
    ],
    post: {
      operationId: "respondBotLesson",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:suggestions"],
      description:
        "Revision 61. Keep or Not now on a lesson card: exactly {decision}. Returns {lessonId, status}. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                decision: {
                  type: "string",
                  enum: ["keep", "dismiss"],
                },
              },
              required: ["decision"],
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The answer.",
          content: {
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
  "/bots/{botId}/lessons/{lessonId}/remove": {
    parameters: [
      {
        name: "botId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "lessonId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
    ],
    post: {
      operationId: "removeBotLesson",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:suggestions"],
      description:
        "Revision 61. Undo on a Learned line: the lesson is retired. Exact empty body. Returns {lessonId, status: retired}. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {},
              required: [],
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The answer.",
          content: {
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
  "/bots/{botId}/learning/{changeId}/undo": {
    parameters: [
      {
        name: "botId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "changeId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
    ],
    post: {
      operationId: "undoBotLearning",
      "x-aiden-capability": "bot:write",
      "x-aiden-capabilities": ["bot:read", "bot:write", "bot:suggestions"],
      description:
        "Revision 61. Undo on a memory tidy line. Exact empty body. 409 revision_conflict when the memory changed since. Returns {changeId, undone: true}. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {},
              required: [],
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The answer.",
          content: {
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
};
