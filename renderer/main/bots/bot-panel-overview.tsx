// Redesigned Activity overview inside the Bot side panel:
// 1. Suggested routine card (with Hide) when the Bot has no routines yet.
// 2. Routines card with inline enable/disable Switches and click-to-edit.
// 3. Computer preview card (Apple silicon Macs, when the Bot has a Linux computer)
//    with a compact sleeping/active Bot thumbnail; clicking opens the Computer view
//    (and starts it if stopped — never starts automatically).
// 4. Browser card when the Bot's browser has open tabs.
// 5. Workspace card (Memory, Open work, Instructions).
// 6. Recent activity log (isolated live subscription so streamed tokens never
//    re-render sibling cards).

import * as React from "react";
import { useNavigate } from "@tanstack/react-router";
import {
  AlarmClock,
  ChevronRight,
  Clock,
  FileText,
  Globe,
  ListTodo,
  Plus,
  RotateCcw,
} from "lucide-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AidenActivityMark } from "../../components/aiden-activity-mark";
import { AvatarFace } from "../../components/bot-avatar";
import { LiveGuard } from "../../components/live-guard";
import { MemoryCardIcon } from "../../components/memory-card-icon";
import { Button, Switch, Text, toast } from "../../components/ui";
import { returnFocus } from "../../lib/focus-return";
import { botsApi } from "../../lib/ipc-bots";
import { userFacingErrorMessage } from "../../lib/ipc-error";
import { cn } from "../../lib/ui-utils";
import { useBotLiveCommitted } from "../../lib/use-bot-live";
import type { BotRoutine } from "../../../main/services/scheduled-bot-routines";
import type { BotComputerStatus } from "../../shared/bot-computers";
import type { BotTranscriptEntry } from "../../shared/bot-live";
import { BOT_DAILY_CHECKIN_SUGGESTION } from "../../shared/bot-routine-proposals";
import { botWakeUpWhen } from "../../shared/bot-wake-ups";
import type { BotDefinition } from "../../shared/bots";
import { BotPanelActivity } from "./bot-panel-activity";
import type { BotAdvancedSection } from "./bot-panel-context";
import { BotRoutineEditor } from "./bot-routine-editor";
import { botRoutinesKey } from "./bot-routines";
import { botMemoryCount, botMemoryCountLabel, useBotMemory } from "./use-bot-memory";
import { useBotOpenWork } from "./use-bot-open-work";

const SUGGESTED_HIDDEN_KEY_PREFIX = "aiden-agent.bot-panel.suggested-hidden.";

function readSuggestedHidden(botId: string): boolean {
  try {
    return localStorage.getItem(`${SUGGESTED_HIDDEN_KEY_PREFIX}${botId}`) === "true";
  } catch {
    return false;
  }
}

function writeSuggestedHidden(botId: string, hidden: boolean): void {
  try {
    if (hidden) localStorage.setItem(`${SUGGESTED_HIDDEN_KEY_PREFIX}${botId}`, "true");
    else localStorage.removeItem(`${SUGGESTED_HIDDEN_KEY_PREFIX}${botId}`);
  } catch {
    // Per-device preference only.
  }
}

const SECTION_LABEL_CLASS = "text-small font-medium text-secondary";
const CARD_CLASS = "overflow-hidden rounded-card bg-well";
const CARD_ROW_SEPARATOR =
  "relative after:absolute after:inset-x-3.5 after:bottom-0 after:h-px after:bg-separator last:after:hidden";
const ROW_BUTTON_CLASS =
  "bot-panel-row flex w-full min-w-0 items-center gap-3 px-3.5 py-3 text-left outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover focus-visible:bg-list-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-focus-ring motion-reduce:transition-none";

function SectionHeader({
  id,
  title,
  action,
}: {
  id: string;
  title: string;
  action?: React.ReactNode;
}) {
  return (
    <div className="mb-2 flex items-center justify-between gap-2 px-1">
      <h2 id={id} className={SECTION_LABEL_CLASS}>
        {title}
      </h2>
      {action ? <div className="flex items-center gap-1">{action}</div> : null}
    </div>
  );
}

/** Calm status wording for the Computer overview card (matches "Asleep" when stopped). */
export function botComputerOverviewStatus(computer: BotComputerStatus): string {
  switch (computer.state) {
    case "stopped":
      return "Asleep";
    case "running":
      if (computer.controller === "person") return "You’re using it";
      // On a shared computer another Bot may hold the turn; this Bot waits in line.
      if (computer.queuePosition !== undefined)
        return `Waiting its turn (#${computer.queuePosition})`;
      return computer.activity?.trim() || "Running";
    case "starting":
    case "waiting_for_slot":
      return "Starting…";
    case "stopping":
      return "Going to sleep…";
    case "stale":
      return "Needs reset";
  }
}

/** Rounded compact computer preview thumbnail with sleeping Bot + z z when asleep. */
function ComputerPreviewTile({
  avatar,
  state,
}: {
  avatar: BotDefinition["avatar"];
  state: BotComputerStatus["state"];
}) {
  const asleep = state === "stopped" || state === "stopping";
  const starting = state === "starting" || state === "waiting_for_slot";
  const running = state === "running";
  return (
    <span
      aria-hidden="true"
      data-bot-computer-thumbnail={asleep ? "asleep" : running ? "running" : state}
      className="relative grid h-11 w-[72px] shrink-0 place-items-center overflow-hidden rounded-control bg-control"
    >
      {starting ? (
        <AidenActivityMark mark="bounce" size={16} className="text-secondary" />
      ) : (
        <span className={cn("grid size-6 place-items-center", asleep && "opacity-55 grayscale")}>
          <AvatarFace avatar={avatar} small state="idle" />
        </span>
      )}
      {asleep ? (
        <span className="pointer-events-none absolute right-2 top-1 flex items-baseline gap-0.5 font-sans text-[9px] font-semibold leading-none text-tertiary">
          <span className="translate-y-0.5 text-[7px]">z</span>
          <span>z</span>
        </span>
      ) : null}
      {running ? (
        <span className="pointer-events-none absolute right-1.5 top-1.5 size-2 rounded-pill bg-support-green" />
      ) : null}
    </span>
  );
}

type EditingRoutine = BotRoutine | "new" | "suggestion" | null;

function RoutinesOverviewSection({
  bot,
  onOpenAllRoutines,
  fallbackFocus,
}: {
  bot: Pick<BotDefinition, "id" | "name">;
  onOpenAllRoutines(): void;
  fallbackFocus(): HTMLElement | null;
}) {
  const qc = useQueryClient();
  const key = botRoutinesKey(bot.id);
  const routines = useQuery({
    queryKey: key,
    queryFn: () => botsApi.routines.list(bot.id),
  });
  const [suggestedHidden, setSuggestedHidden] = React.useState(() => readSuggestedHidden(bot.id));
  const [editing, setEditingState] = React.useState<EditingRoutine>(null);
  const [editorSession, setEditorSession] = React.useState(0);
  const [togglingIds, setTogglingIds] = React.useState<ReadonlySet<string>>(() => new Set());
  const [cancellingIds, setCancellingIds] = React.useState<ReadonlySet<string>>(() => new Set());
  const togglingRef = React.useRef<Set<string>>(new Set());
  const cancellingRef = React.useRef<Set<string>>(new Set());
  const addButtonRef = React.useRef<HTMLButtonElement>(null);

  React.useEffect(() => {
    setSuggestedHidden(readSuggestedHidden(bot.id));
  }, [bot.id]);

  const openEditor = (next: EditingRoutine) => {
    if (next !== null) setEditorSession((value) => value + 1);
    setEditingState(next);
  };

  const hideSuggested = () => {
    setSuggestedHidden(true);
    writeSuggestedHidden(bot.id, true);
    requestAnimationFrame(() => returnFocus([fallbackFocus], { region: null }));
  };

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

  const cancelWakeUp = async (routine: BotRoutine) => {
    if (cancellingRef.current.has(routine.id)) return;
    cancellingRef.current.add(routine.id);
    setCancellingIds(new Set(cancellingRef.current));
    await qc.cancelQueries({ queryKey: key });
    qc.setQueryData<BotRoutine[]>(key, (current) =>
      current?.filter((row) => row.id !== routine.id),
    );
    requestAnimationFrame(() =>
      returnFocus([() => addButtonRef.current, fallbackFocus], { region: null }),
    );
    try {
      await botsApi.routines.delete({ botId: bot.id, id: routine.id });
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

  const list = routines.data ?? [];
  const headingId = React.useId();

  let content: React.ReactNode = null;
  if (routines.isLoading) {
    content = (
      <section aria-labelledby={headingId}>
        <SectionHeader id={headingId} title="Routines" />
        <div
          role="status"
          aria-label="Loading routines"
          className={cn(CARD_CLASS, "px-3.5 py-3.5")}
        >
          <span className="grid gap-2">
            <span className="h-3 w-32 rounded-pill bg-control motion-safe:animate-pulse" />
            <span className="h-2.5 w-44 max-w-full rounded-pill bg-control motion-safe:animate-pulse" />
          </span>
        </div>
      </section>
    );
  } else if (routines.isError) {
    content = (
      <section aria-labelledby={headingId}>
        <SectionHeader id={headingId} title="Routines" />
        <div
          role="alert"
          className={cn(CARD_CLASS, "flex items-center justify-between gap-3 px-3.5 py-3")}
        >
          <Text as="p" variant="small" color="secondary">
            Couldn’t load routines.
          </Text>
          <Button
            size="small"
            variant="filled"
            onClick={() => {
              void routines.refetch();
              returnFocus([fallbackFocus], { region: null });
            }}
          >
            <RotateCcw /> Try again
          </Button>
        </div>
      </section>
    );
  } else if (list.length === 0) {
    if (!suggestedHidden) {
      content = (
        <section aria-labelledby={headingId} data-bot-suggested>
          <SectionHeader
            id={headingId}
            title="Suggested"
            action={
              <button
                type="button"
                className="rounded-control px-2 py-1 text-small text-secondary outline-none transition-colors duration-(--motion-duration) ease-standard hover:text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-focus-ring motion-reduce:transition-none"
                onClick={hideSuggested}
              >
                Hide
              </button>
            }
          />
          <div className={CARD_CLASS}>
            <button
              type="button"
              className={ROW_BUTTON_CLASS}
              onClick={() => openEditor("suggestion")}
            >
              <Clock aria-hidden="true" className="size-4 shrink-0 text-secondary" />
              <span className="min-w-0 flex-1 truncate text-regular text-primary">
                Create a routine
              </span>
              <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
            </button>
          </div>
        </section>
      );
    }
  } else {
    content = (
      <section aria-labelledby={headingId}>
        <SectionHeader
          id={headingId}
          title="Routines"
          action={
            <>
              <Button
                size="small"
                variant="transparent"
                className="px-2 text-small text-secondary"
                onClick={onOpenAllRoutines}
              >
                All
              </Button>
              <Button
                ref={addButtonRef}
                size="small"
                variant="transparent"
                iconOnly
                aria-label="Add routine"
                title="Add routine"
                onClick={() => openEditor("new")}
              >
                <Plus className="size-3.5" />
              </Button>
            </>
          }
        />
        <div className={CARD_CLASS}>
          <ul aria-label="Routines">
            {list.map((routine) => (
              <li key={routine.id} className={cn(CARD_ROW_SEPARATOR, "flex min-w-0 items-center")}>
                {routine.wakeUp ? (
                  <div className="flex w-full min-w-0 items-center gap-3 px-3.5 py-3">
                    <AlarmClock aria-hidden="true" className="size-4 shrink-0 text-secondary" />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-regular font-medium text-primary">
                        {routine.name}
                        {routine.nextRunAt !== undefined ? (
                          <span className="font-normal text-secondary">
                            {" "}
                            {botWakeUpWhen(routine.nextRunAt, Date.now())}
                          </span>
                        ) : null}
                      </span>
                      <span className="mt-0.5 block truncate text-small text-secondary">
                        {routine.prompt}
                      </span>
                    </span>
                    {routine.enabled || routine.pendingFireCount === 0 ? (
                      <Button
                        size="small"
                        variant="filled"
                        disabled={cancellingIds.has(routine.id)}
                        onClick={() => void cancelWakeUp(routine)}
                      >
                        Cancel
                      </Button>
                    ) : null}
                  </div>
                ) : (
                  <>
                    <button
                      type="button"
                      disabled={togglingIds.has(routine.id)}
                      className="bot-panel-row flex min-w-0 flex-1 items-center gap-3 py-3 pl-3.5 pr-2 text-left outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover focus-visible:bg-list-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-focus-ring disabled:opacity-70 motion-reduce:transition-none"
                      onClick={() => openEditor(routine)}
                    >
                      <Clock aria-hidden="true" className="size-4 shrink-0 text-secondary" />
                      <span className="min-w-0 flex-1">
                        <span className="block truncate text-regular font-medium text-primary">
                          {routine.name}
                        </span>
                        <span className="mt-0.5 block truncate text-small text-secondary">
                          {routine.label}
                        </span>
                        {routine.pendingFireCount > 0 ? (
                          <span className="mt-0.5 block text-small text-status-warning">
                            Finishing an earlier run
                          </span>
                        ) : routine.overdueSince !== undefined ? (
                          <span className="mt-0.5 block text-small text-status-warning">
                            Overdue since {new Date(routine.overdueSince).toLocaleString()}
                          </span>
                        ) : null}
                      </span>
                    </button>
                    <div className="shrink-0 pr-3.5">
                      <Switch
                        checked={routine.enabled}
                        disabled={togglingIds.has(routine.id)}
                        aria-label={`Enable ${routine.name}`}
                        onCheckedChange={(next) => void toggleEnabled(routine, next)}
                      />
                    </div>
                  </>
                )}
              </li>
            ))}
          </ul>
        </div>
      </section>
    );
  }

  return (
    <LiveGuard guard="you">
      {content}
      <BotRoutineEditor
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
          if (!open) openEditor(null);
        }}
        onSaved={placeSaved}
        onDeleted={dropDeleted}
        returnFocus={() => addButtonRef.current ?? fallbackFocus()}
      />
    </LiveGuard>
  );
}

function ComputerOverviewSection({
  bot,
  computer,
  onOpenComputer,
}: {
  bot: Pick<BotDefinition, "id" | "name" | "avatar">;
  computer: BotComputerStatus;
  onOpenComputer(): void;
}) {
  const headingId = React.useId();
  const statusId = React.useId();
  const status = botComputerOverviewStatus(computer);
  // A shared computer is named for itself, not for this Bot.
  const title = computer.shared ? computer.computerName : `${bot.name}’s computer`;
  return (
    <section aria-labelledby={headingId}>
      <SectionHeader id={headingId} title="Computer" />
      <div className={CARD_CLASS}>
        <button
          type="button"
          data-live-guard="you"
          data-bot-computer-card={bot.id}
          aria-label={title}
          aria-describedby={statusId}
          className={cn(ROW_BUTTON_CLASS, "justify-between py-2.5")}
          onClick={onOpenComputer}
        >
          <span className="min-w-0 flex-1">
            <span className="block truncate text-regular font-medium text-primary">{title}</span>
            <span id={statusId} className="mt-0.5 block truncate text-small text-secondary">
              {status}
            </span>
          </span>
          <ComputerPreviewTile avatar={bot.avatar} state={computer.state} />
        </button>
      </div>
    </section>
  );
}

function BrowserOverviewSection({
  bot,
  onOpenBrowser,
}: {
  bot: Pick<BotDefinition, "id" | "name">;
  onOpenBrowser(): void;
}) {
  const headingId = React.useId();
  const statusId = React.useId();
  const title = `${bot.name}’s browser`;
  return (
    <section aria-labelledby={headingId}>
      <SectionHeader id={headingId} title="Browser" />
      <div className={CARD_CLASS}>
        <button
          type="button"
          data-bot-browser-card={bot.id}
          aria-label={title}
          aria-describedby={statusId}
          className={cn(ROW_BUTTON_CLASS, "justify-between py-2.5")}
          onClick={onOpenBrowser}
        >
          <span className="min-w-0 flex-1">
            <span className="block truncate text-regular font-medium text-primary">{title}</span>
            <span id={statusId} className="mt-0.5 block truncate text-small text-secondary">
              Open browser view
            </span>
          </span>
          <span
            aria-hidden="true"
            className="grid h-11 w-[72px] shrink-0 place-items-center rounded-control bg-control text-secondary"
          >
            <Globe className="size-5" />
          </span>
        </button>
      </div>
    </section>
  );
}

function firstInstructionLine(instructions: string): string {
  return (
    instructions
      .trim()
      .split(/\r?\n/u)
      .find((line) => line.trim())
      ?.trim() ?? ""
  );
}

function WorkspaceOverviewSection({
  bot,
  onOpenMemory,
  onOpenRoutines,
  onOpenSettingsSection,
}: {
  bot: BotDefinition;
  onOpenMemory(): void;
  onOpenRoutines(): void;
  onOpenSettingsSection(section: BotAdvancedSection): void;
}) {
  const navigate = useNavigate();
  const headingId = React.useId();
  const memoryDescId = React.useId();
  const openWorkDescId = React.useId();
  const instructionsDescId = React.useId();
  const openWork = useBotOpenWork(bot.id);
  const memory = useBotMemory(bot.id);

  const openWorkCount = openWork.data?.items.filter(
    (item) => item.state === "open" || item.state === "waiting",
  ).length;
  const openWorkValue = openWork.isError
    ? "Unavailable"
    : openWorkCount === undefined
      ? undefined
      : openWorkCount === 0
        ? "None"
        : String(openWorkCount);

  const memoryValue = memory.data
    ? !memory.data.readable
      ? "Couldn’t be read"
      : (() => {
          const count = botMemoryCount(memory.data);
          return count === 0 ? "Nothing yet" : botMemoryCountLabel(count);
        })()
    : undefined;

  const instructionPreview = firstInstructionLine(bot.instructions);

  return (
    <section aria-labelledby={headingId}>
      <SectionHeader id={headingId} title="Workspace" />
      <div className={CARD_CLASS}>
        <button
          type="button"
          aria-label="Memory"
          aria-describedby={memoryValue ? memoryDescId : undefined}
          className={cn(ROW_BUTTON_CLASS, CARD_ROW_SEPARATOR)}
          onClick={onOpenMemory}
        >
          <MemoryCardIcon aria-hidden="true" className="size-4 shrink-0 text-secondary" />
          <span className="min-w-0 flex-1 truncate text-regular text-primary">Memory</span>
          {memoryValue ? (
            <span id={memoryDescId} className="shrink-0 text-small text-secondary">
              {memoryValue}
            </span>
          ) : null}
          <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
        </button>
        <button
          type="button"
          aria-label="Open work"
          aria-describedby={openWorkValue ? openWorkDescId : undefined}
          className={cn(ROW_BUTTON_CLASS, CARD_ROW_SEPARATOR)}
          onClick={() =>
            void navigate({
              to: "/bots/$botId",
              params: { botId: bot.id },
              search: { page: "open-work" },
            })
          }
        >
          <ListTodo aria-hidden="true" className="size-4 shrink-0 text-secondary" />
          <span className="min-w-0 flex-1 truncate text-regular text-primary">Open work</span>
          {openWorkValue ? (
            <span id={openWorkDescId} className="shrink-0 text-small text-secondary">
              {openWorkValue}
            </span>
          ) : null}
          <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
        </button>
        <button
          type="button"
          className={cn(ROW_BUTTON_CLASS, CARD_ROW_SEPARATOR)}
          onClick={onOpenRoutines}
        >
          <Clock aria-hidden="true" className="size-4 shrink-0 text-secondary" />
          <span className="min-w-0 flex-1 truncate text-regular text-primary">
            Routines & watches
          </span>
          <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
        </button>
        <button
          type="button"
          aria-label="Instructions"
          aria-describedby={instructionPreview ? instructionsDescId : undefined}
          className={cn(ROW_BUTTON_CLASS, CARD_ROW_SEPARATOR)}
          onClick={() => onOpenSettingsSection("instructions")}
        >
          <FileText aria-hidden="true" className="size-4 shrink-0 text-secondary" />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-regular text-primary">Instructions</span>
            {instructionPreview ? (
              <span
                id={instructionsDescId}
                className="mt-0.5 block truncate text-small text-secondary"
              >
                {instructionPreview}
              </span>
            ) : null}
          </span>
          <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
        </button>
      </div>
    </section>
  );
}

const MemoBotPanelActivity = React.memo(BotPanelActivity);
const NO_ENTRIES: readonly BotTranscriptEntry[] = [];

/**
 * Owns its read of the Bot's live conversation so live events re-render only
 * the activity log and never the overview cards above or sibling views.
 */
function RecentActivitySection({
  botId,
  botName,
  liveHere,
  fallbackFocus,
}: {
  botId: string;
  botName: string;
  liveHere: boolean;
  fallbackFocus(): HTMLElement | null;
}) {
  const live = useBotLiveCommitted(liveHere ? botId : undefined);
  const reload = live.reload;
  const headingId = React.useId();
  const handleRetry = React.useCallback(() => {
    reload();
    returnFocus([fallbackFocus], { region: null });
  }, [fallbackFocus, reload]);
  return (
    <section aria-labelledby={headingId}>
      <SectionHeader id={headingId} title="Recent activity" />
      <MemoBotPanelActivity
        botName={botName}
        entries={live.snapshot?.entries ?? NO_ENTRIES}
        running={live.snapshot?.state.kind === "running"}
        loading={liveHere && live.snapshot === null && !live.failed}
        failed={live.snapshot === null && live.failed}
        onRetry={handleRetry}
      />
    </section>
  );
}

export function BotPanelOverview({
  bot,
  liveHere,
  computer,
  browserShown,
  onOpenComputer,
  onOpenBrowser,
  onOpenMemory,
  onOpenRoutines,
  onOpenSettingsSection,
  fallbackFocus,
}: {
  bot: BotDefinition;
  liveHere: boolean;
  computer: BotComputerStatus | undefined;
  browserShown: boolean;
  onOpenComputer(): void;
  onOpenBrowser(): void;
  onOpenMemory(): void;
  onOpenRoutines(): void;
  onOpenSettingsSection(section: BotAdvancedSection): void;
  fallbackFocus(): HTMLElement | null;
}) {
  const containerRef = React.useRef<HTMLDivElement>(null);
  const resolveFallback = React.useCallback(
    () =>
      containerRef.current?.querySelector<HTMLElement>("button:not([disabled])") ?? fallbackFocus(),
    [fallbackFocus],
  );
  return (
    <div ref={containerRef} className="flex flex-col gap-5">
      <RoutinesOverviewSection
        bot={bot}
        onOpenAllRoutines={onOpenRoutines}
        fallbackFocus={resolveFallback}
      />
      {computer ? (
        <ComputerOverviewSection bot={bot} computer={computer} onOpenComputer={onOpenComputer} />
      ) : null}
      {browserShown ? <BrowserOverviewSection bot={bot} onOpenBrowser={onOpenBrowser} /> : null}
      <WorkspaceOverviewSection
        bot={bot}
        onOpenMemory={onOpenMemory}
        onOpenRoutines={onOpenRoutines}
        onOpenSettingsSection={onOpenSettingsSection}
      />
      <RecentActivitySection
        botId={bot.id}
        botName={bot.name}
        liveHere={liveHere}
        fallbackFocus={fallbackFocus}
      />
    </div>
  );
}
