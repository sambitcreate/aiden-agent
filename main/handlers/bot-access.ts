// Bot identity, access, and one-time notice IPC.
//
// Every audience id is chosen here in main: the desktop document always acts
// as the fixed desktop audience, and a paired Telegram owner is derived from
// the main-owned profile settings. Renderer input never names an audience.

import {
  BOT_FULL_ACCESS_NOTICE_VERSION,
  parseBotNoticeAcknowledgement,
} from "../../renderer/shared/bot-capabilities.js";
import { BOT_TEMPLATE_STALE_MESSAGE, getBotPreset } from "../../renderer/shared/bot-presets.js";
import type { BotApplicationService } from "../services/bot-application-service.js";
import type { BotStarter } from "../services/bot-runtime/bot-starter.js";
import { normalizeTelegramProfileName, telegramBotNoticeAudienceId } from "../services/telegram/telegram-profile-config.js";
import { botAccessUpdateRendererError, botCreateRendererError } from "./bot-renderer-errors.js";
import {
  parseBotAccessUpdateInput,
  parseBotCreateFromPreset,
  parseBotCreateWithAccess,
  parseBotId,
  parseBotModelThinkingLevelsInput,
} from "./bot-params.js";

export interface BotAccessTelegramProfile {
  name: string;
  settings: { allowedUserId?: number };
}

export interface BotAccessHandlerDependencies<Event> {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  service: Pick<
    BotApplicationService,
    | "noticeStatus"
    | "acknowledgeNotice"
    | "createBot"
    | "capabilityCatalog"
    | "modelThinkingLevels"
    | "getBotAccess"
    | "botWebSearchEnabled"
    | "modelSelection"
    | "visionModelSelection"
    | "updateBotAccess"
  >;
  /** The fixed audience every desktop document acts as. */
  desktopAudienceId: string;
  /** The live application document that sent the request; throws for a stale one. */
  documentOwner(event: Event): { isDestroyed(): boolean };
  starter(): Pick<BotStarter, "startFromPreset" | "introduce">;
  telegramProfiles(): Promise<readonly BotAccessTelegramProfile[]>;
  warn(message: string, error: unknown): void;
}

export function registerBotAccessHandlers<Event>(deps: BotAccessHandlerDependencies<Event>): void {
  const { service, desktopAudienceId } = deps;
  const pairedTelegramAudience = async (profileValue: unknown) => {
    const profileName = normalizeTelegramProfileName(
      typeof profileValue === "string" ? profileValue : "",
    );
    const profile = (await deps.telegramProfiles()).find(({ name }) => name === profileName);
    const ownerUserId = profile?.settings.allowedUserId;
    if (!profile || ownerUserId === undefined) {
      throw new Error("Choose a Telegram profile with a paired owner.");
    }
    return {
      profileName,
      audienceId: telegramBotNoticeAudienceId(profileName, ownerUserId),
    };
  };
  const ownerCheck = (event: Event) => {
    const owner = deps.documentOwner(event);
    return () => {
      if (owner.isDestroyed()) {
        throw new Error("The application changed before Bot access was confirmed.");
      }
    };
  };

  deps.handle("bots:getAccessNotice", async () => service.noticeStatus(desktopAudienceId));
  deps.handle("bots:acknowledgeAccessNotice", async (event, input: unknown) => {
    const assertCurrent = ownerCheck(event);
    return service.acknowledgeNotice(
      desktopAudienceId,
      parseBotNoticeAcknowledgement(input),
      assertCurrent,
    );
  });
  // Onboarding's Start using Aiden: accepts Full access for the first Bot
  // unless the person chose to review access first, checked in the same step
  // as the write so a review-first choice is never overwritten.
  deps.handle("bots:acceptFirstBotAccess", async (event, input: unknown) => {
    const assertCurrent = ownerCheck(event);
    const acknowledgement = parseBotNoticeAcknowledgement(input);
    if (acknowledgement.decision !== "continue_full") throw new Error("Invalid first Bot access acceptance.");
    return service.acknowledgeNotice(desktopAudienceId, acknowledgement, assertCurrent, { keepReviewFirst: true });
  });
  deps.handle("bots:getTelegramAccessNotice", async (_event, profile: unknown) => {
    const principal = await pairedTelegramAudience(profile);
    return service.noticeStatus(principal.audienceId);
  });
  deps.handle("bots:acknowledgeTelegramAccessNotice", async (event, input: unknown) => {
    const assertCurrent = ownerCheck(event);
    if (!input || typeof input !== "object" || Array.isArray(input)) {
      throw new Error("Invalid Telegram Bot access notice fields.");
    }
    const raw = input as Record<string, unknown>;
    if (
      !Object.keys(raw).every((key) => key === "profile" || key === "acknowledgement") ||
      Object.keys(raw).length !== 2
    ) {
      throw new Error("Invalid Telegram Bot access notice fields.");
    }
    const principal = await pairedTelegramAudience(raw.profile);
    return service.acknowledgeNotice(
      principal.audienceId,
      parseBotNoticeAcknowledgement(raw.acknowledgement),
      assertCurrent,
    );
  });
  deps.handle("bots:create", async (_event, input: unknown) => {
    const parsed = parseBotCreateWithAccess(input);
    try {
      return await service.createBot({
        audienceId: desktopAudienceId,
        bot: parsed.bot,
        access: parsed.access,
        // The desktop's one-field New bot.
        source: "new",
      });
    } catch (error) {
      deps.warn("Bot creation failed.", error);
      throw botCreateRendererError(error);
    }
  });
  deps.handle("bots:createFromPreset", async (event, input: unknown) => {
    const { presetId, version, access } = parseBotCreateFromPreset(input);
    const preset = getBotPreset(presetId);
    if (!preset) throw new Error("That starter Bot isn't available.");
    if (version !== undefined && version !== preset.version) {
      throw new Error(BOT_TEMPLATE_STALE_MESSAGE);
    }
    if (access === undefined || access.accessMode === "full") {
      const assertCurrent = ownerCheck(event);
      await service.acknowledgeNotice(
        desktopAudienceId,
        {
          version: BOT_FULL_ACCESS_NOTICE_VERSION,
          decision: "continue_full",
          confirmedForeground: true,
        },
        assertCurrent,
        { keepReviewFirst: true },
      );
    }
    // The chat opens as soon as the Bot exists; its self-intro arrives in that chat.
    const starter = deps.starter();
    const { bot, created } = await starter.startFromPreset(presetId, {
      ...(access === undefined ? {} : { access }),
      ...(version === undefined ? {} : { version }),
      introduce: false,
    });
    if (created) void starter.introduce(bot.id);
    return { bot, created };
  });
  deps.handle("bots:getCapabilityCatalog", async (_event, id: unknown) =>
    service.capabilityCatalog(desktopAudienceId, id === undefined ? undefined : parseBotId(id)),
  );
  deps.handle("bots:getModelThinkingLevels", async (_event, input: unknown) => {
    const { botId, providerId, modelId } = parseBotModelThinkingLevelsInput(input);
    return service.modelThinkingLevels(desktopAudienceId, botId, providerId, modelId);
  });
  deps.handle("bots:getBotAccess", async (_event, id: unknown) => {
    const botId = parseBotId(id);
    const [access, modelSelection, visionModelSelection, webSearchEnabled] = await Promise.all([
      service.getBotAccess(botId),
      service.modelSelection(desktopAudienceId, botId),
      service.visionModelSelection(desktopAudienceId, botId),
      service.botWebSearchEnabled(botId),
    ]);
    return { access, modelSelection, visionModelSelection, webSearchEnabled };
  });
  deps.handle("bots:updateBotAccess", async (_event, input: unknown) => {
    const parsed = parseBotAccessUpdateInput(input);
    try {
      return await service.updateBotAccess({
        audienceId: desktopAudienceId,
        botId: parsed.botId,
        expectedRevision: parsed.expectedRevision,
        access: parsed.access,
      });
    } catch (error) {
      throw botAccessUpdateRendererError(error);
    }
  });
}
