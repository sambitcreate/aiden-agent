import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";
import type { UtilityProcess } from "electron";
import type {
  Api,
  AssistantMessage,
  Context,
  Model,
  Models,
  ModelsSimpleStreamOptions,
  ProviderHeaders,
} from "@earendil-works/pi-ai";
import {
  createAssistantMessageEventStream,
  lazyStream,
  type AssistantMessageEventStream,
} from "@earendil-works/pi-ai";
import { formatCompileCacheDirArg, getActiveCompileCacheDir } from "../../compile-cache.js";
import { OPENAI_CODEX_PROVIDER_ID } from "../codex-provider.js";
import { writeDevLog } from "../dev-log.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import {
  markPiRuntimePrivateFailure,
  piRuntimePrivateDiagnostic,
  piRuntimePrivateFailure,
  type PiRuntimePrivateFailure,
} from "../pi-runtime-failure.js";
import {
  type KillableInferenceProcess,
  SubagentInferenceProcessOwner,
} from "./subagent-inference-process-core.js";
import {
  prepareSubagentInferenceContext,
  prepareSubagentInferenceOptions,
  SUBAGENT_INFERENCE_PROTOCOL_VERSION,
} from "./subagent-inference-protocol.js";
import {
  isRetryableSubagentStartupFailure,
  SUBAGENT_STARTUP_RETRY_DELAYS_MS,
  waitForSubagentStartupRetry,
} from "./subagent-startup-retry.js";
import {
  createSubagentDiagnosticId,
  type SubagentProcessDiagnostic,
  writeSubagentRuntimeFailure,
} from "./subagent-runtime-diagnostics.js";
import {
  attachBoundedSubagentStdio,
  createOwnedProcessLifecycle,
  type BoundedSubagentStdio,
  type OwnedProcessLifecycle,
} from "./subagent-owned-process.js";
import { canDispatchSubagentModel } from "./eligibility.js";
import { subagentProviderAuthority } from "./subagent-runtime-authority.js";

function mergeHeaders(
  base: ProviderHeaders | undefined,
  override: ProviderHeaders | undefined,
): ProviderHeaders | undefined {
  if (!base && !override) return undefined;
  return { ...(base ?? {}), ...(override ?? {}) };
}

function closedInferenceError(model: Model<Api>, reason: "error" | "aborted"): AssistantMessage {
  return {
    role: "assistant",
    content: [],
    api: model.api,
    provider: model.provider,
    model: model.id,
    usage: {
      input: 0,
      output: 0,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 0,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
    },
    stopReason: reason,
    errorMessage:
      reason === "aborted"
        ? "The isolated provider request was cancelled."
        : "The isolated provider request failed.",
    timestamp: Date.now(),
  };
}

function abortedInferenceStream(model: Model<Api>): AssistantMessageEventStream {
  const stream = createAssistantMessageEventStream();
  stream.push({ type: "error", reason: "aborted", error: closedInferenceError(model, "aborted") });
  return stream;
}

export function withZeroActivityStartupRetry(
  model: Model<Api>,
  createAttempt: () => AssistantMessageEventStream,
  signal: AbortSignal | undefined,
  enabled: boolean,
  retryDelays: readonly number[] = SUBAGENT_STARTUP_RETRY_DELAYS_MS,
  onPrivateFailure?: (report: {
    failure: PiRuntimePrivateFailure;
    attempts: number;
    diagnostics: readonly SubagentProcessDiagnostic[];
  }) => void,
): AssistantMessageEventStream {
  const output = createAssistantMessageEventStream();
  const diagnostics: SubagentProcessDiagnostic[] = [];
  let attempts = 0;
  void (async () => {
    for (let attempt = 0; ; attempt += 1) {
      attempts = attempt + 1;
      let observedModelActivity = false;
      let retry = false;
      let sawTerminal = false;
      for await (const event of createAttempt()) {
        if (event.type === "done" || event.type === "error") {
          sawTerminal = true;
          if (event.type === "error") {
            const diagnostic = piRuntimePrivateDiagnostic(event.error);
            if (diagnostic) diagnostics.push(diagnostic);
          }
          retry =
            enabled &&
            event.type === "error" &&
            attempt < retryDelays.length &&
            isRetryableSubagentStartupFailure({
              message: event.error,
              observedModelActivity,
            });
          if (!retry) {
            if (event.type === "error") {
              const privateFailure = piRuntimePrivateFailure(event.error);
              if (privateFailure) {
                onPrivateFailure?.({
                  failure: privateFailure,
                  attempts: attempt + 1,
                  diagnostics,
                });
              }
            }
            output.push(event);
            return;
          }
          break;
        }
        observedModelActivity = true;
        output.push(event);
      }
      if (!retry) {
        if (!sawTerminal) {
          const reason = signal?.aborted ? "aborted" : "error";
          const error = closedInferenceError(model, reason);
          output.push({ type: "error", reason, error });
        }
        return;
      }
      const delayMs = retryDelays[attempt] ?? 0;
      if (!(await waitForSubagentStartupRetry(delayMs, signal))) {
        const error = closedInferenceError(model, "aborted");
        output.push({ type: "error", reason: "aborted", error });
        return;
      }
    }
  })().catch((caught: unknown) => {
    const reason = signal?.aborted ? "aborted" : "error";
    const error = closedInferenceError(model, reason);
    if (reason === "error") {
      const diagnostic: SubagentProcessDiagnostic = {
        stage: "runtime",
        code: "unknown",
        detail: caught instanceof Error ? caught.message : undefined,
      };
      diagnostics.push(diagnostic);
      markPiRuntimePrivateFailure(error, "inference", diagnostic);
      onPrivateFailure?.({
        failure: "inference",
        attempts: Math.max(1, attempts),
        diagnostics,
      });
    }
    output.push({ type: "error", reason, error });
  });
  return output;
}

class ElectronInferenceProcess implements KillableInferenceProcess {
  private launchError: Error | undefined;
  private readonly startupStdio: BoundedSubagentStdio;
  private readonly lifecycle: OwnedProcessLifecycle;

  constructor(
    private readonly child: UtilityProcess,
    launchIdentity: string | undefined,
    private readonly expectedReadyToken: string,
    launchError?: Error,
    initiallyExited = false,
  ) {
    this.launchError = launchError;
    this.startupStdio = attachBoundedSubagentStdio(child);
    this.lifecycle = createOwnedProcessLifecycle({
      getPid: () => this.child.pid,
      initialLaunchIdentity: launchIdentity,
      initiallyExited,
      onMissingIdentityKillHard: {
        mode: "throw",
        errorMessage: "The isolated inference process launch identity is unavailable.",
      },
      onMissingIdentityHasExited: {
        mode: "throw",
        errorMessage: "The isolated inference process launch identity is unavailable.",
      },
      indeterminateKillHardErrorMessage:
        "Could not verify the isolated inference process identity before SIGKILL.",
      indeterminateHasExitedErrorMessage:
        "Could not verify isolated inference process termination.",
      unavailablePidErrorMessage: "The isolated inference process PID is unavailable.",
    });
    child.once("spawn", () => {
      void this.captureLaunchIdentity();
    });
    // Continue draining stderr after readiness, but retain nothing that could
    // be emitted during a provider request.
    child.once("message", () => this.startupStdio.stop());
    child.once("exit", () => {
      this.lifecycle.markExited();
    });
  }

  setLaunchError(error: Error): void {
    this.launchError = error;
  }

  /** Read the launch identity off the event loop; concurrent callers share one `ps`. */
  captureLaunchIdentity(): Promise<boolean> {
    return this.lifecycle.captureLaunchIdentity();
  }

  /** Launch resolves only after the identity was captured, so this reads cached state. */
  isLaunchVerified(): boolean {
    return this.launchError === undefined && this.lifecycle.hasLaunchIdentity();
  }

  verifyReadyIdentity(launchToken: string): boolean {
    return launchToken === this.expectedReadyToken;
  }

  postMessage(message: unknown): void {
    if (this.launchError) throw this.launchError;
    this.child.postMessage(message);
  }

  terminate(): boolean {
    return this.child.kill();
  }

  killHard(): Promise<void> {
    return this.lifecycle.killHard();
  }

  hasExited(): Promise<boolean> {
    return this.lifecycle.hasExited();
  }

  onMessage(listener: (message: unknown) => void): () => void {
    this.child.on("message", listener);
    return () => this.child.off("message", listener);
  }

  onExit(listener: (code: number | null) => void): () => void {
    this.child.on("exit", listener);
    return () => this.child.off("exit", listener);
  }

  onError(listener: (error: Error) => void): () => void {
    const handler = (type: "FatalError", location: string) =>
      listener(new Error(`Subagent inference process ${type} at ${location}.`));
    this.child.on("error", handler);
    return () => this.child.off("error", handler);
  }

  startupDiagnostic(): string | undefined {
    return this.startupStdio.text() ?? this.launchError?.message;
  }
}

async function launchElectronInferenceProcess(
  request: import("./subagent-inference-protocol.js").SubagentInferenceStartMessage,
  signal?: AbortSignal,
): Promise<KillableInferenceProcess> {
  const { utilityProcess } = await import("electron");
  const entry = fileURLToPath(new URL("./subagent-inference-worker.js", import.meta.url));
  // Electron delivers UtilityProcess script argv to the Node service without
  // reliably exposing it in the packaged macOS Helper command line. The nonce
  // therefore authenticates the worker's IPC readiness frame, while the OS
  // identity below remains a separate compare-before-SIGKILL PID-reuse fence.
  const launchNonce = randomUUID();
  const compileCacheDir = getActiveCompileCacheDir();
  const workerArgs = [
    `--aiden-inference-owner=${launchNonce}`,
    ...(compileCacheDir ? [formatCompileCacheDirArg(compileCacheDir)] : []),
  ];
  const child = utilityProcess.fork(entry, workerArgs, {
    serviceName: "Aiden Subagent Inference",
    stdio: "pipe",
    env: {
      NODE_ENV: process.env.NODE_ENV ?? "production",
      LANG: process.env.LANG ?? "en_US.UTF-8",
      TZ: process.env.TZ ?? "UTC",
      ...(request.options.env ?? {}),
    },
  });
  const owned = new ElectronInferenceProcess(child, undefined, launchNonce);
  return new Promise<KillableInferenceProcess>((resolve) => {
    let settled = false;
    let identityRetry: NodeJS.Timeout | undefined;
    const finish = (launchError?: Error, initiallyExited = false) => {
      if (settled) return;
      settled = true;
      cleanup();
      if (launchError) owned.setLaunchError(launchError);
      if (launchError && !initiallyExited) child.kill();
      resolve(owned);
    };
    // Up to ten `ps` reads 25 ms apart, without blocking the main process.
    const verifySpawnIdentity = (attempt = 0) => {
      if (settled) return;
      void owned.captureLaunchIdentity().then((captured) => {
        if (settled) return;
        if (captured) {
          finish();
          return;
        }
        if (attempt >= 9) {
          finish(new Error("Subagent inference process launch identity could not be verified."));
          return;
        }
        identityRetry = setTimeout(() => verifySpawnIdentity(attempt + 1), 25);
      });
    };
    const onSpawn = () => verifySpawnIdentity();
    const onExit = (code: number) => {
      finish(new Error(`Subagent inference process exited during launch (${code}).`), true);
    };
    const onError = (type: "FatalError", location: string) => {
      finish(new Error(`Subagent inference process ${type} at ${location}.`));
    };
    const onAbort = () => finish(new Error("Subagent inference process launch cancelled."));
    const timeout = setTimeout(
      () => finish(new Error("Subagent inference process launch timed out.")),
      5_000,
    );
    const cleanup = () => {
      clearTimeout(timeout);
      if (identityRetry) clearTimeout(identityRetry);
      child.off("spawn", onSpawn);
      child.off("exit", onExit);
      child.off("error", onError);
      signal?.removeEventListener("abort", onAbort);
    };
    child.on("spawn", onSpawn);
    child.on("exit", onExit);
    child.on("error", onError);
    signal?.addEventListener("abort", onAbort, { once: true });
    if (signal?.aborted) onAbort();
  });
}

export function ambientProviderEnv(
  providerId: string,
  source: NodeJS.ProcessEnv = process.env,
): Record<string, string> {
  const names =
    providerId === "amazon-bedrock"
      ? [
          "HOME",
          "AWS_ACCESS_KEY_ID",
          "AWS_BEARER_TOKEN_BEDROCK",
          "AWS_BEDROCK_FORCE_CACHE",
          "AWS_BEDROCK_FORCE_HTTP1",
          "AWS_BEDROCK_SKIP_AUTH",
          "AWS_SECRET_ACCESS_KEY",
          "AWS_SESSION_TOKEN",
          "AWS_PROFILE",
          "AWS_REGION",
          "AWS_DEFAULT_REGION",
          "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
          "AWS_CONTAINER_CREDENTIALS_FULL_URI",
          "AWS_CONTAINER_AUTHORIZATION_TOKEN",
          "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
          "AWS_WEB_IDENTITY_TOKEN_FILE",
          "AWS_ROLE_ARN",
          "AWS_ROLE_SESSION_NAME",
          "AWS_CONFIG_FILE",
          "AWS_SHARED_CREDENTIALS_FILE",
          "HTTP_PROXY",
          "HTTPS_PROXY",
          "ALL_PROXY",
          "NO_PROXY",
          "http_proxy",
          "https_proxy",
          "all_proxy",
          "no_proxy",
        ]
      : providerId === "azure"
        ? [
            "AZURE_OPENAI_BASE_URL",
            "AZURE_OPENAI_RESOURCE_NAME",
            "AZURE_OPENAI_API_VERSION",
            "AZURE_OPENAI_DEPLOYMENT_NAME_MAP",
          ]
        : providerId === "google-vertex"
          ? [
              "HOME",
              "GOOGLE_APPLICATION_CREDENTIALS",
              "GOOGLE_CLOUD_PROJECT",
              "GCLOUD_PROJECT",
              "GOOGLE_CLOUD_LOCATION",
            ]
          : providerId === "cloudflare-workers-ai" || providerId === "cloudflare-ai-gateway"
            ? ["CLOUDFLARE_ACCOUNT_ID", "CLOUDFLARE_GATEWAY_ID"]
            : [];
  names.push("PI_CACHE_RETENTION");
  return Object.fromEntries(
    names.flatMap((name) => (source[name] ? [[name, source[name] as string]] : [])),
  );
}

export interface SubagentInferenceIsolation {
  wrap(
    runtime: ResolvedModelRuntime,
    context?: SubagentInferenceDiagnosticContext,
  ): ResolvedModelRuntime;
  shutdown(): Promise<boolean>;
}

export interface SubagentInferenceDiagnosticContext {
  runId: string;
  generationId: string;
  childId: string;
}

/**
 * Keeps Pi's Agent, session, tools, approvals, and MCP authority in main. Only
 * the provider request is delegated to a one-request Electron utility process.
 */
export class ElectronSubagentInferenceIsolation implements SubagentInferenceIsolation {
  private readonly shutdownController = new AbortController();
  private readonly owner: Pick<SubagentInferenceProcessOwner, "stream" | "shutdown">;

  constructor(owner?: Pick<SubagentInferenceProcessOwner, "stream" | "shutdown">) {
    this.owner =
      owner ??
      new SubagentInferenceProcessOwner(launchElectronInferenceProcess, undefined, (error) => {
        writeDevLog("error", "subagents", [
          "Could not verify isolated subagent inference process cleanup.",
          error,
        ]);
      });
  }

  wrap(
    runtime: ResolvedModelRuntime,
    diagnosticContext?: SubagentInferenceDiagnosticContext,
  ): ResolvedModelRuntime {
    const authority = subagentProviderAuthority(runtime);
    let firstIsolatedRequest = true;
    let pendingHostFailure: "inference" | "policy" | undefined;
    const isolatedStreamSimple = (
      model: Model<Api>,
      context: Context,
      options?: ModelsSimpleStreamOptions,
    ) => {
      pendingHostFailure = undefined;
      const startupRetryEnabled = firstIsolatedRequest;
      firstIsolatedRequest = false;
      return lazyStream(model, async () => {
        const preparationSignal = AbortSignal.any([
          this.shutdownController.signal,
          ...(options?.signal ? [options.signal] : []),
          ...(authority?.signal ? [authority.signal] : []),
        ]);
        try {
          preparationSignal.throwIfAborted();
          await authority?.revalidate();
          preparationSignal.throwIfAborted();
          const diagnosticId = createSubagentDiagnosticId();
          let requestModel: Model<Api>;
          let requestOptions: ModelsSimpleStreamOptions;
          let leaseSignal: AbortSignal | undefined;
          let observeResult:
            | ((message: AssistantMessage, metadata?: { authenticationFailure?: boolean }) => void)
            | undefined;
          if (!canDispatchSubagentModel(model.provider)) {
            throw new Error("Subagents are not available for agent-backed providers.");
          }
          if (model.provider === OPENAI_CODEX_PROVIDER_ID) {
            if (!runtime.prepareIsolatedStream) {
              throw new Error("OpenAI Codex isolated dispatch is unavailable.");
            }
            const lease = await runtime.prepareIsolatedStream(model, {
              ...options,
              signal: preparationSignal,
            });
            requestModel = lease.model;
            const allowedEnv = ambientProviderEnv(model.provider, lease.options.env);
            requestOptions = {
              ...lease.options,
              env: Object.keys(allowedEnv).length > 0 ? allowedEnv : undefined,
            };
            leaseSignal = lease.signal;
            observeResult = lease.observeResult;
          } else {
            const resolution = await runtime.models.getAuth(model, {
              apiKey: options?.apiKey ?? runtime.apiKey,
              env: options?.env,
            });
            if (!resolution) throw new Error(`Provider is not configured: ${model.provider}`);
            const apiKey = authority
              ? resolution.auth.apiKey
              : (options?.apiKey ?? resolution.auth.apiKey);
            let headers = authority
              ? mergeHeaders(options?.headers, resolution.auth.headers ?? runtime.headers)
              : mergeHeaders(resolution.auth.headers ?? runtime.headers, options?.headers);
            if (options?.transformHeaders) headers = await options.transformHeaders(headers ?? {});
            if (authority)
              headers = mergeHeaders(headers, resolution.auth.headers ?? runtime.headers);
            requestModel = resolution.auth.baseUrl
              ? { ...model, baseUrl: resolution.auth.baseUrl }
              : model;
            // Only reviewed provider configuration crosses the worker boundary.
            // The worker bootstrap disables every child_process entry point, so
            // static/role/SSO profiles can resolve but credential_process cannot
            // escape the owned UtilityProcess.
            const envSource = authority
              ? { ...(resolution.env ?? {}) }
              : {
                  ...process.env,
                  ...(resolution.env ?? {}),
                  ...(options?.env ?? {}),
                };
            const allowedEnv = ambientProviderEnv(model.provider, envSource);
            const env = Object.keys(allowedEnv).length > 0 ? allowedEnv : undefined;
            requestOptions = { ...options, apiKey, headers, env };
          }
          await authority?.revalidate();
          preparationSignal.throwIfAborted();
          if (
            authority &&
            (requestModel.provider !== runtime.model.provider ||
              requestModel.id !== runtime.model.id)
          )
            throw new Error("Isolated authentication cannot switch the originating task's model.");
          const { signal } = requestOptions;
          const prepared = prepareSubagentInferenceOptions(requestOptions);
          const requestSignals = [leaseSignal, signal, preparationSignal].filter(
            (candidate): candidate is AbortSignal => candidate !== undefined,
          );
          const requestSignal =
            requestSignals.length > 1 ? AbortSignal.any(requestSignals) : requestSignals[0];
          return withZeroActivityStartupRetry(
            requestModel,
            () =>
              lazyStream(requestModel, async () => {
                await authority?.revalidate();
                if (requestSignal?.aborted) return abortedInferenceStream(requestModel);
                return this.owner.stream(
                  {
                    kind: "start",
                    version: SUBAGENT_INFERENCE_PROTOCOL_VERSION,
                    requestId: randomUUID(),
                    model: requestModel,
                    context: prepareSubagentInferenceContext(context),
                    options: prepared,
                  },
                  {
                    model: requestModel,
                    onPayload: requestOptions.onPayload,
                    onResponse: requestOptions.onResponse,
                    onTerminal: (message, metadata) => {
                      try {
                        observeResult?.(message, metadata);
                      } finally {
                        if (metadata.providerFailureCategory) {
                          const record = {
                            diagnosticId,
                            ...diagnosticContext,
                            providerId: requestModel.provider,
                            modelId: requestModel.id,
                            failure: "provider",
                            attempts: 1,
                            diagnostics: [
                              {
                                stage: "provider",
                                code: "provider_failure",
                                providerCategory: metadata.providerFailureCategory,
                              },
                            ],
                          } as const;
                          writeSubagentRuntimeFailure(record);
                          writeDevLog("error", "subagents", [
                            "Subagent provider request failed.",
                            {
                              diagnosticId,
                              category: metadata.providerFailureCategory,
                            },
                          ]);
                        }
                      }
                    },
                  },
                  requestSignal,
                );
              }),
            requestSignal,
            startupRetryEnabled,
            SUBAGENT_STARTUP_RETRY_DELAYS_MS,
            (report) => {
              pendingHostFailure = report.failure === "policy" ? "policy" : "inference";
              const record = {
                diagnosticId,
                ...diagnosticContext,
                providerId: requestModel.provider,
                modelId: requestModel.id,
                failure: report.failure,
                attempts: report.attempts,
                diagnostics: report.diagnostics,
              } as const;
              writeSubagentRuntimeFailure(record);
              const last = report.diagnostics[report.diagnostics.length - 1];
              writeDevLog("error", "subagents", [
                "Subagent inference failed.",
                {
                  diagnosticId,
                  failure: report.failure,
                  attempts: report.attempts,
                  stage: last?.stage ?? "runtime",
                  code: last?.code ?? "unknown",
                  exitCode: last?.exitCode,
                },
              ]);
            },
          );
        } catch (error) {
          if (preparationSignal.aborted) return abortedInferenceStream(model);
          throw error;
        }
      });
    };

    const models = new Proxy(runtime.models, {
      get(target, property, receiver) {
        if (property === "streamSimple") return isolatedStreamSimple;
        const value = Reflect.get(target, property, receiver) as unknown;
        return typeof value === "function" ? value.bind(target) : value;
      },
    }) as Models;
    return {
      ...runtime,
      models,
      streams: { streamSimple: isolatedStreamSimple },
      consumeIsolatedHostFailure: () => {
        const failure = pendingHostFailure;
        pendingHostFailure = undefined;
        return failure;
      },
    };
  }

  shutdown(): Promise<boolean> {
    this.shutdownController.abort(new Error("Subagent inference isolation is shutting down."));
    return this.owner.shutdown();
  }
}
