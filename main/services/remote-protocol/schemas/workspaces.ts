import { Type, type TSchema } from "typebox";
import { ExactObject, SchemaRef, RawSchema } from "../schema-primitives.js";

export const WorkspaceSchema = ExactObject({
  id: Type.String(),
  name: Type.String(),
  permission: RawSchema({
    enum: ["full", "ask", "none"],
  }),
  memoryEnabled: Type.Boolean(),
  hasFolder: Type.Boolean(),
  isManagedWorktree: Type.Boolean(),
  noWorkspace: Type.Optional(
    RawSchema({
      type: "boolean",
      const: true,
      description:
        "Contract revision 51. Present only on a hidden folder Aiden made for one chat without a workspace. Clients list those chats under one Chats group instead of a workspace each.",
    }),
  ),
  branchName: Type.Optional(Type.String()),
  repositoryName: Type.Optional(Type.String()),
  git: Type.Optional(
    ExactObject({
      isRepo: Type.Boolean(),
      branch: Type.Optional(Type.String()),
      uncommitted: Type.Optional(
        Type.Integer({
          minimum: 0,
        }),
      ),
    }),
  ),
  createdAt: Type.String({
    format: "date-time",
  }),
  updatedAt: Type.String({
    format: "date-time",
  }),
  revision: Type.String(),
});

export const WorkspaceCreateSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      required: ["mode", "name"],
      properties: {
        mode: {
          const: "folderless",
        },
        name: {
          type: "string",
          minLength: 1,
          maxLength: 120,
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["mode"],
      properties: {
        mode: {
          const: "scratch",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["mode", "selection"],
      properties: {
        mode: {
          const: "selected-folder",
        },
        selection: {
          type: "string",
          pattern: "^sel_[A-Za-z0-9_-]{43}$",
        },
        name: {
          type: "string",
          minLength: 1,
          maxLength: 120,
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["mode", "selection", "url", "files"],
      properties: {
        mode: {
          const: "clone",
        },
        selection: {
          type: "string",
          pattern: "^sel_[A-Za-z0-9_-]{43}$",
        },
        url: {
          type: "string",
          minLength: 1,
          maxLength: 2048,
        },
        files: {
          type: "array",
          maxItems: 16,
          items: {
            type: "object",
            required: ["name", "content"],
            properties: {
              name: {
                type: "string",
                maxLength: 80,
                pattern: "^\\.(?:env|dev\\.vars)(?:\\.[A-Za-z0-9_-][A-Za-z0-9_.-]*)?$",
              },
              content: {
                type: "string",
                maxLength: 131072,
              },
            },
            additionalProperties: false,
          },
        },
      },
      additionalProperties: false,
      description:
        "Desktop-only, requires workspace:manage and workspace:browse. Clones into a new repository-name child of the selected approved folder. Optional ignored root-level environment text files are at most 128 KiB each and 512 KiB total. Request cancellation stops the clone before publication when possible; a lost reply must be reconciled before a fresh request.",
    },
  ],
});

export const WorkspacePatchSchema = ExactObject(
  {
    name: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 120,
      }),
    ),
    permission: Type.Optional(
      RawSchema({
        enum: ["full", "ask", "none"],
      }),
    ),
    memoryEnabled: Type.Optional(Type.Boolean()),
    confirmedForeground: Type.Literal(true),
  },
  {
    minProperties: 2,
  },
);

export const BrowserRootSchema = ExactObject({
  id: Type.String({
    maxLength: 128,
  }),
  label: Type.String({
    maxLength: 120,
  }),
  location: Type.String({
    pattern: "^loc_[A-Za-z0-9_-]{43}$",
  }),
  policyRevision: Type.String({
    maxLength: 128,
  }),
});

export const BrowserEntrySchema = ExactObject({
  id: Type.String({
    maxLength: 128,
  }),
  name: Type.String({
    maxLength: 255,
  }),
  location: Type.String({
    pattern: "^loc_[A-Za-z0-9_-]{43}$",
  }),
});

export const BrowserPageSchema = ExactObject({
  rootId: Type.String({
    maxLength: 128,
  }),
  label: Type.String({
    maxLength: 120,
  }),
  breadcrumbs: Type.Array(
    ExactObject({
      label: Type.String({
        maxLength: 255,
      }),
      location: Type.String({
        pattern: "^loc_[A-Za-z0-9_-]{43}$",
      }),
    }),
    {
      maxItems: 20,
    },
  ),
  entries: Type.Array(SchemaRef("BrowserEntry"), {
    maxItems: 200,
  }),
  nextCursor: Type.Optional(
    Type.String({
      pattern: "^cur_[A-Za-z0-9_-]{43}$",
    }),
  ),
});

export const WorkspaceSelectionSchema = ExactObject({
  selection: Type.String({
    pattern: "^sel_[A-Za-z0-9_-]{43}$",
  }),
  displayName: Type.String({
    maxLength: 255,
  }),
  expiresAt: Type.String({
    format: "date-time",
  }),
});

export const ProducedFileSchema = ExactObject(
  {
    relativePath: Type.String({
      minLength: 1,
      maxLength: 240,
      pattern:
        "^(?![/~])(?![A-Za-z]:/)(?![\\s\\S]*(?:^|/)\\.{1,2}(?:/|$))(?![\\s\\S]*//)(?![\\s\\S]*/$)[^\\\\\\u0000-\\u001F\\u007F]+$",
    }),
    operation: RawSchema({
      enum: ["written", "edited"],
    }),
    bytes: Type.Integer({
      minimum: 0,
      maximum: 1000000000,
    }),
  },
  {
    description:
      "Host-confirmed successful write_file/edit_file provenance. Only on completed tool steps. Never an authorization to open a Mac path.",
  },
);

export const FileEntrySchema = ExactObject({
  id: Type.String({
    pattern: "^file_[A-Za-z0-9_-]{43}$",
  }),
  displayPath: Type.String({
    pattern: "^(?!/)(?!.*(?:^|/)\\.\\.(?:/|$)).+$",
    maxLength: 4096,
  }),
  name: Type.String({
    maxLength: 255,
  }),
  kind: RawSchema({
    enum: ["file", "directory", "symlink"],
  }),
  size: Type.Optional(
    Type.Integer({
      minimum: 0,
      maximum: 5242880,
    }),
  ),
  language: Type.Optional(
    Type.String({
      maxLength: 80,
    }),
  ),
});

export const FileIndexSchema = ExactObject({
  directoryPath: Type.Optional(
    Type.String({
      maxLength: 4096,
      description: "Workspace-relative directory, empty for root. Present only for tree pages.",
    }),
  ),
  nextCursor: Type.Optional(
    Type.String({
      pattern: "^cur_[A-Za-z0-9_-]{43}$",
    }),
  ),
  snapshotId: Type.String(),
  entries: Type.Array(SchemaRef("FileEntry"), {
    maxItems: 4000,
  }),
  truncated: Type.Boolean(),
  maxEntries: Type.Literal(4000),
  maxDepth: Type.Literal(20),
});

export const FileDocumentSchema = ExactObject({
  id: Type.String({
    pattern: "^file_[A-Za-z0-9_-]{43}$",
  }),
  displayPath: Type.String({
    pattern: "^(?!/)(?!.*(?:^|/)\\.\\.(?:/|$)).+$",
    maxLength: 4096,
  }),
  content: Type.String({
    maxLength: 5242880,
  }),
  version: Type.String({
    maxLength: 128,
  }),
  truncated: Type.Boolean(),
  warning: Type.Optional(
    Type.String({
      maxLength: 500,
    }),
  ),
});

export const GitDiffRequestSchema = ExactObject({
  snapshotId: Type.String(),
  fileId: Type.String(),
});

export const GitCreateBranchRequestSchema = ExactObject({
  name: Type.String({
    minLength: 1,
    maxLength: 200,
  }),
  startPoint: Type.String({
    minLength: 1,
    maxLength: 500,
  }),
  confirmedForeground: Type.Literal(true),
});

export const GitCheckoutRequestSchema = ExactObject({
  branch: Type.String({
    minLength: 1,
    maxLength: 500,
  }),
  snapshotId: Type.String(),
  confirmedForeground: Type.Literal(true),
});

export const GitCommitRequestSchema = ExactObject({
  snapshotId: Type.String(),
  message: Type.String({
    minLength: 1,
    maxLength: 20000,
  }),
  scope: RawSchema({
    enum: ["all-reviewed", "staged-reviewed"],
  }),
  confirmedForeground: Type.Literal(true),
});

export const GitPushRequestSchema = ExactObject({
  snapshotId: Type.String({
    maxLength: 128,
  }),
  remote: Type.String({
    pattern: "^[A-Za-z0-9._-]{1,200}$",
  }),
  branch: Type.String({
    minLength: 1,
    maxLength: 500,
  }),
  confirmedForeground: Type.Literal(true),
});

export const GitCompareRequestSchema = ExactObject({
  baseRef: Type.String({
    minLength: 1,
    maxLength: 500,
  }),
});

export const GitComparisonDiffRequestSchema = ExactObject({
  comparisonId: Type.String(),
  fileId: Type.String(),
});

export const GitCreateWorktreeRequestSchema = ExactObject({
  branch: Type.String({
    minLength: 1,
    maxLength: 500,
  }),
  name: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  confirmedForeground: Type.Literal(true),
});

export const GitFileProjectionSchema = ExactObject({
  id: Type.String({
    pattern: "^file_[A-Za-z0-9_-]{43}$",
  }),
  displayPath: Type.String({
    pattern: "^(?!/)(?!.*(?:^|/)\\.\\.(?:/|$)).+$",
    maxLength: 4096,
  }),
  status: RawSchema({
    enum: ["added", "modified", "deleted", "renamed", "untracked", "conflicted"],
  }),
  staged: Type.Optional(Type.Boolean()),
  additions: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
  deletions: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
});

export const GitProjectionSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      required: ["kind", "branch", "uncommitted", "files"],
      properties: {
        kind: {
          const: "review",
        },
        branch: {
          type: "string",
        },
        uncommitted: {
          type: "integer",
          minimum: 0,
        },
        files: {
          type: "array",
          maxItems: 4000,
          items: {
            $ref: "#/components/schemas/GitFileProjection",
          },
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "displayPath", "diff", "truncated"],
      properties: {
        kind: {
          const: "diff",
        },
        displayPath: {
          type: "string",
          pattern: "^(?!/)(?!.*(?:^|/)\\.\\.(?:/|$)).+$",
          maxLength: 4096,
        },
        diff: {
          type: "string",
          maxLength: 2000000,
        },
        truncated: {
          type: "boolean",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "current", "branches"],
      properties: {
        kind: {
          const: "branches",
        },
        current: {
          type: "string",
        },
        branches: {
          type: "array",
          items: {
            type: "string",
          },
        },
        unborn: {
          const: true,
          description:
            "Present when the repository has no commits yet; the current branch is listed although it has none.",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "comparisonId", "base", "head", "files"],
      properties: {
        kind: {
          const: "comparison",
        },
        comparisonId: {
          type: "string",
        },
        base: {
          type: "string",
        },
        head: {
          type: "string",
        },
        files: {
          type: "array",
          maxItems: 4000,
          items: {
            $ref: "#/components/schemas/GitFileProjection",
          },
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "allowed"],
      properties: {
        kind: {
          const: "push-capability",
        },
        allowed: {
          type: "boolean",
        },
        reason: {
          type: "string",
          maxLength: 500,
        },
        remote: {
          type: "string",
          pattern: "^[A-Za-z0-9._-]{1,200}$",
        },
        branch: {
          type: "string",
          maxLength: 500,
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "worktrees"],
      properties: {
        kind: {
          const: "worktrees",
        },
        worktrees: {
          type: "array",
          items: {
            type: "object",
            required: ["id", "name", "branch", "managed"],
            properties: {
              id: {
                type: "string",
              },
              name: {
                type: "string",
              },
              branch: {
                type: "string",
              },
              managed: {
                type: "boolean",
              },
            },
            additionalProperties: false,
          },
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "message"],
      properties: {
        kind: {
          const: "mutation",
        },
        message: {
          type: "string",
        },
        branch: {
          type: "string",
        },
        commitId: {
          type: "string",
        },
        workspaceId: {
          type: "string",
        },
        warning: {
          type: "string",
        },
      },
      additionalProperties: false,
    },
  ],
});

export const GitResultSchema = ExactObject({
  operationId: Type.String(),
  status: RawSchema({
    enum: ["snapshot", "accepted", "running", "succeeded", "failed", "conflict"],
  }),
  snapshotId: Type.Optional(Type.String()),
  capability: Type.Optional(
    ExactObject({
      allowed: Type.Boolean(),
      reason: Type.Optional(Type.String()),
    }),
  ),
  result: Type.Optional(SchemaRef("GitProjection")),
});

export const RepositoryIdentitySchema = ExactObject(
  {
    canonicalKey: Type.String({
      minLength: 3,
      maxLength: 512,
      pattern: "^[a-z0-9.-]+(?:/[A-Za-z0-9._~+-]+)+$",
    }),
    relativePath: Type.String({
      maxLength: 4096,
      description: "POSIX path of the workspace folder inside the repository; empty at the root.",
    }),
  },
  {
    description:
      "Credential-free repository identity derived from cached Git data, never by crawling. canonicalKey is host/owner/name with no scheme, port, userinfo, query or .git, so the same checkout on two hosts shares a key.",
  },
);

export const WorkspaceArtifactListSchema = ExactObject(
  {
    artifacts: Type.Array(
      ExactObject({
        id: Type.String({
          pattern: "^[A-Za-z0-9_-]{1,64}$",
        }),
        title: Type.String({
          minLength: 1,
          maxLength: 120,
        }),
        kind: RawSchema({
          enum: ["page"],
          description: "Clients tolerate kinds they do not know.",
        }),
        updatedAt: Type.String({
          format: "date-time",
        }),
      }),
      {
        maxItems: 100,
      },
    ),
    truncated: Type.Optional(Type.Literal(true)),
  },
  {
    description: "Contract revision 71: a workspace's saved pages, newest first. Never a path.",
  },
);

export const WorkspacesSchemas: Record<string, TSchema> = {
  Workspace: WorkspaceSchema,
  WorkspaceCreate: WorkspaceCreateSchema,
  WorkspacePatch: WorkspacePatchSchema,
  BrowserRoot: BrowserRootSchema,
  BrowserEntry: BrowserEntrySchema,
  BrowserPage: BrowserPageSchema,
  WorkspaceSelection: WorkspaceSelectionSchema,
  ProducedFile: ProducedFileSchema,
  FileEntry: FileEntrySchema,
  FileIndex: FileIndexSchema,
  FileDocument: FileDocumentSchema,
  GitDiffRequest: GitDiffRequestSchema,
  GitCreateBranchRequest: GitCreateBranchRequestSchema,
  GitCheckoutRequest: GitCheckoutRequestSchema,
  GitCommitRequest: GitCommitRequestSchema,
  GitPushRequest: GitPushRequestSchema,
  GitCompareRequest: GitCompareRequestSchema,
  GitComparisonDiffRequest: GitComparisonDiffRequestSchema,
  GitCreateWorktreeRequest: GitCreateWorktreeRequestSchema,
  GitFileProjection: GitFileProjectionSchema,
  GitProjection: GitProjectionSchema,
  GitResult: GitResultSchema,
  RepositoryIdentity: RepositoryIdentitySchema,
  WorkspaceArtifactList: WorkspaceArtifactListSchema,
};
