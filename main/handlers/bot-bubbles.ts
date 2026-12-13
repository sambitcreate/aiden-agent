// Bot bubbles IPC. Who may call what:
// - state, close, open, move, bringBack, forgetRecent: the main window or a bubble overlay;
// - bubble: the main window only (a Bot is bubbled from its chat there);
// - setInteractive, setDragging, overlayInfo, transitionShown: a current bubble overlay only.
// Every Bot id goes through `parseBotId`; any other shape is refused.

import {
  BOT_BUBBLE_CHANNELS,
  parseBotBubblePlacement,
  parseBotBubbleRect,
  type BotBubbleOverlayInfo,
  type BotBubblePlacement,
  type BotBubbleRect,
  type BotBubbleSide,
  type BotBubbleState,
} from "../../renderer/shared/bot-bubbles.js";
import type { BotBubbleService } from "../services/bot-bubbles/bot-bubbles-service.js";
import { rejectExtraArgs, singleArg } from "../trusted-ipc-core.js";
import type { BotBubbleEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

/** What the handlers need from the overlay windows and the main window. */
export interface BotBubbleWindowPort<Event> {
  /** A PNG data URL of `rect` (the sender's CSS pixels), or null when it can't be captured. */
  capture(event: Event, rect: BotBubbleRect): Promise<string | null>;
  /**
   * Before a bubble from the main window: lay the captured chat over the chat
   * area on that display's overlay and wait (briefly) until it is on screen, so
   * the window swaps its chat for the card underneath. The overlay then plays
   * the shrink by itself when the head arrives. False when no overlay could
   * take it (none on that display yet); `playShrink` is used after the bubble then.
   */
  coverChat(event: Event, botId: string, rect: BotBubbleRect, image: string): Promise<boolean>;
  /** An overlay says the still picture of the shrink that named `cover` is on screen. */
  transitionShown(event: Event, cover: number): void;
  /** After a bubble from the main window that nothing covered: play the shrink into the new head. */
  playShrink(event: Event, botId: string, rect: BotBubbleRect, image: string | null): void;
  /**
   * Open in Aiden: plays the grow (overlay host), runs `close`, then shows the
   * main window and sends it `bots:bubbles:showChat`.
   */
  bringBack(botId: string, close: () => Promise<BotBubbleState>): Promise<BotBubbleState>;
  /** The display a new head should go on: the one under the sender's window. */
  displayIdFor(event: Event): number | null;
  setInteractive(event: Event, interactive: boolean): void;
  setDragging(event: Event, dragging: boolean): void;
  overlayInfo(event: Event): BotBubbleOverlayInfo;
}

export interface BotBubbleHandlerPorts<Event> {
  service: Pick<BotBubbleService, "state" | "bubble" | "close" | "open" | "move" | "forgetRecent">;
  windows: BotBubbleWindowPort<Event>;
  parseBotId(value: unknown): string;
}

export interface BotBubbleHandlerDependencies<Event> extends BotBubbleHandlerPorts<Event> {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  isMainWindow(event: Event): boolean;
  isBubbleOverlayEvent(event: Event): boolean;
}

const INVALID = "Invalid Bot bubble request.";

function fields(raw: unknown, allowed: readonly string[]): Record<string, unknown> {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) throw new Error(INVALID);
  const value = raw as Record<string, unknown>;
  if (Object.keys(value).some((key) => !allowed.includes(key))) throw new Error(INVALID);
  return value;
}

function optionalRect(value: unknown): BotBubbleRect | undefined {
  if (value === undefined) return undefined;
  const rect = parseBotBubbleRect(value);
  if (!rect) throw new Error(INVALID);
  return rect;
}

function optionalSide(value: unknown): BotBubbleSide | undefined {
  if (value === undefined) return undefined;
  if (value !== "left" && value !== "right") throw new Error(INVALID);
  return value;
}

function placement(value: unknown): BotBubblePlacement {
  const parsed = parseBotBubblePlacement(value);
  if (!parsed) throw new Error(INVALID);
  return parsed;
}

function flag(raw: unknown, key: string): boolean {
  const value = fields(raw, [key])[key];
  if (typeof value !== "boolean") throw new Error(INVALID);
  return value;
}

export function createBotBubbleHandlers<Event>(
  ports: BotBubbleHandlerPorts<Event>,
): GroupHandlers<BotBubbleEndpoints, Event> {
  const { service, windows } = ports;
  const botIdOf = (raw: unknown, extra: readonly string[] = []) => {
    const value = fields(raw, ["botId", ...extra]);
    return { value, botId: ports.parseBotId(value.botId) };
  };

  return {
    [BOT_BUBBLE_CHANNELS.state]: {
      decode: rejectExtraArgs(INVALID),
      handle: () => service.state(),
    },
    [BOT_BUBBLE_CHANNELS.bubble]: {
      decode: singleArg((raw) => {
        const { value, botId } = botIdOf(raw, ["sourceRect", "side"]);
        const sourceRect = optionalRect(value.sourceRect);
        const side = optionalSide(value.side);
        return {
          botId,
          ...(sourceRect !== undefined ? { sourceRect } : {}),
          ...(side !== undefined ? { side } : {}),
        };
      }),
      handle: async (event, { botId, sourceRect, side }) => {
        // Capture before the bubble exists: the chat swaps to its "in a bubble" card on the change.
        const before = await service.state();
        const image =
          sourceRect && before.host === "overlay"
            ? await windows.capture(event, sourceRect).catch(() => null)
            : null;
        // Then the picture goes over the chat first, so the swap to the card is never seen.
        const covered =
          sourceRect && image
            ? await windows.coverChat(event, botId, sourceRect, image).catch(() => false)
            : false;
        const state = await service.bubble(botId, {
          ...(side ? { side } : {}),
          displayId: windows.displayIdFor(event),
        });
        if (sourceRect && state.host === "overlay" && !covered)
          windows.playShrink(event, botId, sourceRect, image);
        return state;
      },
    },
    [BOT_BUBBLE_CHANNELS.close]: {
      decode: singleArg((raw) => ({ botId: botIdOf(raw).botId })),
      handle: (_event, { botId }) => service.close(botId),
    },
    [BOT_BUBBLE_CHANNELS.open]: {
      decode: singleArg((raw) => {
        const value = fields(raw, ["botId", "ifOpen"]);
        const botId = value.botId === null ? null : ports.parseBotId(value.botId);
        return {
          botId,
          ...(value.ifOpen === undefined ? {} : { ifOpen: ports.parseBotId(value.ifOpen) }),
        };
      }),
      handle: (_event, { botId, ifOpen }) =>
        ifOpen === undefined ? service.open(botId) : service.open(botId, { ifOpen }),
    },
    [BOT_BUBBLE_CHANNELS.move]: {
      decode: singleArg((raw) => {
        const { value, botId } = botIdOf(raw, ["placement"]);
        return { botId, placement: placement(value.placement) };
      }),
      handle: (_event, { botId, placement: nextPlacement }) => service.move(botId, nextPlacement),
    },
    [BOT_BUBBLE_CHANNELS.bringBack]: {
      decode: singleArg((raw) => {
        const { value, botId } = botIdOf(raw, ["sourceRect"]);
        const sourceRect = optionalRect(value.sourceRect);
        return { botId, ...(sourceRect !== undefined ? { sourceRect } : {}) };
      }),
      handle: (_event, { botId }) => windows.bringBack(botId, () => service.close(botId)),
    },
    [BOT_BUBBLE_CHANNELS.forgetRecent]: {
      decode: singleArg((raw) => ({ botId: botIdOf(raw).botId })),
      handle: (_event, { botId }) => service.forgetRecent(botId),
    },
    [BOT_BUBBLE_CHANNELS.setInteractive]: {
      decode: singleArg((raw) => flag(raw, "interactive")),
      handle: (event, interactive) => {
        windows.setInteractive(event, interactive);
      },
    },
    [BOT_BUBBLE_CHANNELS.setDragging]: {
      decode: singleArg((raw) => flag(raw, "dragging")),
      handle: (event, dragging) => {
        windows.setDragging(event, dragging);
      },
    },
    [BOT_BUBBLE_CHANNELS.transitionShown]: {
      decode: singleArg((raw) => {
        const cover = fields(raw, ["cover"]).cover;
        if (typeof cover !== "number" || !Number.isSafeInteger(cover)) throw new Error(INVALID);
        return cover;
      }),
      handle: (event, cover) => {
        windows.transitionShown(event, cover);
      },
    },
    [BOT_BUBBLE_CHANNELS.overlayInfo]: {
      decode: rejectExtraArgs(INVALID),
      handle: (event) => windows.overlayInfo(event),
    },
  };
}

export function registerBotBubbleHandlers<Event>(deps: BotBubbleHandlerDependencies<Event>): void {
  const handlers = createBotBubbleHandlers(deps);
  const untrusted = () => new Error("Untrusted Bot bubble sender.");
  const fromAidenWindow = (event: Event) => {
    if (!deps.isMainWindow(event) && !deps.isBubbleOverlayEvent(event)) throw untrusted();
  };
  const fromMainWindow = (event: Event) => {
    if (!deps.isMainWindow(event)) throw untrusted();
  };
  const fromOverlay = (event: Event) => {
    if (!deps.isBubbleOverlayEvent(event)) throw untrusted();
  };
  const guardByChannel: Record<keyof BotBubbleEndpoints, (event: Event) => void> = {
    [BOT_BUBBLE_CHANNELS.state]: fromAidenWindow,
    [BOT_BUBBLE_CHANNELS.bubble]: fromMainWindow,
    [BOT_BUBBLE_CHANNELS.close]: fromAidenWindow,
    [BOT_BUBBLE_CHANNELS.open]: fromAidenWindow,
    [BOT_BUBBLE_CHANNELS.move]: fromAidenWindow,
    [BOT_BUBBLE_CHANNELS.bringBack]: fromAidenWindow,
    [BOT_BUBBLE_CHANNELS.forgetRecent]: fromAidenWindow,
    [BOT_BUBBLE_CHANNELS.setInteractive]: fromOverlay,
    [BOT_BUBBLE_CHANNELS.setDragging]: fromOverlay,
    [BOT_BUBBLE_CHANNELS.transitionShown]: fromOverlay,
    [BOT_BUBBLE_CHANNELS.overlayInfo]: fromOverlay,
  };

  for (const channel of Object.keys(handlers) as Array<keyof BotBubbleEndpoints>) {
    const spec = handlers[channel];
    const checkSender = guardByChannel[channel];
    deps.handle(channel, (event, ...rawArgs) => {
      checkSender(event);
      const decodedArgs = spec.decode ? spec.decode(...rawArgs) : [];
      return (spec.handle as (event: Event, ...args: unknown[]) => unknown)(event, ...decodedArgs);
    });
  }
}
