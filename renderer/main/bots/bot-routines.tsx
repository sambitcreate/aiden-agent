import * as React from "react";
import { AlarmClock, CalendarClock, ChevronRight, Clock, Plus, RotateCcw } from "lucide-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Button, Callout, FieldRowButton, Switch, Text, toast } from "../../components/ui";
import { returnFocus } from "../../lib/focus-return";
import { botsApi } from "../../lib/ipc-bots";
import { userFacingErrorMessage } from "../../lib/ipc-error";
import { botWakeUpWhen } from "../../shared/bot-wake-ups";
import { queryKeys } from "../../lib/queries";
import { buildFixBotRoutinePrompt } from "../../lib/scheduled-task-view";
import type { BotRoutine } from "../../../main/services/scheduled-bot-routines";
import type { BotDefinition } from "../../shared/bots";
import type { BotActiveRoutine } from "../../shared/bot-live";
import { formatBotRoutineLabel } from "../../shared/bot-routine-label";
import { BOT_DAILY_CHECKIN_SUGGESTION } from "../../shared/bot-routine-proposals";
import { cn } from "../../lib/ui-utils";
import { BotRoutineModelButton } from "./bot-routine-models";
import { BotRoutineEditor } from "./bot-routine-editor";

export const botRoutinesKey = queryKeys.botRoutines;

export type EditingBotRoutine = BotRoutine | "new" | "suggestion" | null;

export function routineHasError(routine: Pick<BotRoutine, "lastError" | "lastResult">): boolean {
  return Boolean(routine.lastError) || routine.lastResult === "error";
}

export function canCancelWakeUp(
  routine: Pick<BotRoutine, "enabled" | "pendingFireCount">,
): boolean {
  // A wake-up turned off before it fired can still be cancelled; one mid-fire can't.
  // Cancel sends the row's updatedAt, so main refuses if it changed since this snapshot.
  return routine.enabled || routine.pendingFireCount === 0;
}

export function useScheduledBotRoutines({
  bot,
  cancelFocusTargets,
  onFixWithAiden,
}: {
  bot: Pick<BotDefinition, "id" | "name">;
  cancelFocusTargets: ReadonlyArray<() => HTMLElement | null>;
  onFixWithAiden?: (prompt: string, routine: BotRoutine) => void | Promise<void>;
}) {
  const qc = useQueryClient();
  const key = botRoutinesKey(bot.id);
  const routines = useQuery({
    queryKey: key,
    queryFn: () => botsApi.routines.list(bot.id),
  });
  const [editing, setEditingState] = React.useState<EditingBotRoutine>(null);
  const [editorSession, setEditorSession] = React.useState(0);
  const [togglingIds, setTogglingIds] = React.useState<ReadonlySet<string>>(() => new Set());
  const [cancellingIds, setCancellingIds] = React.useState<ReadonlySet<string>>(() => new Set());
  const [fixingIds, setFixingIds] = React.useState<ReadonlySet<string>>(() => new Set());
  const togglingRef = React.useRef<Set<string>>(new Set());
  const cancellingRef = React.useRef<Set<string>>(new Set());
  const fixingRef = React.useRef<Set<string>>(new Set());
  const [cancelFocusTick, setCancelFocusTick] = React.useState(0);
  const cancelFocusTargetsRef = React.useRef(cancelFocusTargets);
  cancelFocusTargetsRef.current = cancelFocusTargets;
  const list = routines.data ?? [];

  // Runs once per cancel just after the optimistic removal commits. A refusal or a
  // refetch can commit again before the frame, so the frame is never cancelled.
  React.useEffect(() => {
    if (cancelFocusTick === 0) return;
    requestAnimationFrame(() => returnFocus(cancelFocusTargetsRef.current, { region: null }));
  }, [cancelFocusTick]);

  const setEditing = (next: EditingBotRoutine) => {
    if (next !== null) setEditorSession((value) => value + 1);
    setEditingState(next);
  };

  // The editor's answer is placed in the list at once; the reread follows in the background.
  const placeSaved = (saved: BotRoutine) => {
    void qc.cancelQueries({ queryKey: key });
    qc.setQueryData<BotRoutine[]>(key, (current) => {
      const rows = current ?? [];
      return rows.some((row) => row.id === saved.id)
        ? rows.map((row) => (row.id === saved.id ? saved : row))
        : [...rows, saved];
    });
    void qc.invalidateQueries({ queryKey: key });
  };

  const dropDeleted = (id: string) => {
    void qc.cancelQueries({ queryKey: key });
    qc.setQueryData<BotRoutine[]>(key, (current) => current?.filter((row) => row.id !== id));
    void qc.invalidateQueries({ queryKey: key });
  };

  const toggleEnabled = async (routine: BotRoutine, enabled: boolean) => {
    if (togglingRef.current.has(routine.id)) return;
    togglingRef.current.add(routine.id);
    setTogglingIds(new Set(togglingRef.current));
    await qc.cancelQueries({ queryKey: key });
    qc.setQueryData<BotRoutine[]>(key, (current) =>
      current?.map((row) => (row.id === routine.id ? { ...row, enabled } : row)),
    );
    try {
      const saved = await botsApi.routines.update({
        botId: bot.id,
        id: routine.id,
        expectedUpdatedAt: routine.updatedAt,
        enabled,
      });
      placeSaved(saved);
    } catch (error) {
      qc.setQueryData<BotRoutine[]>(key, (current) =>
        current?.map((row) =>
          row.id === routine.id && row.updatedAt === routine.updatedAt
            ? { ...row, enabled: routine.enabled }
            : row,
        ),
      );
      toast.error(userFacingErrorMessage(error, `Aiden couldn’t update ${routine.name}.`));
    } finally {
      togglingRef.current.delete(routine.id);
      setTogglingIds(new Set(togglingRef.current));
      void qc.invalidateQueries({ queryKey: key });
    }
  };

  // A wake-up the Bot set for itself has no editor: Cancel is the one action.
  // It leaves the list at once and comes back if main refuses.
  const cancelWakeUp = async (routine: BotRoutine) => {
    if (cancellingRef.current.has(routine.id)) return;
    cancellingRef.current.add(routine.id);
    setCancellingIds(new Set(cancellingRef.current));
    await qc.cancelQueries({ queryKey: key });
    qc.setQueryData<BotRoutine[]>(key, (current) =>
      current?.filter((row) => row.id !== routine.id),
    );
    setCancelFocusTick((value) => value + 1);
    try {
      await botsApi.routines.delete({
        botId: bot.id,
        id: routine.id,
        expectedUpdatedAt: routine.updatedAt,
      });
    } catch (error) {
      qc.setQueryData<BotRoutine[]>(key, (current) => {
        const rows = current ?? [];
        return rows.some((row) => row.id === routine.id) ? rows : [...rows, routine];
      });
      toast.error(userFacingErrorMessage(error, "Aiden couldn’t cancel that wake-up."));
    } finally {
      cancellingRef.current.delete(routine.id);
      setCancellingIds(new Set(cancellingRef.current));
      void qc.invalidateQueries({ queryKey: key });
    }
  };

  const fixRoutine = async (routine: BotRoutine) => {
    if (fixingRef.current.has(routine.id)) return;
    fixingRef.current.add(routine.id);
    setFixingIds(new Set(fixingRef.current));
    const prompt = buildFixBotRoutinePrompt(routine);
    try {
      if (onFixWithAiden) {
        await onFixWithAiden(prompt, routine);
      } else {
        const requestId =
          typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
            ? crypto.randomUUID()
            : `fix-${routine.id}-${Date.now()}`;
        await botsApi.send({ botId: bot.id, text: prompt, requestId });
        toast.success(`Asked ${bot.name} to fix ${routine.name}.`);
      }
    } catch (error) {
      toast.error(
        userFacingErrorMessage(error, `Aiden couldn’t send the fix request for ${routine.name}.`),
      );
    } finally {
      fixingRef.current.delete(routine.id);
      setFixingIds(new Set(fixingRef.current));
    }
  };

  return {
    routines,
    list,
    editing,
    editorSession,
    setEditing,
    togglingIds,
    cancellingIds,
    fixingIds,
    placeSaved,
    dropDeleted,
    toggleEnabled,
    cancelWakeUp,
    fixRoutine,
  };
}

export function BotWakeUpRow({
  routine,
  cancelling,
  onCancel,
  className = "flex w-full min-w-0 items-center gap-3 px-4 py-3",
  titleClassName = "text-strong",
  showError = false,
  fixing = false,
  onFix,
}: {
  routine: BotRoutine;
  cancelling: boolean;
  onCancel: (routine: BotRoutine) => void;
  className?: string;
  titleClassName?: string;
  showError?: boolean;
  fixing?: boolean;
  onFix?: (routine: BotRoutine) => void;
}) {
  const hasError = routineHasError(routine);
  const cancelButton = canCancelWakeUp(routine) ? (
    <Button size="small" variant="filled" disabled={cancelling} onClick={() => onCancel(routine)}>
      Cancel
    </Button>
  ) : null;

  return (
    <div className={className}>
      <AlarmClock aria-hidden="true" className="size-4 shrink-0 text-secondary" />
      <span className="min-w-0 flex-1">
        <span className={cn("block truncate font-medium text-primary", titleClassName)}>
          {routine.name}
          {routine.nextRunAt !== undefined ? (
            <span className="font-normal text-secondary">
              {" "}
              {botWakeUpWhen(routine.nextRunAt, Date.now())}
            </span>
          ) : null}
        </span>
        <span className="mt-0.5 block truncate text-small text-secondary">{routine.prompt}</span>
        {showError && routine.lastError ? (
          <span className="mt-0.5 block truncate text-small text-status-red">
            {routine.lastError}
          </span>
        ) : null}
      </span>
      {onFix ? (
        <div className="flex shrink-0 items-center gap-1.5">
          {hasError ? (
            <Button
              size="small"
              variant="filled"
              aria-label={`Fix ${routine.name} with Aiden`}
              disabled={fixing}
              onClick={() => onFix(routine)}
            >
              Fix with Aiden
            </Button>
          ) : null}
          {cancelButton}
        </div>
      ) : (
        cancelButton
      )}
    </div>
  );
}

export function BotRoutineRowSummary({
  routine,
  titleClassName = "text-strong",
  showError = false,
  running = false,
}: {
  routine: BotRoutine;
  titleClassName?: string;
  showError?: boolean;
  running?: boolean;
}) {
  return (
    <>
      <Clock aria-hidden="true" className="size-4 shrink-0 text-secondary" />
      <span className="min-w-0 flex-1">
        <span className={cn("block truncate font-medium text-primary", titleClassName)}>
          {routine.name}
        </span>
        <span className="mt-0.5 block truncate text-small text-secondary">{routine.label}</span>
        {running ? (
          <span className="mt-0.5 block text-small text-primary">Running</span>
        ) : routine.pendingFireCount > 0 ? (
          <span className="mt-0.5 block text-small text-status-warning">
            Finishing an earlier run
          </span>
        ) : routine.overdueSince !== undefined ? (
          <span className="mt-0.5 block text-small text-status-warning">
            Overdue since {new Date(routine.overdueSince).toLocaleString()}
          </span>
        ) : null}
        {showError && routine.lastError ? (
          <span className="mt-0.5 block truncate text-small text-status-red">
            {routine.lastError}
          </span>
        ) : null}
      </span>
    </>
  );
}

export function BotRoutineEnableSwitch({
  routine,
  disabled,
  onToggle,
}: {
  routine: BotRoutine;
  disabled: boolean;
  onToggle: (routine: BotRoutine, enabled: boolean) => void;
}) {
  return (
    <Switch
      checked={routine.enabled}
      disabled={disabled}
      aria-label={`Enable ${routine.name}`}
      onCheckedChange={(next) => onToggle(routine, next)}
    />
  );
}

export function ScheduledBotRoutineEditor({
  bot,
  editing,
  editorSession,
  onClose,
  onSaved,
  onDeleted,
  returnFocus: getReturnFocus,
}: {
  bot: Pick<BotDefinition, "id" | "name">;
  editing: EditingBotRoutine;
  editorSession: number;
  onClose: () => void;
  onSaved: (routine: BotRoutine) => void;
  onDeleted: (id: string) => void;
  returnFocus: () => HTMLElement | null;
}) {
  return (
    <BotRoutineEditor
      // Each opening starts a fresh form from the routine it edits (or a blank one).
      key={editorSession}
      bot={bot}
      {...(editing && typeof editing === "object" ? { routine: editing } : {})}
      {...(editing === "suggestion"
        ? {
            draft: {
              name: BOT_DAILY_CHECKIN_SUGGESTION.name,
              prompt: BOT_DAILY_CHECKIN_SUGGESTION.prompt,
              schedule: BOT_DAILY_CHECKIN_SUGGESTION.schedule,
            },
          }
        : {})}
      open={editing !== null}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      onSaved={onSaved}
      onDeleted={onDeleted}
      returnFocus={getReturnFocus}
    />
  );
}

/**
 * The Bot's routines: one row per routine, and "+ Add routine". With no
 * routines yet, "Try a daily check-in" opens the editor prefilled; nothing is
 * created until the person saves it.
 */
export function BotRoutines({
  bot,
  compact = false,
  activeRoutines,
  onStopRoutine,
  onFixWithAiden,
}: {
  bot: Pick<BotDefinition, "id" | "name">;
  /** The side panel's narrower column: the same smaller heading as Memory there. */
  compact?: boolean;
  /** Currently running isolated routines for this Bot. */
  activeRoutines?: readonly BotActiveRoutine[];
  /** Optional override for stopping a running routine; defaults to `botsApi.routines.stop`. */
  onStopRoutine?: (routineId: string) => void | Promise<void>;
  /** Optional handler for one-click repair of a failing routine; defaults to sending to the Bot chat. */
  onFixWithAiden?: (prompt: string, routine: BotRoutine) => void | Promise<void>;
}) {
  const sectionRef = React.useRef<HTMLElement>(null);
  const addButtonRef = React.useRef<HTMLButtonElement>(null);
  const [stoppingIds, setStoppingIds] = React.useState<ReadonlySet<string>>(() => new Set());
  const activeRoutineIds = React.useMemo(
    () => new Set((activeRoutines ?? []).map((item) => item.routineId)),
    [activeRoutines],
  );
  const stopRoutine = async (routine: BotRoutine) => {
    if (stoppingIds.has(routine.id)) return;
    setStoppingIds((prev) => new Set(prev).add(routine.id));
    try {
      if (onStopRoutine) await onStopRoutine(routine.id);
      else await botsApi.routines.stop(bot.id, routine.id);
    } catch (error) {
      toast.error(userFacingErrorMessage(error, `Aiden couldn’t stop ${routine.name}.`));
    } finally {
      setStoppingIds((prev) => {
        const next = new Set(prev);
        next.delete(routine.id);
        return next;
      });
    }
  };
  const {
    routines,
    list,
    editing,
    editorSession,
    setEditing,
    togglingIds,
    cancellingIds,
    fixingIds,
    placeSaved,
    dropDeleted,
    toggleEnabled,
    cancelWakeUp,
    fixRoutine,
  } = useScheduledBotRoutines({
    bot,
    cancelFocusTargets: [() => addButtonRef.current, () => sectionRef.current],
    onFixWithAiden,
  });

  const titleId = `routines-${bot.id}`;
  const rowSeparator =
    "relative after:pointer-events-none after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator";

  return (
    <section
      ref={sectionRef}
      tabIndex={-1}
      aria-labelledby={titleId}
      className={compact ? "settings-group mb-5 outline-none" : "settings-group mb-7 outline-none"}
    >
      {compact ? (
        <h3
          id={titleId}
          className="settings-group-title mb-2 px-4 text-strong font-medium text-primary"
        >
          Scheduled
        </h3>
      ) : (
        <h2
          id={titleId}
          className="settings-group-title mb-3 px-4 text-large-strong font-medium text-primary"
        >
          Routines
        </h2>
      )}
      <div className="settings-group-card overflow-hidden rounded-card bg-well">
        {routines.isLoading ? (
          <div
            role="status"
            aria-label="Loading routines"
            className="relative px-4 py-3 after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator"
          >
            <span className="grid gap-2">
              <span className="h-3 w-36 rounded-pill bg-control motion-safe:animate-pulse" />
              <span className="h-2.5 w-48 max-w-full rounded-pill bg-control motion-safe:animate-pulse" />
            </span>
          </div>
        ) : routines.isError ? (
          <div className="relative p-3 after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator">
            <Callout
              color="red"
              role="alert"
              className="flex flex-wrap items-center justify-between gap-3"
            >
              <Text as="p" variant="small" color="status-red">
                Aiden couldn’t load {bot.name}’s routines.
              </Text>
              <Button
                size="small"
                variant="filled"
                onClick={() => {
                  void routines.refetch();
                  returnFocus([() => addButtonRef.current, () => sectionRef.current], {
                    region: null,
                  });
                }}
              >
                <RotateCcw /> Try again
              </Button>
            </Callout>
          </div>
        ) : list.length === 0 ? (
          <>
            <Text
              as="p"
              variant="small"
              color="secondary"
              className="relative px-4 py-3 after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator"
            >
              No routines yet. A routine has {bot.name} check in on a schedule.
            </Text>
            <FieldRowButton
              className="bot-panel-row min-h-0 first:rounded-t-none!"
              leading={<CalendarClock aria-hidden="true" className="size-4" />}
              title="Try a daily check-in"
              description={formatBotRoutineLabel(BOT_DAILY_CHECKIN_SUGGESTION.schedule)}
              trailing={<ChevronRight aria-hidden="true" className="size-4 text-tertiary" />}
              onClick={() => setEditing("suggestion")}
            />
          </>
        ) : (
          <ul aria-label="Routines">
            {list.map((routine, index) => {
              const hasError = routineHasError(routine);
              return (
                <li key={routine.id} className={`${rowSeparator} flex min-w-0 items-center`}>
                  {routine.wakeUp ? (
                    <BotWakeUpRow
                      routine={routine}
                      cancelling={cancellingIds.has(routine.id)}
                      onCancel={(item) => void cancelWakeUp(item)}
                      showError
                      fixing={fixingIds.has(routine.id)}
                      onFix={(item) => void fixRoutine(item)}
                    />
                  ) : (
                    <FieldRowButton
                      disabled={togglingIds.has(routine.id)}
                      className={
                        index === 0
                          ? "bot-panel-row min-h-0 flex-1 pr-2 first:rounded-tr-none! last:rounded-b-none! after:hidden"
                          : "bot-panel-row min-h-0 flex-1 pr-2 first:rounded-t-none! last:rounded-b-none! after:hidden"
                      }
                      onClick={() => setEditing(routine)}
                    >
                      <BotRoutineRowSummary
                        routine={routine}
                        showError
                        running={activeRoutineIds.has(routine.id)}
                      />
                    </FieldRowButton>
                  )}
                  {!routine.wakeUp ? (
                    <div className="flex shrink-0 items-center gap-1 pr-3">
                      {activeRoutineIds.has(routine.id) ? (
                        <Button
                          size="small"
                          variant="filled"
                          aria-label={`Stop ${routine.name}`}
                          disabled={stoppingIds.has(routine.id)}
                          onClick={() => void stopRoutine(routine)}
                        >
                          {stoppingIds.has(routine.id) ? "Stopping…" : "Stop"}
                        </Button>
                      ) : null}
                      {hasError ? (
                        <Button
                          size="small"
                          variant="filled"
                          aria-label={`Fix ${routine.name} with Aiden`}
                          disabled={fixingIds.has(routine.id)}
                          onClick={() => void fixRoutine(routine)}
                        >
                          Fix with Aiden
                        </Button>
                      ) : null}
                      <BotRoutineModelButton
                        botId={bot.id}
                        routineId={routine.id}
                        routineName={routine.name}
                      />
                      <BotRoutineEnableSwitch
                        routine={routine}
                        disabled={togglingIds.has(routine.id)}
                        onToggle={(item, next) => void toggleEnabled(item, next)}
                      />
                    </div>
                  ) : null}
                </li>
              );
            })}
          </ul>
        )}
        <FieldRowButton
          ref={addButtonRef}
          className="bot-panel-row min-h-0 first:rounded-t-none! after:hidden"
          onClick={() => setEditing("new")}
        >
          <Plus aria-hidden="true" className="size-4 shrink-0 text-secondary" />
          <span className="text-regular text-primary">Add routine</span>
        </FieldRowButton>
      </div>
      <ScheduledBotRoutineEditor
        bot={bot}
        editing={editing}
        editorSession={editorSession}
        onClose={() => setEditing(null)}
        onSaved={placeSaved}
        onDeleted={dropDeleted}
        returnFocus={() => addButtonRef.current ?? sectionRef.current}
      />
    </section>
  );
}
