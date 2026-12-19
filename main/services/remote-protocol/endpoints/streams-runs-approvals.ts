export const StreamsRunsApprovalsPaths: Record<string, Record<string, unknown>> = {
  "/streams/{streamId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getStream",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      parameters: [
        {
          $ref: "#/components/parameters/StreamId",
        },
      ],
      responses: {
        "200": {
          description: "Stream status",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/StreamStatus",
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
  "/streams/{streamId}/events": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "streamEvents",
      description:
        "Resumable SSE stream for one device-owned turn. Last-Event-ID or after is the last delivered decimal sequence; a cursor ahead of the stream head returns 400 invalid_request. Contract revision 65: for after < earliest - 1 (where earliest is the oldest retained journal sequence), the server synthesizes a connection-local nonterminal snapshot at sequence = earliest - 1 with nextSequence = earliest, then replays every retained journal event from earliest onward (including the terminal event on finished streams), leaving the journal and other subscribers untouched. Devices holding stream:snapshot-reasons receive reason: gap | reset on snapshot payloads; other devices receive the three-key snapshot payload.",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      parameters: [
        {
          $ref: "#/components/parameters/StreamId",
        },
        {
          name: "Last-Event-ID",
          in: "header",
          required: false,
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
          schema: {
            type: "integer",
            minimum: 0,
            maximum: 9007199254740991,
          },
        },
      ],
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
  "/streams/{streamId}/approval": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getStreamApproval",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      description:
        "Contract revision 39: devices holding schedule:cards and schedule:read receive schedule (ApprovalSchedule) on a scheduled-task approval. It is display-only and never changes canAllow.",
      parameters: [
        {
          $ref: "#/components/parameters/StreamId",
        },
      ],
      responses: {
        "200": {
          description: "Current bounded approval snapshot for this stream",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/StreamApprovalSnapshot",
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
  "/streams/{streamId}/question": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getStreamQuestion",
      "x-aiden-archived-access": "readable",
      "x-aiden-capability": "chat:read",
      parameters: [
        {
          $ref: "#/components/parameters/StreamId",
        },
      ],
      responses: {
        "200": {
          description: "Current bounded question prompt for this stream",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/StreamQuestionSnapshot",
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
  "/streams/{streamId}/cancel": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "cancelStream",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/StreamId",
        },
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "202": {
          description: "Cancellation accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/StreamStatus",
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
  "/streams/{streamId}/inputs": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "submitStreamInput",
      description:
        "Shared foreground admission for mid-flight user input (advertised as the chat-run-input-v1 server feature). The Mac host derives the chat from the stream, revalidates ownership and run state, persists the user message before returning an accepted receipt, and binds the admission to the Idempotency-Key request UUID. Domain rejections return 200 with status=rejected so the client draft stays unconsumed; committed=true means the message is durable transcript history and must not be resent.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "chat:write",
      parameters: [
        {
          $ref: "#/components/parameters/StreamId",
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
              $ref: "#/components/schemas/StreamInputRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Admission outcome for the requested input",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/StreamInputResult",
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
  "/approvals/{approvalId}/respond": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "respondApproval",
      description:
        "Resolve an approval owned by this device. Allowing schedule_task or edit_automation additionally requires schedule:write; clients without that grant may deny only. Contract revision 25: an approvalId that is a durable Bot approval waitId (BotSession.approval) is answered on that Bot by any device holding bot:read and bot:write as well; only scope once is accepted, and allowing one whose canAllow is false is capability_denied (deny still works).",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "approval:respond",
      parameters: [
        {
          name: "approvalId",
          in: "path",
          required: true,
          schema: {
            type: "string",
          },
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
              required: ["decision"],
              properties: {
                decision: {
                  enum: ["allow", "deny"],
                },
                scope: {
                  $ref: "#/components/schemas/ToolApprovalScope",
                  description:
                    "Contract revision 17. Optional and valid only with decision allow. once (the default) authorizes this call only; chat and always remember the exact same tool and normalized target for this chat or, until revoked on the desktop, for this workspace. The scope must be one listed in PendingApproval.scopes, otherwise the request is invalid_request.",
                },
              },
              if: {
                required: ["scope"],
              },
              then: {
                properties: {
                  decision: {
                    const: "allow",
                  },
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Approval resolved",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["approvalId", "decision", "resolvedAt"],
                properties: {
                  approvalId: {
                    type: "string",
                  },
                  decision: {
                    enum: ["allow", "deny"],
                  },
                  scope: {
                    $ref: "#/components/schemas/ToolApprovalScope",
                    description: "Echoed only when the request carried a scope.",
                  },
                  resolvedAt: {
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
  },
  "/questions/{promptId}/respond": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "respondQuestion",
      description:
        "Resolve a pending question prompt owned by this device. The host only offers the ask_user_question tool to turns started by devices that negotiated questions:respond.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "questions:respond",
      parameters: [
        {
          name: "promptId",
          in: "path",
          required: true,
          schema: {
            type: "string",
          },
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
              $ref: "#/components/schemas/QuestionRespondRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Question resolved",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/QuestionRespondResponse",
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
  "/runs/{runId}/events": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "runEvents",
      description:
        "Contract revision 19 (run-streams-v1). Resumable stream of one run in a visible chat. Event types are those of /streams/{streamId}/events plus run.started, approval_resolved, question_resolved and the terminal run.ended. Last-Event-ID or after is the last delivered decimal sequence; a cursor older than retention yields a snapshot with the pending prompts first. Observers without runs:control receive approval_required without host-only details. run_gone when the run is unknown or evicted. Contract revision 24 (phone-run-control-v1): a phone holding the phone-scoped runs:observe grant also needs chat:read for the chat, and Bot chats keep the phone's own bot:read audience. Phones receive the phone approval projection: summary, toolCallId, toolName, canAllow and, only when canAllow, the offered scopes; never details or detailsOmitted. Contract revision 39: a phone holding schedule:cards and schedule:read also receives schedule (ApprovalSchedule) on scheduled-task approvals, here and in gap snapshot approvals; it never changes canAllow.",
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
          name: "runId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[A-Za-z0-9._:-]{1,128}$",
          },
        },
        {
          name: "Last-Event-ID",
          in: "header",
          required: false,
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
          schema: {
            type: "integer",
            minimum: 0,
            maximum: 9007199254740991,
          },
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
  "/runs/{runId}/cancel": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "cancelRun",
      description:
        "Contract revision 19 (run-control-v1). Stops a running run whatever surface started it. Requires chat write access to the run's chat. run_gone for an unknown run; operation_stale once the run has finished. Contract revision 24 (phone-run-control-v1): a phone holding runs:control also needs chat:write, and bot:write for a Bot chat.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "runs:control",
      parameters: [
        {
          name: "runId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[A-Za-z0-9._:-]{1,128}$",
          },
        },
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      requestBody: {
        required: true,
        description: "Always the empty JSON object {} sent as application/json.",
        content: {
          "application/json": {
            schema: {
              type: "object",
              maxProperties: 0,
            },
          },
        },
      },
      responses: {
        "202": {
          description: "Cancellation accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/RunCancelResult",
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
  "/runs/{runId}/approvals/{approvalId}/respond": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "respondRunApproval",
      description:
        "Contract revision 19 (run-control-v1). Resolves an approval in this run whoever owns it. The first responder wins; a later responder receives 409 approval_resolved with the winning decision and resolvedAt, and an Idempotency-Key replay returns the same outcome. An approval that is not part of the run is not_found. Allowing an approval whose details were too large to send is capability_denied; review it on the host. Contract revision 24 (phone-run-control-v1): a phone holding runs:control also needs approval:respond; a phone may allow only an approval its projection marked canAllow, otherwise allow is capability_denied and deny still works.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "runs:control",
      parameters: [
        {
          name: "runId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[A-Za-z0-9._:-]{1,128}$",
          },
        },
        {
          name: "approvalId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
          },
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
              $ref: "#/components/schemas/RunApprovalRespondRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Approval resolved by this request",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/RunApprovalResult",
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
  "/runs/{runId}/questions/{promptId}/respond": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "respondRunQuestion",
      description:
        "Contract revision 19 (run-control-v1). Answers or dismisses a question in this run whoever owns it. The first responder wins; a later responder receives 409 question_already_resolved with the winning outcome and resolvedAt. Contract revision 24 (phone-run-control-v1): a phone holding runs:control also needs questions:respond.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "runs:control",
      parameters: [
        {
          name: "runId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[A-Za-z0-9._:-]{1,128}$",
          },
        },
        {
          name: "promptId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
          },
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
              $ref: "#/components/schemas/QuestionRespondRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Question resolved by this request",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/RunQuestionResult",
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
  "/runs/{runId}/inputs": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "submitRunInput",
      description:
        "Contract revision 19 (run-control-v1). Mid-flight steer or queue input for a running run, with the same admission semantics as /streams/{streamId}/inputs. Contract revision 24 (phone-run-control-v1): a phone holding runs:control also needs chat:write, and bot:write for a Bot chat.",
      "x-aiden-archived-access": "mutation_blocked",
      "x-aiden-capability": "runs:control",
      parameters: [
        {
          name: "runId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            pattern: "^[A-Za-z0-9._:-]{1,128}$",
          },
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
              $ref: "#/components/schemas/StreamInputRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Admission outcome for the requested input",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/RunInputResult",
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
  "/approvals/mode": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getApprovalMode",
      "x-aiden-capability": "approval:respond",
      "x-aiden-capabilities": ["approval:respond", "approvals:settings"],
      description:
        "Revision 61. The Mac's approval mode ({mode: auto|ask|never, autoAvailable}). Auto without a usable model reads ask. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      responses: {
        "200": {
          description: "The mode.",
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
    put: {
      operationId: "setApprovalMode",
      "x-aiden-capability": "approval:respond",
      "x-aiden-capabilities": ["approval:respond", "approvals:settings"],
      description:
        "Revision 61. Set the Mac's approval mode, exactly {mode}. auto without a usable model is 400 invalid_request. Returns the mode as it now is. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                mode: {
                  type: "string",
                  enum: ["auto", "ask", "never"],
                },
              },
              required: ["mode"],
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The mode.",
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
  "/approvals/rules": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listApprovalRules",
      "x-aiden-capability": "approval:respond",
      "x-aiden-capabilities": ["approval:respond", "approvals:settings"],
      description:
        "Revision 61. The rules page: {rows, unreadable?}. unreadable means the rules file could not be read; every change is refused until it is fixed on the Mac. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      responses: {
        "200": {
          description: "The rules page.",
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
    post: {
      operationId: "addApprovalRule",
      "x-aiden-capability": "approval:respond",
      "x-aiden-capabilities": ["approval:respond", "approvals:settings"],
      description:
        "Revision 61. Add a rule ({target, decision, owner?, handOff?, label?}), or change the decision of the rule that already exists for that target. 409 revision_conflict while the rules file is unreadable or when the Mac refuses it. Returns the rules page. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The rules page.",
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
  "/approvals/rules/picker": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listApprovalRulePicker",
      "x-aiden-capability": "approval:respond",
      "x-aiden-capabilities": ["approval:respond", "approvals:settings"],
      description:
        "Revision 61. Add rule's options: {options: [{target, label, group, description?}]}: Aiden's built-in tools, and each connected app. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      responses: {
        "200": {
          description: "The options.",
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
  "/approvals/rules/change": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "changeApprovalRule",
      "x-aiden-capability": "approval:respond",
      "x-aiden-capabilities": ["approval:respond", "approvals:settings"],
      description:
        "Revision 61. Change one row: {ref, decision?, handOff?}, at least one of the two. 404 not_found when the row is gone; 409 revision_conflict when unreadable or refused. Returns the rules page. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The rules page.",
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
  "/approvals/rules/remove": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "removeApprovalRule",
      "x-aiden-capability": "approval:respond",
      "x-aiden-capabilities": ["approval:respond", "approvals:settings"],
      description:
        "Revision 61. Remove one row: exactly {ref}. 404 not_found when the row is gone; 409 revision_conflict when unreadable or refused. Returns the rules page. Shapes, errors and the shared fixture: docs/aiden-remote-api-v1.md, Bot UX on phones (revision 61); protocol/aiden-remote/v1/fixtures/bot-ux-revision-61.json.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "The rules page.",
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
