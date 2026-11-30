// Pure planning and ready-set dispatch for Create Images. Electron-free: the
// executor supplies ledger writes and provider calls through hooks.
import { createHash } from "node:crypto";
import type { ImageGenerationParams } from "../../../renderer/shared/images/port.js";
import { topologicalWorkflowOrder, validateWorkflowGraph } from "../../../renderer/shared/images/ports.js";
import { normalizePromptListItems, resolvePromptList } from "../../../renderer/shared/images/prompt-list.js";
import {
  collectVariableMap,
  interpolatePromptVariables,
  type PromptVariableSource,
} from "../../../renderer/shared/images/prompt-variables.js";
import type { OutputRef, RunScope, RunState } from "../../../renderer/shared/images/run-types.js";
import {
  IMAGE_WORKFLOW_LIMITS,
  type GenerateImageNodeData,
  type ImageModelRef,
  type ImageNodeType,
  type LlmPromptPreset,
  type WorkflowDocV1,
  type WorkflowEdge,
  type WorkflowNode,
} from "../../../renderer/shared/images/schema.js";

export type NodeValue =
  | { kind: "text"; text: string }
  | { kind: "text-list"; items: string[] }
  | { kind: "images"; images: OutputRef[] };

export interface PlannedStep {
  nodeId: string;
  type: ImageNodeType;
  variant: number;
  /** Inputs wired to this step, in document edge order. */
  inputs: readonly { port: string; source: string }[];
  /** Node title, used when this step feeds a `${varName}` variable input. */
  title?: string;
  /** Prompt text, Prompt List items, Image Input asset, or baked Annotation asset resolved at plan time. */
  local?: NodeValue;
  /** Image provider configuration for `generate-image` steps. */
  provider?: { provider: string; model: string; params: ImageGenerationParams };
  /** Chat LLM configuration for `llm-prompt` steps. */
  llm?: { systemPrompt?: string; preset?: LlmPromptPreset; model?: ImageModelRef };
  /** Item index into an upstream `prompt-list` output when fanned out across variants. */
  promptListIndex?: number;
}

export interface PlannedRequest {
  nodeId: string;
  variant: number;
  provider: string;
  model: string;
  params: ImageGenerationParams;
  referenceCount: number;
  knownReferences: OutputRef[];
  /**
   * Expected reference images supplied by Generate steps earlier in this same run, summed from
   * each upstream Generate node's configured `count` (times any Prompt List fan-out).
   */
  pendingReferenceCount: number;
  /** The earlier Generate steps in this run that supply references. */
  pendingReferenceSteps: number;
}

export interface RunPlan {
  scope: RunScope;
  steps: PlannedStep[];
  requests: PlannedRequest[];
  /** Upstream Generate or LLM outputs outside the scope, taken from their latest succeeded result. */
  seeded: Record<string, NodeValue>;
}

export interface PlanIssue {
  code: string;
  message: string;
  nodeId?: string;
  edgeId?: string;
  portId?: string;
}

/** What the image catalog says a model accepts. */
export interface PlanModelCapability {
  acceptsReferences: boolean;
  /** The model's own per-request reference limit, when it is below Aiden's. */
  maxReferences?: number;
}

export interface PlanContext {
  priorOutputs: Readonly<Record<string, readonly OutputRef[]>>;
  asset(assetId: string): OutputRef | undefined;
  maxRequests: number;
  /** Undefined for a model the catalog does not list; the caller reports that model as unavailable. */
  model?(provider: string, model: string): PlanModelCapability | undefined;
  /** Stored size of a known reference image, for the request's reference byte bound. */
  assetBytes?(assetId: string): number | undefined;
  /** When true, skip Generate Image nodes whose current input signature matches their latest succeeded attempt. */
  skipUnchanged?: boolean;
  /** Input signature recorded on each node's latest succeeded attempt, used when `skipUnchanged` is true. */
  priorInputSignatures?: Readonly<Record<string, string>>;
}

/**
 * The bounds one image request is held to. Raised alongside `maxReferences: 14` so
 * multi-reference models (up to 14 images) work end to end without blowing the budget.
 */
export const IMAGE_REQUEST_BOUNDS = Object.freeze({
  /** Images one provider request may return and the port keeps. */
  maxOutputImages: 4,
  maxReferenceBytes: 24 * 1024 * 1024,
  maxReferencePixels: 100_000_000,
});

export type PlanResult = { ok: true; plan: RunPlan } | { ok: false; issues: PlanIssue[] };

/** Stable map key for one planned step (keeps variant 0 keyed by `nodeId` for compatibility). */
export function stepKey(step: Pick<PlannedStep, "nodeId" | "variant">): string {
  return step.variant === 0 ? step.nodeId : `${step.nodeId}#${step.variant}`;
}

function group(edges: readonly WorkflowEdge[], key: "source" | "target"): Map<string, WorkflowEdge[]> {
  const grouped = new Map<string, WorkflowEdge[]>();
  for (const edge of edges) {
    const list = grouped.get(edge[key]) ?? [];
    list.push(edge);
    grouped.set(edge[key], list);
  }
  return grouped;
}

export function extractGenerationParams(data: GenerateImageNodeData): ImageGenerationParams {
  const params: ImageGenerationParams = { count: data.count ?? 1 };
  if (data.aspectRatio !== undefined) params.aspectRatio = data.aspectRatio;
  if (data.resolution !== undefined) params.resolution = data.resolution;
  if (data.seed !== undefined) params.seed = data.seed;
  if (data.negativePrompt !== undefined) params.negativePrompt = data.negativePrompt;
  if (data.guidanceScale !== undefined) params.guidanceScale = data.guidanceScale;
  if (data.steps !== undefined) params.steps = data.steps;
  if (data.outputFormat !== undefined) params.outputFormat = data.outputFormat;
  if (data.quality !== undefined) params.quality = data.quality;
  return params;
}

/**
 * Deterministic hash of a Generate Image step's effective inputs (prompt text or full prompt list,
 * ordered reference asset IDs, model, and generation parameters) so staleness and cache-skip catch
 * prompt edits (including any item in a connected Prompt List), swapped inputs, or changed settings.
 */
export function computeGenerationInputSignature(input: {
  prompt: string;
  promptList?: readonly string[];
  referenceAssetIds: readonly string[];
  model?: { provider: string; id: string };
  params: ImageGenerationParams;
}): string {
  const payload = JSON.stringify({
    prompt: input.prompt,
    ...(input.promptList !== undefined ? { promptList: input.promptList } : {}),
    references: input.referenceAssetIds,
    model: input.model ? [input.model.provider, input.model.id] : null,
    params: {
      count: input.params.count ?? 1,
      aspectRatio: input.params.aspectRatio ?? null,
      resolution: input.params.resolution ?? null,
      seed: input.params.seed ?? null,
      negativePrompt: input.params.negativePrompt ?? null,
      guidanceScale: input.params.guidanceScale ?? null,
      steps: input.params.steps ?? null,
      outputFormat: input.params.outputFormat ?? null,
      quality: input.params.quality ?? null,
    },
  });
  return createHash("sha256").update(payload).digest("hex");
}

function collectReachable(
  seeds: readonly string[],
  outgoing: ReadonlyMap<string, WorkflowEdge[]>,
  options: { canInclude?: (id: string) => boolean; canTraverse?: (id: string) => boolean } = {},
): Set<string> {
  const visited = new Set<string>();
  const included = new Set<string>();
  const queue = [...seeds];
  while (queue.length > 0) {
    const id = queue.pop()!;
    if (visited.has(id)) continue;
    visited.add(id);
    if (!options.canInclude || options.canInclude(id)) included.add(id);
    if (options.canTraverse && !options.canTraverse(id)) continue;
    for (const edge of outgoing.get(id) ?? []) queue.push(edge.target);
  }
  return included;
}

function expectedOutputCount(node: WorkflowNode | undefined, fanOutByNode: ReadonlyMap<string, number>): number {
  if (node?.type !== "generate-image") return 1;
  return (fanOutByNode.get(node.id) ?? 1) * (node.data.count ?? 1);
}

function toSteps(
  node: WorkflowNode,
  edges: readonly WorkflowEdge[],
  context: PlanContext,
  fanOutCount: number,
): PlannedStep[] {
  const inputs = edges.map((edge) => ({ port: edge.targetPort, source: edge.source }));
  const base = {
    nodeId: node.id,
    type: node.type,
    inputs,
    ...(node.title !== undefined ? { title: node.title } : {}),
  };
  switch (node.type) {
    case "prompt":
      return [{ ...base, variant: 0, local: { kind: "text", text: node.data.text } }];
    case "prompt-list":
      return [{ ...base, variant: 0, local: { kind: "text-list", items: normalizePromptListItems(node.data.items) } }];
    case "image-input":
      return [{ ...base, variant: 0, local: { kind: "images", images: [context.asset(node.data.assetId!)!] } }];
    case "annotation":
      return [
        {
          ...base,
          variant: 0,
          ...(node.data.annotatedAssetId
            ? { local: { kind: "images" as const, images: [context.asset(node.data.annotatedAssetId)!] } }
            : {}),
        },
      ];
    case "llm-prompt":
      return [
        {
          ...base,
          variant: 0,
          llm: {
            ...(node.data.systemPrompt !== undefined ? { systemPrompt: node.data.systemPrompt } : {}),
            ...(node.data.preset !== undefined ? { preset: node.data.preset } : {}),
            ...(node.data.model ? { model: { ...node.data.model } } : {}),
          },
        },
      ];
    case "generate-image": {
      const count = Math.max(1, fanOutCount);
      const provider = {
        provider: node.data.model!.provider,
        model: node.data.model!.id,
        params: extractGenerationParams(node.data),
      };
      return Array.from({ length: count }, (_, variant) => ({
        ...base,
        variant,
        provider,
        ...(count > 1 ? { promptListIndex: variant } : {}),
      }));
    }
    case "output":
    case "image-compare":
    case "group":
      return [{ ...base, variant: 0 }];
  }
}

export function planRun(doc: WorkflowDocV1, scope: RunScope, context: PlanContext): PlanResult {
  const structural = validateWorkflowGraph(doc);
  if (structural.length > 0) return { ok: false, issues: structural };
  const nodes = new Map(doc.nodes.map((node) => [node.id, node]));
  if (scope.kind === "from-node" || scope.kind === "node-only") {
    if (!nodes.has(scope.nodeId)) {
      return { ok: false, issues: [{ code: "unknown_scope", message: "That node is no longer in the workflow." }] };
    }
    const targetType = nodes.get(scope.nodeId)!.type;
    if (scope.kind === "node-only" && targetType !== "generate-image" && targetType !== "llm-prompt") {
      return {
        ok: false,
        issues: [{ code: "node_only_requires_generate", nodeId: scope.nodeId, message: "Only a Generate Image node can run on its own." }],
      };
    }
  } else if (scope.kind === "group") {
    const groupNode = nodes.get(scope.groupId);
    if (!groupNode || groupNode.type !== "group") {
      return { ok: false, issues: [{ code: "unknown_scope", message: "That group is no longer in the workflow." }] };
    }
  }

  const incoming = group(doc.edges, "target");
  const outgoing = group(doc.edges, "source");

  const skipLocked = scope.kind === "all" || scope.kind === "from-node";
  const lockedGroupIds = new Set(
    doc.nodes.filter((node) => node.type === "group" && node.data.locked === true).map((node) => node.id),
  );
  const isLocked = (id: string): boolean => {
    if (!skipLocked || lockedGroupIds.size === 0) return false;
    const node = nodes.get(id);
    return node?.parentId !== undefined && lockedGroupIds.has(node.parentId);
  };

  let included: Set<string>;
  if (scope.kind === "all") {
    // Include every unlocked Generate Image / LLM Prompt node and its unlocked downstream
    // descendants; the upstream walk below pulls in needed local nodes and seeds locked ones.
    const allExecutables = doc.nodes.filter((node) => node.type === "generate-image" || node.type === "llm-prompt");
    if (allExecutables.length === 0) {
      return { ok: false, issues: [{ code: "no_requests", message: "Add a Generate Image node to run this workflow." }] };
    }
    const unlockedExecutables = allExecutables.filter((node) => !isLocked(node.id));
    if (unlockedExecutables.length === 0) {
      return {
        ok: false,
        issues: [{ code: "no_requests", message: "All runnable nodes are inside locked groups. Unlock a group to run." }],
      };
    }
    included = collectReachable(
      unlockedExecutables.map((node) => node.id),
      outgoing,
      { canInclude: (id) => !isLocked(id) },
    );
  } else if (scope.kind === "node-only") {
    included = new Set([scope.nodeId]);
  } else if (scope.kind === "group") {
    const members = new Set(doc.nodes.filter((node) => node.parentId === scope.groupId).map((node) => node.id));
    const executables = doc.nodes.filter(
      (node) => members.has(node.id) && (node.type === "generate-image" || node.type === "llm-prompt"),
    );
    if (executables.length === 0) {
      return {
        ok: false,
        issues: [
          {
            code: "no_requests",
            nodeId: scope.groupId,
            message: "Add a Generate Image or LLM Prompt node inside this group to run it.",
          },
        ],
      };
    }
    included = collectReachable(
      executables.map((node) => node.id),
      outgoing,
      { canInclude: (id) => members.has(id), canTraverse: (id) => members.has(id) },
    );
  } else {
    included = collectReachable([scope.nodeId], outgoing, { canInclude: (id) => !isLocked(id) });
  }

  // Walk upstream: free unlocked local nodes are recomputed; Generate nodes (and locked nodes)
  // are seeded, never re-run. An Annotation node with a saved `annotatedAssetId` already owns its
  // image and does not force upstream nodes to run.
  const seeded: Record<string, NodeValue> = {};
  const issues: PlanIssue[] = [];
  const seedPriorGenerate = (sourceId: string) => {
    const prior = context.priorOutputs[sourceId];
    if (prior && prior.length > 0) {
      const missingAsset = prior.some((ref) => !context.asset(ref.assetId));
      if (missingAsset) {
        issues.push({
          code: "missing_asset",
          nodeId: sourceId,
          message: "An upstream generated image is no longer available. Run that node again.",
        });
      } else {
        seeded[sourceId] = { kind: "images", images: [...prior] };
      }
    } else {
      issues.push({
        code: "upstream_not_run",
        nodeId: sourceId,
        message: "Run upstream first: this Generate Image node has no images yet.",
      });
    }
  };
  const seedLockedNode = (source: WorkflowNode, visited = new Set<string>()): NodeValue | undefined => {
    if (visited.has(source.id)) return undefined;
    visited.add(source.id);
    if (source.type === "generate-image") {
      seedPriorGenerate(source.id);
      return seeded[source.id];
    }
    if (source.type === "llm-prompt") {
      if (source.data.lastOutput && source.data.lastOutput.trim().length > 0) {
        seeded[source.id] = { kind: "text", text: source.data.lastOutput };
        return seeded[source.id];
      }
      issues.push({
        code: "upstream_not_run",
        nodeId: source.id,
        message: "Run upstream first: this locked LLM Prompt node has no output yet.",
      });
      return undefined;
    }
    if (source.type === "image-input") {
      const asset = source.data.assetId ? context.asset(source.data.assetId) : undefined;
      if (asset) {
        seeded[source.id] = { kind: "images", images: [asset] };
        return seeded[source.id];
      }
      issues.push({ code: "missing_asset", nodeId: source.id, message: "Choose an image before running." });
      return undefined;
    }
    if (source.type === "annotation") {
      if (source.data.annotatedAssetId) {
        const asset = context.asset(source.data.annotatedAssetId);
        if (asset) {
          seeded[source.id] = { kind: "images", images: [asset] };
          return seeded[source.id];
        }
        issues.push({ code: "missing_asset", nodeId: source.id, message: "This annotated image is no longer available. Re-save the annotation." });
        return undefined;
      }
      const sourceEdge = (incoming.get(source.id) ?? []).find((edge) => edge.targetPort === "source");
      const upstream = sourceEdge ? nodes.get(sourceEdge.source) : undefined;
      if (upstream) {
        const upstreamValue = seedLockedNode(upstream, visited);
        if (upstreamValue?.kind === "images") {
          seeded[source.id] = upstreamValue;
          return upstreamValue;
        }
      } else {
        issues.push({ code: "missing_asset", nodeId: source.id, message: "Connect an image or save an annotation before running." });
      }
      return undefined;
    }
    if (source.type === "prompt") {
      if (source.data.text.trim().length === 0) {
        issues.push({ code: "missing_prompt", nodeId: source.id, message: "Write a prompt before running." });
        return undefined;
      }
      const varMap = staticVariableMapFor(source.id, nodes, incoming);
      const text = Object.keys(varMap).length > 0 ? interpolatePromptVariables(source.data.text, varMap).text : source.data.text;
      seeded[source.id] = { kind: "text", text };
      return seeded[source.id];
    }
    if (source.type === "prompt-list") {
      const varMap = staticVariableMapFor(source.id, nodes, incoming);
      const resolved = resolvePromptList(source.data.items, varMap);
      if (resolved.prompts.length === 0) {
        issues.push({ code: "missing_prompt", nodeId: source.id, message: "Add at least one prompt before running." });
        return undefined;
      }
      seeded[source.id] = { kind: "text-list", items: resolved.prompts };
      return seeded[source.id];
    }
    return undefined;
  };

  const pending = [...included];
  while (pending.length > 0) {
    const id = pending.pop()!;
    const current = nodes.get(id);
    if (current?.type === "annotation" && current.data.annotatedAssetId) continue;
    for (const edge of incoming.get(id) ?? []) {
      const source = nodes.get(edge.source)!;
      if (included.has(source.id) || seeded[source.id] || issues.some((issue) => issue.nodeId === source.id)) continue;
      if (isLocked(source.id)) {
        seedLockedNode(source);
      } else if (source.type === "generate-image") {
        seedPriorGenerate(source.id);
      } else if (source.type === "llm-prompt" && source.data.lastOutput && source.data.lastOutput.trim().length > 0) {
        seeded[source.id] = { kind: "text", text: source.data.lastOutput };
      } else {
        included.add(source.id);
        pending.push(source.id);
      }
    }
  }

  issues.push(...validateWorkflowGraph(doc, { forRun: true, nodeIds: included }));
  for (const id of included) {
    const node = nodes.get(id)!;
    if (node.type === "image-input" && node.data.assetId && !context.asset(node.data.assetId)) {
      issues.push({ code: "missing_asset", nodeId: id, message: "This image is no longer available. Choose it again." });
    } else if (node.type === "annotation" && node.data.annotatedAssetId && !context.asset(node.data.annotatedAssetId)) {
      issues.push({ code: "missing_asset", nodeId: id, message: "This annotated image is no longer available. Re-save the annotation." });
    }
  }
  if (issues.length > 0) return { ok: false, issues };

  const fullOrder = topologicalWorkflowOrder(doc).order;
  let order = fullOrder.filter((id) => included.has(id) && nodes.get(id)?.type !== "group");

  // Optional cache-skip: skip Generate Image nodes whose current effective inputs match their
  // latest succeeded attempt's inputSignature and whose cached output assets are still present.
  let skippedUnchangedCount = 0;
  if (context.skipUnchanged && context.priorInputSignatures) {
    const skipped = new Set<string>();
    const changing = new Set<string>();
    for (const id of order) {
      const node = nodes.get(id)!;
      const hasChangingUpstream = (incoming.get(id) ?? []).some((edge) => changing.has(edge.source));
      if (node.type === "llm-prompt") {
        changing.add(id);
        continue;
      }
      if (node.type === "generate-image") {
        const prior = context.priorOutputs[id];
        const recorded = context.priorInputSignatures[id];
        if (
          !hasChangingUpstream &&
          recorded !== undefined &&
          prior &&
          prior.length > 0 &&
          prior.every((ref) => context.asset(ref.assetId) !== undefined)
        ) {
          const currentSignature = computeStaticGenerationSignature(node, nodes, incoming, context.priorOutputs);
          if (currentSignature === recorded) {
            skipped.add(id);
            seeded[id] = { kind: "images", images: [...prior] };
            continue;
          }
        }
        changing.add(id);
        continue;
      }
      if (hasChangingUpstream) changing.add(id);
    }
    skippedUnchangedCount = skipped.size;
    if (skipped.size > 0) {
      const remainingExecutables = order.filter((id) => {
        if (skipped.has(id)) return false;
        const type = nodes.get(id)?.type;
        return type === "generate-image" || type === "llm-prompt";
      });
      const active = collectReachable(remainingExecutables, outgoing, {
        canInclude: (id) => included.has(id) && !skipped.has(id),
        canTraverse: (id) => included.has(id) && !skipped.has(id),
      });
      const upstreamQueue = [...active];
      while (upstreamQueue.length > 0) {
        const id = upstreamQueue.pop()!;
        const current = nodes.get(id);
        if (current?.type === "annotation" && current.data.annotatedAssetId) continue;
        for (const edge of incoming.get(id) ?? []) {
          if (active.has(edge.source) || seeded[edge.source] || !included.has(edge.source)) continue;
          active.add(edge.source);
          upstreamQueue.push(edge.source);
        }
      }
      order = fullOrder.filter((id) => active.has(id) && nodes.get(id)?.type !== "group");
    }
  }

  const fanOutByNode = new Map<string, number>();
  for (const id of order) {
    const node = nodes.get(id)!;
    if (node.type !== "generate-image") {
      fanOutByNode.set(id, 1);
      continue;
    }
    const promptEdge = (incoming.get(id) ?? []).find((edge) => edge.targetPort === "prompt");
    const promptSource = promptEdge ? nodes.get(promptEdge.source) : undefined;
    if (promptSource?.type === "prompt-list") {
      fanOutByNode.set(id, Math.max(1, normalizePromptListItems(promptSource.data.items).length));
    } else {
      fanOutByNode.set(id, 1);
    }
  }

  const steps = order.flatMap((id) => toSteps(nodes.get(id)!, incoming.get(id) ?? [], context, fanOutByNode.get(id) ?? 1));
  const stepByNode = new Map<string, PlannedStep>();
  for (const step of steps) {
    if (!stepByNode.has(step.nodeId)) stepByNode.set(step.nodeId, step);
  }

  const resolvePlannedImageSource = (
    sourceId: string,
    knownReferences: OutputRef[],
    pendingFrom: string[],
    visited = new Set<string>(),
  ): void => {
    if (visited.has(sourceId)) return;
    visited.add(sourceId);
    const value = seeded[sourceId] ?? stepByNode.get(sourceId)?.local;
    if (value?.kind === "images") {
      knownReferences.push(...value.images);
      return;
    }
    const sourceNode = nodes.get(sourceId);
    if (sourceNode?.type === "annotation" && !sourceNode.data.annotatedAssetId) {
      for (const edge of incoming.get(sourceId) ?? []) {
        if (edge.targetPort === "source") {
          resolvePlannedImageSource(edge.source, knownReferences, pendingFrom, visited);
        }
      }
      return;
    }
    pendingFrom.push(sourceId);
  };

  const pendingSources = new Map<string, string[]>();
  const requests: PlannedRequest[] = steps
    .filter((step) => step.provider)
    .map((step) => {
      const knownReferences: OutputRef[] = [];
      const pendingFrom: string[] = [];
      for (const input of step.inputs) {
        if (input.port !== "references") continue;
        resolvePlannedImageSource(input.source, knownReferences, pendingFrom);
      }
      pendingSources.set(stepKey(step), pendingFrom);
      const pendingReferenceCount = pendingFrom.reduce(
        (sum, sourceId) => sum + expectedOutputCount(nodes.get(sourceId), fanOutByNode),
        0,
      );
      return {
        nodeId: step.nodeId,
        variant: step.variant,
        provider: step.provider!.provider,
        model: step.provider!.model,
        params: step.provider!.params,
        referenceCount: knownReferences.length + pendingReferenceCount,
        knownReferences,
        pendingReferenceCount,
        pendingReferenceSteps: pendingFrom.length,
      };
    });

  const hasLlmSteps = steps.some((step) => step.llm !== undefined);
  if (requests.length === 0 && !hasLlmSteps) {
    if (skippedUnchangedCount > 0) {
      return {
        ok: false,
        issues: [{ code: "no_requests", message: "All Generate Image nodes are already up to date with their current inputs." }],
      };
    }
    if (scope.kind === "from-node") {
      const scoped = nodes.get(scope.nodeId);
      const message =
        scoped?.type === "output"
          ? "Output nodes only display results. Run from an upstream Prompt or Generate Image node instead."
          : isLocked(scope.nodeId)
            ? "This node is inside a locked group and has no unlocked Generate Image nodes downstream."
            : "No Generate Image node is connected downstream of this node.";
      return { ok: false, issues: [{ code: "no_requests", nodeId: scope.nodeId, message }] };
    }
    return { ok: false, issues: [{ code: "no_requests", message: "Add a Generate Image node to run this workflow." }] };
  }

  const seenReferenceErrorNodes = new Set<string>();
  const referenceIssues = requests.flatMap((request) => {
    if (seenReferenceErrorNodes.has(request.nodeId)) return [];
    const found = referenceIssuesFor(request, pendingSources.get(stepKey(request)) ?? [], nodes, fanOutByNode, context);
    if (found.length > 0) seenReferenceErrorNodes.add(request.nodeId);
    return found;
  });
  if (referenceIssues.length > 0) return { ok: false, issues: referenceIssues };
  if (requests.length > context.maxRequests) {
    return {
      ok: false,
      issues: [
        {
          code: "request_cap",
          message: `This run needs ${requests.length} image requests. Create Images allows at most ${context.maxRequests} per run.`,
        },
      ],
    };
  }
  return { ok: true, plan: { scope, steps, requests, seeded } };
}

function nodeName(node: WorkflowNode | undefined): string {
  return `“${node?.title?.trim() || "Generate Image"}”`;
}

/**
 * Refuses, before consent, a request that could never be sent: references into a model that takes
 * none, more references than the model or Aiden allows in the worst case, or known references past
 * the byte and pixel bounds the port enforces at send time.
 */
function referenceIssuesFor(
  request: PlannedRequest,
  pendingFrom: readonly string[],
  nodes: ReadonlyMap<string, WorkflowNode>,
  fanOutByNode: ReadonlyMap<string, number>,
  context: PlanContext,
): PlanIssue[] {
  if (request.referenceCount === 0) return [];
  const issues: PlanIssue[] = [];
  const nodeId = request.nodeId;
  const capability = context.model?.(request.provider, request.model);
  if (capability && !capability.acceptsReferences) {
    issues.push({
      code: "references_unsupported",
      nodeId,
      message: "This model does not accept reference images. Remove the reference connections or choose another model.",
    });
  } else {
    const own = capability?.maxReferences;
    const limit = own !== undefined && own > 0 ? Math.min(own, IMAGE_WORKFLOW_LIMITS.maxReferences) : IMAGE_WORKFLOW_LIMITS.maxReferences;
    if (request.referenceCount > limit) {
      const allowed = limit < IMAGE_WORKFLOW_LIMITS.maxReferences
        ? `This model accepts at most ${limit} reference ${limit === 1 ? "image" : "images"}.`
        : `Aiden sends at most ${limit} reference images per request.`;
      const upstream = pendingFrom.length > 0
        ? ` ${pendingFrom
            .map((id) => {
              const source = nodes.get(id);
              const count = expectedOutputCount(source, fanOutByNode);
              return `${nodeName(source)} (${count} ${count === 1 ? "image" : "images"})`;
            })
            .join(", ")} will supply ${request.pendingReferenceCount} ${request.pendingReferenceCount === 1 ? "image" : "images"}.`
        : "";
      issues.push({
        code: "too_many_references",
        nodeId,
        message: `This step could receive up to ${request.referenceCount} reference images.${upstream} ${allowed}`,
      });
    }
  }
  const bytes = request.knownReferences.reduce((sum, ref) => sum + (context.assetBytes?.(ref.assetId) ?? 0), 0);
  if (bytes > IMAGE_REQUEST_BOUNDS.maxReferenceBytes) {
    const maxMiB = Math.round(IMAGE_REQUEST_BOUNDS.maxReferenceBytes / (1024 * 1024));
    issues.push({
      code: "reference_bytes",
      nodeId,
      message: `These reference images total ${(bytes / (1024 * 1024)).toFixed(1)} MiB. Aiden sends at most ${maxMiB} MiB of reference images per request.`,
    });
  }
  const pixels = request.knownReferences.reduce((sum, ref) => sum + ref.width * ref.height, 0);
  if (pixels > IMAGE_REQUEST_BOUNDS.maxReferencePixels) {
    const maxMp = Math.round(IMAGE_REQUEST_BOUNDS.maxReferencePixels / 1_000_000);
    issues.push({
      code: "reference_pixels",
      nodeId,
      message: `These reference images total ${(pixels / 1_000_000).toFixed(1)} megapixels. Aiden sends at most ${maxMp} megapixels of reference images per request.`,
    });
  }
  return issues;
}

/** What a consent approved: re-planning at start must reproduce it exactly. */
export function planDigest(plan: RunPlan): string {
  return JSON.stringify({
    scope: plan.scope,
    steps: plan.steps.map((step) => [step.nodeId, step.variant, step.llm ?? null]),
    requests: plan.requests.map((request) => [
      request.nodeId,
      request.variant,
      request.provider,
      request.model,
      request.params,
      request.knownReferences.map((reference) => reference.assetId),
      request.pendingReferenceCount,
    ]),
  });
}

export interface StaleNodeOptions {
  /** Input signature recorded on each node's latest succeeded attempt. */
  inputSignatures?: Readonly<Record<string, string>>;
  /** Latest succeeded output refs per node, used to compute current reference asset IDs. */
  latestOutputs?: Readonly<Record<string, readonly OutputRef[]>>;
}

function staticVariableMapFor(
  nodeId: string,
  nodes: ReadonlyMap<string, WorkflowNode>,
  incoming: ReadonlyMap<string, WorkflowEdge[]>,
): Record<string, string> {
  const sources: PromptVariableSource[] = [];
  for (const edge of incoming.get(nodeId) ?? []) {
    if (edge.targetPort !== "variables") continue;
    const source = nodes.get(edge.source);
    if (!source) continue;
    if (source.type === "prompt") {
      sources.push({ ...(source.title !== undefined ? { title: source.title } : {}), text: source.data.text });
    } else if (source.type === "llm-prompt" && source.data.lastOutput) {
      sources.push({ ...(source.title !== undefined ? { title: source.title } : {}), text: source.data.lastOutput });
    }
  }
  return collectVariableMap(sources);
}

function resolveStaticReferenceIds(
  sourceId: string,
  nodes: ReadonlyMap<string, WorkflowNode>,
  incoming: ReadonlyMap<string, WorkflowEdge[]>,
  latestOutputs: Readonly<Record<string, readonly OutputRef[]>>,
  out: string[],
  visited = new Set<string>(),
): void {
  if (visited.has(sourceId)) return;
  visited.add(sourceId);
  const source = nodes.get(sourceId);
  if (!source) return;
  if (source.type === "image-input") {
    out.push(source.data.assetId ?? "");
  } else if (source.type === "annotation") {
    if (source.data.annotatedAssetId) {
      out.push(source.data.annotatedAssetId);
    } else {
      for (const edge of incoming.get(source.id) ?? []) {
        if (edge.targetPort === "source") {
          resolveStaticReferenceIds(edge.source, nodes, incoming, latestOutputs, out, visited);
        }
      }
    }
  } else if (source.type === "generate-image") {
    for (const ref of latestOutputs[source.id] ?? []) out.push(ref.assetId);
  }
}

function computeStaticGenerationSignature(
  node: Extract<WorkflowNode, { type: "generate-image" }>,
  nodes: ReadonlyMap<string, WorkflowNode>,
  incoming: ReadonlyMap<string, WorkflowEdge[]>,
  latestOutputs: Readonly<Record<string, readonly OutputRef[]>>,
): string {
  const edges = incoming.get(node.id) ?? [];
  const promptEdge = edges.find((edge) => edge.targetPort === "prompt");
  const promptNode = promptEdge ? nodes.get(promptEdge.source) : undefined;
  let prompt = "";
  let promptList: readonly string[] | undefined;
  if (promptNode?.type === "prompt") {
    const varMap = staticVariableMapFor(promptNode.id, nodes, incoming);
    prompt = Object.keys(varMap).length > 0 ? interpolatePromptVariables(promptNode.data.text, varMap).text : promptNode.data.text;
  } else if (promptNode?.type === "prompt-list") {
    const varMap = staticVariableMapFor(promptNode.id, nodes, incoming);
    promptList = resolvePromptList(promptNode.data.items, varMap).prompts;
  } else if (promptNode?.type === "llm-prompt") {
    prompt = promptNode.data.lastOutput ?? "";
  }
  const referenceAssetIds: string[] = [];
  for (const edge of edges) {
    if (edge.targetPort !== "references") continue;
    resolveStaticReferenceIds(edge.source, nodes, incoming, latestOutputs, referenceAssetIds);
  }
  return computeGenerationInputSignature({
    prompt,
    ...(promptList !== undefined ? { promptList } : {}),
    referenceAssetIds,
    ...(node.data.model ? { model: node.data.model } : {}),
    params: extractGenerationParams(node.data),
  });
}

/**
 * Nodes whose output predates a newer result upstream of them, or whose current inputs
 * (prompt text, all Prompt List items, reference assets, model, or generation params) differ from
 * the signature recorded when their latest output ran. A node with no output has not run, so it is not stale.
 */
export function staleNodeIds(
  doc: WorkflowDocV1,
  sequence: Readonly<Record<string, number>>,
  options?: StaleNodeOptions,
): string[] {
  const nodes = new Map(doc.nodes.map((node) => [node.id, node]));
  const generating = new Set(doc.nodes.filter((node) => node.type === "generate-image").map((node) => node.id));
  const incoming = group(doc.edges, "target");
  const newestUpstream = new Map<string, number>();
  const staleSet = new Set<string>();
  const stale: string[] = [];
  const signatures = options?.inputSignatures;
  const latestOutputs = options?.latestOutputs ?? {};

  for (const id of topologicalWorkflowOrder(doc).order) {
    const edges = incoming.get(id) ?? [];
    let newest = 0;
    let upstreamStale = false;
    for (const edge of edges) {
      const own = generating.has(edge.source) ? (sequence[edge.source] ?? 0) : 0;
      newest = Math.max(newest, own, newestUpstream.get(edge.source) ?? 0);
      if (staleSet.has(edge.source)) upstreamStale = true;
    }
    newestUpstream.set(id, newest);
    const produced = sequence[id];
    if (produced === undefined) continue;
    let isStale = newest > produced || upstreamStale;
    const node = nodes.get(id);
    if (!isStale && node?.type === "generate-image" && signatures && Object.prototype.hasOwnProperty.call(signatures, id)) {
      const currentSignature = computeStaticGenerationSignature(node, nodes, incoming, latestOutputs);
      if (currentSignature !== signatures[id]) isStale = true;
    }
    if (isStale) {
      staleSet.add(id);
      stale.push(id);
    }
  }
  return stale;
}

export interface StepInputs {
  prompt: string;
  /** Full resolved Prompt List when fed by a `prompt-list` node, for whole-list inputSignature hashing. */
  promptList?: readonly string[];
  references: OutputRef[];
}

export type StepOutcome = { ok: true; value: NodeValue } | { ok: false; state: "failed" | "cancelled" };

export interface StepTransition {
  nodeId: string;
  variant: number;
  state: "succeeded" | "failed" | "skipped" | "cancelled";
  value?: NodeValue;
  /** True when executeProvider or executeLlm ran the step and already recorded its ledger row. */
  executed: boolean;
  /** Set when the step failed because the executor itself threw, not because the provider failed. */
  errorCode?: string;
}

export const MAX_RUN_CONCURRENCY = 4;
export const DEFAULT_RUN_CONCURRENCY = 2;

/** Whatever the caller asks for, a run dispatches between one and four provider requests at once. */
export function clampRunConcurrency(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_RUN_CONCURRENCY;
  return Math.min(MAX_RUN_CONCURRENCY, Math.max(1, Math.trunc(value)));
}

export interface RunPlanHooks {
  /** Clamped to 1 through 4 by runPlan. */
  concurrency: number;
  signal: AbortSignal;
  executeProvider(step: PlannedStep, inputs: StepInputs, signal: AbortSignal): Promise<StepOutcome>;
  /** Executes an `llm-prompt` node; optional for tests that have no LLM Prompt nodes. */
  executeLlm?(step: PlannedStep, inputs: StepInputs, signal: AbortSignal): Promise<StepOutcome>;
  onSettled(transitions: StepTransition[]): void;
}

function sourceValuesForNode(
  sourceNodeId: string,
  seeded: Readonly<Record<string, NodeValue>>,
  variantKeysByNode: ReadonlyMap<string, readonly string[]>,
  values: ReadonlyMap<string, NodeValue>,
): NodeValue[] {
  const variantKeys = variantKeysByNode.get(sourceNodeId);
  if (variantKeys && variantKeys.length > 0) {
    const out: NodeValue[] = [];
    for (const key of variantKeys) {
      const value = values.get(key);
      if (value) out.push(value);
    }
    return out;
  }
  const seed = seeded[sourceNodeId];
  return seed ? [seed] : [];
}

function sourcesOf(
  step: PlannedStep,
  port: string,
  seeded: Readonly<Record<string, NodeValue>>,
  variantKeysByNode: ReadonlyMap<string, readonly string[]>,
  values: ReadonlyMap<string, NodeValue>,
): NodeValue[] {
  return step.inputs
    .filter((input) => input.port === port)
    .flatMap((input) => sourceValuesForNode(input.source, seeded, variantKeysByNode, values));
}

function imagesOf(values: readonly NodeValue[]): OutputRef[] {
  return values.flatMap((value) => (value.kind === "images" ? value.images : []));
}

function variableSourcesOf(
  step: PlannedStep,
  seeded: Readonly<Record<string, NodeValue>>,
  variantKeysByNode: ReadonlyMap<string, readonly string[]>,
  values: ReadonlyMap<string, NodeValue>,
  titleByNode: ReadonlyMap<string, string>,
): PromptVariableSource[] {
  const sources: PromptVariableSource[] = [];
  for (const input of step.inputs) {
    if (input.port !== "variables") continue;
    const found = sourceValuesForNode(input.source, seeded, variantKeysByNode, values);
    for (const value of found) {
      if (value.kind !== "text") continue;
      const title = titleByNode.get(input.source);
      sources.push({ ...(title !== undefined ? { title } : {}), text: value.text });
    }
  }
  return sources;
}

export async function runPlan(plan: RunPlan, hooks: RunPlanHooks): Promise<Map<string, StepTransition["state"]>> {
  const steps = new Map(plan.steps.map((step) => [stepKey(step), step]));
  const variantKeysByNode = new Map<string, string[]>();
  const titleByNode = new Map<string, string>();
  for (const step of plan.steps) {
    const key = stepKey(step);
    const list = variantKeysByNode.get(step.nodeId) ?? [];
    list.push(key);
    variantKeysByNode.set(step.nodeId, list);
    if (step.title !== undefined) titleByNode.set(step.nodeId, step.title);
  }

  const values = new Map<string, NodeValue>();
  // Waiting tracks unsettled upstream source *nodes* (a node completes when all its variants finish).
  const waitingNodes = new Map<string, Set<string>>();
  const nodeDependents = new Map<string, Set<string>>();
  for (const step of plan.steps) {
    const key = stepKey(step);
    const upstreamNodeIds = new Set(
      step.inputs
        .map((input) => input.source)
        .filter((source) => variantKeysByNode.has(source)),
    );
    waitingNodes.set(key, upstreamNodeIds);
    for (const sourceNodeId of upstreamNodeIds) {
      const deps = nodeDependents.get(sourceNodeId) ?? new Set<string>();
      deps.add(key);
      nodeDependents.set(sourceNodeId, deps);
    }
  }

  const settled = new Map<string, StepTransition["state"]>();
  const localReady: string[] = [];
  const asyncReady: string[] = [];
  const running = new Map<string, Promise<void>>();
  let batch: StepTransition[] = [];

  const isAsync = (step: PlannedStep) => step.provider !== undefined || step.llm !== undefined;
  const enqueue = (key: string) => (isAsync(steps.get(key)!) ? asyncReady : localReady).push(key);
  const concurrency = clampRunConcurrency(hooks.concurrency);

  const settle = (key: string, state: StepTransition["state"], executed: boolean, value?: NodeValue, errorCode?: string) => {
    if (settled.has(key)) return;
    const step = steps.get(key)!;
    settled.set(key, state);
    batch.push({
      nodeId: step.nodeId,
      variant: step.variant,
      state,
      executed,
      ...(value ? { value } : {}),
      ...(errorCode ? { errorCode } : {}),
    });
    if (state === "succeeded" && value) {
      values.set(key, value);
    }

    const siblingKeys = variantKeysByNode.get(step.nodeId) ?? [key];
    const allSiblingsSettled = siblingKeys.every((sibling) => settled.has(sibling));
    if (!allSiblingsSettled) return;

    const anySucceeded = siblingKeys.some((sibling) => settled.get(sibling) === "succeeded");
    const allCancelled = siblingKeys.every((sibling) => settled.get(sibling) === "cancelled");
    for (const dependentKey of nodeDependents.get(step.nodeId) ?? []) {
      if (settled.has(dependentKey)) continue;
      if (anySucceeded) {
        const remaining = waitingNodes.get(dependentKey)!;
        remaining.delete(step.nodeId);
        if (remaining.size === 0) enqueue(dependentKey);
      } else {
        settle(dependentKey, allCancelled ? "cancelled" : "skipped", false);
      }
    }
  };

  const flush = () => {
    if (batch.length === 0) return;
    const transitions = batch;
    batch = [];
    hooks.onSettled(transitions);
  };

  const resolveLocalValue = (step: PlannedStep): NodeValue => {
    switch (step.type) {
      case "prompt": {
        const raw = step.local?.kind === "text" ? step.local.text : "";
        const varSources = variableSourcesOf(step, plan.seeded, variantKeysByNode, values, titleByNode);
        if (varSources.length === 0) return { kind: "text", text: raw };
        const varMap = collectVariableMap(varSources);
        return { kind: "text", text: interpolatePromptVariables(raw, varMap).text };
      }
      case "prompt-list": {
        const rawItems = step.local?.kind === "text-list" ? step.local.items : [];
        const varSources = variableSourcesOf(step, plan.seeded, variantKeysByNode, values, titleByNode);
        if (varSources.length === 0) return { kind: "text-list", items: rawItems };
        const varMap = collectVariableMap(varSources);
        return { kind: "text-list", items: resolvePromptList(rawItems, varMap).prompts };
      }
      case "image-input":
        return step.local ?? { kind: "images", images: [] };
      case "annotation":
        if (step.local) return step.local;
        return {
          kind: "images",
          images: imagesOf(sourcesOf(step, "source", plan.seeded, variantKeysByNode, values)),
        };
      case "image-compare": {
        const imagesA = imagesOf(sourcesOf(step, "imageA", plan.seeded, variantKeysByNode, values));
        const imagesB = imagesOf(sourcesOf(step, "imageB", plan.seeded, variantKeysByNode, values));
        return { kind: "images", images: [...imagesA.slice(0, 1), ...imagesB.slice(0, 1)] };
      }
      case "output":
      default:
        return step.local ?? {
          kind: "images",
          images: imagesOf(sourcesOf(step, "images", plan.seeded, variantKeysByNode, values)),
        };
    }
  };

  for (const step of plan.steps) {
    const key = stepKey(step);
    if (waitingNodes.get(key)!.size === 0) enqueue(key);
  }

  while (true) {
    if (hooks.signal.aborted) {
      for (const step of plan.steps) {
        const key = stepKey(step);
        if (!settled.has(key) && !running.has(key)) settle(key, "cancelled", false);
      }
      localReady.length = 0;
      asyncReady.length = 0;
    }
    while (localReady.length > 0) {
      const key = localReady.shift()!;
      if (settled.has(key)) continue;
      const step = steps.get(key)!;
      settle(key, "succeeded", false, resolveLocalValue(step));
    }
    while (asyncReady.length > 0 && running.size < concurrency) {
      const key = asyncReady.shift()!;
      if (settled.has(key)) continue;
      const step = steps.get(key)!;
      const promptSources = sourcesOf(step, "prompt", plan.seeded, variantKeysByNode, values);
      let promptText = "";
      let promptList: readonly string[] | undefined;
      for (const value of promptSources) {
        if (value.kind === "text-list") {
          promptText = value.items[step.promptListIndex ?? step.variant] ?? "";
          promptList = value.items;
          break;
        }
        if (value.kind === "text") {
          promptText = value.text;
          break;
        }
      }
      const inputs: StepInputs = {
        prompt: promptText,
        ...(promptList !== undefined ? { promptList } : {}),
        references: imagesOf(sourcesOf(step, "references", plan.seeded, variantKeysByNode, values)),
      };
      const executor = step.llm
        ? hooks.executeLlm
          ? () => hooks.executeLlm!(step, inputs, hooks.signal)
          : () => Promise.resolve<StepOutcome>({ ok: false, state: "failed" })
        : () => hooks.executeProvider(step, inputs, hooks.signal);
      const task = executor().then(
        (outcome) => {
          running.delete(key);
          if (outcome.ok) settle(key, "succeeded", true, outcome.value);
          else settle(key, outcome.state, true);
        },
        () => {
          // An executor fault is recorded through onSettled because executeProvider did not record it.
          running.delete(key);
          settle(key, "failed", false, undefined, "executor-fault");
        },
      );
      running.set(key, task);
    }
    flush();
    if (running.size === 0) break;
    await Promise.race(running.values());
  }
  for (const step of plan.steps) {
    const key = stepKey(step);
    if (!settled.has(key)) settle(key, "cancelled", false);
  }
  flush();
  return settled;
}

export function summarizeRunState(
  plan: RunPlan,
  states: ReadonlyMap<string, StepTransition["state"]>,
  aborted: boolean,
): Exclude<RunState, "running" | "interrupted"> {
  if (aborted) return "cancelled";
  if (plan.steps.every((step) => states.get(stepKey(step)) === "succeeded")) return "succeeded";
  const generated = plan.steps.some((step) => (step.provider || step.llm) && states.get(stepKey(step)) === "succeeded");
  return generated ? "partial" : "failed";
}
