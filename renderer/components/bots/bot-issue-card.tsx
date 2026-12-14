// A "Needs you" issue the host raised for this Bot (plan F2): what happened,
// why it matters in one line, and up to two actions. It waits in the chat's
// Needs-you slot above the composer while open, and leaves once settled, so
// the conversation never collects cards nobody can answer (as on the phones).

import * as React from "react";
import { CircleAlert, Clock, Pause } from "lucide-react";
import { Button } from "../ui";
import { BotNoticeCard, type BotNoticeTone } from "./bot-notice-card";
import type { BotIssue, BotIssueAction, BotIssueKind } from "../../shared/bot-issues";

const KIND_LOOK: Record<BotIssueKind, { icon: React.ReactNode; tone: BotNoticeTone }> = {
  preflight_failed: { icon: <CircleAlert />, tone: "warning" },
  routine_failed: { icon: <CircleAlert />, tone: "red" },
  routine_paused: { icon: <Pause />, tone: "neutral" },
  run_stalled: { icon: <Clock />, tone: "warning" },
  access_needed: { icon: <CircleAlert />, tone: "warning" },
};

type SettingsSection = Extract<BotIssueAction, { kind: "open_settings" }>["section"];

const SETTINGS_LABEL: Record<SettingsSection, string> = {
  model: "Choose a model",
  access: "Review access",
  connections: "Open connections",
  providers: "Open Providers",
};

/** The button's words; the shared Button primitive keeps its focus ring. */
export function botIssueActionLabel(action: BotIssueAction): string {
  switch (action.kind) {
    case "open_settings":
      return SETTINGS_LABEL[action.section];
    case "resume_routine":
      return "Resume routine";
    case "stop_run":
      return "Stop run";
    case "keep_waiting":
      return "Keep waiting";
    case "open_chat":
      return "Open chat";
    case "allow_folder":
      return "Allow this folder";
    case "dismiss_access":
      return "Not now";
  }
}

function actionKey(action: BotIssueAction): string {
  switch (action.kind) {
    case "resume_routine":
      return `resume:${action.routineId}`;
    case "open_settings":
      return `settings:${action.section}`;
    default:
      return action.kind;
  }
}

export const BOT_DISMISSED_UNKNOWN_COST_HINT =
  "The interrupted run was dismissed before its provider charge could be confirmed. Send a new message when you’re ready to review and confirm it.";

export function BotIssueCard({
  issue,
  onAct,
  inChat = false,
  onResumeRun,
}: {
  issue: Pick<BotIssue, "kind" | "title" | "body" | "actions"> & { dedupeKey?: string };
  /** Carries out one offered action; rejects so the buttons come back. */
  onAct(action: BotIssueAction): Promise<void> | void;
  /** True when shown inside the Bot's own chat, where "Open chat" would be a no-op. */
  inChat?: boolean;
  /** Offered in place of "Open chat" for an interrupted run's review card inside chat. */
  onResumeRun?(): Promise<void> | void;
}) {
  // The answer shows at once; the live transcript confirms it moments later.
  const [busy, setBusy] = React.useState<string | null>(null);
  const look = KIND_LOOK[issue.kind];

  const hasOpenChat = issue.actions.some((action) => action.kind === "open_chat");
  const visibleActions = inChat
    ? issue.actions.filter((action) => action.kind !== "open_chat")
    : issue.actions;
  const isExecutionCost = issue.dedupeKey?.startsWith("execution-cost:") === true;
  const isExecutionIssue = isExecutionCost || issue.dedupeKey?.startsWith("execution:") === true;
  const showResume = inChat && hasOpenChat && isExecutionIssue && onResumeRun !== undefined;
  const showDismissedCostHint =
    inChat && hasOpenChat && isExecutionCost && onResumeRun === undefined;

  const act = async (action: BotIssueAction) => {
    if (busy !== null) return;
    setBusy(actionKey(action));
    try {
      await onAct(action);
    } catch {
      // The caller reports the failure; the card stays answerable.
    } finally {
      setBusy(null);
    }
  };

  const resume = async () => {
    if (busy !== null || !onResumeRun) return;
    setBusy("resume_run");
    try {
      await onResumeRun();
    } catch {
      // The caller reports the failure; the card stays answerable.
    } finally {
      setBusy(null);
    }
  };

  return (
    <BotNoticeCard
      label={issue.title}
      icon={look.icon}
      iconTone={look.tone}
      title={issue.title}
      actions={
        visibleActions.length > 0 || showResume ? (
          <>
            {visibleActions.map((action, index) => (
              <Button
                key={actionKey(action)}
                variant={
                  !showResume && index === visibleActions.length - 1 ? "accent" : "transparent"
                }
                size="small"
                disabled={busy !== null}
                onClick={() => void act(action)}
              >
                {busy === actionKey(action) ? "Working…" : botIssueActionLabel(action)}
              </Button>
            ))}
            {showResume ? (
              <Button
                variant="accent"
                size="small"
                disabled={busy !== null}
                onClick={() => void resume()}
              >
                {busy === "resume_run" ? "Working…" : "Resume"}
              </Button>
            ) : null}
          </>
        ) : undefined
      }
    >
      {issue.body ? <p className="whitespace-pre-wrap">{issue.body}</p> : null}
      {showDismissedCostHint ? (
        <p className="mt-1 text-secondary">{BOT_DISMISSED_UNKNOWN_COST_HINT}</p>
      ) : null}
    </BotNoticeCard>
  );
}
