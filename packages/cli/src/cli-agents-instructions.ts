import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import {
  lazyStream,
  type Api,
  type AssistantMessageEventStream,
  type Model,
  type Models,
  type MutableModels,
  type Provider,
  type ProviderHeaders,
} from "@earendil-works/pi-ai";
import type { AgentContext, AgentMessage } from "@earendil-works/pi-agent-core";
import type { AgentSession, InlineExtension, ModelRuntime } from "@earendil-works/pi-coding-agent";
import {
  AGENTS_INSTRUCTION_READ_BYTES,
  agentsInstructionNonce,
  createAgentsInstructionRefresher,
  withoutAgentsInstructions,
  type AgentsInstructionOptions,
} from "../../../main/services/agents-instructions.js";
import {
  createChatAgentsInstructions,
  type ChatAgentsInstructionOptions,
} from "../../../main/services/chat-prompt-sections.js";
import {
  chatPromptSecret,
  promptSectionDeviceKey,
} from "../../../main/services/prompt-section-secret.js";
import { decodeUtf8, readRegularFile } from "../../../main/services/regular-file-read.js";
import type { SubagentWorkspaceRootIdentity } from "../../../main/services/subagents/subagent-file-mutation-core.js";

export interface CanonicalDirectoryIdentity {
  readonly lexicalPath: string;
  readonly canonicalPath: string;
  readonly device: string;
  readonly inode: string;
}

export async function captureCanonicalDirectoryIdentity(
  folderPath: string,
  options: { requireCanonicalPath?: boolean } = {},
): Promise<CanonicalDirectoryIdentity> {
  const linkStat = await fs.lstat(folderPath);
  if (!linkStat.isDirectory() || linkStat.isSymbolicLink()) {
    throw new Error("Workspace folder must be a canonical directory, not a symbolic link.");
  }
  const canonicalPath = await fs.realpath(folderPath);
  if (options.requireCanonicalPath && canonicalPath !== folderPath) {
    throw new Error("Workspace folder must match its canonical path.");
  }
  const stat = await fs.stat(canonicalPath, { bigint: true });
  if (!stat.isDirectory()) {
    throw new Error("Workspace folder is not a directory.");
  }
  return Object.freeze({
    lexicalPath: folderPath,
    canonicalPath,
    device: stat.dev.toString(),
    inode: stat.ino.toString(),
  });
}

export async function assertCanonicalDirectoryIdentity(
  expected: CanonicalDirectoryIdentity,
): Promise<void> {
  let linkStat: import("node:fs").Stats;
  let canonicalPath: string;
  let stat: import("node:fs").BigIntStats;
  try {
    linkStat = await fs.lstat(expected.lexicalPath);
    canonicalPath = await fs.realpath(expected.lexicalPath);
    stat = await fs.stat(canonicalPath, { bigint: true });
  } catch {
    throw new Error("Workspace folder identity changed. Start a new response.");
  }
  if (
    !linkStat.isDirectory() ||
    linkStat.isSymbolicLink() ||
    !stat.isDirectory() ||
    canonicalPath !== expected.canonicalPath ||
    stat.dev.toString() !== expected.device ||
    stat.ino.toString() !== expected.inode
  ) {
    throw new Error("Workspace folder identity changed. Start a new response.");
  }
}

async function assertInstructionRoot(root: SubagentWorkspaceRootIdentity): Promise<void> {
  let canonicalPath: string;
  let stat: import("node:fs").BigIntStats;
  try {
    canonicalPath = await fs.realpath(root.canonicalPath);
    stat = await fs.stat(canonicalPath, { bigint: true });
  } catch {
    throw new Error("AGENTS instruction root changed. Start a new response.");
  }
  if (
    !stat.isDirectory() ||
    canonicalPath !== root.canonicalPath ||
    stat.dev.toString() !== root.device ||
    stat.ino.toString() !== root.inode
  ) {
    throw new Error("AGENTS instruction root changed. Start a new response.");
  }
}

/** Single-link O_NOFOLLOW regular-file reader for CLI AGENTS.md instruction roots. */
export async function readCliAgentsInstructions(
  root: SubagentWorkspaceRootIdentity,
  signal?: AbortSignal,
): Promise<string> {
  signal?.throwIfAborted();
  await assertInstructionRoot(root);
  const filePath = path.join(root.canonicalPath, "AGENTS.md");
  const stat = await fs.lstat(filePath);
  if (!stat.isFile() || stat.isSymbolicLink() || stat.nlink !== 1) {
    throw new Error(
      "AGENTS.md must be a regular file with exactly one link, not a symbolic or hard link.",
    );
  }
  const bytes = await readRegularFile(filePath, AGENTS_INSTRUCTION_READ_BYTES, {
    exclusiveIdentity: { device: String(stat.dev), inode: String(stat.ino) },
  });
  await assertInstructionRoot(root);
  signal?.throwIfAborted();
  return decodeUtf8(bytes);
}

export interface CliSessionInstructions {
  readonly extension: InlineExtension;
  assertCurrent(signal?: AbortSignal): Promise<void>;
  bindSession(session: AgentSession): void;
}

export type CliAuthorityCheck = (signal?: AbortSignal) => Promise<void>;

type TransformHeadersHandler = (
  headers: ProviderHeaders,
) => ProviderHeaders | Promise<ProviderHeaders>;
type OnPayloadHandler = (payload: unknown, model: Model<Api>) => unknown | Promise<unknown>;
type StreamAuthorityOptions = {
  signal?: AbortSignal;
  transformHeaders?: TransformHeadersHandler;
  onPayload?: OnPayloadHandler;
};

const boundModelRuntimeAuthority = new WeakMap<object, CliAuthorityCheck>();
const guardedTransformHeadersByCheck = new WeakMap<
  CliAuthorityCheck,
  WeakSet<TransformHeadersHandler>
>();
const guardedOnPayloadByCheck = new WeakMap<CliAuthorityCheck, WeakSet<OnPayloadHandler>>();
const guardedProvidersByCheck = new WeakMap<CliAuthorityCheck, WeakMap<Provider, Provider>>();
const isGuardedProviderByCheck = new WeakMap<CliAuthorityCheck, WeakSet<Provider>>();

export function composeCliAuthorityChecks(
  first: CliAuthorityCheck | undefined,
  second: CliAuthorityCheck | undefined,
): CliAuthorityCheck | undefined {
  if (!first) return second;
  if (!second || first === second) return first;
  return async (signal?: AbortSignal) => {
    await first(signal);
    await second(signal);
  };
}

/**
 * Returns the authority check bound to a ModelRuntime, Models instance, or
 * ModelRegistry wrapping one, if any.
 */
export function getCliModelRuntimeAuthority(source: unknown): CliAuthorityCheck | undefined {
  if (!source || typeof source !== "object") return undefined;
  const direct = boundModelRuntimeAuthority.get(source);
  const innerRuntime = "runtime" in source ? (source as { runtime?: unknown }).runtime : undefined;
  const fromRuntime =
    innerRuntime && typeof innerRuntime === "object"
      ? boundModelRuntimeAuthority.get(innerRuntime)
      : undefined;
  return composeCliAuthorityChecks(direct, fromRuntime);
}

function getWeakSet<T extends object>(
  map: WeakMap<CliAuthorityCheck, WeakSet<T>>,
  key: CliAuthorityCheck,
): WeakSet<T> {
  let set = map.get(key);
  if (!set) {
    set = new WeakSet<T>();
    map.set(key, set);
  }
  return set;
}

function createAuthorityDispatchWrappers(assertCurrent: CliAuthorityCheck) {
  const guardedTransformHeaders = getWeakSet(guardedTransformHeadersByCheck, assertCurrent);
  const guardedOnPayload = getWeakSet(guardedOnPayloadByCheck, assertCurrent);
  const isGuardedProvider = getWeakSet(isGuardedProviderByCheck, assertCurrent);
  let providerCache = guardedProvidersByCheck.get(assertCurrent);
  if (!providerCache) {
    providerCache = new WeakMap<Provider, Provider>();
    guardedProvidersByCheck.set(assertCurrent, providerCache);
  }

  const wrapTransformHeaders = (
    previous:
      | ((headers: ProviderHeaders) => ProviderHeaders | Promise<ProviderHeaders>)
      | undefined,
    signal?: AbortSignal,
  ) => {
    if (previous && guardedTransformHeaders.has(previous)) return previous;
    const wrapped = async (headers: ProviderHeaders): Promise<ProviderHeaders> => {
      const nextHeaders = previous ? await previous(headers) : headers;
      await assertCurrent(signal);
      return nextHeaders;
    };
    guardedTransformHeaders.add(wrapped);
    return wrapped;
  };

  const wrapOnPayload = (
    previous: ((payload: unknown, model: Model<Api>) => unknown | Promise<unknown>) | undefined,
    signal?: AbortSignal,
  ) => {
    if (previous && guardedOnPayload.has(previous)) return previous;
    const wrapped = async (payload: unknown, payloadModel: Model<Api>): Promise<unknown> => {
      const nextPayload = previous ? await previous(payload, payloadModel) : undefined;
      await assertCurrent(signal);
      return nextPayload;
    };
    guardedOnPayload.add(wrapped);
    return wrapped;
  };

  const wrapStream = <
    TStream extends (model: never, arg: never, options?: never) => AssistantMessageEventStream,
  >(
    original: TStream,
  ): TStream =>
    ((
      requestModel: Model<Api>,
      arg: unknown,
      requestOptions?: StreamAuthorityOptions,
    ): AssistantMessageEventStream =>
      lazyStream(
        requestModel,
        async () => {
          const signal = requestOptions?.signal;
          await assertCurrent(signal);
          return (
            original as unknown as (
              model: Model<Api>,
              arg: unknown,
              options?: StreamAuthorityOptions,
            ) => AssistantMessageEventStream
          )(requestModel, arg, {
            ...requestOptions,
            transformHeaders: wrapTransformHeaders(requestOptions?.transformHeaders, signal),
            onPayload: wrapOnPayload(requestOptions?.onPayload, signal),
          });
        },
        undefined,
        requestOptions?.signal,
      )) as unknown as TStream;

  const wrapProvider = (provider: Provider): Provider => {
    if (isGuardedProvider.has(provider)) return provider;
    const cached = providerCache!.get(provider);
    if (cached) return cached;
    const wrapped: Provider = {
      ...provider,
      streamSimple: wrapStream(provider.streamSimple.bind(provider)),
      stream: wrapStream(provider.stream.bind(provider)),
      ...(provider.fetchDeferred
        ? { fetchDeferred: wrapStream(provider.fetchDeferred.bind(provider)) }
        : {}),
      ...(provider.cancelDeferred
        ? {
            cancelDeferred: async (model, handle, options) => {
              await assertCurrent(options?.signal);
              return provider.cancelDeferred!(model, handle, options);
            },
          }
        : {}),
      ...(provider.generateImages
        ? {
            generateImages: async (model, context, options) => {
              const signal = options?.signal;
              await assertCurrent(signal);
              return provider.generateImages!(model, context, options);
            },
          }
        : {}),
      ...(provider.classify
        ? {
            classify: async (model, context, options) => {
              const signal = options?.signal;
              await assertCurrent(signal);
              return provider.classify!(model, context, options);
            },
          }
        : {}),
    };
    providerCache!.set(provider, wrapped);
    isGuardedProvider.add(wrapped);
    return wrapped;
  };

  return { wrapTransformHeaders, wrapOnPayload, wrapStream, wrapProvider };
}

/**
 * Revalidates session authority and pinned workspace identity on a Pi Models
 * collection created by extensions (such as Advisor) as well as any provider
 * registered on it.
 */
export function bindCliModelsAuthority(
  models: MutableModels,
  assertCurrent: CliAuthorityCheck,
): void {
  boundModelRuntimeAuthority.set(
    models,
    composeCliAuthorityChecks(boundModelRuntimeAuthority.get(models), assertCurrent)!,
  );
  const { wrapTransformHeaders, wrapStream, wrapProvider } =
    createAuthorityDispatchWrappers(assertCurrent);

  const originalSetProvider = models.setProvider.bind(models);
  models.setProvider = (provider) => originalSetProvider(wrapProvider(provider));
  for (const existing of models.getProviders()) {
    originalSetProvider(wrapProvider(existing));
  }

  const originalGetProvider = models.getProvider.bind(models);
  models.getProvider = (providerId) => {
    const provider = originalGetProvider(providerId);
    return provider ? wrapProvider(provider) : undefined;
  };

  const originalGetProviders = models.getProviders.bind(models);
  models.getProviders = () => originalGetProviders().map((provider) => wrapProvider(provider));

  const originalGetAuth = models.getAuth.bind(models);
  models.getAuth = (async (
    providerOrModel: Parameters<Models["getAuth"]>[0],
    overrides?: Parameters<Models["getAuth"]>[1],
  ) => {
    await assertCurrent(overrides?.signal);
    const resolution = await originalGetAuth(providerOrModel as never, overrides);
    await assertCurrent(overrides?.signal);
    return resolution;
  }) as Models["getAuth"];

  models.streamSimple = wrapStream(models.streamSimple.bind(models));
  models.stream = wrapStream(models.stream.bind(models));
  models.streamDeferred = wrapStream(models.streamDeferred.bind(models));

  const originalCancelDeferred = models.cancelDeferred.bind(models);
  models.cancelDeferred = async (model, handle, options) => {
    await assertCurrent(options?.signal);
    return originalCancelDeferred(model, handle, {
      ...options,
      transformHeaders: wrapTransformHeaders(options?.transformHeaders, options?.signal),
    });
  };

  const originalGenerateImages = models.generateImages.bind(models);
  models.generateImages = (model, context, options) =>
    originalGenerateImages(model, context, {
      ...options,
      transformHeaders: wrapTransformHeaders(options?.transformHeaders, options?.signal),
    });

  const originalClassify = models.classify.bind(models);
  models.classify = (model, context, options) =>
    originalClassify(model, context, {
      ...options,
      transformHeaders: wrapTransformHeaders(options?.transformHeaders, options?.signal),
    });
}

/**
 * Revalidates session authority and pinned workspace identity at every actual
 * provider-dispatch boundary on a ModelRuntime: before request preparation,
 * around credential/header preparation, after final payload hooks immediately
 * prior to network dispatch, and on providers retrieved by extensions.
 */
export function bindCliModelRuntimeAuthority(
  runtime: ModelRuntime,
  assertCurrent: CliAuthorityCheck,
): void {
  boundModelRuntimeAuthority.set(
    runtime,
    composeCliAuthorityChecks(boundModelRuntimeAuthority.get(runtime), assertCurrent)!,
  );
  const { wrapTransformHeaders, wrapStream, wrapProvider } =
    createAuthorityDispatchWrappers(assertCurrent);

  runtime.streamSimple = wrapStream(runtime.streamSimple.bind(runtime));
  runtime.stream = wrapStream(runtime.stream.bind(runtime));
  runtime.streamDeferred = wrapStream(runtime.streamDeferred.bind(runtime));

  const originalCancelDeferred = runtime.cancelDeferred.bind(runtime);
  runtime.cancelDeferred = async (model, handle, options) => {
    await assertCurrent(options?.signal);
    return originalCancelDeferred(model, handle, {
      ...options,
      transformHeaders: wrapTransformHeaders(options?.transformHeaders, options?.signal),
    });
  };

  const originalGenerateImages = runtime.generateImages.bind(runtime);
  runtime.generateImages = (model, context, options) =>
    originalGenerateImages(model, context, {
      ...options,
      transformHeaders: wrapTransformHeaders(options?.transformHeaders, options?.signal),
    });

  const originalClassify = runtime.classify.bind(runtime);
  runtime.classify = (model, context, options) =>
    originalClassify(model, context, {
      ...options,
      transformHeaders: wrapTransformHeaders(options?.transformHeaders, options?.signal),
    });

  const originalGetAuth = runtime.getAuth.bind(runtime);
  runtime.getAuth = (async (
    providerOrModel: Parameters<ModelRuntime["getAuth"]>[0],
    overrides?: Parameters<ModelRuntime["getAuth"]>[1],
  ) => {
    await assertCurrent(overrides?.signal);
    const resolution = await originalGetAuth(providerOrModel as never, overrides);
    await assertCurrent(overrides?.signal);
    return resolution;
  }) as ModelRuntime["getAuth"];

  const originalGetProvider = runtime.getProvider.bind(runtime);
  runtime.getProvider = (providerId) => {
    const provider = originalGetProvider(providerId);
    return provider ? wrapProvider(provider) : undefined;
  };

  const originalGetProviders = runtime.getProviders.bind(runtime);
  runtime.getProviders = () => originalGetProviders().map((provider) => wrapProvider(provider));

  const originalResolveModel = runtime.resolveModel.bind(runtime);
  runtime.resolveModel = async (model, messages, options) => {
    await assertCurrent(options?.signal);
    const route = await originalResolveModel(model, messages, options);
    await assertCurrent(options?.signal);
    return route;
  };
}

function buildSessionInstructions(
  refresher: Awaited<ReturnType<typeof createAgentsInstructionRefresher>>,
  sectionKey: string,
): { refresh(signal?: AbortSignal): Promise<void>; instructions: CliSessionInstructions } {
  let currentBlock = "";
  let injectedBlock = "";
  const refresh = async (signal?: AbortSignal): Promise<void> => {
    const probe: AgentContext = { messages: [], tools: [] };
    const next = await refresher.apply(probe, signal);
    if (next !== probe) {
      const patch = next.messages.at(-1) as
        | { sections?: Record<string, string | null> }
        | undefined;
      currentBlock = patch?.sections?.[sectionKey] ?? "";
    }
  };
  const instructions: CliSessionInstructions = {
    extension: {
      name: "aiden-agents-instructions",
      factory(pi) {
        pi.on("before_agent_start", (event) => {
          injectedBlock = currentBlock;
          if (!currentBlock) return undefined;
          return {
            systemPrompt: event.systemPrompt
              ? `${event.systemPrompt}\n\n${currentBlock}`
              : currentBlock,
          };
        });
      },
    },
    assertCurrent: refresher.assertCurrent,
    bindSession(session: AgentSession) {
      const previousTransform = session.agent.transformContext;
      session.agent.transformContext = async (messages, requestSignal) => {
        await refresh(requestSignal);
        const transformed = previousTransform
          ? await previousTransform(messages, requestSignal)
          : messages;
        if (currentBlock === injectedBlock) return transformed;
        const previousBlock = injectedBlock;
        injectedBlock = currentBlock;
        const first = transformed[0] as
          | ({
              role?: string;
              content?: unknown;
              sections?: Record<string, string | null>;
            } & AgentMessage)
          | undefined;
        if (
          first &&
          first.role === "system" &&
          typeof first.content === "string" &&
          !first.sections
        ) {
          let nextContent: string;
          if (previousBlock && first.content.includes(previousBlock)) {
            nextContent = currentBlock
              ? first.content.replace(previousBlock, () => currentBlock)
              : withoutAgentsInstructions(first.content);
          } else {
            const stripped = withoutAgentsInstructions(first.content);
            nextContent = currentBlock
              ? stripped
                ? `${stripped}\n\n${currentBlock}`
                : currentBlock
              : stripped;
          }
          return [{ ...first, content: nextContent } as AgentMessage, ...transformed.slice(1)];
        }
        return [
          ...transformed,
          {
            role: "system",
            content: "",
            sections: { [sectionKey]: currentBlock || null },
            timestamp: Date.now(),
          } as unknown as AgentMessage,
        ];
      };
      bindCliModelRuntimeAuthority(session.modelRuntime, refresher.assertCurrent);
    },
  };
  return { refresh, instructions };
}

export async function createCliChatSessionInstructions(
  options: Omit<ChatAgentsInstructionOptions, "read">,
  initialSignal?: AbortSignal,
): Promise<CliSessionInstructions> {
  const secret = chatPromptSecret(promptSectionDeviceKey(options.userDataDir), options.chatId);
  const sectionKey = `agents-instructions-${agentsInstructionNonce(secret)}`;
  const refresher = await createChatAgentsInstructions({
    ...options,
    read: readCliAgentsInstructions,
  });
  const { refresh, instructions } = buildSessionInstructions(refresher, sectionKey);
  await refresh(initialSignal);
  return instructions;
}

export async function createCliScheduledSessionInstructions(
  options: Omit<AgentsInstructionOptions, "chatSecret" | "read"> & {
    agentDir: string;
    scheduleKey: string;
  },
  initialSignal?: AbortSignal,
): Promise<CliSessionInstructions> {
  const { agentDir, scheduleKey, ...rest } = options;
  const chatSecret = chatPromptSecret(
    promptSectionDeviceKey(agentDir),
    `schedule:${createHash("sha256").update(scheduleKey).digest("hex")}`,
  );
  const sectionKey = `agents-instructions-${agentsInstructionNonce(chatSecret)}`;
  const refresher = await createAgentsInstructionRefresher({
    ...rest,
    chatSecret,
    read: readCliAgentsInstructions,
  });
  const { refresh, instructions } = buildSessionInstructions(refresher, sectionKey);
  await refresh(initialSignal);
  return instructions;
}

export function bindCliSessionAuthority(
  session: AgentSession,
  assertAuthority: (signal?: AbortSignal) => Promise<void>,
): void {
  const previousTransform = session.agent.transformContext;
  session.agent.transformContext = async (messages, requestSignal) => {
    await assertAuthority(requestSignal);
    return previousTransform ? previousTransform(messages, requestSignal) : messages;
  };
  bindCliModelRuntimeAuthority(session.modelRuntime, assertAuthority);
}
