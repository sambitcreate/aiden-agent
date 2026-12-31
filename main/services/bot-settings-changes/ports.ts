// The read and write ports behind settings from chat (plan §4.6), over the
// Bot and access stores. No Electron here: `service-main.ts` injects the real
// stores, and tests inject fakes.

import {
  BOT_SCHEDULES_CAPABILITY_LABEL,
  type BotAccessUpdate,
  type BotAccessView,
  type BotCapabilityCatalog,
} from "../../../renderer/shared/bot-capabilities.js";
import {
  BOT_COMPUTER_SHARED_ID,
  type BotComputerAssignTarget,
} from "../../../renderer/shared/bot-computers.js";
import type {
  BotSettingsPatch,
  BotSettingsValues,
} from "../../../renderer/shared/bot-settings-changes.js";
import {
  resolveBotInterruptions,
  type BotDefinition,
  type BotUpdateInput,
} from "../../../renderer/shared/bots.js";
import { BotComputerError } from "../bot-computers/types.js";
import { BotCapabilityRevisionConflictError } from "../bot-capability-store-core.js";
import { BotIdentityRevisionConflictError } from "../bot-store-core.js";
import {
  BotSettingsConflictError,
  type BotSettingsModelOption,
  type BotSettingsPorts,
} from "./service.js";

/** The stores the ports read and write, already bound to the desktop audience. */
export interface BotSettingsPortDeps {
  profileDir(): string;
  getBot(botId: string): Promise<BotDefinition | null | undefined>;
  /** The Bot's own model, if it has one; may throw. */
  modelSelection(botId: string): Promise<{ providerId: string; modelId: string } | undefined>;
  /** The Bot's access view (where its model lives); may throw when unreadable. */
  getBotAccess(botId: string): Promise<BotAccessView>;
  capabilityCatalog(
    botId: string,
  ): Promise<
    Pick<BotCapabilityCatalog, "revision" | "providers"> &
      Partial<Pick<BotCapabilityCatalog, "otherCapabilities">>
  >;
  botWebSearchEnabled(botId: string): Promise<boolean>;
  /** Compare-and-swap on `expectedRevision`; throws `BotCapabilityRevisionConflictError` when it moved. */
  updateBotAccess(input: {
    botId: string;
    expectedRevision: string;
    access: BotAccessUpdate;
    refuseDriftedGrants: true;
  }): Promise<unknown>;
  /**
   * Compare-and-swap on `expectedRevision`; throws `BotIdentityRevisionConflictError` when it moved.
   * Resolves to the Bot as this write left it.
   */
  updateBot(input: BotUpdateInput): Promise<Pick<BotDefinition, "revision">>;
  cancelWakeUps(botId: string): Promise<void>;
  readComputer?(botId: string): Promise<BotComputerAssignTarget | null>;
  listComputers?(
    botId: string,
  ): Promise<{ id: string; name: string; kind: "shared" | "dedicated" }[]>;
  validateComputer?(botId: string, target: BotComputerAssignTarget): Promise<string | undefined>;
  assignComputer?(
    botId: string,
    target: BotComputerAssignTarget,
  ): Promise<void | { createdComputer?: { computerId: string; creationToken: string } }>;
  unassignComputer?(botId: string): Promise<void>;
  deleteComputer?(
    computerId: string,
    options?: { force?: boolean; creationToken?: string },
  ): Promise<void>;
  readSchedules?(botId: string): Promise<boolean>;
  globalSchedulesEnabled?(): Promise<boolean>;
  /** Enables global Scheduled tasks. Returns true when it changed the setting from off to on. */
  enableGlobalSchedules?(): Promise<boolean | void>;
  disableGlobalSchedules?(): Promise<void>;
  broadcastChanged(botId: string): void;
  appendEntry: BotSettingsPorts["appendEntry"];
}

/**
 * The revision a change is decided on: the Bot's identity revision and its
 * access revision (the model lives there), so a desktop edit to either since
 * the read refuses the write.
 */
function joinRevision(bot: string, access: string): string {
  return JSON.stringify([bot, access]);
}
function splitRevision(revision: string): { bot: string; access: string } {
  try {
    const [bot, access] = JSON.parse(revision) as unknown[];
    if (typeof bot === "string" && typeof access === "string") return { bot, access };
  } catch {
    // Not one of ours: nothing matches it.
  }
  return { bot: "", access: "" };
}

function isSafeDeleteRollbackSkip(error: unknown): boolean {
  return (
    error instanceof BotComputerError && (error.code === "no_computer" || error.code === "busy")
  );
}

export function createBotSettingsPorts(deps: BotSettingsPortDeps): BotSettingsPorts {
  async function botOf(botId: string): Promise<BotDefinition> {
    const bot = await deps.getBot(botId);
    if (!bot) throw new Error("This Bot is no longer available.");
    return bot;
  }

  async function writeAccess(
    botId: string,
    model: NonNullable<BotSettingsPatch["model"]> | undefined,
    enableSchedules: boolean,
    view: BotAccessView,
  ): Promise<boolean> {
    if (!model && !(enableSchedules && view.accessMode === "custom")) return false;
    const catalog = await deps.capabilityCatalog(botId);
    const schedulesCapabilityId =
      enableSchedules && view.accessMode === "custom"
        ? catalog.otherCapabilities?.find(
            (option) => option.label === BOT_SCHEDULES_CAPABILITY_LABEL,
          )?.id
        : undefined;
    if (enableSchedules && view.accessMode === "custom" && !schedulesCapabilityId) {
      throw new Error("Schedules capability is not available for this Bot.");
    }
    if (
      !model &&
      view.accessMode === "custom" &&
      schedulesCapabilityId &&
      view.custom.otherCapabilityIds.includes(schedulesCapabilityId)
    ) {
      return false;
    }
    const access: BotAccessUpdate =
      view.accessMode === "full"
        ? {
            accessMode: "full",
            catalogRevision: catalog.revision,
            // The person asked for it in their own chat, or pressed Apply.
            confirmedForeground: true,
            providerId: model!.providerId,
            modelId: model!.modelId,
            webSearchEnabled: await deps.botWebSearchEnabled(botId),
          }
        : {
            accessMode: "custom",
            catalogRevision: catalog.revision,
            custom: {
              ...view.custom,
              ...(model ? { providerId: model.providerId, modelId: model.modelId } : {}),
              ...(schedulesCapabilityId &&
              !view.custom.otherCapabilityIds.includes(schedulesCapabilityId)
                ? {
                    otherCapabilityIds: [...view.custom.otherCapabilityIds, schedulesCapabilityId],
                  }
                : {}),
            },
          };
    await deps
      .updateBotAccess({
        botId,
        expectedRevision: view.revision,
        access,
        // A model or schedules update never re-grants folders or apps that drifted since.
        refuseDriftedGrants: true,
      })
      .catch((error: unknown) => {
        throw error instanceof BotCapabilityRevisionConflictError
          ? new BotSettingsConflictError()
          : error;
      });
    return true;
  }

  return {
    profileDir: () => deps.profileDir(),

    async read(botId) {
      const bot = await botOf(botId);
      const selection = await deps.modelSelection(botId).catch(() => undefined);
      // Unreadable access leaves an empty revision, which no model write matches.
      const access = await deps.getBotAccess(botId).then(
        (view) => view.revision,
        () => "",
      );
      const computer = deps.readComputer
        ? await deps.readComputer(botId).catch(() => null)
        : undefined;
      const schedules = deps.readSchedules
        ? await deps.readSchedules(botId).catch(() => false)
        : undefined;
      const values: BotSettingsValues = {
        name: bot.name,
        description: bot.description ?? "",
        look: { color: bot.avatar.color, shape: bot.avatar.shape },
        instructions: bot.instructions,
        dailyCheckIns: bot.selfWakeUps !== false,
        notifications: resolveBotInterruptions(bot.interruptions),
        model: selection ? { providerId: selection.providerId, modelId: selection.modelId } : null,
        ...(computer !== undefined ? { computer } : {}),
        ...(schedules !== undefined ? { schedules } : {}),
      };
      return { values, revision: joinRevision(bot.revision, access) };
    },

    async models(botId) {
      const catalog = await deps.capabilityCatalog(botId);
      return catalog.providers
        .filter((provider) => provider.available)
        .flatMap((provider) =>
          provider.models
            .filter((model) => model.available)
            .map(
              (model): BotSettingsModelOption => ({
                providerId: provider.id,
                modelId: model.id,
                label: `${model.label} (${provider.label})`,
              }),
            ),
        );
    },

    ...(deps.listComputers ? { computers: (botId: string) => deps.listComputers!(botId) } : {}),
    ...(deps.validateComputer
      ? { validateComputer: (botId, target) => deps.validateComputer!(botId, target) }
      : {}),
    ...(deps.globalSchedulesEnabled
      ? { globalSchedulesEnabled: () => deps.globalSchedulesEnabled!() }
      : {}),

    async write(botId, patch, expectedRevision) {
      // A Bot's model or Schedules grant is never taken away from chat, and Undo never claims it was.
      if (patch.model === null) throw new Error("update_bot can't take a Bot's model away.");
      if (patch.schedules === false)
        throw new Error("update_bot can't turn Schedules off from chat.");
      const identity =
        patch.name !== undefined ||
        patch.description !== undefined ||
        patch.look !== undefined ||
        patch.instructions !== undefined ||
        patch.dailyCheckIns !== undefined ||
        patch.notifications !== undefined;
      const expected = splitRevision(expectedRevision);
      // Both revisions the change (or its Undo) was decided on are checked
      // before anything is written: an edit to either since wins, whole.
      const bot = await botOf(botId);
      if (bot.revision !== expected.bot) throw new BotSettingsConflictError();
      const view = patch.model || patch.schedules ? await deps.getBotAccess(botId) : undefined;
      if (view && view.revision !== expected.access) throw new BotSettingsConflictError();

      // A change is all or nothing. The identity half goes first because it
      // can be put back exactly: if the model half is then refused, the
      // identity write is undone (compare-and-swap on the revision it just
      // made), so a refused change leaves both stores as they were. The model
      // can't go first, since a Bot with no model before has nothing to put
      // back. The identity write cannot move the access revision, nor the
      // model write the Bot's, so neither invalidates the other's check.
      let computerWrote = false;
      let identityWrote = false;
      let modelWrote = false;
      let done = false;
      let previousComputer: BotComputerAssignTarget | null = null;
      let createdComputer: { computerId: string; creationToken?: string } | undefined;

      const rollbackComputer = async (): Promise<void> => {
        if (!computerWrote) return;
        let rolledBack = true;
        // Restore this Bot's prior assignment before attempting to delete any
        // VM created for this write, and never force-delete so another Bot
        // that attached to or started the VM in the meantime keeps it.
        if (previousComputer) {
          if (deps.assignComputer) {
            await deps.assignComputer(botId, previousComputer).catch(() => {
              rolledBack = false;
            });
          } else {
            rolledBack = false;
          }
        } else if (deps.unassignComputer) {
          await deps.unassignComputer(botId).catch(() => {
            rolledBack = false;
          });
        } else if (!createdComputer) {
          rolledBack = false;
        }
        if (createdComputer && deps.deleteComputer) {
          await deps
            .deleteComputer(createdComputer.computerId, {
              force: false,
              ...(createdComputer.creationToken
                ? { creationToken: createdComputer.creationToken }
                : {}),
            })
            .catch((error: unknown) => {
              if (isSafeDeleteRollbackSkip(error)) return;
              rolledBack = false;
            });
        }
        if (rolledBack) computerWrote = false;
      };

      try {
        // Assign/clone the Linux computer BEFORE writing identity/model so a
        // failed clone or unavailable VM leaves identity and model untouched.
        // Snapshot previous assignment and VM IDs so a later identity/model
        // failure rolls back the assignment and deletes any newly cloned VM.
        if (patch.computer) {
          if (!deps.assignComputer)
            throw new Error("Bot computers aren't available on this device.");
          previousComputer = deps.readComputer ? await deps.readComputer(botId) : null;
          const beforeVmIds =
            (patch.computer.kind === "new" || patch.computer.kind === "shared") &&
            deps.listComputers
              ? new Set((await deps.listComputers(botId)).map((vm) => vm.id))
              : undefined;
          const assignResult = await deps.assignComputer(botId, patch.computer);
          computerWrote = true;
          if (assignResult && typeof assignResult === "object" && assignResult.createdComputer) {
            createdComputer = assignResult.createdComputer;
          } else if (
            patch.computer.kind === "shared" &&
            beforeVmIds !== undefined &&
            !beforeVmIds.has(BOT_COMPUTER_SHARED_ID)
          ) {
            createdComputer = { computerId: BOT_COMPUTER_SHARED_ID };
          } else if (patch.computer.kind === "new" && deps.readComputer) {
            const afterComputer = await deps.readComputer(botId);
            if (
              afterComputer?.kind === "existing" &&
              (!beforeVmIds || !beforeVmIds.has(afterComputer.computerId))
            ) {
              createdComputer = { computerId: afterComputer.computerId };
            }
          }
        }
        let writtenRevision: string | undefined;
        if (identity) {
          const description = patch.description ?? bot.description ?? "";
          let written: Pick<BotDefinition, "revision">;
          try {
            written = await deps.updateBot({
              id: botId,
              expectedRevision: expected.bot,
              name: patch.name ?? bot.name,
              ...(description ? { description } : {}),
              instructions: patch.instructions ?? bot.instructions,
              avatar: patch.look
                ? { version: 1, color: patch.look.color, shape: patch.look.shape }
                : bot.avatar,
              ...(patch.notifications ? { interruptions: patch.notifications } : {}),
              ...(patch.dailyCheckIns !== undefined ? { selfWakeUps: patch.dailyCheckIns } : {}),
            });
          } catch (error) {
            await rollbackComputer();
            throw error instanceof BotIdentityRevisionConflictError
              ? new BotSettingsConflictError()
              : error;
          }
          identityWrote = true;
          // The revision this write made, not a fresh read: a desktop edit
          // landing after it moves the revision, so the undo below is refused
          // and that edit stands.
          writtenRevision = written.revision;
        }
        if ((patch.model || patch.schedules === true) && view) {
          let enabledGlobalSchedules = false;
          try {
            if (patch.schedules === true && deps.enableGlobalSchedules) {
              const changed = await deps.enableGlobalSchedules();
              enabledGlobalSchedules = changed === true;
            }
            const wrote = await writeAccess(botId, patch.model, patch.schedules === true, view);
            if (wrote) modelWrote = true;
          } catch (error) {
            if (enabledGlobalSchedules && deps.disableGlobalSchedules) {
              await deps.disableGlobalSchedules().catch(() => undefined);
            }
            if (writtenRevision !== undefined) {
              // Put the identity half back; if someone edited the Bot in the
              // meantime their edit stands and this change still reports refused.
              await deps
                .updateBot({
                  id: botId,
                  expectedRevision: writtenRevision,
                  name: bot.name,
                  ...(bot.description ? { description: bot.description } : {}),
                  instructions: bot.instructions,
                  avatar: bot.avatar,
                  interruptions: resolveBotInterruptions(bot.interruptions),
                  selfWakeUps: bot.selfWakeUps !== false,
                })
                .then(
                  () => {
                    identityWrote = false;
                  },
                  () => undefined,
                );
            }
            await rollbackComputer();
            throw error;
          }
        }
        if (identity && patch.dailyCheckIns === false) await deps.cancelWakeUps(botId);
        done = true;
      } finally {
        // Whatever landed is shown, even when a later half was refused.
        if (done || computerWrote || identityWrote || modelWrote) deps.broadcastChanged(botId);
      }
    },

    appendEntry: (botId, kind, data) => deps.appendEntry(botId, kind, data),
  };
}
