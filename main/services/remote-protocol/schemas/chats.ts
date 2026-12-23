import { Type, type TSchema } from "typebox";
import { ExactObject, SchemaRef, StringEnum, RawSchema } from "../schema-primitives.js";

export const MessageAttachmentSchema = ExactObject({
  id: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,256}$",
  }),
  name: Type.String({
    minLength: 1,
    maxLength: 255,
    pattern: "^[^/\\\\\\u0000-\\u001F\\u007F]+$",
  }),
  mimeType: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  kind: RawSchema({
    enum: ["image", "text"],
  }),
  size: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  toolCallId: Type.Optional(
    Type.String({
      pattern: "^call-[1-9][0-9]*$",
      description:
        "Contract revision 44: on an assistant image, the timeline tool step that produced it. Clients draw the image at that step; an image without it trails the reply.",
    }),
  ),
});

export const AttachmentReferenceSchema = ExactObject({
  id: Type.String({
    pattern: "^att_[A-Za-z0-9_-]{43}$",
  }),
  name: Type.String({
    minLength: 1,
    maxLength: 255,
    pattern: "^[^/\\\\\\u0000-\\u001F\\u007F]+$",
  }),
  mimeType: Type.String({
    maxLength: 120,
  }),
  kind: RawSchema({
    enum: ["image", "text"],
  }),
  size: Type.Integer({
    minimum: 0,
    maximum: 8388608,
  }),
  expiresAt: Type.String({
    format: "date-time",
  }),
});

export const RawAttachmentUploadSchema = Type.String({
  description:
    "Contract revision 50 (attachments:raw): one picture's raw bytes, at most 8 MiB, with an exact Content-Length and the file name, percent-encoded UTF-8, in the Aiden-Attachment-Name header. The host checks the bytes, type and dimensions exactly as for the JSON upload.",
  format: "binary",
  maxLength: 8388608,
});

export const AttachmentUploadSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      required: ["name", "mimeType", "kind", "data"],
      properties: {
        name: {
          type: "string",
          minLength: 1,
          maxLength: 255,
          pattern: "^[^/\\\\\\u0000-\\u001F\\u007F]+$",
        },
        mimeType: {
          enum: ["image/png", "image/jpeg"],
        },
        kind: {
          const: "image",
        },
        data: {
          type: "string",
          contentEncoding: "base64",
          maxLength: 11184812,
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["name", "mimeType", "kind", "text"],
      properties: {
        name: {
          type: "string",
          minLength: 1,
          maxLength: 255,
          pattern: "^[^/\\\\\\u0000-\\u001F\\u007F]+$",
        },
        mimeType: {
          enum: [
            "text/plain",
            "text/markdown",
            "text/csv",
            "application/json",
            "application/xml",
            "application/yaml",
            "application/x-yaml",
            "application/javascript",
            "application/typescript",
          ],
        },
        kind: {
          const: "text",
        },
        text: {
          type: "string",
          maxLength: 100000,
        },
      },
      additionalProperties: false,
    },
  ],
});

export const MessageOutcomeSchema = ExactObject({
  status: RawSchema({
    enum: ["failed", "cancelled"],
  }),
  category: Type.Optional(
    RawSchema({
      enum: [
        "network",
        "timeout",
        "service_unavailable",
        "rate_limit",
        "authentication",
        "quota",
        "invalid_request",
        "context_window",
        "output_limit",
        "interrupted",
        "context_management",
        "unknown",
      ],
    }),
  ),
  attempts: Type.Optional(
    Type.Integer({
      minimum: 0,
      maximum: 16,
    }),
  ),
  retryExhausted: Type.Optional(Type.Boolean()),
});

export const GenerationLineChangesSchema = ExactObject({
  additions: Type.Integer({
    minimum: 0,
    maximum: 100000000,
  }),
  deletions: Type.Integer({
    minimum: 0,
    maximum: 100000000,
  }),
});

export const GenerationToolStepSchema = ExactObject(
  {
    id: Type.String({
      pattern: "^tool-[1-9][0-9]*$",
    }),
    order: Type.Integer({
      minimum: 0,
      maximum: 199,
    }),
    kind: Type.Literal("tool"),
    toolCallId: Type.String({
      pattern: "^call-[1-9][0-9]*$",
    }),
    toolName: Type.String({
      minLength: 1,
      maxLength: 80,
    }),
    label: Type.String({
      minLength: 1,
      maxLength: 120,
    }),
    status: RawSchema({
      enum: [
        "pending",
        "awaiting_approval",
        "running",
        "completed",
        "failed",
        "blocked",
        "cancelled",
      ],
    }),
    startedAt: Type.Number({
      minimum: 0,
    }),
    updatedAt: Type.Number({
      minimum: 0,
    }),
    finishedAt: Type.Optional(
      Type.Number({
        minimum: 0,
      }),
    ),
    contentOffset: Type.Optional(
      Type.Integer({
        minimum: 0,
      }),
    ),
    target: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 240,
        pattern: "^(?![/~])(?!.*(?:^|[/\\\\])\\.\\.(?:[/\\\\]|$)).+$",
      }),
    ),
    detail: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 120,
        pattern: "^[^\\u0000-\\u001F\\u007F]+$",
      }),
    ),
    lineChanges: Type.Optional(SchemaRef("GenerationLineChanges")),
    producedFile: Type.Optional(SchemaRef("ProducedFile")),
    questionnaire: Type.Optional(SchemaRef("AskUserQuestionRecap")),
    extraction: Type.Optional(SchemaRef("WebExtractRecap")),
    recording: Type.Optional(SchemaRef("BrowserRecordingRecap")),
    stoppedByUser: Type.Optional(
      Type.Literal(true, {
        description:
          "Contract revision 62. Set only on a cancelled step Aiden cancelled because the person pressed Stop; clients read it as stopped, not as an issue. Absent on every other step.",
      }),
    ),
  },
  {
    allOf: [
      {
        if: {
          required: ["stoppedByUser"],
        },
        then: {
          properties: {
            status: {
              const: "cancelled",
            },
          },
        },
      },
      {
        if: {
          required: ["producedFile"],
        },
        then: {
          properties: {
            status: {
              const: "completed",
            },
          },
          oneOf: [
            {
              properties: {
                toolName: {
                  const: "write_file",
                },
                producedFile: {
                  properties: {
                    operation: {
                      const: "written",
                    },
                  },
                },
              },
            },
            {
              properties: {
                toolName: {
                  const: "edit_file",
                },
                producedFile: {
                  properties: {
                    operation: {
                      const: "edited",
                    },
                  },
                },
              },
            },
          ],
        },
      },
      {
        if: {
          required: ["questionnaire"],
        },
        then: {
          required: ["status", "toolName"],
          properties: {
            status: {
              const: "completed",
            },
            toolName: {
              const: "ask_user_question",
            },
          },
        },
      },
      {
        if: {
          required: ["extraction"],
        },
        then: {
          required: ["status", "toolName"],
          properties: {
            status: {
              const: "completed",
            },
            toolName: {
              const: "web_fetch",
            },
          },
        },
      },
      {
        if: {
          required: ["recording"],
        },
        then: {
          required: ["status", "toolName"],
          properties: {
            status: {
              const: "completed",
            },
            toolName: {
              const: "browser_recording_stop",
            },
          },
        },
      },
    ],
  },
);

export const WebExtractRecapSchema = ExactObject(
  {
    version: Type.Literal(1),
    host: Type.String({
      minLength: 1,
      maxLength: 253,
      pattern: "^[^\\s\\u0000-\\u001F\\u007F]+(?: [^\\s\\u0000-\\u001F\\u007F]+)*$",
    }),
    cut: Type.Boolean(),
    error: Type.Optional(
      RawSchema({
        enum: ["setup", "auth", "quota", "timeout", "unavailable", "invalid-response"],
      }),
    ),
    fields: Type.Array(SchemaRef("WebExtractRecapField"), {
      maxItems: 16,
    }),
  },
  {
    description:
      "Contract revision 38. Display-only recap of a web_fetch extract call: the page's host and each value read, with the page line it came from. Only on completed web_fetch tool steps of a version 3 timeline. error means extraction failed and the page text was read instead; fields is then empty, and otherwise holds one to sixteen fields with distinct names. cut means only the first part of the page was read. Strings are single lines: no control characters, no leading, trailing or repeated whitespace, and spaces only as U+0020. Lengths count Unicode code points. Clients render it as text and never act on it; older clients ignore it.",
    if: {
      required: ["error"],
    },
    then: {
      properties: {
        fields: {
          maxItems: 0,
        },
      },
    },
    else: {
      properties: {
        fields: {
          minItems: 1,
        },
      },
    },
  },
);

export const WebExtractRecapFieldSchema = ExactObject(
  {
    name: Type.String({
      pattern: "^[A-Za-z_][A-Za-z0-9_]{0,63}$",
    }),
    status: RawSchema({
      enum: ["extracted", "uncertain", "null"],
    }),
    value: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 200,
        pattern: "^[^\\s\\u0000-\\u001F\\u007F]+(?: [^\\s\\u0000-\\u001F\\u007F]+)*$",
      }),
    ),
    confidence: Type.Optional(
      Type.Number({
        minimum: 0,
        maximum: 1,
      }),
    ),
    sourceLine: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 200,
        pattern: "^[^\\s\\u0000-\\u001F\\u007F]+(?: [^\\s\\u0000-\\u001F\\u007F]+)*$",
      }),
    ),
    notFound: Type.Optional(Type.Literal(true)),
  },
  {
    description:
      "One value read off the page. extracted is typed, confident and found on the page, so value, confidence and sourceLine are all present. uncertain is a guess, never a value read from the page; notFound marks a guess that appears nowhere on the page. null means the page has no value, and carries only name and status. value is a short display form; scripts get the whole value.",
    allOf: [
      {
        if: {
          required: ["status"],
          properties: {
            status: {
              const: "extracted",
            },
          },
        },
        then: {
          required: ["value", "confidence", "sourceLine"],
          not: {
            required: ["notFound"],
          },
        },
      },
      {
        if: {
          required: ["status"],
          properties: {
            status: {
              const: "null",
            },
          },
        },
        then: {
          not: {
            anyOf: [
              {
                required: ["value"],
              },
              {
                required: ["confidence"],
              },
              {
                required: ["sourceLine"],
              },
              {
                required: ["notFound"],
              },
            ],
          },
        },
      },
    ],
  },
);

export const GenerationThinkingStepSchema = ExactObject({
  id: Type.String({
    pattern: "^think-[1-9][0-9]*$",
  }),
  order: Type.Integer({
    minimum: 0,
    maximum: 199,
  }),
  kind: Type.Literal("thinking"),
  startedAt: Type.Number({
    minimum: 0,
  }),
  updatedAt: Type.Number({
    minimum: 0,
  }),
  finishedAt: Type.Optional(
    Type.Number({
      minimum: 0,
    }),
  ),
  contentOffset: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
  durationMs: Type.Optional(
    Type.Number({
      minimum: 0,
    }),
  ),
  reasoningStartOffset: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
  reasoningEndOffset: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
});

export const GenerationTimelineSchema = ExactObject(
  {
    version: RawSchema({
      enum: [1, 2, 3],
    }),
    generationId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    status: RawSchema({
      enum: ["running", "completed", "failed", "cancelled"],
    }),
    startedAt: Type.Number({
      minimum: 0,
    }),
    finishedAt: Type.Optional(
      Type.Number({
        minimum: 0,
      }),
    ),
    steps: Type.Array(
      RawSchema({
        oneOf: [
          {
            $ref: "#/components/schemas/GenerationToolStep",
          },
          {
            $ref: "#/components/schemas/GenerationThinkingStep",
          },
        ],
      }),
      {
        maxItems: 200,
      },
    ),
    cancellationOrigin: Type.Optional(
      RawSchema({
        enum: [
          "user_stop",
          "chat_deletion",
          "workspace_authority_change",
          "computer_use_disabled",
          "scheduled_task_cancel",
          "application_shutdown",
        ],
      }),
    ),
    claimCheck: Type.Optional(
      ExactObject({
        kind: Type.Literal("unverified_success"),
        stepIds: Type.Array(Type.String(), {
          minItems: 1,
          maxItems: 20,
          uniqueItems: true,
        }),
      }),
    ),
  },
  {
    allOf: [
      {
        if: {
          required: ["version"],
          properties: {
            version: {
              enum: [1, 2],
            },
          },
        },
        then: {
          properties: {
            steps: {
              items: {
                not: {
                  anyOf: [
                    {
                      required: ["questionnaire"],
                    },
                    {
                      required: ["extraction"],
                    },
                    {
                      required: ["stoppedByUser"],
                    },
                  ],
                },
              },
            },
          },
        },
      },
    ],
  },
);

export const MessageSchema = ExactObject({
  id: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
  role: RawSchema({
    enum: ["user", "assistant"],
  }),
  text: Type.String({
    maxLength: 200000,
  }),
  reasoning: Type.Optional(
    Type.String({
      maxLength: 100000,
    }),
  ),
  attachments: Type.Optional(
    Type.Array(SchemaRef("MessageAttachment"), {
      maxItems: 20,
    }),
  ),
  appPanels: Type.Optional(
    Type.Array(SchemaRef("AppControlPanel"), {
      maxItems: 4,
    }),
  ),
  appProposals: Type.Optional(
    Type.Array(SchemaRef("AppProposalRef"), {
      maxItems: 8,
    }),
  ),
  outcome: Type.Optional(SchemaRef("MessageOutcome")),
  timeline: Type.Optional(SchemaRef("GenerationTimeline")),
  htmlArtifacts: Type.Optional(
    Type.Array(
      ExactObject({
        id: Type.String({
          minLength: 1,
          maxLength: 256,
        }),
        title: Type.String({
          minLength: 1,
          maxLength: 120,
        }),
      }),
      {
        maxItems: 40,
      },
    ),
  ),
  visuals: Type.Optional(
    Type.Array(
      ExactObject({
        id: Type.String({
          pattern: "^[A-Za-z0-9._:-]{1,256}$",
        }),
        kind: StringEnum(["ui", "html"] as const),
        title: Type.String({
          minLength: 1,
          maxLength: 120,
        }),
        toolCallId: Type.Optional(
          Type.String({
            pattern: "^call-[1-9][0-9]*$",
          }),
        ),
        fallbackText: Type.Optional(
          Type.String({
            minLength: 1,
            maxLength: 4000,
          }),
        ),
        snapshotAttachmentId: Type.Optional(
          Type.String({
            pattern: "^[A-Za-z0-9._:-]{1,256}$",
          }),
        ),
        layout: Type.Optional(StringEnum(["wide"] as const)),
      }),
      {
        description:
          "Additive in contract revision 28 (feature chat-visuals-v1): inline visuals in reply order. Clients show the snapshot image (an attachment on this message) after the matching timeline tool step, else fallbackText, and drop entries they cannot parse.",
        maxItems: 40,
      },
    ),
  ),
  inputSource: Type.Optional(
    StringEnum(["voice"] as const, {
      description:
        'Additive in contract revision 60, user messages only: Aiden Live sent this message for the person on the Mac. Clients show a small "By voice" label; they ignore the key on assistant messages and any value they do not know.',
    }),
  ),
  createdAt: Type.String({
    format: "date-time",
  }),
});

export const ChatSchema = ExactObject(
  {
    id: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    workspaceId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    botId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 160,
        pattern: "^[A-Za-z0-9._:-]+$",
      }),
    ),
    title: Type.String({
      maxLength: 1024,
    }),
    titlePending: Type.Optional(
      Type.Boolean({
        enum: [true],
      }),
    ),
    forkedFrom: Type.Optional(
      RawSchema({
        description: "Additive in contract revision 21: present on a chat created by Fork.",
        allOf: [
          {
            $ref: "#/components/schemas/ChatForkLineage",
          },
        ],
      }),
    ),
    providerId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 256,
      }),
    ),
    modelId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 512,
      }),
    ),
    thinkingLevel: Type.Optional(
      StringEnum(["off", "low", "medium", "high", "xhigh", "max"] as const, {
        description:
          "Contract revision 70: the chat's own thinking level (an Agent Slider stop), present only with providerId and modelId and never on a Bot chat. Absent: the model's saved level applies.",
      }),
    ),
    messages: Type.Array(SchemaRef("Message"), {
      maxItems: 10000,
    }),
    createdAt: Type.String({
      format: "date-time",
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    revision: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
  },
  {
    "x-aiden-max-json-response-bytes": 1048576,
    "x-aiden-updated-at-not-before-created-at": true,
    not: {
      required: ["botId", "thinkingLevel"],
    },
    dependentRequired: {
      providerId: ["modelId"],
      thinkingLevel: ["modelId"],
      modelId: ["providerId"],
    },
  },
);

export const ChatTriageSchema = ExactObject(
  {
    chatId: Type.String({
      minLength: 1,
      maxLength: 160,
    }),
    revision: Type.Integer({
      minimum: 1,
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    pinnedAt: Type.Optional(
      Type.String({
        format: "date-time",
      }),
    ),
    doneAt: Type.Optional(
      Type.String({
        format: "date-time",
      }),
    ),
    snoozedUntil: Type.Optional(
      Type.String({
        format: "date-time",
      }),
    ),
  },
  {
    description:
      "A chat's Inbox triage on its host (chat-triage-v1). revision starts at 1 and rises with every write; pass it back as ifRevision.",
  },
);

export const ChatSummarySchema = Type.Object(
  {
    id: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    workspaceId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    title: Type.String({
      maxLength: 1024,
    }),
    titlePending: Type.Boolean(),
    createdAt: Type.String({
      format: "date-time",
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    revision: Type.String({
      minLength: 47,
      maxLength: 47,
      pattern: "^rev_[A-Za-z0-9_-]{43}$",
    }),
    activity: RawSchema({
      enum: ["idle", "active"],
    }),
    rowState: Type.Optional(
      RawSchema({
        description:
          "Additive in contract revision 18. List-row state in display priority: needs_approval (a tool approval is waiting), needs_input (an ask-user question is waiting), working (a turn is running), or idle. Older servers omit it; clients then fall back to activity.",
        enum: ["needs_approval", "needs_input", "working", "idle"],
      }),
    ),
    unread: Type.Optional(
      Type.Boolean({
        description:
          "Additive in contract revision 18. True only when assistant output was persisted after the chat was last viewed on any surface (desktop or a paired device). Output older than the host's read-tracking baseline is never unread. Always false on hosts that do not advertise chat-read-state-v1.",
      }),
    ),
    lastRunFailed: Type.Optional(
      Type.Boolean({
        description:
          "Additive in contract revision 36. Present, and true, only when the chat's newest assistant output is a failed turn (a provider failure or a failed generation timeline; a Stop is not a failure). Clients show Failed in place of the unread dot while unread is true. Older servers omit it.",
        enum: [true],
      }),
    ),
    forkedFrom: Type.Optional(
      RawSchema({
        description:
          "Additive in contract revision 21: lineage for the sidebar fork glyph. Rows never carry the summary.",
        allOf: [
          {
            $ref: "#/components/schemas/ChatForkLineageRow",
          },
        ],
      }),
    ),
    attentionSince: Type.Optional(
      Type.String({
        description:
          "Additive in contract revision 52 (inbox-signals-v1). While a live run waits on an approval or question, when the oldest pending approval was raised, or else the oldest question. Absent otherwise.",
        format: "date-time",
      }),
    ),
    runStartedAt: Type.Optional(
      Type.String({
        description:
          "Additive in contract revision 52. While a run is live, when it started. Absent otherwise.",
        format: "date-time",
      }),
    ),
    lastAssistantMessageId: Type.Optional(
      Type.String({
        pattern: "^[A-Za-z0-9._:-]{1,128}$",
        description: "Message boundary for read actions on this Inbox row.",
      }),
    ),
    lastAssistantAt: Type.Optional(
      Type.String({
        description:
          "Additive in contract revision 52. When the chat's newest assistant output (or failed turn) was persisted. Absent before the first reply.",
        format: "date-time",
      }),
    ),
    pinnedAt: Type.Optional(
      Type.String({
        description:
          "Additive in contract revision 52. When the chat was pinned in the Inbox. Present only with triageRevision.",
        format: "date-time",
      }),
    ),
    doneAt: Type.Optional(
      Type.String({
        description:
          "Additive in contract revision 52. When the chat was marked done. Newer output brings it back. Present only with triageRevision.",
        format: "date-time",
      }),
    ),
    snoozedUntil: Type.Optional(
      Type.String({
        description:
          "Additive in contract revision 52. When the chat's snooze ends. Present only with triageRevision.",
        format: "date-time",
      }),
    ),
    triageRevision: Type.Optional(
      Type.Integer({
        description:
          "Additive in contract revision 52. The revision of the chat's triage entry (chat-triage-v1); absent when the chat has never been triaged. Clients send it as ifRevision and drop their own pending write once the host reports it.",
        minimum: 1,
      }),
    ),
    inboxBucket: Type.Optional(
      RawSchema({
        description:
          "Additive in contract revision 52 (inbox-signals-v1). The Inbox bucket the host's own placement rules give the row, computed from the state the host holds: needs_you (a pending approval or question, or unread output from a failed run), working, done (marked done with no newer output), snoozed, pinned, updates (unread), or earlier (read and idle, however old). The host can't know which chat a device has open, so the row counts as not open, and it applies no recent window. Clients recheck the time-based parts against their own clock: a snoozed row past its snoozedUntil is awake, and an earlier row older than the client's recent window ages out. Needs you rows order by tier from rowState (approval, question, then failed). Later hosts may send values outside this list; a client places those rows itself, as it does a bucket without an inboxSortAt. Present only with inboxSortAt.",
        enum: ["needs_you", "pinned", "updates", "earlier", "working", "snoozed", "done"],
      }),
    ),
    inboxSortAt: Type.Optional(
      Type.String({
        description:
          "Additive in contract revision 52. The time the row orders by within its inboxBucket: needs_you by attentionSince (else updatedAt), oldest first; pinned by pinnedAt and updates by lastAssistantAt (else updatedAt), newest first; earlier by updatedAt, newest first; working by runStartedAt (else updatedAt), oldest first. A done or snoozed row carries the time it orders by in the bucket it returns to. Present only with inboxBucket.",
        format: "date-time",
      }),
    ),
  },
  {
    description:
      "Transcript-free regular-chat projection. Harmless additive fields are tolerated, while clients still apply the recursive private-field denial policy.",
    "x-aiden-updated-at-not-before-created-at": true,
    additionalProperties: true,
  },
);

export const ChatForkSummarySchema = ExactObject(
  {
    state: RawSchema({
      enum: ["pending", "ready", "failed"],
    }),
    afterMessageId: Type.String({
      minLength: 1,
      maxLength: 160,
      pattern: "^[A-Za-z0-9_-]+$",
      description: "The fork's last copied message; the summary follows it.",
    }),
    focus: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 1000,
        description: "The focus the summary was asked for.",
      }),
    ),
    text: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 32000,
      }),
    ),
    error: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 1000,
        description:
          "Why the summary failed, in Aiden's own words. Provider errors stay on the Mac.",
      }),
    ),
  },
  {
    description:
      "Contract revision 21. What happened after the fork point in the source chat, summarized for the fork's model context. Messages sent while it is pending wait for it; a failed summary blocks sending until it is retried or skipped.",
  },
);

export const ChatForkLineageSchema = ExactObject(
  {
    chatId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]{1,128}$",
    }),
    messageId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]{1,128}$",
    }),
    position: RawSchema({
      enum: ["after", "before"],
    }),
    at: Type.String({
      format: "date-time",
    }),
    summary: Type.Optional(SchemaRef("ChatForkSummary")),
  },
  {
    description:
      "Contract revision 21. The chat and message this chat was forked from. The source may since have been deleted.",
  },
);

export const ChatForkLineageRowSchema = ExactObject(
  {
    chatId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]{1,128}$",
    }),
    messageId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]{1,128}$",
    }),
    position: RawSchema({
      enum: ["after", "before"],
    }),
    at: Type.String({
      format: "date-time",
    }),
  },
  {
    description: "Contract revision 21. Fork lineage on a chat row, without the summary.",
  },
);

export const ChatForkRequestSchema = RawSchema({
  description:
    "A fork at one message, or (contract revision 64, chat:continue-in-new-chat) a continue of a chat whose workspace folder is gone into another workspace.",
  oneOf: [
    {
      type: "object",
      required: ["messageId", "position"],
      properties: {
        messageId: {
          type: "string",
          minLength: 1,
          maxLength: 128,
          pattern: "^[A-Za-z0-9._:-]{1,128}$",
        },
        position: {
          enum: ["after", "before"],
        },
        summary: {
          type: "object",
          description: "Fork with summary (chat-fork-summary-v1).",
          properties: {
            focus: {
              type: "string",
              minLength: 1,
              maxLength: 1000,
              description: "Optional focus for the summary; surrounding whitespace is trimmed.",
            },
          },
          additionalProperties: false,
        },
      },
      additionalProperties: false,
    },
    {
      $ref: "#/components/schemas/ChatContinueInNewChatRequest",
    },
  ],
});

export const ChatContinueInNewChatRequestSchema = ExactObject(
  {
    continueIn: ExactObject({
      workspaceId: Type.String({
        minLength: 1,
        maxLength: 128,
        pattern: "^[A-Za-z0-9._:-]{1,128}$",
      }),
    }),
  },
  {
    description:
      "Contract revision 64 (chat:continue-in-new-chat). Fork the whole conversation, through its newest reply, into the workspace named here. Send the id of a workspace from /workspaces, or of a hidden noWorkspace record for No workspace.",
  },
);

export const ChatForkResultSchema = ExactObject({
  chat: SchemaRef("Chat", {
    description: "The new fork; it always carries forkedFrom.",
  }),
  prefill: Type.Optional(
    ExactObject(
      {
        text: Type.String({
          maxLength: 200000,
        }),
        attachments: Type.Optional(
          Type.Array(SchemaRef("AttachmentReference"), {
            maxItems: 10,
          }),
        ),
      },
      {
        description:
          "Only for position before: the chosen prompt to edit and resend in the fork. Attachments that cannot be restaged are omitted.",
      },
    ),
  ),
});

export const ChatForkSummaryCancelSchema = ExactObject({
  cancelled: Type.Boolean({
    description: "False when no summary was running.",
  }),
});

export const ChatSummaryPageSchema = Type.Object(
  {
    summaries: Type.Array(SchemaRef("ChatSummary"), {
      maxItems: 200,
    }),
    nextCursor: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 512,
        pattern: "^cur_[A-Za-z0-9_-]{1,384}\\.[A-Za-z0-9_-]{43}$",
      }),
    ),
  },
  {
    "x-aiden-max-json-response-bytes": 1048576,
    additionalProperties: true,
  },
);

export const ChatPreviousTurnSchema = ExactObject(
  {
    turnId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    startedAt: Type.String({
      format: "date-time",
    }),
  },
  {
    description:
      "Opaque public turn selector for a historical roster. It contains no transcript or private generation identity.",
  },
);

export const SkillInvocationSchema = ExactObject({
  version: Type.Literal(1),
  invocationId: Type.String({
    maxLength: 64,
  }),
  displayName: Type.String({
    maxLength: 80,
  }),
  source: RawSchema({
    enum: ["builtin", "configured", "workspace", "global"],
  }),
});

export const ChatSkillCatalogEntrySchema = ExactObject({
  invocationId: Type.String({
    maxLength: 64,
  }),
  name: Type.String({
    maxLength: 80,
  }),
  description: Type.String({
    maxLength: 240,
  }),
  source: RawSchema({
    enum: ["builtin", "configured", "workspace", "global"],
  }),
  available: Type.Boolean(),
  unavailableReason: Type.Optional(
    Type.String({
      maxLength: 160,
    }),
  ),
});

export const ChatContextPressureSchema = ExactObject({
  chatId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,128}$",
  }),
  pressure: RawSchema({
    oneOf: [
      {
        $ref: "#/components/schemas/ContextPressure",
      },
      {
        type: "null",
      },
    ],
  }),
});

export const ContextPressureSchema = ExactObject(
  {
    contextTokens: Type.Number({
      minimum: 0,
      maximum: 9007199254740991,
      description: "Projected total tokens for the next request.",
    }),
    contextWindow: Type.Number({
      minimum: 1,
      maximum: 9007199254740991,
      description: "The pricing model's context window.",
    }),
    inputBudgetTokens: Type.Number({
      minimum: 0,
      maximum: 9007199254740991,
      description: "Usable input budget after response and safety reserves.",
    }),
    reservedTokens: Type.Number({
      minimum: 0,
      maximum: 9007199254740991,
      description: "Tokens reserved for output and safety margin.",
    }),
    percentOfWindow: Type.Number({
      minimum: 0,
      maximum: 9007199254740991,
      description: "contextTokens / contextWindow, in percent.",
    }),
    percentOfUsableInput: Type.Number({
      minimum: 0,
      maximum: 9007199254740991,
      description: "contextTokens / inputBudgetTokens, in percent.",
    }),
    shouldCompact: Type.Boolean({
      description: "The host compacts before the next request.",
    }),
    messageTokens: Type.Number({
      minimum: 0,
      maximum: 9007199254740991,
      description: "Estimated tokens for the conversation.",
    }),
    staticTokens: Type.Number({
      minimum: 0,
      maximum: 9007199254740991,
      description: "Estimated tokens for the system prompt and tool schemas.",
    }),
    source: StringEnum(["provider-anchored", "estimated"] as const),
    computedAt: Type.Number({
      minimum: 0,
      maximum: 9007199254740991,
      description: "Epoch milliseconds when the host computed this projection.",
    }),
  },
  {
    description:
      "Contract revision 41. Every field the host's projection sends; the host's breakdown and prompt cache never cross the wire.",
  },
);

export const ChatSkillCatalogSchema = ExactObject({
  skills: Type.Array(SchemaRef("ChatSkillCatalogEntry"), {
    maxItems: 500,
  }),
});

export const BackgroundJobsSchema = ExactObject(
  {
    jobs: Type.Array(SchemaRef("BackgroundJob"), {
      maxItems: 40,
    }),
  },
  {
    description: "Contract revision 49 (chat:jobs).",
  },
);

export const BackgroundJobSchema = ExactObject({
  id: Type.String({
    pattern: "^job_[0-9a-f]{8}$",
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 200,
    description: "The agent's short label, else the command.",
  }),
  state: StringEnum(["running", "exited", "failed", "stopped"] as const),
  startedAt: Type.String({
    format: "date-time",
  }),
  endedAt: Type.Optional(
    Type.String({
      format: "date-time",
      description: "Present exactly when the job is not running.",
    }),
  ),
  exitCode: Type.Optional(
    Type.Integer({
      description: "Only for exited or failed jobs whose exit code is known.",
    }),
  ),
  endReason: Type.Optional(
    StringEnum(
      [
        "agent",
        "person",
        "output-limit",
        "chat-deleted",
        "access-changed",
        "app-quit",
        "chat-settled",
      ] as const,
      {
        description:
          "Present exactly when the job is stopped. `chat-settled` (revision 63): the agent asked for the job to stop once the chat went quiet, and it did. Clients show an unknown reason as plain Stopped.",
      },
    ),
  ),
  fromCommand: Type.Optional(
    RawSchema({
      type: "boolean",
      const: true,
      description: "A run_command call left these processes running; they have no exit code.",
    }),
  ),
  ports: Type.Array(
    Type.Integer({
      minimum: 1,
      maximum: 65535,
    }),
    {
      maxItems: 5,
      description: "TCP ports it listens on, on the Mac; empty unless it runs.",
    },
  ),
});

export const ChatMessagesWindowSchema = ExactObject(
  {
    chatId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    revision: Type.String({
      maxLength: 128,
    }),
    messages: Type.Array(SchemaRef("Message"), {
      maxItems: 200,
      description: "Oldest first.",
    }),
    hasOlder: Type.Boolean({
      description: "True when older visible messages exist before the first returned message.",
    }),
    workspaceId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 128,
      }),
    ),
    botId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 160,
        pattern: "^[A-Za-z0-9._:-]+$",
      }),
    ),
    title: Type.Optional(
      Type.String({
        maxLength: 1024,
      }),
    ),
    titlePending: Type.Optional(
      Type.Boolean({
        enum: [true],
      }),
    ),
    providerId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 256,
      }),
    ),
    modelId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 512,
      }),
    ),
    thinkingLevel: Type.Optional(
      StringEnum(["off", "low", "medium", "high", "xhigh", "max"] as const, {
        description:
          "Contract revision 70: the chat's own thinking level (an Agent Slider stop), present only with providerId and modelId and never on a Bot chat. Absent: the model's saved level applies.",
      }),
    ),
    createdAt: Type.Optional(
      Type.String({
        format: "date-time",
      }),
    ),
    updatedAt: Type.Optional(
      Type.String({
        format: "date-time",
      }),
    ),
    forkedFrom: Type.Optional(
      RawSchema({
        description: "Additive in contract revision 21: present on a fork, with its summary.",
        allOf: [
          {
            $ref: "#/components/schemas/ChatForkLineage",
          },
        ],
      }),
    ),
  },
  {
    description:
      "Contract revision 23 (chat-messages-window-metadata-v1) adds the chat metadata a whole-chat read returns: workspaceId, botId, title, titlePending, providerId/modelId, createdAt and updatedAt. A host advertising chat-messages-window-metadata-v1 always includes workspaceId, title, createdAt and updatedAt; a client that refreshes from a window falls back to GET /chats/{chatId} when they are absent.",
    not: {
      required: ["botId", "thinkingLevel"],
    },
    "x-aiden-max-json-response-bytes": 1048576,
    dependentRequired: {
      providerId: ["modelId"],
      thinkingLevel: ["modelId"],
      modelId: ["providerId"],
    },
  },
);

export const AppControlPanelSchema = ExactObject({
  version: Type.Literal(1),
  id: Type.String({
    pattern: "^[A-Za-z0-9_-]{1,128}$",
  }),
  topic: RawSchema({
    enum: ["appearance", "memory", "web-search", "skills"],
  }),
  fallback: Type.String({
    maxLength: 500,
  }),
  workspaceId: Type.Optional(
    Type.String({
      pattern: "^[A-Za-z0-9_-]{1,128}$",
    }),
  ),
});

export const AppControlOptionSchema = ExactObject({
  value: Type.String({
    minLength: 1,
    maxLength: 80,
  }),
  label: Type.String({
    maxLength: 120,
  }),
});

export const AppControlRowSchema = ExactObject({
  id: RawSchema({
    enum: [
      "appearance.mode",
      "appearance.chatWidth",
      "appearance.reduceMotion",
      "memory.enabled",
      "memory.workspace",
      "webSearch.enabled",
      "skills.enabled",
    ],
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  description: Type.String({
    maxLength: 500,
  }),
  scope: Type.String({
    maxLength: 256,
  }),
  value: RawSchema({
    oneOf: [
      {
        type: "boolean",
      },
      {
        type: "string",
        maxLength: 80,
      },
    ],
  }),
  revision: Type.String({
    pattern: "^[A-Za-z0-9_-]{1,128}$",
  }),
  options: Type.Optional(
    Type.Array(SchemaRef("AppControlOption"), {
      maxItems: 50,
    }),
  ),
  disabledReason: Type.Optional(
    Type.String({
      maxLength: 500,
    }),
  ),
});

export const AppControlSnapshotSchema = ExactObject({
  version: Type.Literal(1),
  title: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  target: Type.String({
    minLength: 1,
    maxLength: 256,
  }),
  policy: RawSchema({
    enum: ["disabled", "ask", "safe"],
  }),
  rows: Type.Array(SchemaRef("AppControlRow"), {
    maxItems: 8,
  }),
});

export const AppControlOperationSchema = ExactObject({
  control: RawSchema({
    enum: [
      "appearance.mode",
      "appearance.chatWidth",
      "appearance.reduceMotion",
      "memory.enabled",
      "memory.workspace",
      "webSearch.enabled",
      "skills.enabled",
    ],
  }),
  value: RawSchema({
    oneOf: [
      {
        type: "boolean",
      },
      {
        type: "string",
        maxLength: 80,
      },
    ],
  }),
  expectedRevision: Type.String({
    pattern: "^[A-Za-z0-9_-]{1,128}$",
  }),
  operationId: Type.String({
    pattern: "^[A-Za-z0-9_-]{1,128}$",
  }),
});

export const AppControlReceiptSchema = ExactObject({
  status: RawSchema({
    enum: ["applied", "already_set", "outcome_unknown"],
  }),
  operationId: Type.String({
    pattern: "^[A-Za-z0-9_-]{1,128}$",
  }),
  control: RawSchema({
    enum: [
      "appearance.mode",
      "appearance.chatWidth",
      "appearance.reduceMotion",
      "memory.enabled",
      "memory.workspace",
      "webSearch.enabled",
      "skills.enabled",
    ],
  }),
  value: RawSchema({
    oneOf: [
      {
        type: "boolean",
      },
      {
        type: "string",
        maxLength: 80,
      },
    ],
  }),
  scope: Type.String({
    maxLength: 256,
  }),
  effective: RawSchema({
    enum: ["now", "next_turn", "next_session", "after_preview"],
  }),
  warning: Type.Optional(
    Type.String({
      maxLength: 500,
    }),
  ),
});

export const BrowserRecordingRecapSchema = ExactObject(
  {
    id: Type.String({
      pattern: "^recording-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$",
    }),
    mimeType: RawSchema({
      enum: ["video/mp4", "video/webm"],
    }),
    durationMs: Type.Integer({
      minimum: 0,
      maximum: 360000,
    }),
    sizeBytes: Type.Integer({
      minimum: 1,
      maximum: 134217728,
    }),
  },
  {
    description:
      "Contract revision 46: the video a completed browser_recording_stop step saved. Display-only; the bytes are read from GET /chats/{chatId}/recordings/{recordingId}.",
  },
);

export const InboxHintDomainSchema = StringEnum([
  "chats",
  "bots",
  "workspaces",
  "runs",
  "models",
  "schedules",
  "keep_awake",
  "routine_feed",
] as const);

export const InboxHintEventSchema = RawSchema({
  description: "Contract revision 74. One JSON payload on GET /inbox/events.",
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      required: ["protocolVersion", "type"],
      properties: {
        protocolVersion: {
          const: 1,
        },
        type: {
          const: "ready",
        },
      },
    },
    {
      type: "object",
      additionalProperties: false,
      required: ["protocolVersion", "type", "domains"],
      properties: {
        protocolVersion: {
          const: 1,
        },
        type: {
          const: "hint",
        },
        domains: {
          type: "array",
          minItems: 1,
          maxItems: 8,
          uniqueItems: true,
          items: {
            $ref: "#/components/schemas/InboxHintDomain",
          },
        },
      },
    },
  ],
});

export const AppProposalRefSchema = ExactObject({
  version: RawSchema({
    const: 1,
  }),
  id: Type.String({
    pattern: "^[A-Za-z0-9_-]{1,128}$",
  }),
  kind: RawSchema({
    enum: [
      "mcp.save",
      "mcp.remove",
      "mcp.enable",
      "provider.save",
      "provider.remove",
      "provider.settings",
      "workspace.add",
      "workspace.remove",
      "workspace.worktree_create",
      "workspace.worktree_remove",
      "workspace.toggle_mcp",
      "bot.create",
      "bot.mcp_grant",
      "skill.propose",
      "agent.propose",
      "hook.propose",
      "system.spending",
      "system.shortcut",
      "system.web_search",
      "system.update_restart",
    ],
  }),
  title: Type.String({
    minLength: 1,
    maxLength: 200,
  }),
  summary: Type.String({
    maxLength: 600,
  }),
  fallback: Type.String({
    maxLength: 600,
  }),
});

export const AppProposalDetailRowSchema = ExactObject({
  label: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  value: Type.String({
    maxLength: 36000,
  }),
  monospace: Type.Optional(Type.Boolean()),
  multiline: Type.Optional(Type.Boolean()),
});

export const AppProposalScopeOptionSchema = ExactObject({
  id: Type.String({
    pattern: "^[A-Za-z0-9_-]{1,64}$",
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 160,
  }),
  description: Type.Optional(
    Type.String({
      maxLength: 500,
    }),
  ),
  digest: Type.String({
    pattern: "^[a-f0-9]{64}$",
  }),
});

export const AppProposalSecretFieldSchema = ExactObject({
  key: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,64}$",
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 160,
  }),
  description: Type.Optional(
    Type.String({
      maxLength: 500,
    }),
  ),
  required: Type.Optional(Type.Boolean()),
  placeholder: Type.Optional(
    Type.String({
      maxLength: 160,
    }),
  ),
});

export const AppProposalViewSchema = ExactObject({
  version: RawSchema({
    const: 1,
  }),
  id: Type.String({
    pattern: "^[A-Za-z0-9_-]{1,128}$",
  }),
  chatId: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
  workspaceId: Type.Optional(
    Type.String({
      maxLength: 128,
    }),
  ),
  kind: RawSchema({
    $ref: "#/components/schemas/AppProposalRef/properties/kind",
  }),
  status: RawSchema({
    enum: ["pending", "approved", "declined", "cancelled", "failed"],
  }),
  title: Type.String({
    minLength: 1,
    maxLength: 200,
  }),
  summary: Type.String({
    maxLength: 600,
  }),
  details: Type.Array(SchemaRef("AppProposalDetailRow"), {
    maxItems: 32,
  }),
  warnings: Type.Optional(
    Type.Array(
      Type.String({
        maxLength: 500,
      }),
      {
        maxItems: 16,
      },
    ),
  ),
  digest: Type.String({
    pattern: "^[a-f0-9]{64}$",
  }),
  scopeOptions: Type.Optional(
    Type.Array(SchemaRef("AppProposalScopeOption"), {
      maxItems: 8,
    }),
  ),
  defaultScopeId: Type.Optional(
    Type.String({
      pattern: "^[A-Za-z0-9_-]{1,64}$",
    }),
  ),
  secretFields: Type.Optional(
    Type.Array(SchemaRef("AppProposalSecretField"), {
      maxItems: 8,
    }),
  ),
  oauthServerId: Type.Optional(
    Type.String({
      maxLength: 128,
    }),
  ),
  approveLabel: Type.Optional(
    Type.String({
      maxLength: 80,
    }),
  ),
  createdAt: Type.Integer({
    minimum: 0,
  }),
  settledAt: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
  outcomeMessage: Type.Optional(
    Type.String({
      maxLength: 1000,
    }),
  ),
  remoteSupported: Type.Optional(Type.Boolean()),
});

export const AppProposalDecisionSchema = ExactObject({
  decision: RawSchema({
    enum: ["approve", "decline"],
  }),
  digest: Type.String({
    pattern: "^[a-f0-9]{64}$",
  }),
  scopeId: Type.Optional(
    Type.String({
      pattern: "^[A-Za-z0-9_-]{1,64}$",
    }),
  ),
  secrets: Type.Optional(
    RawSchema({
      type: "object",
      maxProperties: 8,
      additionalProperties: {
        type: "string",
        maxLength: 16384,
      },
    }),
  ),
});

export const ChatsSchemas: Record<string, TSchema> = {
  MessageAttachment: MessageAttachmentSchema,
  AttachmentReference: AttachmentReferenceSchema,
  RawAttachmentUpload: RawAttachmentUploadSchema,
  AttachmentUpload: AttachmentUploadSchema,
  MessageOutcome: MessageOutcomeSchema,
  GenerationLineChanges: GenerationLineChangesSchema,
  GenerationToolStep: GenerationToolStepSchema,
  WebExtractRecap: WebExtractRecapSchema,
  WebExtractRecapField: WebExtractRecapFieldSchema,
  GenerationThinkingStep: GenerationThinkingStepSchema,
  GenerationTimeline: GenerationTimelineSchema,
  Message: MessageSchema,
  Chat: ChatSchema,
  ChatTriage: ChatTriageSchema,
  ChatSummary: ChatSummarySchema,
  ChatForkSummary: ChatForkSummarySchema,
  ChatForkLineage: ChatForkLineageSchema,
  ChatForkLineageRow: ChatForkLineageRowSchema,
  ChatForkRequest: ChatForkRequestSchema,
  ChatContinueInNewChatRequest: ChatContinueInNewChatRequestSchema,
  ChatForkResult: ChatForkResultSchema,
  ChatForkSummaryCancel: ChatForkSummaryCancelSchema,
  ChatSummaryPage: ChatSummaryPageSchema,
  ChatPreviousTurn: ChatPreviousTurnSchema,
  SkillInvocation: SkillInvocationSchema,
  ChatSkillCatalogEntry: ChatSkillCatalogEntrySchema,
  ChatContextPressure: ChatContextPressureSchema,
  ContextPressure: ContextPressureSchema,
  ChatSkillCatalog: ChatSkillCatalogSchema,
  BackgroundJobs: BackgroundJobsSchema,
  BackgroundJob: BackgroundJobSchema,
  ChatMessagesWindow: ChatMessagesWindowSchema,
  AppControlPanel: AppControlPanelSchema,
  AppControlOption: AppControlOptionSchema,
  AppControlRow: AppControlRowSchema,
  AppControlSnapshot: AppControlSnapshotSchema,
  AppControlOperation: AppControlOperationSchema,
  AppControlReceipt: AppControlReceiptSchema,
  AppProposalRef: AppProposalRefSchema,
  AppProposalDetailRow: AppProposalDetailRowSchema,
  AppProposalScopeOption: AppProposalScopeOptionSchema,
  AppProposalSecretField: AppProposalSecretFieldSchema,
  AppProposalView: AppProposalViewSchema,
  AppProposalDecision: AppProposalDecisionSchema,
  BrowserRecordingRecap: BrowserRecordingRecapSchema,
  InboxHintDomain: InboxHintDomainSchema,
  InboxHintEvent: InboxHintEventSchema,
};
