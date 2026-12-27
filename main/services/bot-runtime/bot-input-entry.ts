/** Pi places this kind on the input itself only when the host admits a routine. */
export const BOT_ROUTINE_INPUT_KIND = "aiden.routine-input";
export const BOT_PERSON_INPUT_KIND = "aiden.person-input";
export const BOT_PEER_INPUT_KIND = "aiden.peer-input";

export const BOT_MESSAGE_INPUT_KIND = "aiden.bot-message-input";

export interface BotMessageInputMetadata {
  kind: "request" | "reply";
  deliveryId: string;
  botId: string;
  botName: string;
  text: string;
  deadline: number;
}

export function isBotInputEntryKind(kind: string): boolean {
  return (
    kind === "pi.user" ||
    kind === BOT_PERSON_INPUT_KIND ||
    kind === BOT_ROUTINE_INPUT_KIND ||
    kind === BOT_PEER_INPUT_KIND ||
    kind === BOT_MESSAGE_INPUT_KIND
  );
}

export interface BotRoutineInputOrigin {
  version: 1;
  botId: string;
  routineId: string;
  runId: string;
  kind: "scheduled" | "manual" | "event" | "retry" | "catch_up";
  /** True when the routine's prompt was written or rewritten directly by the Bot without person review. */
  modelAuthoredPrompt?: true;
}
const issuedRoutineOrigins = new WeakSet<object>();
/** Strict stored facts; callers must additionally verify actual host routine ownership. */
export function parseBotRoutineInputOrigin(value: unknown): BotRoutineInputOrigin | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const keys = Object.keys(raw);
  if (
    (keys.length !== 5 && keys.length !== 6) ||
    keys.some(
      (key) =>
        !["version", "botId", "routineId", "runId", "kind", "modelAuthoredPrompt"].includes(key),
    ) ||
    raw.version !== 1 ||
    !["scheduled", "manual", "event", "retry", "catch_up"].includes(String(raw.kind)) ||
    ("modelAuthoredPrompt" in raw && raw.modelAuthoredPrompt !== true)
  )
    return undefined;
  if (
    [raw.botId, raw.routineId, raw.runId].some(
      (item) =>
        typeof item !== "string" ||
        item.length < 1 ||
        item.length > 160 ||
        !/^[A-Za-z0-9._:-]+$/u.test(item),
    )
  )
    return undefined;
  return {
    version: 1,
    botId: raw.botId as string,
    routineId: raw.routineId as string,
    runId: raw.runId as string,
    kind: raw.kind as BotRoutineInputOrigin["kind"],
    ...(raw.modelAuthoredPrompt === true ? { modelAuthoredPrompt: true as const } : {}),
  };
}
/** Called only by the host routine adapter after accepted-task ownership checks. */
export function issueBotRoutineInputOrigin(value: BotRoutineInputOrigin): BotRoutineInputOrigin {
  const origin = parseBotRoutineInputOrigin(value);
  if (!origin) throw new Error("Invalid host routine input origin.");
  issuedRoutineOrigins.add(origin);
  return Object.freeze(origin);
}
export function isIssuedBotRoutineInputOrigin(value: unknown): value is BotRoutineInputOrigin {
  return value !== null && typeof value === "object" && issuedRoutineOrigins.has(value);
}
