/**
 * Run subagent MCP inspections concurrently, aborting siblings on the first
 * failure and selecting the reported failure deterministically in input order
 * (the serial-order contract), even when a later item settles first.
 */
export async function runSubagentMcpConcurrentWave<T, R>(input: {
  items: readonly T[];
  signal?: AbortSignal;
  concurrency?: number;
  cancelledMessage: string;
  run(item: T, signal: AbortSignal): Promise<R>;
}): Promise<R[]> {
  const abortReason = (): Error =>
    input.signal?.reason instanceof Error ? input.signal.reason : new Error(input.cancelledMessage);
  if (input.signal?.aborted) throw abortReason();
  if (input.items.length === 0) return [];
  const controller = new AbortController();
  const relay = () => controller.abort(abortReason());
  input.signal?.addEventListener("abort", relay, { once: true });
  const concurrency = Math.max(
    1,
    Math.min(input.concurrency ?? input.items.length, input.items.length),
  );
  const results = new Array<PromiseSettledResult<R> | undefined>(input.items.length);
  let cursor = 0;
  let hasError = false;
  const worker = async () => {
    while (!controller.signal.aborted) {
      const index = cursor;
      cursor += 1;
      if (index >= input.items.length) return;
      try {
        const value = await input.run(input.items[index]!, controller.signal);
        results[index] = { status: "fulfilled", value };
      } catch (error) {
        results[index] = { status: "rejected", reason: error };
        if (!hasError) {
          hasError = true;
          controller.abort(error);
        }
        return;
      }
    }
  };
  try {
    await Promise.all(Array.from({ length: concurrency }, () => worker()));
  } finally {
    input.signal?.removeEventListener("abort", relay);
  }
  if (input.signal?.aborted) throw abortReason();
  const waveReason = controller.signal.aborted ? controller.signal.reason : undefined;
  let abortFallback: PromiseRejectedResult | undefined;
  for (const outcome of results) {
    if (!outcome || outcome.status === "fulfilled") continue;
    if (waveReason !== undefined && outcome.reason === waveReason) {
      abortFallback ??= outcome;
      continue;
    }
    throw outcome.reason;
  }
  if (abortFallback) throw abortFallback.reason;
  if (waveReason !== undefined) throw waveReason;
  return results.map((outcome) => {
    if (!outcome || outcome.status !== "fulfilled") {
      throw new Error("Subagent MCP operation did not settle.");
    }
    return outcome.value;
  });
}
