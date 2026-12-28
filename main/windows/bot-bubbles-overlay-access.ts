// A bubble overlay may act only on the Bots whose heads it draws. Main's
// centralized trusted IPC registrar (`main/trusted-ipc-core.ts`) consults these
// tables so every overlay request must come from its trusted main document and
// either name one of that overlay's heads or appear in the explicit unscoped
// overlay allowlist; anything unmapped fails closed. Electron-free so the rule
// is checked by register-and-invoke.

export interface BotBubbleOverlayAccess<Event> {
  /** Whether the request came from a bubble overlay window (any frame: fail closed). */
  isOverlayEvent(event: Event): boolean;
  /** Whether it came from that overlay's own main document (the bubble page, not a subframe or another page). */
  isTrustedOverlayEvent(event: Event): boolean;
  /** Bots whose heads the sending overlay draws (its display's heads). */
  bubbledBotIds(event: Event): ReadonlySet<string>;
  /** The Bot a waiting approval belongs to, or null when nothing waits under that id. */
  approvalBotId(waitId: string): string | null;
}

type BotIdOf = (args: readonly unknown[], access: BotBubbleOverlayAccess<never>) => unknown;

const firstArgument = (args: readonly unknown[]): unknown => args[0];
const botIdField = (args: readonly unknown[]): unknown =>
  typeof args[0] === "object" && args[0] !== null
    ? (args[0] as { botId?: unknown }).botId
    : undefined;

/** The request intentionally names no Bot (tucking the mini chat away via `botId: null`). */
const OPEN_NONE = Symbol("no Bot");

/**
 * Explicit allowlist of overlay-reachable channels that name no Bot or stay
 * unscoped after a head closes (overlay window controls, bubble state, and
 * unsubscribing a live feed after its head left the list). Every other overlay
 * channel must either be `bots:list` or appear in `BOT_BUBBLE_OVERLAY_BOT_ARGUMENT`.
 */
export const BOT_BUBBLE_OVERLAY_UNSCOPED_CHANNELS: ReadonlySet<string> = new Set([
  "bots:bubbles:state",
  "bots:bubbles:setInteractive",
  "bots:bubbles:setDragging",
  "bots:bubbles:overlayInfo",
  "bots:bubbles:transitionShown",
  "bots:live:unsubscribe",
  "chat:loadTranscriptImage",
  "app:getInfo",
  "settings:get",
  "settings:getAppearance",
]);

/** Overlay-reachable channels that require head scoping, and where each names its Bot. */
export const BOT_BUBBLE_OVERLAY_BOT_ARGUMENT: Readonly<Record<string, BotIdOf>> = {
  "bots:get": firstArgument,
  "bots:getCanonicalPhoto": firstArgument,
  "bots:sessionState": firstArgument,
  "bots:pendingApprovals": firstArgument,
  "bots:stop": firstArgument,
  "bots:live:subscribe": firstArgument,
  "bots:live:summary": firstArgument,
  "bots:send": botIdField,
  "bots:resume": botIdField,
  "bots:dismiss": botIdField,
  "bots:withdraw": botIdField,
  "bots:answerQuestion": botIdField,
  "bots:approve": (args, access) => {
    const waitId =
      typeof args[0] === "object" && args[0] !== null
        ? (args[0] as { waitId?: unknown }).waitId
        : undefined;
    if (typeof waitId !== "string") return undefined;
    // Fail closed when `approvalBotId` returns null (unconfigured/unloaded resolver
    // or unknown waitId) so an overlay can never bypass approval scoping.
    return access.approvalBotId(waitId);
  },
  "bots:bubbles:close": botIdField,
  "bots:bubbles:move": botIdField,
  "bots:bubbles:bringBack": botIdField,
  "bots:bubbles:open": (args) => {
    const botId = botIdField(args);
    // Tucking the chat away names no Bot.
    return botId === null ? OPEN_NONE : botId;
  },
};

function assertTrustedOverlay<Event>(access: BotBubbleOverlayAccess<Event>, event: Event): void {
  if (!access.isTrustedOverlayEvent(event)) throw new Error("Invalid Bot bubble sender.");
}

export function assertBotBubbleOverlayBotAccess<Event>(
  access: BotBubbleOverlayAccess<Event>,
  event: Event,
  channel: string,
  args: readonly unknown[],
): void {
  if (!access.isOverlayEvent(event)) return;
  assertTrustedOverlay(access, event);
  if (!Object.prototype.hasOwnProperty.call(BOT_BUBBLE_OVERLAY_BOT_ARGUMENT, channel)) {
    throw new Error("A bubble can't do that.");
  }
  const botId = BOT_BUBBLE_OVERLAY_BOT_ARGUMENT[channel]!(
    args,
    access as BotBubbleOverlayAccess<never>,
  );
  if (botId === OPEN_NONE) return;
  if (typeof botId !== "string" || !access.bubbledBotIds(event).has(botId)) {
    throw new Error("A bubble can act only on its own Bots.");
  }
}
