// Bot identity, access, and one-time notice IPC.
//
// Every audience id is chosen here in main: the desktop document always acts
// as the fixed desktop audience. Renderer input never names an audience.

import {
  BOT_FULL_ACCESS_NOTICE_VERSION,
  parseBotNoticeAcknowledgement,
  type BotAccessUpdate,
} from "../../renderer/shared/bot-capabilities.js";
import { BOT_TEMPLATE_STALE_MESSAGE, getBotPreset } from "../../renderer/shared/bot-presets.js";
import type { BotApplicationService } from "../services/bot-application-service.js";
import type { BotStarter } from "../services/bot-runtime/bot-starter.js";
import { botAccessUpdateRendererError, botCreateRendererError } from "./bot-renderer-errors.js";
import {
  parseBotAccessUpdateInput,
  parseBotCreateFromPreset,
  parseBotCreateWithAccess,
  parseBotId,
  parseBotModelThinkingLevelsInput,
} from "./bot-params.js";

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
  warn(message: string, error: unknown): void;
}

export function registerBotAccessHandlers<Event>(deps: BotAccessHandlerDependencies<Event>): void {
  const { service, desktopAudienceId } = deps;
  const ownerCheck = (event: Event) => {
    const owner = deps.documentOwner(event);
    return () => {
      if (owner.isDestroyed()) {
        throw new Error("The application changed before Bot access was confirmed.");
      }
    };
  };

  /** Custom access with the first available model and no other grant. */
  const reviewFirstTemplateAccess = async (): Promise<BotAccessUpdate> => {
    const catalog = await service.capabilityCatalog(desktopAudienceId);
    const provider = catalog.providers.find(
      (candidate) => candidate.available && candidate.models.some((model) => model.available),
    );
    const model = provider?.models.find((candidate) => candidate.available);
    if (!provider || !model) {
      throw new Error("A new Bot requires an available provider and model.");
    }
    return {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: provider.id,
        modelId: model.id,
        fileScopeIds: [],
        shellEnabled: false,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: [],
      },
    };
  };

  // Onboarding's last step reads this to say which Bot access finishing keeps.
  deps.handle("bots:getAccessNotice", async (_event, input: unknown) => {
    if (input !== undefined) throw new Error("Invalid Bot access notice request.");
    return service.noticeStatus(desktopAudienceId);
  });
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
    if (acknowledgement.decision !== "continue_full")
      throw new Error("Invalid first Bot access acceptance.");
    return service.acknowledgeNotice(desktopAudienceId, acknowledgement, assertCurrent, {
      keepReviewFirst: true,
    });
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
    let chosenAccess = access;
    if (access === undefined || access.accessMode === "full") {
      const assertCurrent = ownerCheck(event);
      const notice = await service.acknowledgeNotice(
        desktopAudienceId,
        {
          version: BOT_FULL_ACCESS_NOTICE_VERSION,
          decision: "continue_full",
          confirmedForeground: true,
        },
        assertCurrent,
        // Full access the person confirmed for this Bot accepts the notice, as
        // New bot does; only the template default keeps a review-first choice.
        access === undefined ? { keepReviewFirst: true } : undefined,
      );
      // A person who chose to review a Bot's access first keeps that choice:
      // the template Bot starts with only a model (it can talk, nothing more)
      // instead of Full access it could not use, and they widen it in its
      // Settings tab.
      if (access === undefined && notice.acceptedDecision === "customize_first") {
        chosenAccess = await reviewFirstTemplateAccess();
      }
    }
    // The chat opens as soon as the Bot exists; its self-intro arrives in that chat.
    const starter = deps.starter();
    const { bot, created } = await starter.startFromPreset(presetId, {
      ...(chosenAccess === undefined ? {} : { access: chosenAccess }),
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
