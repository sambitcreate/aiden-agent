export type CommandOutputFrameKind = "replace" | "append" | "finished";

export interface CommandOutputFrame {
  streamId: string;
  toolCallId: string;
  kind: CommandOutputFrameKind;
  text: string;
  truncated: boolean;
  finished: boolean;
  exitCode?: number | null;
}

export interface CommandOutputSnapshot {
  streamId: string;
  toolCallId: string;
  text: string;
  truncated: boolean;
  finished: boolean;
  exitCode?: number | null;
}

const VALID_FRAME_KINDS = new Set<CommandOutputFrameKind>(["replace", "append", "finished"]);

export function parseCommandOutputFrame(value: unknown): CommandOutputFrame | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  if (
    typeof record.streamId !== "string" ||
    record.streamId.length === 0 ||
    typeof record.toolCallId !== "string" ||
    record.toolCallId.length === 0 ||
    typeof record.kind !== "string" ||
    !VALID_FRAME_KINDS.has(record.kind as CommandOutputFrameKind) ||
    typeof record.text !== "string" ||
    typeof record.truncated !== "boolean" ||
    typeof record.finished !== "boolean"
  ) {
    return undefined;
  }
  const exitCode =
    record.exitCode === undefined
      ? undefined
      : record.exitCode === null ||
          (typeof record.exitCode === "number" && Number.isSafeInteger(record.exitCode))
        ? record.exitCode
        : null;
  return {
    streamId: record.streamId,
    toolCallId: record.toolCallId,
    kind: record.kind as CommandOutputFrameKind,
    text: record.text,
    truncated: record.truncated,
    finished: record.finished,
    ...(record.exitCode !== undefined ? { exitCode } : {}),
  };
}
