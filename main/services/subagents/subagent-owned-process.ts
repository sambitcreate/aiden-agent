import { execFile } from "node:child_process";
import { BoundedSubagentDiagnosticCapture } from "./subagent-runtime-diagnostics.js";

export type OwnedProcessIdentityResult =
  | { readonly kind: "found"; readonly identity: string }
  | { readonly kind: "missing" }
  | { readonly kind: "indeterminate" };

export interface OwnedProcessIdentityProbeDeps {
  readonly platform?: NodeJS.Platform;
  readonly checkAlive?: (pid: number) => void;
  readonly readProcessTable?: (pid: number) => Promise<string>;
}

function isEsrchError(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    (error as { code?: unknown }).code === "ESRCH"
  );
}

function readProcessTable(pid: number): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(
      "ps",
      ["-p", String(pid), "-o", "lstart=", "-o", "command="],
      { encoding: "utf8", timeout: 1_000, maxBuffer: 16 * 1024 },
      (error, stdout) => (error ? reject(error) : resolve(stdout)),
    );
  });
}

export async function readOwnedProcessIdentity(
  pid: number | undefined,
  deps?: OwnedProcessIdentityProbeDeps,
): Promise<OwnedProcessIdentityResult> {
  if (typeof pid !== "number" || !Number.isSafeInteger(pid) || pid <= 1) {
    return { kind: "indeterminate" };
  }
  const checkAlive = deps?.checkAlive ?? ((targetPid: number) => process.kill(targetPid, 0));
  try {
    checkAlive(pid);
  } catch (error) {
    if (isEsrchError(error)) {
      return { kind: "missing" };
    }
  }
  const platform = deps?.platform ?? process.platform;
  if (platform !== "darwin" && platform !== "linux") {
    return { kind: "indeterminate" };
  }
  try {
    const readTable = deps?.readProcessTable ?? readProcessTable;
    const identity = (await readTable(pid)).trim();
    return identity ? { kind: "found", identity } : { kind: "indeterminate" };
  } catch {
    return { kind: "indeterminate" };
  }
}

export type MissingIdentityKillHardPolicy =
  | { readonly mode: "throw"; readonly errorMessage: string }
  | { readonly mode: "soft-kill"; readonly softKill: () => unknown };

export type MissingIdentityHasExitedPolicy =
  | { readonly mode: "throw"; readonly errorMessage: string }
  | { readonly mode: "return-false" };

export interface CreateOwnedProcessLifecycleOptions {
  readonly getPid: () => number | undefined;
  readonly initialLaunchIdentity?: string;
  readonly initiallyExited?: boolean;
  readonly onMissingIdentityKillHard: MissingIdentityKillHardPolicy;
  readonly onMissingIdentityHasExited: MissingIdentityHasExitedPolicy;
  readonly indeterminateKillHardErrorMessage: string;
  readonly indeterminateHasExitedErrorMessage: string;
  readonly unavailablePidErrorMessage?: string;
  readonly readIdentity?: (pid: number | undefined) => Promise<OwnedProcessIdentityResult>;
  readonly sendSigkill?: (pid: number) => void;
}

export interface OwnedProcessLifecycle {
  captureLaunchIdentity(): Promise<boolean>;
  hasLaunchIdentity(): boolean;
  isExited(): boolean;
  markExited(): void;
  killHard(): Promise<void>;
  hasExited(): Promise<boolean>;
}

export function createOwnedProcessLifecycle(
  options: CreateOwnedProcessLifecycleOptions,
): OwnedProcessLifecycle {
  let exited = options.initiallyExited ?? false;
  let launchIdentity = options.initialLaunchIdentity;
  let identityCapture: Promise<boolean> | undefined;
  const readIdentity = options.readIdentity ?? readOwnedProcessIdentity;
  const sendSigkill =
    options.sendSigkill ?? ((targetPid: number) => process.kill(targetPid, "SIGKILL"));

  return {
    captureLaunchIdentity(): Promise<boolean> {
      if (launchIdentity) return Promise.resolve(true);
      if (exited) return Promise.resolve(false);
      identityCapture ??= readIdentity(options.getPid())
        .then((result) => {
          if (result.kind !== "found") return false;
          launchIdentity ??= result.identity;
          return true;
        })
        .finally(() => {
          identityCapture = undefined;
        });
      return identityCapture;
    },

    hasLaunchIdentity(): boolean {
      return launchIdentity !== undefined;
    },

    isExited(): boolean {
      return exited;
    },

    markExited(): void {
      exited = true;
    },

    async killHard(): Promise<void> {
      if (exited) return;
      const pid = options.getPid();
      if (!launchIdentity) {
        if (options.onMissingIdentityKillHard.mode === "throw") {
          throw new Error(options.onMissingIdentityKillHard.errorMessage);
        }
        options.onMissingIdentityKillHard.softKill();
        return;
      }
      if (typeof pid !== "number" && options.onMissingIdentityKillHard.mode === "soft-kill") {
        options.onMissingIdentityKillHard.softKill();
        return;
      }
      const current = await readIdentity(pid);
      if (exited || current.kind === "missing") return;
      if (current.kind === "found" && current.identity !== launchIdentity) {
        return;
      }
      if (current.kind === "indeterminate") {
        throw new Error(options.indeterminateKillHardErrorMessage);
      }
      if (typeof pid !== "number") {
        throw new Error(
          options.unavailablePidErrorMessage ?? "The owned process PID is unavailable.",
        );
      }
      try {
        sendSigkill(pid);
      } catch (error) {
        if (!isEsrchError(error)) {
          throw error;
        }
      }
    },

    async hasExited(): Promise<boolean> {
      if (exited) return true;
      const current = await readIdentity(options.getPid());
      if (exited || current.kind === "missing") return true;
      if (current.kind === "indeterminate") {
        throw new Error(options.indeterminateHasExitedErrorMessage);
      }
      if (!launchIdentity) {
        if (options.onMissingIdentityHasExited.mode === "throw") {
          throw new Error(options.onMissingIdentityHasExited.errorMessage);
        }
        return false;
      }
      return current.identity !== launchIdentity;
    },
  };
}

export interface BoundedSubagentStdio {
  text(): string | undefined;
  stop(): void;
}

export function attachBoundedSubagentStdio(
  streams: {
    readonly stdout?: NodeJS.ReadableStream | null;
    readonly stderr?: NodeJS.ReadableStream | null;
  },
  maxBytes?: number,
): BoundedSubagentStdio {
  const stderrCapture = new BoundedSubagentDiagnosticCapture(maxBytes);
  streams.stderr?.on("data", (chunk: Buffer | string) => {
    stderrCapture.append(chunk);
  });
  // UtilityProcess pipes stdout and stderr together, and child_process.fork
  // may pipe stdout as well. Always drain stdout so a noisy child cannot fill
  // the pipe buffer and stall settlement.
  streams.stdout?.on("data", () => {});
  return {
    text: () => stderrCapture.text(),
    stop: () => stderrCapture.stop(),
  };
}
