import { assertHostComponentSchema } from "./ajv.js";
import { dateTimeValue } from "./primitives.js";
import type {
  AidenRemoteWorkspaceArtifactList,
  AidenRemoteWorkspaceArtifactSummary,
} from "./types.js";

const AIDEN_REMOTE_WORKSPACE_ARTIFACT_ID = /^[A-Za-z0-9_-]{1,64}$/u;

export function parseAidenRemoteWorkspaceArtifactList(
  value: unknown,
): AidenRemoteWorkspaceArtifactList {
  if (
    value &&
    typeof value === "object" &&
    "artifacts" in value &&
    Array.isArray((value as { artifacts?: unknown }).artifacts) &&
    (value as { artifacts: unknown[] }).artifacts.length > 100
  ) {
    throw new Error("Workspace artifact list holds at most 100 artifacts.");
  }
  const parsed = assertHostComponentSchema<AidenRemoteWorkspaceArtifactList>(
    "WorkspaceArtifactList",
    value,
    "Workspace artifact list",
  );
  const seen = new Set<string>();
  const artifacts = parsed.artifacts.map((entry): AidenRemoteWorkspaceArtifactSummary => {
    if (seen.has(entry.id)) {
      throw new Error("Workspace artifact list names an artifact twice.");
    }
    seen.add(entry.id);
    return {
      id: entry.id,
      title: entry.title,
      kind: entry.kind,
      updatedAt: dateTimeValue(entry.updatedAt, "Workspace artifact updatedAt"),
    };
  });
  return { artifacts, ...(parsed.truncated === true ? { truncated: true as const } : {}) };
}

export function isAidenRemoteWorkspaceArtifactId(value: unknown): value is string {
  return typeof value === "string" && AIDEN_REMOTE_WORKSPACE_ARTIFACT_ID.test(value);
}
