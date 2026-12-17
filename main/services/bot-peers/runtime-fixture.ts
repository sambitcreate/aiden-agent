import type test from "node:test";
import { DataStore } from "../data-store.js";
import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import path from "node:path";
import os from "node:os";
import {
  createModels,
  fauxProvider,
  fauxAssistantMessage,
  fauxToolCall,
  createAssistantMessageEventStream,
  type Models,
  type AssistantMessage,
} from "@earendil-works/pi-ai";
import { createBotCapabilityStore } from "../bot-capability-store.js";
import { createBotCapabilityOpaqueKeyStore } from "../bot-capability-key-store.js";
import {
  createBotCapabilityStateCheckpoint,
  type BotCapabilityBootstrapMarkerState,
} from "../bot-capability-state-checkpoint.js";
import { buildBotCapabilityCatalogSnapshot } from "../bot-capability-catalog-core.js";
import {
  bindBotProviderModel,
  createBotCapabilityOpaqueIdMint,
} from "../bot-capability-bindings.js";
import { createBotRoutineModelService } from "../bot-routine-models.js";
import {
  createBotSessionService,
  type BotSessionRuntime,
} from "../bot-runtime/bot-session-service.js";
import { botExecutionScope, type BotExecutionPort } from "../bot-runtime/bot-execution.js";
import { botExecutionSpendingOwner } from "../bot-runtime/bot-execution-spending.js";
import { recordingDeps } from "../bot-runtime/test-support/fixtures.js";
import { createBotPeerService, type BotPeerService } from "./service.js";
import { botPeerCandidate } from "./tool.js";
import { resolveBotPeerSource } from "./source.js";
import { createBotOpenWorkStore } from "../bot-open-work/store.js";
import { createBotOpenWorkService } from "../bot-open-work/service.js";
const digest = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("hex");
export async function openPeerRuntimeFixture(
  t: Pick<test.TestContext, "after">,
  options: {
    folder?: string;
    checkpoint?: (stage: "source" | "recipient") => Promise<void>;
    nested?: boolean;
    watchProbe?: (claim: import("../bot-routine-models.js").BotExecutionClaim) => Promise<void>;
  } = {},
) {
  const folder = options.folder ?? (await mkdtemp(path.join(os.tmpdir(), "aiden-peer-runtime-")));
  if (!options.folder) t.after(() => rm(folder, { recursive: true, force: true }));
  const device = new DataStore<{
    anchor: string | null;
    marker: BotCapabilityBootstrapMarkerState | null;
  }>("peer-fixture-device.json", { anchor: null, marker: null }, () => folder, {
    fileMode: 0o600,
    compact: true,
  });
  const cap = createBotCapabilityStore({
    root: () => folder,
    checkpoint: createBotCapabilityStateCheckpoint({
      root: () => folder,
      keyStore: createBotCapabilityOpaqueKeyStore({ root: () => folder }),
      anchor: {
        load: async () => (await device.load()).anchor,
        store: async (next, prior) =>
          device.update((state) => {
            assert.equal(state.anchor, prior);
            state.anchor = next;
          }),
      },
      bootstrapMarker: {
        load: async () => (await device.load()).marker,
        store: async (next, prior) =>
          device.update((state) => {
            assert.deepEqual(state.marker, prior);
            state.marker = next;
          }),
      },
      inspectInitialBootstrap: async () => "clean" as const,
    }),
  });
  await cap.initialize();
  const bots = new Set(["A", "B", "C"]),
    defaults = new Map([
      ["A", "A"],
      ["B", "B"],
      ["C", "C"],
    ]),
    faux = fauxProvider({ provider: "proof", models: [{ id: "A" }, { id: "B" }, { id: "C" }] }),
    catalogModels = createModels();
  catalogModels.setProvider(faux.provider);
  const snapshot = buildBotCapabilityCatalogSnapshot({
    inventory: {
      providers: [
        {
          sourceId: "proof",
          label: "Proof",
          available: true,
          connectionFingerprint: digest("connection"),
          models: ["A", "B", "C"].map((sourceId) => ({
            sourceId,
            label: sourceId,
            available: true,
            modelFingerprint: digest(sourceId),
          })),
        },
      ],
      fileScopes: [
        {
          sourceId: "full",
          label: "Full",
          available: false,
          kind: "full_mac",
          scopeFingerprint: digest("full"),
        },
        {
          sourceId: "home",
          label: "Home",
          available: false,
          kind: "bot_home",
          scopeFingerprint: digest("home"),
        },
      ],
      shell: { available: false, shellFingerprint: digest("off") },
      connections: [],
      skills: [],
      otherCapabilities: [],
    },
    notice: { version: "bot-full-access-v1", requiresAcknowledgement: true },
    mintOpaqueId: createBotCapabilityOpaqueIdMint(Buffer.alloc(32, 9)),
  });
  const modelService = createBotRoutineModelService({
    persistence: {
      read: () => cap.getRoutineModelsState(),
      write: (...args) => cap.saveRoutineModelsState(...args),
    },
    identity: async (botId) => {
      if (!bots.has(botId)) throw new Error("removed Bot");
      return { botIncarnation: `inc-${botId}` };
    },
    snapshot: async () => snapshot,
    metadata: async (_provider, id) => catalogModels.getModel("proof", id)!,
    defaultChoice: async (botId) => {
      const provider = snapshot.catalog.providers[0]!,
        model = provider.models.find((row) => row.label === defaults.get(botId))!;
      return {
        binding: bindBotProviderModel({
          providerId: provider.id,
          modelId: model.id,
          catalogRevision: snapshot.catalog.revision,
          snapshot,
        }),
        thinkingLevel: "off",
      };
    },
  });
  let runtime: BotSessionRuntime,
    pair = "",
    holdB = false,
    enteredB = false,
    releaseB = () => {};
  const peersRef: { current?: BotPeerService } = {};
  const calls: {
      bot: string;
      model: string;
      requestId: string;
      owner: ReturnType<typeof botExecutionSpendingOwner>;
    }[] = [],
    rows: string[] = [],
    finals: string[] = [];
  const nested = options.nested;
  const inference = new Proxy(catalogModels, {
    get(target, key) {
      if (key === "streamSimple")
        return ((model, context, options) => {
          const scope = botExecutionScope();
          assert.ok(scope);
          const claim = scope.claim;
          calls.push({
            bot: scope.botId,
            model: model.id,
            requestId: claim.requestId,
            owner: botExecutionSpendingOwner(claim),
          });
          const events = createAssistantMessageEventStream();
          void (async () => {
            if (scope.botId === "B" && holdB) {
              enteredB = true;
              await new Promise<void>((resolve) => {
                releaseB = resolve;
                if (options?.signal?.aborted) resolve();
                else options?.signal?.addEventListener("abort", () => resolve(), { once: true });
              });
            }
            const last = context.messages.filter((row) => row.role === "user").pop(),
              text =
                typeof last?.content === "string" ? last.content : JSON.stringify(last?.content),
              hasTool = context.messages.some(
                (row) => row.role === "toolResult" && row.toolName === "message_peer",
              );
            const message: AssistantMessage =
              scope.botId === "B" && nested && claim.peer?.kind !== "return" && !hasTool
                ? fauxAssistantMessage(
                    [
                      fauxToolCall("message_peer", {
                        action: "send",
                        peerId: pair,
                        title: "Second opinion",
                        text: "Check the release detail",
                      }),
                    ],
                    { stopReason: "toolUse" },
                  )
                : scope.botId === "A" && !claim.peer && !hasTool
                  ? fauxAssistantMessage(
                      [
                        fauxToolCall("message_peer", {
                          action: "send",
                          peerId: pair,
                          title: "Release check",
                          text: "Verify the release",
                        }),
                      ],
                      { stopReason: "toolUse" },
                    )
                  : fauxAssistantMessage(
                      claim.peer?.kind === "return"
                        ? "Final release verification"
                        : scope.botId === "B"
                          ? "Verified release evidence"
                          : text?.includes("Unrelated")
                            ? "Person answer"
                            : "I asked the approved Bot",
                    );
            message.provider = "proof";
            message.model = model.id;
            events.push({ type: "done", reason: message.stopReason as "stop", message });
            events.end(message);
          })();
          return events;
        }) as Models["streamSimple"];
      const value = Reflect.get(target, key, target) as unknown;
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
  const port: BotExecutionPort = {
    claim: (bot, input) => modelService.claim(bot, input),
    getClaim: (...args) => modelService.getClaim(...args),
    recordSubmission: (...args) => modelService.recordSubmission(...args),
    selectFallback: (...args) => modelService.selectFallback(...args),
    verifyResponse: async (facts) => Boolean(await modelService.responseEvidence(facts)),
    resolve: async (bot, claim, signal) => {
      if (claim.connectorRestriction) await options.watchProbe?.(claim);
      const grant = await modelService.grant(bot, claim.id, claim.requestId),
        lease = claim.peer ? await peersRef.current!.executionLease(claim.peer) : undefined,
        selected = claim.primary.binding.sourceModelId,
        dispatch = (id: string) => ({
          dispatchId: id,
          owner: botExecutionSpendingOwner(claim),
          providerId: "proof",
          modelId: selected,
          counts: false,
        });
      return {
        model: catalogModels.getModel("proof", selected)!,
        models: inference,
        imageInput: false,
        signal: lease ? AbortSignal.any([signal, lease.signal]) : signal,
        revalidate: async () => {
          signal.throwIfAborted();
          if (claim.connectorRestriction) await options.watchProbe?.(claim);
          await lease?.revalidate();
          await modelService.grant(bot, grant.claimId, claim.requestId);
        },
        release: () => lease?.release(),
        reserveResponse: (slot) =>
          modelService.reserveResponseEvidence(slot, dispatch(slot.dispatchId)),
        sealResponse: (facts) =>
          modelService.recordResponseEvidence(facts, dispatch(facts.dispatchId)),
      };
    },
  };
  const openStore = createBotOpenWorkStore({
      profileDir: () => folder,
      botExists: async (id) => bots.has(id),
    }),
    work = createBotOpenWorkService({
      store: openStore,
      execution: {
        inspect: async (...args) => runtime.inspectLinkedWork(...args),
        stop: async (...args) => runtime.stopLinkedWork(...args),
      },
    });
  const peers: BotPeerService = createBotPeerService({
    persistence: {
      read: () => cap.getPeerMessagingState(),
      write: async (...args) => {
        await cap.savePeerMessagingState(...args);
        if (JSON.parse(args[1]).exchanges?.length) await options.checkpoint?.("source");
      },
    },
    identity: async (botId) =>
      bots.has(botId)
        ? { botId, name: botId, incarnation: `inc-${botId}`, active: true }
        : undefined,
    directory: async () =>
      [...bots].map((botId) => ({ botId, name: botId, incarnation: `inc-${botId}`, active: true })),
    root: (source) => modelService.reservePeerRoot(source.botId, source.claimId, source.requestId),
    verifiedReply: (...args) => modelService.observedResponse(...args),
    runtime: {
      state: async (bot) => {
        const state = await runtime.routineState(bot);
        return state.kind === "needs_model" || state.kind === "model_error"
          ? "unavailable"
          : state.kind;
      },
      admit: async (bot, input) => {
        const result = await runtime.send(bot, {
          ...input,
          whenBusy: "followUp",
          ifNotInterrupted: true,
        });
        await options.checkpoint?.("recipient");
        return result;
      },
      receipt: (...args) => runtime.peerReceipt(...args),
      stop: (...args) => runtime.stopLinkedWork(...args),
      row: async (bot, id, row, publication) => {
        await publication?.assertCurrent();
        rows.push(id);
        await runtime.appendPeerRow(bot, id, row, publication);
      },
      evidence: (...args) => runtime.readLinkedWorkEvidence(...args),
    },
    links: {
      reserve: async (id, source, recipient, title, expiresAt, publication) => {
        await work.reservePeer(
          source.botId,
          {
            exchangeId: id,
            role: "outgoing",
            peerBotId: recipient.botId,
            title,
            expiresAt,
            submissionId: source.submissionId,
            entryId: source.entryId,
          },
          publication.sender,
        );
        await work.reservePeer(
          recipient.botId,
          { exchangeId: id, role: "incoming", peerBotId: source.botId, title, expiresAt },
          publication.recipient,
        );
      },
      activate: async (id, a, b, input, publication) => {
        if (publication.sender) await work.activatePeer(a, id, undefined, publication.sender);
        if (publication.recipient)
          await work.activatePeer(
            b,
            id,
            input?.entryId
              ? { submissionId: input.submissionId, entryId: input.entryId }
              : undefined,
            publication.recipient,
          );
      },
      outcome: async (id, a, b, publication) => {
        const result = (await peers.exchange(a, id))?.result;
        if (result) {
          if (publication.sender)
            await work.completePeer(a, id, result.outcome, result.createdAt, publication.sender);
          if (publication.recipient)
            await work.completePeer(b, id, result.outcome, result.createdAt, publication.recipient);
        }
      },
    },
    final: async (input, publication) => {
      await publication?.assertCurrent();
      if (!finals.includes(input.rootId)) finals.push(input.rootId);
    },
    available: () => true,
  });
  peersRef.current = peers;
  const extension = recordingDeps();
  extension.currentTools = async (bot) => [
    botPeerCandidate(bot.id, { service: peers, source: resolveBotPeerSource, wake() {} }),
  ];
  extension.peerReply = async (bot, message, taskId) => {
    const current = botExecutionScope(bot);
    assert.ok(current);
    await peers.observeReply({
      botId: bot,
      claimId: current.claim.id,
      requestId: current.claim.requestId,
      taskId,
      message,
    });
  };
  async function open() {
    runtime = await createBotSessionService({
      profileDir: folder,
      models: catalogModels,
      execution: port,
      extension,
      knownBotIds: async () => bots,
      resolveModel: async () => ({ provider: "proof", modelId: "C" }),
      settings: { compaction: { enabled: false }, retry: { enabled: false } },
      onSourceStop: (bot, ids) => peers.stopSource(bot, ids),
      beforeDelete: async (bot) => {
        await peers.forgetBot(bot);
        await modelService.forgetBot(bot);
      },
      deleteEffects: [
        async (bot) => {
          bots.delete(bot);
          await work.forgetBot(bot);
        },
      ],
    });
    return runtime;
  }
  await open();
  t.after(() => runtime.shutdown());
  const life = () => ({ signal: new AbortController().signal, assertCurrent() {} }),
    approved = await peers.mutate(
      "A",
      {
        action: "approve",
        botId: "A",
        mutationId: randomUUID(),
        expectedRevision: (await peers.settings("A")).revision,
        catalogRevision: (await peers.catalog("A")).revision,
        peerBotId: "B",
      },
      life(),
    );
  assert.equal(approved.ok, true);
  pair = (await peers.settings("A")).pairs[0]!.id;
  return {
    peers,
    modelService,
    work,
    calls,
    rows,
    finals,
    defaults,
    get runtime() {
      return runtime;
    },
    async reopen() {
      await runtime.shutdown();
      await open();
    },
    hold() {
      holdB = true;
    },
    release() {
      holdB = false;
      releaseB();
    },
    entered: () => enteredB,
    life,
  };
}
