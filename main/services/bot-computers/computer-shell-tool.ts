// The Bot's `computer_shell` tool: a shell command inside its own Linux
// virtual machine, over SSH as the separate unprivileged `aiden-bot` user
// (decision 4a), never on the person's Mac.
//
// - Bounded: 120 seconds (the guest's own alarm, plus a local bound for a dead
//   connection) and 64 KiB of output, shown like `run_command`'s output.
// - Control: while the person holds the computer the command waits for Give
//   back, and Take over ends a running command's SSH connection, as it stops
//   any computer action. Without a terminal the guest side is not signalled,
//   so the command itself can keep running until it ends or its alarm fires;
//   the result says so. During sign-in Aiden terminates every process owned by
//   `aiden-bot`.

import { Type } from "typebox";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import { quoteRemoteArg } from "../devices/ssh-device-script.js";
import { boundedToolOutput } from "../tool-output-context.js";
import {
  BOT_COMPUTER_UNATTENDED_WAIT_MS,
  botComputerUnattendedGaveUp,
  waitForBotWithin,
  type BotComputerGiveBackBudget,
} from "./control.js";
import type { BotComputerToolState } from "./computer-tool.js";
import {
  BOT_COMPUTER_LINUX_SHELL_USER,
  BOT_COMPUTER_SHELL_TOOL_NAME,
  BotComputerError,
  BotComputerTakenOverError,
  type BotComputerConnection,
  type BotComputerControl,
  type BotComputerGuestCommandResult,
  type BotComputerHost,
  type BotComputerLeaseRelease,
  type BotComputerStartReason,
} from "./types.js";
import { botComputerWorkspaceDirName } from "./vm-names.js";

export const BOT_COMPUTER_SHELL_TIMEOUT_MS = 120_000;
export const BOT_COMPUTER_SHELL_OUTPUT_BYTES = 64 * 1024;
/** What the model sees of the output, as for `run_command`. */
export const BOT_COMPUTER_SHELL_RESULT_CHARS = 20_000;
export const BOT_COMPUTER_SHELL_COMMAND_MAX_CHARS = 8_000;

export const BotComputerShellParameters = Type.Object(
  {
    command: Type.String({
      minLength: 1,
      maxLength: BOT_COMPUTER_SHELL_COMMAND_MAX_CHARS,
      description: `The command to run in your computer, with /bin/sh as ${BOT_COMPUTER_LINUX_SHELL_USER}, in your working folder.`,
    }),
    description: Type.Optional(
      Type.String({
        maxLength: 200,
        description:
          'A short present-tense description of what the command does, in 5-10 words, e.g. "Install the project\'s dependencies".',
      }),
    ),
  },
  { additionalProperties: false },
);

export const BOT_COMPUTER_SHELL_TOOL_DESCRIPTION =
  "Run a shell command inside your computer (a Linux virtual machine), never on the person's Mac. " +
  `Use it to install and run tools there. Runs as the separate ${BOT_COMPUTER_LINUX_SHELL_USER} user, without sudo privileges, for up to 120 seconds, with up to 64 KiB of output. ` +
  "Starts in your working folder under ~/bots/<id> (also ~/Bots/<id>), and ~/Shared is the computer's shared folder (shared with any other Bots using the same computer).";

const LINUX_USER_PATTERN = /^[a-z_][a-z0-9_-]{0,31}$/u;
const SAFE_BOT_DIR_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/u;

/** Shell tool guidance. */
export function botComputerShellToolDescription(
  shellUser: string = BOT_COMPUTER_LINUX_SHELL_USER,
): string {
  return (
    "Run a shell command inside your computer (a Linux virtual machine), never on the person's Mac. " +
    `Use it to install and run tools there. Runs as the separate ${shellUser} user, without sudo privileges, for up to 120 seconds, with up to 64 KiB of output. ` +
    "Starts in your working folder under ~/bots/<id> (also ~/Bots/<id>), and ~/Shared is the computer's shared folder (shared with any other Bots using the same computer)."
  );
}

/**
 * Wrap `command` to execute over SSH via `sudo -n -H -u <shellUser>` as the
 * separate unprivileged Bot shell user (`aiden-bot`, plan decision 4a). When
 * `options.botDir` is provided, defaults cwd to `$HOME/bots/<botDir>` (creating
 * it if needed and falling back to `$HOME`) so multiple Bots sharing a VM keep
 * isolated working folders right beside `~/Shared`.
 */
export function botComputerShellCommand(
  command: string,
  shellUser: string = BOT_COMPUTER_LINUX_SHELL_USER,
  options?: { botDir?: string },
): string {
  if (!LINUX_USER_PATTERN.test(shellUser)) {
    throw new BotComputerError("invalid", "The Bot computer shell user name is invalid.");
  }
  const botDir = options?.botDir;
  if (botDir !== undefined && (!SAFE_BOT_DIR_PATTERN.test(botDir) || botDir.includes(".."))) {
    throw new BotComputerError("invalid", "The Bot computer workspace folder name is invalid.");
  }
  const inner = botDir
    ? `d="$HOME/bots/${botDir}"; mkdir -p "$d" 2>/dev/null; cd "$d" 2>/dev/null || cd "$HOME" || exit 1\n${command}`
    : `cd "$HOME" || exit 1\n${command}`;
  return `cd / && exec /usr/bin/sudo -n -H -u ${quoteRemoteArg(shellUser)} -- /bin/sh -c ${quoteRemoteArg(inner)}`;
}

export interface BotComputerShellDependencies {
  host: Pick<BotComputerHost, "ensureRunning" | "runGuestCommand" | "touch"> &
    Partial<Pick<BotComputerHost, "acquireLease">>;
  control: Pick<BotComputerControl, "controller" | "run" | "waitForBot">;
  state?: Pick<BotComputerToolState, "noteVmMutation">;
  botName(botId: string): Promise<string>;
  /** How long an unattended turn waits for Give back in all (default `BOT_COMPUTER_UNATTENDED_WAIT_MS`). */
  unattendedWaitMs?: number;
}

export interface BotComputerShellTurn {
  routine: boolean;
  /** Nobody can answer on this turn (a routine or Telegram run). Defaults to `routine`. */
  unattended?: boolean;
  /** An unattended turn's wait for Give back, shared with its `computer` (its own otherwise). */
  giveBackBudget?: BotComputerGiveBackBudget;
}

function textResult(value: string, isError = false): AgentToolResult<null> {
  return {
    content: [{ type: "text", text: value }],
    details: null,
    ...(isError ? { isError: true } : {}),
  };
}

/** The guest command's result as the model reads it, `run_command`'s way. */
export async function formatBotComputerShellResult(
  result: BotComputerGuestCommandResult,
): Promise<AgentToolResult<null>> {
  const combined = [result.stdout, result.stderr].filter(Boolean).join("\n").trim();
  const cut = result.truncated
    ? `\n[Output cut at ${BOT_COMPUTER_SHELL_OUTPUT_BYTES / 1024} KiB.]`
    : "";
  if (result.exitCode === 0 && !result.timedOut) {
    return textResult(
      await boundedToolOutput(
        `${combined || "[no output]"}${cut}`,
        BOT_COMPUTER_SHELL_RESULT_CHARS,
      ),
    );
  }
  const reason = result.timedOut
    ? `Command timed out after ${BOT_COMPUTER_SHELL_TIMEOUT_MS / 1000} seconds.`
    : `Command exited with error (code ${result.exitCode ?? "?"}).`;
  return textResult(
    await boundedToolOutput(
      `${reason}${combined ? `\n${combined}` : ""}${cut}`,
      BOT_COMPUTER_SHELL_RESULT_CHARS,
    ),
    true,
  );
}

function combineAbortSignals(
  first: AbortSignal | undefined,
  second: AbortSignal | undefined,
): { signal: AbortSignal | undefined; dispose(): void } {
  if (!first) return { signal: second, dispose: () => undefined };
  if (!second) return { signal: first, dispose: () => undefined };
  const controller = new AbortController();
  const forward = (source: AbortSignal) => {
    if (!controller.signal.aborted) controller.abort(source.reason);
  };
  if (first.aborted) {
    forward(first);
    return { signal: controller.signal, dispose: () => undefined };
  }
  if (second.aborted) {
    forward(second);
    return { signal: controller.signal, dispose: () => undefined };
  }
  const onFirst = () => forward(first);
  const onSecond = () => forward(second);
  first.addEventListener("abort", onFirst, { once: true });
  second.addEventListener("abort", onSecond, { once: true });
  return {
    signal: controller.signal,
    dispose: () => {
      first.removeEventListener("abort", onFirst);
      second.removeEventListener("abort", onSecond);
    },
  };
}

export function createBotComputerShellTool(
  botId: string,
  deps: BotComputerShellDependencies,
  turn: BotComputerShellTurn,
): AgentTool<typeof BotComputerShellParameters, null> {
  const reason: BotComputerStartReason = turn.routine ? "routine" : "tool";
  const giveBackBudget =
    (turn.unattended ?? turn.routine)
      ? (turn.giveBackBudget ?? {
          remainingMs: deps.unattendedWaitMs ?? BOT_COMPUTER_UNATTENDED_WAIT_MS,
        })
      : undefined;
  return {
    name: BOT_COMPUTER_SHELL_TOOL_NAME,
    label: "Computer shell",
    description: BOT_COMPUTER_SHELL_TOOL_DESCRIPTION,
    parameters: BotComputerShellParameters,
    executionMode: "sequential",
    async execute(_toolCallId, params, signal, onUpdate) {
      const command = typeof params?.command === "string" ? params.command : "";
      if (!command.trim()) return textResult("computer_shell needs a command.", true);
      const owner = (await deps.botName(botId).catch(() => undefined)) || "The Bot";
      const progress = (line: string) =>
        onUpdate?.({ content: [{ type: "text", text: line }], details: null });
      const waitForGiveBack = async (): Promise<boolean> => {
        progress(`Waiting for the person to give ${owner}'s computer back.`);
        return waitForBotWithin(deps.control, botId, signal, giveBackBudget);
      };
      let releaseLease: BotComputerLeaseRelease | undefined;
      let leaseSignal: AbortSignal | undefined;
      let disposeCombined: (() => void) | undefined;
      let connection: BotComputerConnection | undefined;
      let ranCommand = false;
      const releaseNow = () => {
        disposeCombined?.();
        disposeCombined = undefined;
        const release = releaseLease;
        releaseLease = undefined;
        release?.();
      };
      try {
        // Never hold the FIFO VM lease while waiting for human Give back, so unattended
        // Bots sharing the VM observe person control immediately and keep their bounded wait.
        for (;;) {
          if (deps.control.controller(botId) === "person" && !(await waitForGiveBack())) {
            return textResult(botComputerUnattendedGaveUp(`${owner}'s`), true);
          }
          releaseLease = await deps.host.acquireLease?.(botId, { signal, onProgress: progress });
          leaseSignal = releaseLease?.signal;
          if (deps.control.controller(botId) === "person") {
            releaseNow();
            continue;
          }
          break;
        }
        const combined = combineAbortSignals(signal, leaseSignal);
        disposeCombined = combined.dispose;
        const effectiveSignal = combined.signal;
        connection = await deps.host.ensureRunning(botId, {
          reason,
          signal: effectiveSignal,
          onProgress: progress,
        });
        const remoteCommand = botComputerShellCommand(command, BOT_COMPUTER_LINUX_SHELL_USER, {
          botDir: botComputerWorkspaceDirName(botId),
        });
        const result = await deps.control.run(botId, effectiveSignal, (actionSignal) => {
          ranCommand = true;
          return deps.host.runGuestCommand(botId, remoteCommand, {
            timeoutMs: BOT_COMPUTER_SHELL_TIMEOUT_MS,
            maxOutputBytes: BOT_COMPUTER_SHELL_OUTPUT_BYTES,
            signal: actionSignal,
          });
        });
        return await formatBotComputerShellResult(result);
      } catch (error) {
        if (error instanceof BotComputerTakenOverError) {
          releaseNow();
          const back = await waitForGiveBack();
          const stopped =
            "The person took over the computer, so Aiden stopped waiting for the command. It may have partly run, or still be running in the computer: check before running it again.";
          return textResult(
            back ? stopped : `${stopped} ${botComputerUnattendedGaveUp(`${owner}'s`)}`,
            true,
          );
        }
        if (signal?.aborted) throw signal.reason instanceof Error ? signal.reason : error;
        if (leaseSignal?.aborted) {
          const message =
            leaseSignal.reason instanceof Error
              ? leaseSignal.reason.message
              : "The Bot's computer lease ended before the command finished.";
          return textResult(message, true);
        }
        if (error instanceof BotComputerError) return textResult(error.message, true);
        return textResult(
          `Aiden couldn't run the command in ${owner}'s computer. Try again.`,
          true,
        );
      } finally {
        if (ranCommand && connection) {
          deps.state?.noteVmMutation?.(connection.vmName, botId);
        }
        releaseNow();
        deps.host.touch(botId);
      }
    },
  };
}
