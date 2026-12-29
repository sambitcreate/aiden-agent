export const ChatsPaths: Record<string, Record<string, unknown>> = {
  "/chat-summaries": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listChatSummaries",
      description:
        "Returns a transcript-free frozen page of regular chat metadata, ordered by updatedAt descending and then chat ID ascending. Cursors are opaque, integrity protected, expire after five minutes, and never restart pagination implicitly.",
      "x-aiden-capability": "chat:read",
      parameters: [
        {
          name: "limit",
          in: "query",
          required: false,
          schema: {
            type: "integer",
            minimum: 1,
            maximum: 200,
            default: 100,
          },
        },
        {
          name: "cursor",
          in: "query",
          required: false,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 512,
          },
        },
      ],
      responses: {
        "200": {
          description: "Transcript-free chat summary page",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatSummaryPage",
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
  "/chats": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listChats",
      "x-aiden-capability": "chat:read",
      parameters: [
        {
          name: "workspaceId",
          in: "query",
          required: false,
          schema: {
            type: "string",
          },
        },
      ],
      responses: {
        "200": {
          description: "Chat list",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["chats"],
                properties: {
                  chats: {
                    type: "array",
                    items: {
                      $ref: "#/components/schemas/Chat",
                    },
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
    post: {
      operationId: "createChat",
      "x-aiden-capability": "chat:write",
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
              required: ["workspaceId"],
              properties: {
                workspaceId: {
                  type: "string",
                },
                providerId: {
                  type: "string",
                },
                modelId: {
                  type: "string",
                },
                noWorkspace: {
                  type: "boolean",
                  const: true,
                  description:
                    "Contract revision 51. Sent by a phone starting a chat under Chats (workspaceId names a hidden No workspace record): the host saves the chat in a hidden folder of its own, a fresh one when the named record already holds a chat. Without it the chat stays in the workspace named.",
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Chat created",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/Chat",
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
  "/chats/{chatId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getChat",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      responses: {
        "200": {
          description: "Chat snapshot",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/Chat",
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
      operationId: "updateChat",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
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
              required: ["title"],
              properties: {
                title: {
                  type: "string",
                  minLength: 1,
                  maxLength: 200,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated chat",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/Chat",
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
      operationId: "deleteChat",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
      ],
      responses: {
        "204": {
          description: "Chat removed",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/chats/{chatId}/read": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "markChatRead",
      description:
        "Record that this device displayed the chat through a persisted message, clearing its unread marker on every surface. Markers only move forward, so stale or duplicate reports are harmless no-ops; an unknown throughMessageId never advances the marker. Without throughMessageId the marker covers the newest persisted message. Available only when the server advertises chat-read-state-v1.",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                throughMessageId: {
                  type: "string",
                  minLength: 1,
                  maxLength: 128,
                  pattern: "^[A-Za-z0-9._:-]+$",
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "204": {
          description: "Read report accepted",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/chats/{chatId}/triage": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "setChatTriage",
      description:
        "Pin, mark done or snooze a chat in the Inbox. Each field present is set and the others are kept (last writer wins per field); snoozeUntil null wakes the chat. The acting device computes snooze presets in its own time zone and sends an absolute time. With ifRevision, the write lands only when the chat's triage revision still matches (0 for a chat with no triage), so an Undo never overwrites a newer change; a mismatch answers 409 revision_conflict with currentRevision. Triage lives outside the chat and never changes its revision. Bot chats are refused. Available only when the server advertises chat-triage-v1.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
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
              type: "object",
              minProperties: 1,
              properties: {
                pinned: {
                  type: "boolean",
                },
                done: {
                  type: "boolean",
                },
                restoreDoneAt: {
                  type: "string",
                  format: "date-time",
                  maxLength: 40,
                  description:
                    "Original Done time to restore on Undo. Requires done=true and ifRevision.",
                },
                snoozeUntil: {
                  oneOf: [
                    {
                      type: "string",
                      format: "date-time",
                      maxLength: 40,
                    },
                    {
                      type: "null",
                    },
                  ],
                },
                ifRevision: {
                  type: "integer",
                  minimum: 0,
                },
              },
              dependentSchemas: {
                restoreDoneAt: {
                  required: ["done", "ifRevision"],
                  properties: {
                    done: {
                      const: true,
                    },
                  },
                },
              },
              anyOf: [
                {
                  required: ["pinned"],
                },
                {
                  required: ["done"],
                },
                {
                  required: ["snoozeUntil"],
                },
              ],
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The chat's triage after the write",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatTriage",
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
  "/chats/{chatId}/move": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "moveChat",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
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
              type: "object",
              required: ["workspaceId", "confirmedForeground"],
              properties: {
                workspaceId: {
                  type: "string",
                  minLength: 1,
                  maxLength: 128,
                },
                confirmedForeground: {
                  const: true,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Chat moved to the selected workspace",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/Chat",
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
  "/chats/{chatId}/worktree": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "moveChatToNewWorktree",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      "x-aiden-capabilities": ["chat:write", "git:write", "chat:new-worktree"],
      description:
        "Contract revision 53. New worktree for a phone's first message: the Mac makes a managed worktree from the chat's workspace (from the repository's default branch, fetched from its remote when there is one) on a branch named from text (aiden/<first words>), then moves the still-empty chat into the worktree's workspace and returns it. Send the turn afterwards as usual. One worktree per chat. For 24 hours the same Idempotency-Key and body replay a 200 answer as it was; after a refusal the key is settled and a same-key retry answers 409 internal_error, not the first refusal, so a client mints a new key after any answer. An empty chat already in the worktree this route made for it answers 200 with it whatever the revision or key. 409 revision_conflict for a stale If-Match, checked again at the move; 409 operation_stale when the chat already has messages; 409 git_capability_denied when Git could not make it (the message says why, without a path); 409 workspace_unavailable when the workspace has no folder or no access. It can take a while when the base is fetched.",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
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
              type: "object",
              required: ["text"],
              properties: {
                text: {
                  type: "string",
                  minLength: 1,
                  maxLength: 4000,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The chat, now in the new worktree's workspace",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["chat", "branch"],
                properties: {
                  chat: {
                    $ref: "#/components/schemas/Chat",
                  },
                  branch: {
                    type: "string",
                    minLength: 1,
                    maxLength: 200,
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
  "/chats/{chatId}/fork": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "forkChat",
      description:
        "Contract revision 21 fork (chat-fork-v1). Creates a new chat in the same workspace from one message of a regular chat. position after keeps everything through the chosen settled assistant reply; position before keeps everything before the chosen user prompt and returns that prompt as prefill so the device can edit and resend it in the fork, with its attachments restaged for this device. A summary request (chat-fork-summary-v1) starts the fork with a pending summary of what followed the cut in the source. Bot chats are not forked (not_found). An ineligible message is invalid_request, a busy source is operation_in_progress, and a fork too large to copy is payload_too_large. Contract revision 64 (chat:continue-in-new-chat, which the device must hold): the body { continueIn: { workspaceId } } continues a chat whose workspace folder is gone in a new chat in that workspace, or in No workspace when it names a hidden noWorkspace record. The fork keeps everything through the newest assistant reply (forkedFrom.position after), carries no prefill, and leaves the original chat as it is. A chat whose folder is present, the chat's own workspace, the Assistant, or a chat with no reply yet is invalid_request; an unknown workspace is not_found; a destination whose own folder is missing too is a non-retryable operation_in_progress whose message says so.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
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
              $ref: "#/components/schemas/ChatForkRequest",
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Fork created",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatForkResult",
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
  "/chats/{chatId}/fork-summary/{action}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "chatForkSummaryAction",
      description:
        "Contract revision 21 fork summary actions (chat-fork-summary-v1). retry asks for a failed summary again with the same focus, skip continues without the summary (the fork becomes a plain fork), and both return the Chat. cancel stops a running summary, which becomes failed, and returns ChatForkSummaryCancel. A chat without a fork summary is not_found; a summary that moved on (finished, retried or cancelled elsewhere) is revision_conflict.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          name: "action",
          in: "path",
          required: true,
          schema: {
            enum: ["retry", "skip", "cancel"],
          },
        },
      ],
      responses: {
        "200": {
          description: "Summary action applied",
          content: {
            "application/json": {
              schema: {
                oneOf: [
                  {
                    $ref: "#/components/schemas/Chat",
                  },
                  {
                    $ref: "#/components/schemas/ChatForkSummaryCancel",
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
  "/chats/{chatId}/tasks": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getChatTasks",
      description:
        "Authoritative bounded task-progress snapshot for one chat. Requires the negotiated tasks:read grant in addition to chat:read.",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      "x-aiden-capabilities": ["chat:read", "tasks:read"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
      ],
      responses: {
        "200": {
          description: "Canonical chat task projection",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatTaskProgress",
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
  "/chats/{chatId}/agents": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getChatAgents",
      description:
        "Authoritative bounded delegated-agent roster for one chat's active or most recent turn. Requires the negotiated agents:read grant in addition to chat:read.",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      "x-aiden-capabilities": ["chat:read", "agents:read"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          $ref: "#/components/parameters/PublicTurnId",
        },
      ],
      responses: {
        "200": {
          description: "Canonical chat agent roster",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatAgentRoster",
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
  "/chats/{chatId}/agents/{agentId}/interrupt": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "interruptChatAgent",
      description:
        "Stop one running delegated agent in the chat's active turn through the Mac's own subagent stop path, then return the refreshed current-turn roster. Available only when /server.features advertises chat-agent-interrupt-v1. Requires chat:write plus the negotiated agents:read grant; retained Bot chats additionally require bot:write. The agent is addressed only by its public agentId. An already-finished or abandoned agent is an idempotent no-op that returns the roster; an unknown agentId returns not_found; a running agent whose Mac-side control is no longer available (for example a legacy run) returns operation_stale. The request has no body.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      "x-aiden-capabilities": ["chat:write", "agents:read"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          $ref: "#/components/parameters/AgentId",
        },
      ],
      responses: {
        "200": {
          description: "Refreshed current-turn chat agent roster",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatAgentRoster",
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
  "/chats/{chatId}/agents/{agentId}/steer": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "steerChatAgent",
      description:
        "Contract revision 73 (agents:control-v1): deliver live steering guidance (1..8000 non-empty characters) to an active delegated agent addressed by its public agentId, then return the refreshed agent roster. Requires chat:write, agents:read, and negotiated agents:control-v1.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      "x-aiden-capabilities": ["chat:write", "agents:read", "agents:control-v1"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          $ref: "#/components/parameters/AgentId",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["instruction"],
              additionalProperties: false,
              properties: {
                instruction: {
                  type: "string",
                  minLength: 1,
                  maxLength: 8000,
                },
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Refreshed chat agent roster",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatAgentRoster",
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
  "/chats/{chatId}/agents/{agentId}/retry": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "retryChatAgent",
      description:
        "Contract revision 73 (agents:control-v1): re-run a finished delegated agent with freshly resolved authority, then return the refreshed agent roster. Requires chat:write, agents:read, and negotiated agents:control-v1.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      "x-aiden-capabilities": ["chat:write", "agents:read", "agents:control-v1"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          $ref: "#/components/parameters/AgentId",
        },
      ],
      responses: {
        "200": {
          description: "Refreshed chat agent roster",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatAgentRoster",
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
  "/chats/{chatId}/agents/{agentId}/detach": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "detachChatAgent",
      description:
        "Contract revision 73 (agents:control-v1): detach an eligible active depth-1 fresh foreground delegated agent into the background lane, then return the refreshed agent roster. Requires chat:write, agents:read, and negotiated agents:control-v1.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      "x-aiden-capabilities": ["chat:write", "agents:read", "agents:control-v1"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          $ref: "#/components/parameters/AgentId",
        },
      ],
      responses: {
        "200": {
          description: "Refreshed chat agent roster",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatAgentRoster",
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
  "/chats/{chatId}/workflows/{workflowId}/resume": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "resumeChatWorkflow",
      description:
        "Contract revision 80 (agents:workflow-resume-v1): resume an interrupted, failed, partial, or stopped workflow addressed solely by projection-minted opaque public workflowId scoped to chatId, running the host's non-negotiable 5-step pre-resume gate, then return the refreshed agent roster. Requires chat:write, agents:read, agents:workflows-v1, and negotiated agents:workflow-resume-v1.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      "x-aiden-capabilities": [
        "chat:write",
        "agents:read",
        "agents:workflows-v1",
        "agents:workflow-resume-v1",
      ],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          $ref: "#/components/parameters/WorkflowId",
        },
      ],
      responses: {
        "200": {
          description: "Refreshed chat agent roster",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatAgentRoster",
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
  "/chats/{chatId}/agents/{agentId}/discard-worktree": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "discardChatAgentWorktree",
      description:
        "Contract revision 73 (agents:control-v1): permanently discard a finished delegated agent's retained dirty or committed managed worktree after explicit confirmation ({ confirmed: true }), then return the refreshed agent roster. Requires chat:write, agents:read, and negotiated agents:control-v1.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      "x-aiden-capabilities": ["chat:write", "agents:read", "agents:control-v1"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          $ref: "#/components/parameters/AgentId",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["confirmed"],
              additionalProperties: false,
              properties: {
                confirmed: {
                  type: "boolean",
                  const: true,
                },
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Refreshed chat agent roster",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatAgentRoster",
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
  "/chats/{chatId}/agents/{agentId}/questions/{questionId}/answer": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "answerChatAgentQuestion",
      description:
        "Contract revision 74 (agents:questions-v1): answer a pending blocking question from a delegated agent addressed solely by projection-minted public agentId and questionId, then return the refreshed agent roster. Requires chat:write, agents:read, and negotiated agents:questions-v1.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      "x-aiden-capabilities": ["chat:write", "agents:read", "agents:questions-v1"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          $ref: "#/components/parameters/AgentId",
        },
        {
          $ref: "#/components/parameters/QuestionId",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["reply"],
              additionalProperties: false,
              properties: {
                reply: {
                  type: "string",
                  minLength: 1,
                  maxLength: 8000,
                },
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Refreshed chat agent roster",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatAgentRoster",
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
  "/chats/{chatId}/context": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getChatContextPressure",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      "x-aiden-feature": "chat-context-pressure-v1",
      description:
        "Contract revision 41. The next-request context pressure the host's own composer meter shows for one workspace chat, reduced to bounded counts: no breakdown, prompt cache, tool or server names, paths or text. Announced by `chat-context-pressure-v1` to paired desktops only. Without a query the chat's own model prices the request; `providerId` and `modelId` together price a model the host has configured instead (one it has not is invalid_request, and either alone is invalid_request). `pressure` is null when the host cannot project the chat now (no model, or its history is unavailable). The device's unsent draft is not included. Bot chats are not projected (not_found). Bot-chat reads otherwise follow the same bot:read rule as other chat reads.",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          name: "providerId",
          in: "query",
          required: false,
          description:
            "A configured host provider, sent together with modelId. Request URLs carry no percent-encoding, so only characters a query takes literally are allowed.",
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 256,
            pattern: "^[A-Za-z0-9._~:@/!$()*,;-]+$",
          },
        },
        {
          name: "modelId",
          in: "query",
          required: false,
          description: "A model of that provider, sent together with providerId.",
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 256,
            pattern: "^[A-Za-z0-9._~:@/!$()*,;-]+$",
          },
        },
      ],
      responses: {
        "200": {
          description: "Next-request context pressure",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatContextPressure",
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
  "/chats/{chatId}/skills": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getChatSkills",
      description:
        "Bounded invocable-skill catalog for one chat, identical to the desktop slash palette projection: opaque invocation leases plus safe display metadata. Bot chats are narrowed to the Bot's currently admitted skills. Requires the negotiated skills:invoke grant in addition to chat:read.",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      "x-aiden-capabilities": ["chat:read", "skills:invoke"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
      ],
      responses: {
        "200": {
          description: "Canonical chat skill catalog",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatSkillCatalog",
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
  "/chats/{chatId}/progress/events": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "chatProgressEvents",
      description:
        "Dedicated chat-scoped live snapshot channel for observing work started by any device. The streamId is the chat ID. Each subscription hydrates complete nonterminal task_update and agents_update snapshots and app_controls_changed read-only revision invalidations filtered to the device's negotiated progress grants; transport heartbeats are SSE comment frames and are not protocol events. Last-Event-ID and after are scoped by optional Aiden-Progress-Epoch. A matching retained projection resumes without duplicate snapshots; epoch mismatch or missing history hydrates current snapshots. This channel has no durable replay journal across host lifetimes. A device needs chat:read and at least one of tasks:read, agents:read or owner-enabled app-controls:read. These progress events are not emitted on ordinary parent turn streams.",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          name: "Aiden-Progress-Epoch",
          in: "header",
          required: false,
          description:
            "Epoch from the last authenticated task/agent snapshot. A mismatch resets the cursor and hydrates fresh snapshots. Missing preserves legacy behavior.",
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,64}$",
          },
        },
        {
          name: "Last-Event-ID",
          in: "header",
          required: false,
          description:
            "Last received progress sequence. Supply Aiden-Progress-Epoch to resume only within the same host projection lifetime; mismatches hydrate snapshots.",
          schema: {
            type: "integer",
            minimum: 0,
            maximum: 9007199254740991,
          },
        },
        {
          name: "after",
          in: "query",
          required: false,
          description:
            "Progress cursor, scoped by optional Aiden-Progress-Epoch. The channel does not provide durable replay across epochs.",
          schema: {
            type: "integer",
            minimum: 0,
            maximum: 9007199254740991,
          },
        },
      ],
      responses: {
        "200": {
          headers: {
            "Aiden-Progress-Resumed": {
              schema: {
                type: "string",
                enum: ["true", "false"],
              },
              description:
                "True only if the supplied progress epoch and cursor match retained current projections; otherwise fresh snapshots follow.",
            },
          },
          description:
            "Live chat progress snapshot event stream. Aiden-Progress-Resumed reports whether the epoch-scoped cursor resumed; otherwise current snapshots hydrate the client.",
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
  "/chats/{chatId}/turns": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "startTurn",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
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
              $ref: "#/components/schemas/TurnStartRequest",
            },
          },
        },
      },
      responses: {
        "202": {
          description: "Turn accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/TurnStartResponse",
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
  "/chats/{chatId}/attachments": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "uploadChatAttachment",
      description:
        "Stages one image or text file for this device's next turn in the chat. Since contract revision 50, a device holding attachments:raw may instead send one picture as its raw image/png or image/jpeg bytes, with an exact Content-Length (at most 8 MiB) and the file name, percent-encoded UTF-8, in Aiden-Attachment-Name. Both return the same single-use reference; without attachments:raw a raw upload is 403 capability_denied.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
      ],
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
  "/chats/{chatId}/attachments/{attachmentId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    delete: {
      operationId: "removeChatAttachment",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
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
  "/chats/{chatId}/attachments/{attachmentId}/content": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getChatAttachmentContent",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          name: "attachmentId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,256}$",
          },
        },
      ],
      responses: {
        "200": {
          description: "Bounded raster image content owned by this chat",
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
  "/chats/{chatId}/spending": {
    parameters: [
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getChatSpending",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      "x-aiden-feature": "spending-limits-v1",
      description:
        "Contract revision 47. What this chat's total limit allows and what it has spent, in US dollars. Only pay-as-you-go keys count; sign-ins and models on the Mac count as $0. spending is null when no limit applies. state is nearing from 80% of the allowed amount and reached at it.",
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
  "/chats/{chatId}/spending/allow-more": {
    parameters: [
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "allowMoreChatSpending",
      "x-aiden-capability": "chat:write",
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
  "/chats/{chatId}/jobs": {
    parameters: [
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listChatBackgroundJobs",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      "x-aiden-capabilities": ["chat:read", "chat:jobs"],
      description:
        "Contract revision 49. What the agent left running for this chat on the Mac (a dev server, a watcher, a long test run), running jobs first, then the ones that ended recently in this session of the Mac app. fromCommand marks processes a run_command call left running, which have no exit code. ports are the TCP ports a running job listens on, on the Mac (localhost there, not on the phone). The list is not pushed: read it again after a reply settles or while it is on screen.",
      responses: {
        "200": {
          description: "The chat's background jobs",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BackgroundJobs",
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
  "/chats/{chatId}/jobs/{jobId}/stop": {
    parameters: [
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        name: "jobId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          pattern: "^job_[0-9a-f]{8}$",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "stopChatBackgroundJob",
      "x-aiden-capability": "chat:write",
      "x-aiden-capabilities": ["chat:write", "chat:jobs"],
      description:
        "Contract revision 49. Stops a job and everything it started: politely first, forced after a few seconds, and only processes that carry the job's own marker. Returns once it has ended, with the chat's list. A job that already ended is returned as it is. The body is an empty object. 404 not_found for a job this chat does not have.",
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
          description: "The chat's background jobs after the stop",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BackgroundJobs",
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
  "/chats/{chatId}/visuals/{visualId}/document": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getChatVisualDocument",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      "x-aiden-feature": "chat-visual-viewer-v1",
      description:
        "Contract revision 35. One self-contained HTML document that draws a visual a message in this chat projects, for phones to draw live in a chat row or open full screen in a locked-down web view. Announced by `chat-visual-viewer-v1`; visual entries gain no new key. The document has no subresources and talks to its host only through the native message channel (iOS `aidenVisual` handler, Android `AidenVisualBridge`) with `ready`, `resize` (the page's natural height in CSS pixels, sent before `ready` and on every change), `prompt` and `openUrl` messages. Served `no-store` with a strong ETag (a matching `If-None-Match` gets 304) and gzip when accepted.",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          name: "visualId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9._:-]{1,256}$",
          },
        },
        {
          name: "scheme",
          in: "query",
          required: false,
          schema: {
            type: "string",
            enum: ["light", "dark"],
            default: "light",
          },
        },
        {
          name: "theme",
          in: "query",
          required: false,
          description:
            "A preset id from aiden-appearance-v1.json. An id this host does not know falls back to aiden.",
          schema: {
            type: "string",
            pattern: "^[a-z][a-z0-9-]{0,31}$",
            default: "aiden",
          },
        },
      ],
      responses: {
        "200": {
          description: "The viewer document",
          content: {
            "text/html": {
              schema: {
                type: "string",
                maxLength: 12582912,
              },
            },
          },
        },
        "304": {
          description: "The document matches If-None-Match",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/chats/{chatId}/read-aloud": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "chatId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 128,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
    ],
    get: {
      operationId: "getChatReadAloudStatus",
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
    post: {
      operationId: "startChatReadAloud",
      "x-aiden-capability": "chat:write",
      description:
        "Requires tts-v1. Playback only; settings and credentials remain desktop-owned. No automatic synthesis retry.",
      responses: {
        "200": {
          description: "ReadAloudJob",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ReadAloudJob",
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
              $ref: "#/components/schemas/ReadAloudStart",
            },
          },
        },
      },
    },
  },
  "/chats/{chatId}/read-aloud/stop": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "chatId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 128,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
    ],
    post: {
      operationId: "stopChatReadAloud",
      "x-aiden-capability": "chat:write",
      description:
        "Requires tts-v1. Playback only; settings and credentials remain desktop-owned. No automatic synthesis retry.",
      responses: {
        "200": {
          description: "ReadAloudStopped",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ReadAloudStopped",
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
              $ref: "#/components/schemas/ReadAloudStop",
            },
          },
        },
      },
    },
  },
  "/chats/{chatId}/read-aloud/audio/{jobId}/{segment}/{offset}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "chatId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 128,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        name: "jobId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          minLength: 1,
          maxLength: 128,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
      },
      {
        name: "segment",
        in: "path",
        required: true,
        schema: {
          type: "integer",
          minimum: 0,
          maximum: 255,
        },
      },
      {
        name: "offset",
        in: "path",
        required: true,
        schema: {
          type: "integer",
          minimum: 0,
          maximum: 8388608,
        },
      },
    ],
    get: {
      operationId: "readChatReadAloudAudio",
      "x-aiden-capability": "chat:read",
      description:
        "Requires tts-v1. Playback only; settings and credentials remain desktop-owned. No automatic synthesis retry.",
      responses: {
        "200": {
          description: "ReadAloudAudio",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ReadAloudAudio",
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
  "/inbox/events": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "inboxEvents",
      description:
        "Contract revision 74. Phone-only lightweight invalidation hint stream behind the negotiable inbox:events opt-in (refused with capability_denied to paired desktops, not_found when unwired). Immediately emits a ready frame, sends a heartbeat comment every 25 seconds, and coalesces (~150 ms) domain invalidation hint events filtered strictly by the device's own grants. Bot-only chat and run changes never emit chats or runs hints.",
      "x-aiden-capability": "inbox:events",
      "x-aiden-sse-event": {
        $ref: "#/components/schemas/InboxHintEvent",
      },
      responses: {
        "200": {
          description: "Lightweight invalidation hint event stream",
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
  "/chats/{chatId}/messages": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "chatMessagesWindow",
      description:
        "Contract revision 19 message window (chat-messages-window-v1). Returns at most limit visible messages ending just before the message named by before (or at the newest message), oldest first, within the 1 MiB JSON budget. Oldest messages are dropped first, then reasoning; a single message that still does not fit is payload_too_large. An unknown before is revision_conflict. GET /chats/{chatId} is unchanged.",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
        {
          name: "before",
          in: "query",
          required: false,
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
          description: "Bounded window of visible messages",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ChatMessagesWindow",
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
  "/chats/{chatId}/runs/current/prompt": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "chatCurrentRunPrompt",
      description:
        "Contract revision 74. Phone-only direct pending approval and question snapshot for a chat's current run behind the negotiable runs:prompt-snapshot opt-in (refused with capability_denied to paired desktops). Requires runs:observe, chat:read, and per-chat read access. Projects approvals with the exact same device projection as run SSE frames and returns HTTP 200 with null runId/state and empty arrays when no run is currently held for the chat (a recently finished done, failed, or cancelled run may be returned with empty approvals and questions arrays).",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "runs:prompt-snapshot",
      "x-aiden-capabilities": ["runs:prompt-snapshot", "runs:observe", "chat:read"],
      parameters: [
        {
          $ref: "#/components/parameters/ChatId",
        },
      ],
      responses: {
        "200": {
          description: "Current run pending approvals and questions snapshot",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/CurrentRunPromptResponse",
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
  "/chats/{chatId}/runs/current/events": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "chatCurrentRunEvents",
      description:
        "Contract revision 19 (run-streams-v1). Streams the newest retained run in a visible chat, whatever surface started it, from its first retained event. Resume a dropped stream through /runs/{runId}/events; a cursor here is invalid_request. run_gone when the chat has no retained run. The aiden-run-epoch response header names the run journal epoch. Contract revision 24 (phone-run-control-v1): a phone holding the phone-scoped runs:observe grant also needs chat:read for the chat, and Bot chats keep the phone's own bot:read audience. Phones receive the phone approval projection: summary, toolCallId, toolName, canAllow and, only when canAllow, the offered scopes; never details or detailsOmitted. Contract revision 39: a phone holding schedule:cards and schedule:read also receives schedule (ApprovalSchedule) on scheduled-task approvals, here and in gap snapshot approvals; it never changes canAllow.",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "runs:observe",
      parameters: [
        {
          name: "Aiden-Run-Checkpoint",
          in: "header",
          description:
            "Revision 58. Set to 1 to accept a bounded snapshot of an active run at its current sequence. Older hosts ignore this header.",
          schema: {
            type: "string",
            const: "1",
          },
        },
        {
          $ref: "#/components/parameters/ChatId",
        },
      ],
      "x-aiden-sse-event": {
        $ref: "#/components/schemas/RunEvent",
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
  "/chats/{chatId}/controls/{panelId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        name: "panelId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          pattern: "^[A-Za-z0-9_-]{1,128}$",
        },
      },
    ],
    get: {
      operationId: "getAppControls",
      description:
        "Host-owned conversation settings controls. Requires desktop owner consent, live device grants, canonical chat access and the unchanged panel workspace. Display/read makes no mutation. POST additionally requires app-controls:respond; memory mutations require workspace:manage. Every operation uses its original ID and expected value/policy revision; retry returns the durable receipt and never repeats an uncertain effect. No bot, credential, shell or arbitrary settings action is supported.",
      "x-aiden-capability": "app-controls:read",
      "x-aiden-capabilities": ["chat:read", "app-controls:read"],
      "x-aiden-archived-access": "readable",
      responses: {
        "200": {
          description: "Current host projection",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/AppControlSnapshot",
              },
            },
          },
        },
        default: {
          description: "Error response",
          $ref: "#/components/responses/Error",
        },
      },
    },
    post: {
      operationId: "applyAppControl",
      description:
        "Host-owned conversation settings controls. Requires desktop owner consent, live device grants, canonical chat access and the unchanged panel workspace. Display/read makes no mutation. POST additionally requires app-controls:respond; memory mutations require workspace:manage. Every operation uses its original ID and expected value/policy revision; retry returns the durable receipt and never repeats an uncertain effect. No bot, credential, shell or arbitrary settings action is supported.",
      "x-aiden-capability": "app-controls:respond",
      "x-aiden-capabilities": ["chat:read", "app-controls:read", "app-controls:respond"],
      "x-aiden-archived-access": "denied",
      responses: {
        "200": {
          description: "Durable operation receipt",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/AppControlReceipt",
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
              $ref: "#/components/schemas/AppControlOperation",
            },
          },
        },
      },
    },
  },
  "/chats/{chatId}/proposals/{proposalId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        name: "proposalId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          pattern: "^[A-Za-z0-9_-]{1,128}$",
        },
      },
    ],
    get: {
      operationId: "getAppProposal",
      description:
        "Contract revision 75: read a sanitized host-owned 1-click App Proposal card bound to this chat and workspace. Requires desktop paired-device chat controls enabled, appControlPolicy !== disabled, app-controls:read, app-proposals:read, and canonical chat access. Raw host paths, commands, file contents, and secret fields on host-only cards are redacted.",
      "x-aiden-capability": "app-proposals:read",
      "x-aiden-capabilities": ["chat:read", "app-controls:read", "app-proposals:read"],
      "x-aiden-archived-access": "readable",
      responses: {
        "200": {
          description: "Current sanitized host proposal view",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/AppProposalView",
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
      operationId: "respondAppProposal",
      description:
        "Contract revision 75: approve or decline a host-owned 1-click App Proposal pinned by SHA-256 digest. Approving is restricted server-side to low-risk allowlisted remote proposal kinds (provider.settings, system.spending, system.web_search without custom endpoint) and additionally requires chat:write and workspace:manage; high-privilege/local proposals (workspaces, MCPs, custom providers, hooks, skills, custom agents, bots, shortcuts, updates) can only be approved on the desktop computer.",
      "x-aiden-capability": "app-controls:respond",
      "x-aiden-capabilities": [
        "chat:read",
        "app-controls:read",
        "app-proposals:read",
        "app-controls:respond",
      ],
      "x-aiden-archived-access": "denied",
      responses: {
        "200": {
          description: "Updated proposal view after settlement",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/AppProposalView",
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
              $ref: "#/components/schemas/AppProposalDecision",
            },
          },
        },
      },
    },
  },
  "/chats/{chatId}/recordings/{recordingId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ChatId",
      },
      {
        name: "recordingId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          pattern: "^recording-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$",
        },
        description: "The id a recording recap on one of this chat's timelines names.",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getChatBrowserRecording",
      description:
        "Contract revision 46: the video a browser_recording_stop step in this chat saved. Announced by `chat-browser-recordings-v1`. Only a recording the chat's own timelines name can be read; 404 not_found when it is no longer on the Mac or on a host without the in-app browser.",
      "x-aiden-capability": "chat:read",
      "x-aiden-feature": "chat-browser-recordings-v1",
      responses: {
        "200": {
          description: "Authenticated browser recording",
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
            "video/mp4": {
              schema: {
                type: "string",
                contentEncoding: "binary",
                maxLength: 134217728,
              },
            },
            "video/webm": {
              schema: {
                type: "string",
                contentEncoding: "binary",
                maxLength: 134217728,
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
