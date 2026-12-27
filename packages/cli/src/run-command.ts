/**
 * `aiden run`: one task from standard input, one turn in the current folder
 * with Full access, and an exit code a script can trust. The turn itself is
 * one-shot.ts; this owns the flags, the output and how the process ends.
 */
import type { AgentSessionEvent, SessionHeader } from "@earendil-works/pi-coding-agent";
import { onClosedStdout } from "./exit-after-flush.ts";

export const RUN_USAGE =
  "Usage: aiden run --provider <id> --model <id> [--thinking <level>] [--json] [--command-timeout <seconds>] [--state-dir <folder>] < task.md";

const RUN_HELP = `${RUN_USAGE}

Does one task in the current folder, then exits. The task is read from standard input.
The agent has Full access: it edits files and runs commands without asking.
Memory is off, no usage or crash data is sent, and the chat isn't saved to your Aiden profile.

  --provider, --model    Which model to use; see \`aiden provider list\`
  --thinking             A thinking level the model supports (default: your profile's)
  --json                 Print the session as JSON lines, ending with an "aiden_result" line
  --command-timeout      Stop a shell command after this many seconds (default 120, at most 21600)
  --state-dir            Keep the run's files, such as its session journal, in this new or empty folder

Exit codes: 0 finished, 1 failed, 129, 130 or 143 stopped by SIGHUP, SIGINT or SIGTERM.
`;

const DEFAULT_COMMAND_TIMEOUT_SECONDS = 120;
/** A turn ends after six hours, so a longer command limit could never be reached. */
const MAX_COMMAND_TIMEOUT_SECONDS = 6 * 60 * 60;
/** How long the first signal may take to stop everything before the process exits anyway. */
const STOP_GRACE_MS = 10_000;
const SIGNAL_EXIT_CODES = { SIGHUP: 129, SIGINT: 130, SIGTERM: 143 } as const;

const VALUE_FLAGS = [
  "--provider",
  "--model",
  "--thinking",
  "--command-timeout",
  "--state-dir",
] as const;

export interface RunFlags {
  provider: string;
  model: string;
  thinking?: string;
  json: boolean;
  commandTimeoutMs: number;
  stateDir?: string;
}

export function parseRunFlags(args: readonly string[]): RunFlags {
  const values = new Map<string, string>();
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index]!;
    const equals = arg.startsWith("--") ? arg.indexOf("=") : -1;
    const name = equals < 0 ? arg : arg.slice(0, equals);
    const takesValue = (VALUE_FLAGS as readonly string[]).includes(name);
    if (values.has(name) || (!takesValue && arg !== "--json")) throw new Error(RUN_USAGE);
    const value = !takesValue ? "" : equals < 0 ? args[(index += 1)] : arg.slice(equals + 1);
    if (value === undefined || (takesValue && !value.trim())) throw new Error(RUN_USAGE);
    values.set(name, value);
  }
  const provider = values.get("--provider");
  const model = values.get("--model");
  if (provider === undefined || model === undefined) throw new Error(RUN_USAGE);
  const limit = values.get("--command-timeout") ?? String(DEFAULT_COMMAND_TIMEOUT_SECONDS);
  const seconds = /^\d+$/u.test(limit) ? Number(limit) : 0;
  if (seconds < 1 || seconds > MAX_COMMAND_TIMEOUT_SECONDS)
    throw new Error(
      `--command-timeout takes whole seconds from 1 to ${MAX_COMMAND_TIMEOUT_SECONDS}.`,
    );
  return {
    provider,
    model,
    thinking: values.get("--thinking"),
    json: values.has("--json"),
    commandTimeoutMs: seconds * 1000,
    stateDir: values.get("--state-dir"),
  };
}

/** All of standard input. A stop ends the wait. */
async function readTask(signal: AbortSignal): Promise<string> {
  const missing = "aiden run reads its task from standard input: aiden run … < task.md";
  const { stdin } = process;
  if (stdin.isTTY) throw new Error(missing);
  // Already stopped: no abort event is coming to end the wait.
  signal.throwIfAborted();
  const giveUp = () => stdin.destroy();
  signal.addEventListener("abort", giveUp, { once: true });
  const parts: Buffer[] = [];
  try {
    for await (const part of stdin) parts.push(part as Buffer);
  } finally {
    signal.removeEventListener("abort", giveUp);
  }
  const task = Buffer.concat(parts).toString("utf8");
  if (!task.trim()) throw new Error(missing);
  return task;
}

/**
 * What `--json` prints of the session. Streaming deltas, and the events that repeat a message
 * `message_end` already carried in full, are left out.
 */
const PRINTED_EVENTS: ReadonlySet<string> = new Set([
  "session",
  "message_end",
  "tool_execution_start",
  "compaction_start",
  "compaction_end",
  "auto_retry_start",
  "auto_retry_end",
] satisfies (SessionHeader | AgentSessionEvent)["type"][]);

const jsonLine = (value: unknown) => `${JSON.stringify(value)}\n`;

export async function runCommand(agentDir: string, cwd: string, args: string[]): Promise<void> {
  if (args.length === 1 && (args[0] === "--help" || args[0] === "-h")) {
    process.stdout.write(RUN_HELP);
    return;
  }
  const flags = parseRunFlags(args);
  const controller = new AbortController();
  let stopCode: number | undefined;
  const stop = (code: number) => {
    stopCode = code;
    setTimeout(() => process.exit(code), STOP_GRACE_MS).unref();
    controller.abort();
  };
  const note = (line: string) => process.stderr.write(`aiden: ${line}\n`);
  // `on`, not `once`: with a single listener gone, proper-lockfile's exit hook re-raises the signal mid-cleanup.
  for (const [name, code] of Object.entries(SIGNAL_EXIT_CODES))
    process.on(name, () => {
      if (stopCode !== undefined) process.exit(stopCode);
      stop(code);
    });
  // Every pending write reports the closed pipe, so only the first one counts.
  onClosedStdout(() => {
    if (stopCode === undefined) stop(1);
  });
  process.stderr.on("error", () => {});
  process.on("unhandledRejection", (reason) =>
    note(
      `Unhandled rejection: ${reason instanceof Error ? (reason.stack ?? reason.message) : String(reason)}`,
    ),
  );

  const { runOneShot } = await import("./one-shot.ts");
  const result = await readTask(controller.signal).then(
    (task) =>
      runOneShot({
        agentDir,
        cwd,
        task,
        providerId: flags.provider,
        model: flags.model,
        thinking: flags.thinking,
        commandTimeoutMs: flags.commandTimeoutMs,
        stateDir: flags.stateDir,
        signal: controller.signal,
        onNotice: note,
        onSessionEvent: flags.json
          ? (event) => {
              if (PRINTED_EVENTS.has(event.type)) process.stdout.write(jsonLine(event));
            }
          : undefined,
      }),
    (error: unknown) => {
      if (controller.signal.aborted) return undefined;
      throw error;
    },
  );
  if (result?.error && result.status === "failed" && stopCode === undefined) note(result.error);
  // A signal that lands once the turn is over still ends the run as that signal. One that lands
  // while a slow reader takes the result is reported after it, so the last line matches the exit.
  let reported: number | undefined;
  let exitCode: number;
  let taken: boolean;
  do {
    reported = stopCode;
    const status = reported === undefined && result ? result.status : "cancelled";
    exitCode = reported ?? (status === "completed" ? 0 : 1);
    let output = "";
    if (flags.json)
      output = jsonLine({
        type: "aiden_result",
        status,
        exitCode,
        text: result?.text ?? "",
        ...(result?.error && status === "failed" ? { error: result.error } : {}),
        ...(result ? { usage: result.usage } : {}),
      });
    else if (status === "completed") output = `${result!.text}\n`;
    // The result only counts once it was taken: a reader that left early makes the run a failure.
    taken = await new Promise<boolean>((resolve) => {
      // The extra turn lets a signal that arrived during the write be heard.
      process.stdout.write(output, (error) => setImmediate(() => resolve(!error)));
    });
  } while (taken && stopCode !== reported);
  process.exitCode = taken ? exitCode : exitCode || 1;
}
