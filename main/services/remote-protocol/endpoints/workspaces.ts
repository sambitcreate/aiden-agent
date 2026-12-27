export const WorkspacesPaths: Record<string, Record<string, unknown>> = {
  "/workspaces": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listWorkspaces",
      "x-aiden-capability": "workspace:read",
      responses: {
        "200": {
          description: "Workspace list",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["workspaces"],
                properties: {
                  workspaces: {
                    type: "array",
                    items: {
                      $ref: "#/components/schemas/Workspace",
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
      operationId: "createWorkspace",
      "x-aiden-capability": "workspace:manage",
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
              $ref: "#/components/schemas/WorkspaceCreate",
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Workspace created",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/Workspace",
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
  "/workspaces/{workspaceId}": {
    parameters: [
      {
        $ref: "#/components/parameters/WorkspaceId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getWorkspace",
      "x-aiden-capability": "workspace:read",
      responses: {
        "200": {
          description: "Workspace",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/Workspace",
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
      operationId: "updateWorkspace",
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
              $ref: "#/components/schemas/WorkspacePatch",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated workspace",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/Workspace",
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
      operationId: "unregisterWorkspace",
      "x-aiden-capability": "workspace:manage",
      parameters: [
        {
          $ref: "#/components/parameters/IfMatch",
        },
      ],
      responses: {
        "204": {
          description: "Registry record removed; folder untouched",
        },
        default: {
          $ref: "#/components/responses/Error",
        },
      },
    },
  },
  "/workspace-browser/roots": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listWorkspaceBrowserRoots",
      "x-aiden-capability": "workspace:browse",
      responses: {
        "200": {
          description: "Approved roots",
          content: {
            "application/json": {
              schema: {
                type: "object",
                required: ["roots"],
                properties: {
                  roots: {
                    type: "array",
                    items: {
                      $ref: "#/components/schemas/BrowserRoot",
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
  "/workspace-browser/children": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listWorkspaceBrowserChildren",
      "x-aiden-capability": "workspace:browse",
      parameters: [
        {
          name: "location",
          in: "query",
          required: true,
          schema: {
            type: "string",
            pattern: "^loc_[A-Za-z0-9_-]{43}$",
          },
        },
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
          description: "Bounded directory page",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/BrowserPage",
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
  "/workspace-browser/selections": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "createWorkspaceSelection",
      "x-aiden-capability": "workspace:browse",
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["location"],
              properties: {
                location: {
                  type: "string",
                  pattern: "^loc_[A-Za-z0-9_-]{43}$",
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Single-use selection nonce",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/WorkspaceSelection",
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
  "/workspaces/{workspaceId}/files": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listWorkspaceFiles",
      "x-aiden-capability": "files:read",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
        {
          name: "tree",
          in: "query",
          schema: {
            type: "string",
            enum: ["1"],
          },
          description:
            "Opt into nonrecursive directory pages. Required when directory or cursor is supplied.",
        },
        {
          name: "directory",
          in: "query",
          schema: {
            type: "string",
            pattern: "^file_[A-Za-z0-9_-]{43}$",
          },
          description: "Opaque directory handle from a file page; omitted for workspace root.",
        },
        {
          name: "cursor",
          in: "query",
          schema: {
            type: "string",
            pattern: "^cur_[A-Za-z0-9_-]{43}$",
          },
          description:
            "Expiring device/workspace/directory-bound continuation. An evicted snapshot returns handle_expired.",
        },
      ],
      responses: {
        "200": {
          description:
            "Legacy bounded recursive file index, or at most 200 direct children when tree=1. Page responses include directoryPath; nextCursor indicates more captured children. truncated reports omitted/scan-limited entries, not pagination.",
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
  "/workspaces/{workspaceId}/files/by-path": {
    parameters: [
      {
        $ref: "#/components/parameters/WorkspaceId",
      },
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "readWorkspaceFileByPath",
      "x-aiden-capability": "files:read",
      description:
        "Contract revision 77. Direct workspace file read by workspace-relative path under files:read. Returns a bounded UTF-8 FileDocument with a live opaque file_ handle ready for editing. Rejects missing, repeated, or extra query keys with HTTP 400 (invalid_request) and rejects missing, excluded (.git or SKIP_DIRECTORIES), traversal, non-regular, binary, or oversized paths with HTTP 409 (workspace_unavailable).",
      parameters: [
        {
          name: "path",
          in: "query",
          required: true,
          schema: {
            type: "string",
            minLength: 1,
            maxLength: 1024,
          },
        },
      ],
      responses: {
        "200": {
          description: "Readable text document with a live opaque file handle",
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
  "/workspaces/{workspaceId}/files/{fileId}": {
    parameters: [
      {
        $ref: "#/components/parameters/WorkspaceId",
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
      operationId: "readWorkspaceFile",
      "x-aiden-capability": "files:read",
      responses: {
        "200": {
          description: "Readable text document",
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
      operationId: "writeWorkspaceFile",
      "x-aiden-capability": "files:write",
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
          description: "Authoritative saved document",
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
  "/workspaces/{workspaceId}/git/review": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "reviewGitWorkspace",
      "x-aiden-capability": "git:read",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
      ],
      responses: {
        "200": {
          description: "Bounded repository review snapshot",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/diff": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "readGitDiff",
      "x-aiden-capability": "git:read",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/GitDiffRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Bounded diff from an immutable review snapshot",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/branches": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listGitBranches",
      "x-aiden-capability": "git:read",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
      ],
      responses: {
        "200": {
          description: "Allowlisted branch projection",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
      operationId: "createGitBranch",
      "x-aiden-capability": "git:write",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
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
              $ref: "#/components/schemas/GitCreateBranchRequest",
            },
          },
        },
      },
      responses: {
        "202": {
          description: "Branch creation accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/checkout": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "checkoutGitBranch",
      "x-aiden-capability": "git:write",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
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
              $ref: "#/components/schemas/GitCheckoutRequest",
            },
          },
        },
      },
      responses: {
        "202": {
          description: "Checkout accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/commit": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "commitGitWorkspace",
      "x-aiden-capability": "git:write",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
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
              $ref: "#/components/schemas/GitCommitRequest",
            },
          },
        },
      },
      responses: {
        "202": {
          description: "Snapshot-bound commit accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/push-capability": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getGitPushCapability",
      "x-aiden-capability": "git:read",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
      ],
      responses: {
        "200": {
          description: "Safe push capability and reason",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/push": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "pushGitWorkspace",
      "x-aiden-capability": "git:write",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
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
              $ref: "#/components/schemas/GitPushRequest",
            },
          },
        },
      },
      responses: {
        "202": {
          description: "Reviewed push accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/compare": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "compareGitBranch",
      "x-aiden-capability": "git:read",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/GitCompareRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Immutable comparison snapshot",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/comparison-diff": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    post: {
      operationId: "readGitComparisonDiff",
      "x-aiden-capability": "git:read",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              $ref: "#/components/schemas/GitComparisonDiffRequest",
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Bounded comparison diff",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/worktrees": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listGitWorktrees",
      "x-aiden-capability": "git:read",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
      ],
      responses: {
        "200": {
          description: "Worktrees without filesystem or Git-admin paths",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
      operationId: "createGitWorktree",
      "x-aiden-capability": "git:write",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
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
              $ref: "#/components/schemas/GitCreateWorktreeRequest",
            },
          },
        },
      },
      responses: {
        "202": {
          description: "Managed worktree creation accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/git/managed-worktree": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    delete: {
      operationId: "removeManagedGitWorktree",
      "x-aiden-capability": "git:write",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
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
              $ref: "#/components/schemas/ForegroundConfirmation",
            },
          },
        },
      },
      responses: {
        "202": {
          description: "Persisted-ID-bound managed worktree removal accepted",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/GitResult",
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
  "/workspaces/{workspaceId}/artifacts": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "listWorkspaceArtifacts",
      "x-aiden-capability": "workspace:read",
      description:
        "Contract revision 71. The workspace's saved pages by name. 404 for a workspace the device can't see and on hosts without workspace artifacts (aiden serve).",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
      ],
      responses: {
        "200": {
          description: "Workspace artifacts",
          content: {
            "application/json": {
              schema: {
                $ref: "#/components/schemas/WorkspaceArtifactList",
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
  "/workspaces/{workspaceId}/artifacts/{artifactId}/document": {
    parameters: [
      {
        $ref: "#/components/parameters/ProtocolVersion",
      },
    ],
    get: {
      operationId: "getWorkspaceArtifactDocument",
      "x-aiden-capability": "workspace:read",
      description:
        "Contract revision 71. One saved page as a read-only snapshot: a self-contained HTML document drawn with each source's last good data, sandboxed like GET /chats/{chatId}/visuals/{visualId}/document (same CSP, native message channel, no-store, strong ETag, gzip). Nothing runs a source, an action or a refresh.",
      parameters: [
        {
          $ref: "#/components/parameters/WorkspaceId",
        },
        {
          name: "artifactId",
          in: "path",
          required: true,
          schema: {
            type: "string",
            pattern: "^[A-Za-z0-9_-]{1,64}$",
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
};
