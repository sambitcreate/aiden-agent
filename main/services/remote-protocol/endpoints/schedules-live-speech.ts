export const SchedulesLiveSpeechPaths: Record<string, Record<string, unknown>> = {
  "/speech": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getSpeechStatus",
      "x-aiden-capability": "server:read",
      responses: {
        "200": {
          description: "Paired-Mac local speech engine and model status",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SpeechStatus",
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
      operationId: "selectSpeechModel",
      "x-aiden-capability": "chat:write",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["modelId"],
              properties: {
                modelId: {
                  type: "string",
                  pattern: "^[A-Za-z0-9._-]{1,64}$",
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated local speech selection",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SpeechStatus",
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
  "/speech/models/{modelId}/download": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "modelId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          pattern: "^[A-Za-z0-9._-]{1,64}$",
        },
      },
    ],
    post: {
      operationId: "downloadSpeechModel",
      "x-aiden-capability": "chat:write",
      responses: {
        "202": {
          description: "Model download accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SpeechStatus",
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
      operationId: "cancelSpeechModelDownload",
      "x-aiden-capability": "chat:write",
      responses: {
        "200": {
          description: "Current model download status",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SpeechStatus",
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
  "/speech/models/{modelId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        name: "modelId",
        in: "path",
        required: true,
        schema: {
          type: "string",
          pattern: "^[A-Za-z0-9._-]{1,64}$",
        },
      },
    ],
    delete: {
      operationId: "deleteSpeechModel",
      "x-aiden-capability": "chat:write",
      responses: {
        "200": {
          description: "Speech status after deleting the local model",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SpeechStatus",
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
  "/speech/transcriptions": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "transcribeSpeech",
      "x-aiden-capability": "chat:write",
      description:
        "Transcribes one explicit, bounded recording locally on the paired Mac. Audio is not retained and the current Parakeet model returns a final result only. Since contract revision 34, hosts advertising speech-request-gzip-v1 in GET /server.features accept one gzip-compressed JSON request body; clients without that feature send identity JSON. Encoded and expanded bodies are each limited to 2561024 bytes; trailing bytes and concatenated gzip members are rejected.",
      parameters: [
        {
          name: "Content-Encoding",
          in: "header",
          required: false,
          description:
            "Optional identity or gzip for this route only. Send gzip only when GET /server.features contains speech-request-gzip-v1.",
          schema: {
            type: "string",
            enum: ["identity", "gzip"],
          },
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/SpeechTranscriptionRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Final local transcript",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/SpeechTranscription",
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
  "/scheduled-tasks": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listScheduledTasks",
      "x-aiden-capability": "schedule:read",
      responses: {
        "200": {
          description: "Task list",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["tasks"],
                properties: {
                  tasks: {
                    type: "array",
                    items: {
                      $ref: "#/components/schemas/ScheduledTask",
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
      operationId: "createScheduledTask",
      "x-aiden-capability": "schedule:write",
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
              $ref: "#/components/schemas/ScheduledTaskMutation",
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Created task",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ScheduledTask",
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
  "/scheduled-tasks/{taskId}": {
    parameters: [
      {
        name: "taskId",
        in: "path",
        required: true,
        schema: {
          type: "string",
        },
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getScheduledTask",
      "x-aiden-capability": "schedule:read",
      responses: {
        "200": {
          description: "Task",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ScheduledTask",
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
      operationId: "updateScheduledTask",
      "x-aiden-capability": "schedule:write",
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
              $ref: "#/components/schemas/ScheduledTaskMutation",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated task",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ScheduledTask",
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
      operationId: "removeScheduledTask",
      "x-aiden-capability": "schedule:write",
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
      ],
      responses: {
        "204": {
          description: "Task removed",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/scheduled-tasks/{taskId}/pause": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "pauseScheduledTask",
      "x-aiden-capability": "schedule:write",
      parameters: [
        {
          $ref: "#/components/parameters/TaskId",
        },
        {
          $ref: "#/components/parameters/IfMatch",
        },
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "202": {
          description: "Pause accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ScheduledTask",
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
  "/scheduled-tasks/{taskId}/resume": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "resumeScheduledTask",
      "x-aiden-capability": "schedule:write",
      parameters: [
        {
          $ref: "#/components/parameters/TaskId",
        },
        {
          $ref: "#/components/parameters/IfMatch",
        },
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "202": {
          description: "Resume accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ScheduledTask",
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
  "/scheduled-tasks/{taskId}/run": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "runScheduledTask",
      "x-aiden-capability": "schedule:write",
      parameters: [
        {
          $ref: "#/components/parameters/TaskId",
        },
        {
          $ref: "#/components/parameters/IfMatch",
        },
        {
          $ref: "#/components/parameters/IdempotencyKey",
        },
      ],
      responses: {
        "202": {
          description: "Durable run accepted; socket loss does not cancel it",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ScheduleRunAccepted",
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
  "/scheduled-tasks/{taskId}/runs": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listScheduledTaskRuns",
      "x-aiden-capability": "schedule:read",
      parameters: [
        {
          name: "taskId",
          in: "path",
          required: true,
          schema: {
            type: "string",
          },
        },
      ],
      responses: {
        "200": {
          description: "Bounded redacted run history",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["runs"],
                properties: {
                  runs: {
                    type: "array",
                    items: {
                      $ref: "#/components/schemas/ScheduleRun",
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
  },
  "/scheduled-tasks/notifications": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listScheduledTaskNotifications",
      "x-aiden-capability": "schedule:read",
      parameters: [
        {
          name: "since",
          in: "query",
          required: false,
          description:
            "Epoch-milliseconds cursor; runs finished at or after it are returned (inclusive — clients dedupe by run id).",
          schema: {
            type: "integer",
            minimum: 0,
          },
        },
      ],
      responses: {
        "200": {
          description:
            "Completed scheduled-task runs across all tasks, newest first (max 100; when the window overflows, the oldest runs are kept and the remainder arrives on the next poll)",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["notifications", "now"],
                properties: {
                  notifications: {
                    type: "array",
                    items: {
                      $ref: "#/components/schemas/ScheduleRunNotification",
                    },
                  },
                  now: {
                    type: "integer",
                    description:
                      "Server epoch-milliseconds clock — clients baseline first-poll cursors to this rather than the device clock.",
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
  "/scheduled-tasks/preview": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "previewSchedule",
      "x-aiden-capability": "schedule:read",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["cron", "timezone"],
              properties: {
                cron: {
                  type: "string",
                },
                timezone: {
                  type: "string",
                },
                count: {
                  type: "integer",
                  minimum: 1,
                  maximum: 20,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Next run timestamps",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["dates"],
                properties: {
                  dates: {
                    type: "array",
                    items: {
                      type: "string",
                      format: "date-time",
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
  },
  "/scheduled-tasks/scripts": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listScheduledScripts",
      "x-aiden-capability": "schedule:read",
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
          description: "Server-inventoried scripts without paths",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["scripts"],
                properties: {
                  scripts: {
                    type: "array",
                    items: {
                      type: "object",
                      required: ["id", "name"],
                      properties: {
                        id: {
                          type: "string",
                        },
                        name: {
                          type: "string",
                        },
                      },
                      additionalProperties: false,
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
  },
  "/scheduled-tasks/mcp-servers": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listScheduledMcpServers",
      "x-aiden-capability": "schedule:read",
      responses: {
        "200": {
          description: "Enabled MCP server IDs and display names only",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["servers"],
                properties: {
                  servers: {
                    type: "array",
                    items: {
                      type: "object",
                      required: ["id", "name"],
                      properties: {
                        id: {
                          type: "string",
                        },
                        name: {
                          type: "string",
                        },
                      },
                      additionalProperties: false,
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
  },
  "/scheduled-tasks/settings": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getScheduledTaskSettings",
      "x-aiden-capability": "schedule:read",
      responses: {
        "200": {
          description: "Settings projection",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ScheduleSettings",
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
      operationId: "updateScheduledTaskSettings",
      "x-aiden-capability": "schedule:write",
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
              $ref: "#/components/schemas/ScheduleSettingsMutation",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated settings",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/ScheduleSettings",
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
  "/live": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getLiveVoiceStatus",
      "x-aiden-capability": "live:voice",
      description:
        "Revision 72. Requires the negotiated live:voice opt-in, which a host offers only to phones and only while Live is wired on the computer. The computer holds the Live session with its own Google credential; the phone never receives the key and cannot choose a model or voice. Nothing is stored: audio, stills and captions exist only for the call. Reads only local settings and the local credential store; contacts no provider.",
      responses: {
        "200": {
          description: "LiveVoiceStatus",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/LiveVoiceStatus",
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
  "/live/sessions": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "startLiveVoiceSession",
      "x-aiden-capability": "live:voice",
      description:
        "Revision 72. Requires the negotiated live:voice opt-in, which a host offers only to phones and only while Live is wired on the computer. The computer holds the Live session with its own Google credential; the phone never receives the key and cannot choose a model or voice. Nothing is stored: audio, stills and captions exist only for the call. Starts a call only on an explicit tap. A phone holds one call; starting another ends the earlier one with reason replaced. The host holds a bounded number of calls (rate_limited when full). The answer returns at once; ready or ended follows on the event stream.",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/LiveVoiceStartRequest",
            },
          },
        },
      },
      responses: {
        "201": {
          description: "LiveVoiceSession",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/LiveVoiceSession",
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
  "/live/sessions/{liveSessionId}": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        $ref: "#/components/parameters/LiveSessionId",
      },
    ],
    delete: {
      operationId: "stopLiveVoiceSession",
      "x-aiden-capability": "live:voice",
      description:
        "Ends the call. Ending a call that already ended, or one this device does not hold, is not an error.",
      responses: {
        "204": {
          description: "Ended",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/live/sessions/{liveSessionId}/events": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        $ref: "#/components/parameters/LiveSessionId",
      },
    ],
    get: {
      operationId: "liveVoiceSessionEvents",
      "x-aiden-capability": "live:voice",
      description:
        "The call's single event stream; a newer reader takes over and the older one ends. Each data frame is one LiveVoiceEvent. Heartbeats are SSE comment frames. The stream finishes after the ended event, and the call is then forgotten (stream_gone afterwards). There is no replay: a reader that reconnects gets only what is still queued.",
      responses: {
        "200": {
          description: "Live voice event stream of LiveVoiceEvent frames.",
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
  "/live/sessions/{liveSessionId}/audio": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        $ref: "#/components/parameters/LiveSessionId",
      },
    ],
    post: {
      operationId: "sendLiveVoiceAudio",
      "x-aiden-capability": "live:voice",
      description:
        "Microphone audio: mono 16-bit little-endian PCM at 16 kHz, in whole 40 ms (1,280-byte) chunks, at most 12,800 bytes a post. The host paces chunks to the provider and keeps only about the newest second when a phone sends faster. A call with no audio for a minute ends with reason idle.",
      requestBody: {
        required: true,
        content: {
          "application/octet-stream": {
            schema: {
              type: "string",
              format: "binary",
              maxLength: 12800,
            },
          },
        },
      },
      responses: {
        "204": {
          description: "Queued",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/live/sessions/{liveSessionId}/frames": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
      {
        $ref: "#/components/parameters/LiveSessionId",
      },
    ],
    post: {
      operationId: "sendLiveVoiceFrame",
      "x-aiden-capability": "live:voice",
      description:
        "One camera still as a JPEG of at most 1,000,000 bytes, only when LiveVoiceSession.camera is true and the person turned the camera on. At most one still a second reaches the provider; faster stills replace each other.",
      requestBody: {
        required: true,
        content: {
          "image/jpeg": {
            schema: {
              type: "string",
              format: "binary",
              maxLength: 1000000,
            },
          },
        },
      },
      responses: {
        "204": {
          description: "Accepted",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
};
