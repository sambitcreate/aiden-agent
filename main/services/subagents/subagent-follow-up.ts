import type { SubagentRunSnapshot } from "../../../renderer/shared/subagent-runs.js";
import type { SubagentTranscriptV1 } from "../../../renderer/shared/subagent-transcript.js";
import { capturePersistedSubagentContext } from "./forked-context.js";

/** Only owned runs are supplied by the host. Old runs may have a report but no transcript. */
export async function loadHelperConversation(
  chatId: string,
  runId: string,
  runs: readonly SubagentRunSnapshot[],
  read: (runId: string) => Promise<SubagentTranscriptV1 | null>,
  signal: AbortSignal,
) {
  const source = runs.find((item) => item.runId === runId && item.chatId === chatId);
  if (!source || source.finishedAt === undefined)
    throw new Error("That helper is unavailable or still running.");
  async function get(id: string) {
    signal.throwIfAborted();
    const transcript = await read(id);
    signal.throwIfAborted();
    return transcript;
  }
  // A button on an older round addresses the same helper. Labels alone never
  // establish identity: only advance along a recorded parent link.
  let latest = source;
  for (const candidate of runs
    .filter(
      (run) =>
        run.chatId === chatId &&
        run.label === source.label &&
        run.startedAt > source.startedAt &&
        run.finishedAt !== undefined,
    )
    .sort((a, b) => a.startedAt - b.startedAt)) {
    const first = (await get(candidate.runId))?.entries[0];
    if (first?.kind === "task" && first.previousRunId === latest.runId) latest = candidate;
  }
  const history = [];
  const seen = new Set<string>();
  let remaining = 48_000;
  let id: string | undefined = latest.runId;
  while (id && remaining > 0 && seen.size < 32) {
    signal.throwIfAborted();
    const run = runs.find((item) => item.runId === id && item.chatId === chatId);
    if (!run || run.finishedAt === undefined || seen.has(id)) {
      throw new Error("That helper conversation is unavailable or still running.");
    }
    seen.add(id);
    const transcript = await get(id);
    signal.throwIfAborted();
    const task = transcript?.entries[0];
    const previous = task?.kind === "task" ? task.previousRunId : undefined;
    const entries =
      transcript?.entries
        .slice(1)
        .flatMap((entry) =>
          entry.kind === "message"
            ? [
                entry.text,
                ...entry.steps.flatMap((step) =>
                  step.kind === "tool"
                    ? [[step.status, step.label, step.target].filter(Boolean).join(" ")]
                    : [],
                ),
              ]
            : [],
        ) ?? [];
    // Give each round's task and last report priority over its older tool notes.
    const prompt = (task?.text || run.taskPreview || run.label).slice(0, 4000);
    const report = (run.terminalMarkdown || run.latestText || "").slice(-8000);
    const notes = entries
      .filter(Boolean)
      .join("\n")
      .slice(-Math.max(1, Math.min(16000, remaining)));
    const content = [
      `Prior helper task: ${prompt}`,
      notes,
      `Status: ${run.state}`,
      ...run.warnings,
      report && `Result: ${report}`,
    ]
      .filter(Boolean)
      .join("\n");
    history.unshift({
      role: "assistant",
      content: content.slice(-remaining),
      createdAt: run.startedAt,
    });
    remaining -= content.length;
    id = previous;
  }
  return {
    capture: capturePersistedSubagentContext({
      id: chatId,
      updatedAt: latest.startedAt,
      messages: history,
    }),
    runId: latest.runId,
    label: latest.label,
    role: latest.role,
  };
}
