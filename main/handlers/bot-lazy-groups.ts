// Typed IPC endpoint maps and lazy group descriptors for Bot and Bot-computer
// surfaces. Only type-only domain imports are allowed here so importing this
// module at startup never eagerly loads Bot services.

import type { AskUserQuestionResponseV1 } from "../../renderer/shared/ask-user-question.js";
import type { BotAccessChoice } from "../../renderer/shared/bot-access-requests.js";
import type {
  BotBubbleOverlayInfo,
  BotBubblePlacement,
  BotBubbleRect,
  BotBubbleSide,
  BotBubbleState,
} from "../../renderer/shared/bot-bubbles.js";
import type {
  BotAccessUpdate,
  BotNoticeAcknowledgement,
} from "../../renderer/shared/bot-capabilities.js";
import type {
  BotComputerAssignTarget,
  BotComputerPointer,
  BotComputersSettings,
  BotComputersStatus,
  BotComputerStatus,
  BotComputerViewerGrant,
  BotComputerVmStatus,
} from "../../renderer/shared/bot-computers.js";
import type { BotConnectorWatchRejection } from "../../renderer/shared/bot-connector-watches.js";
import type { BotHandoffOutcome } from "../../renderer/shared/bot-handoffs.js";
import type { BotHealthReport } from "../../renderer/shared/bot-health.js";
import type { BotIssue, BotIssueAction } from "../../renderer/shared/bot-issues.js";
import type { BotLearningOverview } from "../../renderer/shared/bot-learning-overview.js";
import type { BotLiveSnapshot, BotLiveSummary } from "../../renderer/shared/bot-live.js";
import type {
  BotMemoryEditInput,
  BotMemoryEditResult,
  BotMemoryView,
} from "../../renderer/shared/bot-memory.js";
import type {
  BotOpenWorkMutation,
  BotOpenWorkResult,
} from "../../renderer/shared/bot-open-work.js";
import type { BotPeerMutation, BotPeerStopMutation } from "../../renderer/shared/bot-peers.js";
import type { BotPlanDecision } from "../../renderer/shared/bot-plans.js";
import type { BotRoutineModelSave } from "../../renderer/shared/bot-routine-models.js";
import type {
  BotRoutineProposalRespondInput,
  BotRoutineProposalRespondResult,
} from "../../renderer/shared/bot-routine-proposals.js";
import type { BotRoutineTrigger } from "../../renderer/shared/bot-routine-trigger.js";
import type {
  BotRulesUpdateInput,
  BotRulesUpdateResult,
  BotRulesView,
} from "../../renderer/shared/bot-rules.js";
import type { BotCreateInput, BotUpdateInput } from "../../renderer/shared/bots.js";
import type { AidenRemoteBotAvatarUploadRequest } from "../services/aiden-remote-protocol.js";
import type { BotEventRoutineView } from "../services/bot-routine-events/store.js";
import type { BotHandoffOpened } from "../services/bot-runtime/bot-handoff-open.js";
import type { BotSessionState } from "../services/bot-runtime/bot-session-service.js";
import type { HostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import type {
  BotRoutineCreateInput,
  BotRoutineDeleteInput,
  BotRoutineRunNowInput,
  BotRoutineUpdateInput,
} from "../services/scheduled-bot-routines.js";
import type {
  WorkspaceFileDocument,
  WorkspaceFileIndex,
  WorkspaceImageDocument,
} from "../services/workspace-files.js";
import { defineIpcGroup } from "./define-ipc-group.js";
import type { LazyIpcGroup, LazyIpcGroupDescriptor } from "./lazy-ipc-core.js";

export type BotConnectorWatchDecodedInput =
  | { readonly ok: true; readonly botId: string; readonly data: Record<string, unknown> }
  | { readonly ok: false; readonly rejection: BotConnectorWatchRejection };

export type BotOpenWorkMutateDecodedInput =
  | { readonly ok: true; readonly botId: string; readonly mutation: BotOpenWorkMutation }
  | { readonly ok: false; readonly rejection: BotOpenWorkResult };

export type BotRoutineEndpoints = {
  "bots:routines:list": { readonly args: readonly [botId: string]; readonly result: unknown };
  "bots:routines:create": {
    readonly args: readonly [input: BotRoutineCreateInput];
    readonly result: unknown;
  };
  "bots:routines:update": {
    readonly args: readonly [input: BotRoutineUpdateInput];
    readonly result: unknown;
  };
  "bots:routines:delete": {
    readonly args: readonly [input: BotRoutineDeleteInput];
    readonly result: unknown;
  };
  "bots:routines:runNow": {
    readonly args: readonly [input: BotRoutineRunNowInput];
    readonly result: unknown;
  };
  "bots:routines:stop": {
    readonly args: readonly [input: BotRoutineRunNowInput];
    readonly result: BotSessionState;
  };
  "bots:routineProposals:respond": {
    readonly args: readonly [input: BotRoutineProposalRespondInput];
    readonly result: BotRoutineProposalRespondResult;
  };
};

export type BotReadEndpoints = {
  "bots:list": { readonly args: readonly []; readonly result: unknown };
};

export type BotAccessEndpoints = {
  "bots:getAccessNotice": { readonly args: readonly []; readonly result: unknown };
  "bots:acknowledgeAccessNotice": {
    readonly args: readonly [input: BotNoticeAcknowledgement];
    readonly result: unknown;
  };
  "bots:acceptFirstBotAccess": {
    readonly args: readonly [input: BotNoticeAcknowledgement];
    readonly result: unknown;
  };
  "bots:create": {
    readonly args: readonly [input: { bot: BotCreateInput; access: BotAccessUpdate }];
    readonly result: unknown;
  };
  "bots:createFromPreset": {
    readonly args: readonly [
      input: { presetId: string; version?: number; access?: BotAccessUpdate },
    ];
    readonly result: unknown;
  };
  "bots:getCapabilityCatalog": {
    readonly args: readonly [botId: string | undefined];
    readonly result: unknown;
  };
  "bots:getModelThinkingLevels": {
    readonly args: readonly [input: { botId?: string; providerId: string; modelId: string }];
    readonly result: unknown;
  };
  "bots:getBotAccess": { readonly args: readonly [botId: string]; readonly result: unknown };
  "bots:updateBotAccess": {
    readonly args: readonly [
      input: { botId: string; expectedRevision: string; access: BotAccessUpdate },
    ];
    readonly result: unknown;
  };
};

export type BotPauseEndpoints = {
  "bots:pause": { readonly args: readonly [botId: string]; readonly result: BotSessionState };
  "bots:unpause": { readonly args: readonly [botId: string]; readonly result: BotSessionState };
};

export type BotLiveEndpoints = {
  "bots:live:subscribe": {
    readonly args: readonly [botId: string];
    readonly result: BotLiveSnapshot;
  };
  "bots:live:unsubscribe": { readonly args: readonly [botId: string]; readonly result: void };
  "bots:live:summary": { readonly args: readonly [botId: string]; readonly result: BotLiveSummary };
};

export type BotApprovalEndpoints = {
  "bots:approve": {
    readonly args: readonly [
      input: { waitId: string; decision: "allow" | "deny"; scope?: "always" },
    ];
    readonly result: { decided: boolean };
  };
};

export type BotQuestionEndpoints = {
  "bots:answerQuestion": {
    readonly args: readonly [
      input: { botId: string; waitId: string; answer: AskUserQuestionResponseV1 },
    ];
    readonly result: { answered: boolean };
  };
};

export type BotAccessRequestEndpoints = {
  "bots:answerAccessRequest": {
    readonly args: readonly [input: { botId: string; waitId: string; choice: BotAccessChoice }];
    readonly result: { answered: boolean; savedForFuture?: true };
  };
};

export type BotPlanEndpoints = {
  "bots:plans:respond": {
    readonly args: readonly [input: { botId: string; planId: string; decision: BotPlanDecision }];
    readonly result: unknown;
  };
};

export type BotHandoffEndpoints = {
  "bots:answerHandoff": {
    readonly args: readonly [
      input: { botId: string; waitId: string; outcome: BotHandoffOutcome; note?: string },
    ];
    readonly result: { answered: boolean };
  };
  "bots:openHandoff": {
    readonly args: readonly [input: { botId: string; waitId: string }];
    readonly result: { opened: BotHandoffOpened };
  };
};

export type BotIssueEndpoints = {
  "bots:issues:act": {
    readonly args: readonly [input: { botId: string; issueId: string; action: BotIssueAction }];
    readonly result: { result: "done" | "not_open" };
  };
  "bots:issues:list": {
    readonly args: readonly [input: { botId: string; open?: boolean }];
    readonly result: BotIssue[];
  };
};

export type BotConnectorWatchEndpoints = {
  "bots:connectorWatches:list": {
    readonly args: readonly [input: BotConnectorWatchDecodedInput];
    readonly result: unknown;
  };
  "bots:connectorWatches:discoverSources": {
    readonly args: readonly [input: BotConnectorWatchDecodedInput];
    readonly result: unknown;
  };
  "bots:connectorWatches:create": {
    readonly args: readonly [input: BotConnectorWatchDecodedInput];
    readonly result: unknown;
  };
  "bots:connectorWatches:update": {
    readonly args: readonly [input: BotConnectorWatchDecodedInput];
    readonly result: unknown;
  };
  "bots:connectorWatches:setEnabled": {
    readonly args: readonly [input: BotConnectorWatchDecodedInput];
    readonly result: unknown;
  };
  "bots:connectorWatches:remove": {
    readonly args: readonly [input: BotConnectorWatchDecodedInput];
    readonly result: unknown;
  };
  "bots:connectorWatches:testCheck": {
    readonly args: readonly [input: BotConnectorWatchDecodedInput];
    readonly result: unknown;
  };
  "bots:connectorWatches:runNow": {
    readonly args: readonly [input: BotConnectorWatchDecodedInput];
    readonly result: unknown;
  };
};

export type BotOpenWorkEndpoints = {
  "bots:openWork:snapshot": {
    readonly args: readonly [input: { botId: string }];
    readonly result: unknown;
  };
  "bots:openWork:mutate": {
    readonly args: readonly [input: BotOpenWorkMutateDecodedInput];
    readonly result: BotOpenWorkResult;
  };
  "bots:openWork:evidence": {
    readonly args: readonly [input: { botId: string; id: string; kind: "source" | "result" }];
    readonly result: unknown;
  };
};

export type BotPendingChangesEndpoints = {
  "bots:pendingChanges:retired": {
    readonly args: readonly [ids: string[]];
    readonly result: string[];
  };
};

export type BotRoutineModelEndpoints = {
  "bots:routineModels:read": {
    readonly args: readonly [input: { botId: string; routineId: string }];
    readonly result: unknown;
  };
  "bots:routineModels:catalog": {
    readonly args: readonly [input: { botId: string; routineId: string }];
    readonly result: unknown;
  };
  "bots:routineModels:runs": {
    readonly args: readonly [input: { botId: string; routineId: string }];
    readonly result: unknown;
  };
  "bots:routineModels:save": {
    readonly args: readonly [input: BotRoutineModelSave];
    readonly result: unknown;
  };
  "bots:routineModels:resumeStatus": {
    readonly args: readonly [input: { botId: string }];
    readonly result: unknown;
  };
  "bots:routineModels:directory": {
    readonly args: readonly [input: { botId: string }];
    readonly result: unknown;
  };
};

export type BotPeerEndpoints = {
  "bots:peers:settings": {
    readonly args: readonly [input: { botId: string }];
    readonly result: unknown;
  };
  "bots:peers:catalog": {
    readonly args: readonly [input: { botId: string }];
    readonly result: unknown;
  };
  "bots:peers:mutate": {
    readonly args: readonly [input: BotPeerMutation];
    readonly result: unknown;
  };
  "bots:peers:exchanges": {
    readonly args: readonly [input: { botId: string }];
    readonly result: unknown;
  };
  "bots:peers:exchange": {
    readonly args: readonly [input: { botId: string; exchangeId: string }];
    readonly result: unknown;
  };
  "bots:peers:stop": {
    readonly args: readonly [input: BotPeerStopMutation];
    readonly result: unknown;
  };
  "bots:peers:evidence": {
    readonly args: readonly [
      input: { botId: string; exchangeId: string; kind: "source" | "result" },
    ];
    readonly result: unknown;
  };
};

export type BotEventRoutineEndpoints = {
  "bots:eventRoutines:list": {
    readonly args: readonly [input: { botId: string }];
    readonly result: BotEventRoutineView[];
  };
  "bots:eventRoutines:create": {
    readonly args: readonly [
      input: { botId: string; name: string; prompt: string; trigger: BotRoutineTrigger },
    ];
    readonly result: { routine: BotEventRoutineView; link?: string | null; token?: string };
  };
  "bots:eventRoutines:update": {
    readonly args: readonly [
      input: {
        botId: string;
        id: string;
        name?: string;
        prompt?: string;
        trigger?: BotRoutineTrigger;
        enabled?: boolean;
        approveOwnerUrl?: true;
        expectedTrigger?: BotRoutineTrigger;
      },
    ];
    readonly result: BotEventRoutineView;
  };
  "bots:eventRoutines:remove": {
    readonly args: readonly [input: { botId: string; id: string }];
    readonly result: { removed: boolean };
  };
  "bots:eventRoutines:rotateLink": {
    readonly args: readonly [input: { botId: string; id: string }];
    readonly result: { link: string | null; token: string };
  };
};

export type BotLearningEndpoints = {
  "bots:learning:get": {
    readonly args: readonly [input: { botId: string }];
    readonly result: BotLearningOverview;
  };
  "bots:learning:undo": {
    readonly args: readonly [input: { botId: string; changeId: string }];
    readonly result: { ok: true } | { ok: false; code: string };
  };
  "bots:learning:undoInChat": {
    readonly args: readonly [
      input:
        | { botId: string; kind: "lesson"; lessonId: string }
        | { botId: string; kind: "change"; changeId: string },
    ];
    readonly result: { ok: true } | { ok: false; code: string };
  };
  "bots:lessons:respond": {
    readonly args: readonly [
      input: { botId: string; lessonId: string; decision: "keep" | "dismiss" },
    ];
    readonly result: { status: "active" | "dismissed" };
  };
  "bots:lessons:remove": {
    readonly args: readonly [input: { botId: string; lessonId: string }];
    readonly result: void;
  };
};

export type BotHealthEndpoints = {
  "bots:health:report": {
    readonly args: readonly [input: { botId: string }];
    readonly result: BotHealthReport | null;
  };
  "bots:health:check": {
    readonly args: readonly [input: { botId: string }];
    readonly result: BotHealthReport;
  };
};

export type BotMemoryEndpoints = {
  "bots:memory:get": { readonly args: readonly [botId: string]; readonly result: BotMemoryView };
  "bots:memory:edit": {
    readonly args: readonly [input: BotMemoryEditInput];
    readonly result: BotMemoryEditResult;
  };
};

export type BotRuleEndpoints = {
  "bots:rules:get": { readonly args: readonly [botId: string]; readonly result: BotRulesView };
  "bots:rules:update": {
    readonly args: readonly [input: BotRulesUpdateInput];
    readonly result: BotRulesUpdateResult;
  };
};

export type BotFileEndpoints = {
  "bots:files:list": {
    readonly args: readonly [botId: string];
    readonly result: WorkspaceFileIndex;
  };
  "bots:files:read": {
    readonly args: readonly [botId: string, filePath: string];
    readonly result: WorkspaceFileDocument;
  };
  "bots:files:readImage": {
    readonly args: readonly [botId: string, filePath: string];
    readonly result: WorkspaceImageDocument;
  };
  "bots:files:reveal": {
    readonly args: readonly [botId: string, filePath: string];
    readonly result: void;
  };
};

export type BotBrowserEndpoints = {
  "bots:browser:workspace": {
    readonly args: readonly [botId: string];
    readonly result: { workspaceId: string } | null;
  };
};

export type BotEndpoints = BotAccessEndpoints &
  BotPauseEndpoints &
  BotLiveEndpoints &
  BotApprovalEndpoints &
  BotQuestionEndpoints &
  BotAccessRequestEndpoints &
  BotPlanEndpoints &
  BotHandoffEndpoints &
  BotIssueEndpoints &
  BotConnectorWatchEndpoints &
  BotOpenWorkEndpoints &
  BotPendingChangesEndpoints &
  BotRoutineModelEndpoints &
  BotPeerEndpoints &
  BotEventRoutineEndpoints &
  BotLearningEndpoints &
  BotHealthEndpoints &
  BotMemoryEndpoints &
  BotRuleEndpoints &
  BotFileEndpoints &
  BotBrowserEndpoints & {
    "bots:get": { readonly args: readonly [botId: string]; readonly result: unknown };
    "bots:getCanonicalPhoto": { readonly args: readonly [botId: string]; readonly result: unknown };
    "bots:sessionState": { readonly args: readonly [botId: string]; readonly result: unknown };
    "bots:send": {
      readonly args: readonly [
        input: {
          botId: string;
          text: string;
          requestId: string;
          whenBusy?: "steer" | "followUp";
          attachments?: Array<{ type: "image"; mimeType: string; data: string }>;
        },
      ];
      readonly result: unknown;
    };
    "bots:resume": {
      readonly args: readonly [
        input: {
          botId: string;
          requestId: string;
          acknowledgeUnknownCost?: true;
          expectedSubmissionId?: string;
          expectedCostReceiptId?: string;
        },
      ];
      readonly result: unknown;
    };
    "bots:dismiss": {
      readonly args: readonly [input: { botId: string; requestId: string }];
      readonly result: unknown;
    };
    "bots:withdraw": {
      readonly args: readonly [input: { botId: string; submissionId: string }];
      readonly result: unknown;
    };
    "bots:stop": { readonly args: readonly [botId: string]; readonly result: unknown };
    "bots:presetBots": { readonly args: readonly []; readonly result: unknown };
    "bots:introduce": { readonly args: readonly [botId: string]; readonly result: unknown };
    "bots:connections:grant": {
      readonly args: readonly [botId: string, pluginId: string];
      readonly result: void;
    };
    "bots:connections:dismiss": {
      readonly args: readonly [botId: string, pluginId: string];
      readonly result: void;
    };
    "bots:photo:set": {
      readonly args: readonly [botId: string, upload: AidenRemoteBotAvatarUploadRequest];
      readonly result: void;
    };
    "bots:photo:remove": { readonly args: readonly [botId: string]; readonly result: void };
    "bots:pendingApprovals": { readonly args: readonly [botId: string]; readonly result: unknown };
    "bots:skillProposals:respond": {
      readonly args: readonly [
        input: { botId: string; proposalId: string; decision: "add" | "dismiss" },
      ];
      readonly result: unknown;
    };
    "bots:settingsChanges:respond": {
      readonly args: readonly [
        input: {
          botId: string;
          changeId: string;
          decision: "undo" | "apply" | "edited" | "dismiss";
        },
      ];
      readonly result: unknown;
    };
    "bots:delete": { readonly args: readonly [botId: string]; readonly result: void };
    "bots:update": { readonly args: readonly [input: BotUpdateInput]; readonly result: unknown };
  };

export type BotBubbleEndpoints = {
  "bots:bubbles:state": { readonly args: readonly []; readonly result: BotBubbleState };
  "bots:bubbles:bubble": {
    readonly args: readonly [
      input: { botId: string; sourceRect?: BotBubbleRect; side?: BotBubbleSide },
    ];
    readonly result: BotBubbleState;
  };
  "bots:bubbles:close": {
    readonly args: readonly [input: { botId: string }];
    readonly result: BotBubbleState;
  };
  "bots:bubbles:open": {
    readonly args: readonly [input: { botId: string | null; ifOpen?: string }];
    readonly result: BotBubbleState;
  };
  "bots:bubbles:move": {
    readonly args: readonly [input: { botId: string; placement: BotBubblePlacement }];
    readonly result: BotBubbleState;
  };
  "bots:bubbles:bringBack": {
    readonly args: readonly [input: { botId: string; sourceRect?: BotBubbleRect }];
    readonly result: BotBubbleState;
  };
  "bots:bubbles:forgetRecent": {
    readonly args: readonly [input: { botId: string }];
    readonly result: BotBubbleState;
  };
  "bots:bubbles:setInteractive": {
    readonly args: readonly [interactive: boolean];
    readonly result: void;
  };
  "bots:bubbles:setDragging": {
    readonly args: readonly [dragging: boolean];
    readonly result: void;
  };
  "bots:bubbles:transitionShown": {
    readonly args: readonly [cover: number];
    readonly result: void;
  };
  "bots:bubbles:overlayInfo": {
    readonly args: readonly [];
    readonly result: BotBubbleOverlayInfo;
  };
};

export type BotComputerEndpoints = {
  "botComputers:status": { readonly args: readonly []; readonly result: BotComputersStatus };
  "botComputers:setUp": { readonly args: readonly []; readonly result: BotComputersStatus };
  "botComputers:cancelSetUp": { readonly args: readonly []; readonly result: void };
  "botComputers:updateBase": { readonly args: readonly []; readonly result: BotComputersStatus };
  "botComputers:removeEverything": {
    readonly args: readonly [];
    readonly result: BotComputersStatus;
  };
  "botComputers:updateSettings": {
    readonly args: readonly [patch: unknown];
    readonly result: BotComputersSettings;
  };
  "botComputers:dismissMigrationNotice": {
    readonly args: readonly [];
    readonly result: BotComputersStatus;
  };
  "botComputers:give": {
    readonly args: readonly [botId: string];
    readonly result: BotComputerStatus;
  };
  "botComputers:reset": {
    readonly args: readonly [botId: string, options: { force: boolean }];
    readonly result: BotComputerStatus;
  };
  "botComputers:remove": { readonly args: readonly [botId: string]; readonly result: void };
  "botComputers:stop": { readonly args: readonly [botId: string]; readonly result: void };
  "botComputers:assignComputer": {
    readonly args: readonly [botId: string, target: BotComputerAssignTarget];
    readonly result: BotComputerStatus;
  };
  "botComputers:createComputer": {
    readonly args: readonly [name: string | undefined];
    readonly result: BotComputerVmStatus;
  };
  "botComputers:renameComputer": {
    readonly args: readonly [computerId: string, name: string];
    readonly result: BotComputerVmStatus;
  };
  "botComputers:deleteComputer": {
    readonly args: readonly [computerId: string, options: { force: boolean }];
    readonly result: void;
  };
  "botComputers:resetComputer": {
    readonly args: readonly [computerId: string, options: { force: boolean }];
    readonly result: BotComputerVmStatus;
  };
  "botComputers:viewerGrant": {
    readonly args: readonly [botId: string, options: { start: boolean }];
    readonly result: BotComputerViewerGrant;
  };
  "botComputers:takeOver": {
    readonly args: readonly [botId: string];
    readonly result: BotComputerStatus;
  };
  "botComputers:giveBack": {
    readonly args: readonly [botId: string];
    readonly result: BotComputerStatus;
  };
  "botComputers:pointer": {
    readonly args: readonly [botId: string];
    readonly result: BotComputerPointer | null;
  };
};

export type BotWorkspaceChatEndpoints = {
  "bots:chatPlaces": { readonly args: readonly [botId: string]; readonly result: unknown };
  "bots:setChatPlaces": {
    readonly args: readonly [input: { botId: string; places: unknown[] }];
    readonly result: unknown;
  };
  "bots:startedChats": { readonly args: readonly [botId: string]; readonly result: unknown };
  "bots:stopStartedChat": {
    readonly args: readonly [input: { botId: string; chatId: string }];
    readonly result: unknown;
  };
};

export const BOT_ROUTINE_IPC_GROUP = defineIpcGroup<BotRoutineEndpoints, "bot-routines">(
  "bot-routines",
  {
    "bots:routines:list": "main-window",
    "bots:routines:create": "main-window",
    "bots:routines:update": "main-window",
    "bots:routines:delete": "main-window",
    "bots:routines:runNow": "main-window",
    "bots:routines:stop": "main-window",
    "bots:routineProposals:respond": "main-window",
  },
);

export const BOT_COMPUTER_IPC_GROUP = defineIpcGroup<BotComputerEndpoints, "bot-computers">(
  "bot-computers",
  {
    "botComputers:status": "main-window",
    "botComputers:setUp": "main-window",
    "botComputers:cancelSetUp": "main-window",
    "botComputers:updateBase": "main-window",
    "botComputers:removeEverything": "main-window",
    "botComputers:updateSettings": "main-window",
    "botComputers:dismissMigrationNotice": "main-window",
    "botComputers:give": "main-window",
    "botComputers:reset": "main-window",
    "botComputers:remove": "main-window",
    "botComputers:stop": "main-window",
    "botComputers:assignComputer": "main-window",
    "botComputers:createComputer": "main-window",
    "botComputers:renameComputer": "main-window",
    "botComputers:deleteComputer": "main-window",
    "botComputers:resetComputer": "main-window",
    "botComputers:viewerGrant": "main-window",
    "botComputers:takeOver": "main-window",
    "botComputers:giveBack": "main-window",
    "botComputers:pointer": "main-window",
  },
);

export const BOT_READ_IPC_GROUP = defineIpcGroup<BotReadEndpoints, "bots-read">("bots-read", {
  "bots:list": "main-or-bubble-overlay",
});

export const BOT_IPC_GROUP = defineIpcGroup<BotEndpoints, "bots">("bots", {
  "bots:getAccessNotice": "main-window",
  "bots:acknowledgeAccessNotice": "main-window",
  "bots:acceptFirstBotAccess": "main-window",
  "bots:create": "main-window",
  "bots:getCapabilityCatalog": "main-window",
  "bots:getModelThinkingLevels": "main-window",
  "bots:getBotAccess": "main-window",
  "bots:updateBotAccess": "main-window",
  "bots:get": "main-or-bubble-overlay",
  "bots:getCanonicalPhoto": "main-or-bubble-overlay",
  "bots:sessionState": "main-or-bubble-overlay",
  "bots:send": "main-or-bubble-overlay",
  "bots:resume": "main-or-bubble-overlay",
  "bots:dismiss": "main-or-bubble-overlay",
  "bots:pause": "main-window",
  "bots:unpause": "main-window",
  "bots:withdraw": "main-or-bubble-overlay",
  "bots:stop": "main-or-bubble-overlay",
  "bots:createFromPreset": "main-window",
  "bots:presetBots": "main-window",
  "bots:introduce": "main-window",
  "bots:connections:grant": "main-window",
  "bots:connections:dismiss": "main-window",
  "bots:photo:set": "main-window",
  "bots:photo:remove": "main-window",
  "bots:live:subscribe": "main-or-bubble-overlay",
  "bots:live:unsubscribe": "main-or-bubble-overlay",
  "bots:live:summary": "main-or-bubble-overlay",
  "bots:approve": "main-or-bubble-overlay",
  "bots:pendingApprovals": "main-or-bubble-overlay",
  "bots:answerQuestion": "main-or-bubble-overlay",
  "bots:answerAccessRequest": "main-window",
  "bots:plans:respond": "main-window",
  "bots:answerHandoff": "main-window",
  "bots:openHandoff": "main-window",
  "bots:issues:act": "main-window",
  "bots:issues:list": "main-window",
  "bots:connectorWatches:list": "main-window",
  "bots:connectorWatches:discoverSources": "main-window",
  "bots:connectorWatches:create": "main-window",
  "bots:connectorWatches:update": "main-window",
  "bots:connectorWatches:setEnabled": "main-window",
  "bots:connectorWatches:remove": "main-window",
  "bots:connectorWatches:testCheck": "main-window",
  "bots:connectorWatches:runNow": "main-window",
  "bots:openWork:snapshot": "main-window",
  "bots:openWork:mutate": "main-window",
  "bots:openWork:evidence": "main-window",
  "bots:pendingChanges:retired": "main-window",
  "bots:routineModels:read": "main-window",
  "bots:routineModels:catalog": "main-window",
  "bots:routineModels:runs": "main-window",
  "bots:routineModels:save": "main-window",
  "bots:routineModels:resumeStatus": "main-window",
  "bots:routineModels:directory": "main-window",
  "bots:peers:settings": "main-window",
  "bots:peers:catalog": "main-window",
  "bots:peers:mutate": "main-window",
  "bots:peers:exchanges": "main-window",
  "bots:peers:exchange": "main-window",
  "bots:peers:stop": "main-window",
  "bots:peers:evidence": "main-window",
  "bots:eventRoutines:list": "main-window",
  "bots:eventRoutines:create": "main-window",
  "bots:eventRoutines:update": "main-window",
  "bots:eventRoutines:remove": "main-window",
  "bots:eventRoutines:rotateLink": "main-window",
  "bots:skillProposals:respond": "main-window",
  "bots:settingsChanges:respond": "main-window",
  "bots:learning:get": "main-window",
  "bots:learning:undo": "main-window",
  "bots:learning:undoInChat": "main-window",
  "bots:lessons:respond": "main-window",
  "bots:lessons:remove": "main-window",
  "bots:health:report": "main-window",
  "bots:health:check": "main-window",
  "bots:memory:get": "main-window",
  "bots:memory:edit": "main-window",
  "bots:rules:get": "main-window",
  "bots:rules:update": "main-window",
  "bots:files:list": "main-window",
  "bots:files:read": "main-window",
  "bots:files:readImage": "main-window",
  "bots:files:reveal": "main-window",
  "bots:browser:workspace": "main-window",
  "bots:delete": "main-window",
  "bots:update": "main-window",
});

export const BOT_BUBBLE_IPC_GROUP = defineIpcGroup<BotBubbleEndpoints, "bot-bubbles">(
  "bot-bubbles",
  {
    "bots:bubbles:state": "main-or-bubble-overlay",
    "bots:bubbles:bubble": "main-window",
    "bots:bubbles:close": "main-or-bubble-overlay",
    "bots:bubbles:open": "main-or-bubble-overlay",
    "bots:bubbles:move": "main-or-bubble-overlay",
    "bots:bubbles:bringBack": "main-or-bubble-overlay",
    "bots:bubbles:forgetRecent": "main-window",
    "bots:bubbles:setInteractive": "overlay-only",
    "bots:bubbles:setDragging": "overlay-only",
    "bots:bubbles:transitionShown": "overlay-only",
    "bots:bubbles:overlayInfo": "overlay-only",
  },
);

export const BOT_WORKSPACE_CHAT_IPC_GROUP = defineIpcGroup<
  BotWorkspaceChatEndpoints,
  "bot-workspace-chats"
>("bot-workspace-chats", {
  "bots:chatPlaces": "main-window",
  "bots:setChatPlaces": "main-window",
  "bots:startedChats": "main-window",
  "bots:stopStartedChat": "main-window",
});

export const BOT_ROUTINE_CHANNELS = BOT_ROUTINE_IPC_GROUP.channels;
export const BOT_COMPUTER_CHANNELS = BOT_COMPUTER_IPC_GROUP.channels;
export const BOT_READ_CHANNELS = BOT_READ_IPC_GROUP.channels;
export const BOT_CHANNELS = BOT_IPC_GROUP.channels;
export const BOT_BUBBLE_CHANNELS = BOT_BUBBLE_IPC_GROUP.channels;
export const BOT_WORKSPACE_CHAT_CHANNELS = BOT_WORKSPACE_CHAT_IPC_GROUP.channels;

export interface BotSurfaceLazyGroupOptions<TEvent = unknown> {
  capabilities: Pick<HostPlatformCapabilities, "bots" | "botComputers">;
  registerGroup: (
    descriptor: LazyIpcGroupDescriptor,
    loadRegistrar: () => Promise<() => void>,
  ) => LazyIpcGroup<TEvent>;
  botRoutines: () => Promise<() => void>;
  botRead: () => Promise<() => void>;
  bots: () => Promise<() => void>;
  botBubbles: () => Promise<() => void>;
  botComputers: () => Promise<() => void>;
}

/**
 * Registers Bot IPC lazy forwarders only on platforms whose main-owned host
 * policy supports Bots and/or Apple-silicon Bot computers.
 */
export function registerBotSurfaceLazyGroups<TEvent = unknown>(
  options: BotSurfaceLazyGroupOptions<TEvent>,
): LazyIpcGroup<TEvent>[] {
  const groups: LazyIpcGroup<TEvent>[] = [];

  if (options.capabilities.bots) {
    groups.push(
      options.registerGroup(BOT_ROUTINE_IPC_GROUP, options.botRoutines),
      options.registerGroup(BOT_READ_IPC_GROUP, options.botRead),
      options.registerGroup(BOT_IPC_GROUP, options.bots),
      options.registerGroup(BOT_BUBBLE_IPC_GROUP, options.botBubbles),
    );
  }

  if (options.capabilities.botComputers) {
    groups.push(options.registerGroup(BOT_COMPUTER_IPC_GROUP, options.botComputers));
  }

  return groups;
}
