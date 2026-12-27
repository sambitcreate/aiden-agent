import * as React from "react";
import { ScheduledTaskLinkPanel } from "./scheduled-task-link-panel";
import { LiveGuard } from "./live-guard";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import {
  Bell,
  CalendarClock,
  ChevronDown,
  CircleGauge,
  Clock3,
  Code2,
  FileClock,
  Folder,
  MessageSquare,
  MoreHorizontal,
  Play,
  Radio,
  ShieldCheck,
  SlidersHorizontal,
  Trash2,
  Wrench,
  X,
} from "lucide-react";
import {
  AlertDialog,
  Badge,
  Button,
  Callout,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  EmptyState,
  Input,
  Popover,
  PopoverContent,
  PopoverTrigger,
  ScrollArea,
  Separator,
  Switch,
  Text,
  toast,
  type BadgeColor,
} from "./ui";
import { ListSearchField } from "./list-search-field";
import { Segmented } from "./ui-primitives";
import { ScheduledTaskEditor } from "./scheduled-task-editor";
import { requestAssistantAutomationComposer } from "../lib/assistant-dock";
import { scheduleApi } from "../lib/ipc-schedule";
import { botsApi } from "../lib/ipc-bots";
import { queryKeys, useChats, useProviders, useSettings } from "../lib/queries";
import { useAllBotRoutines } from "../lib/queries-bots";
import { useMcpServers } from "../lib/queries-settings";
import { useScheduledTasks, useScheduledTaskSettings } from "../lib/queries-schedule";
import {
  buildFixScheduledTaskPrompt,
  filterScheduledTasks,
  formatExpiryLabel,
  formatNextRun,
  formatOneShotSchedule,
  formatSchedule,
  formatTaskWhen,
  scheduledTaskProviderPin,
  scheduledTaskStatus,
  type ScheduledTaskTab,
} from "../lib/scheduled-task-view";
import { readModelSelection } from "../lib/use-model-selection";
import { useActiveWorkspace } from "../lib/workspace-context";
import { useAppCapabilities } from "../lib/app-capabilities";
import type { HiddenModelsByProvider } from "../shared/model-visibility";
import type {
  McpServer,
  Provider,
  ScheduledTask,
  ScheduledTaskInput,
  ScheduledTaskSettings,
} from "../lib/types";

const TEMPLATES: Array<{
  name: string;
  description: string;
  cron: string;
  prompt: string;
  icon: React.ComponentType<{ className?: string }>;
}> = [
  {
    name: "Daily brief",
    description: "Summarize the workspace each weekday morning.",
    cron: "0 8 * * 1-5",
    prompt: "Summarize the important changes and open work in this workspace.",
    icon: CalendarClock,
  },
  {
    name: "Weekly review",
    description: "Review progress and risks every Friday afternoon.",
    cron: "0 16 * * 5",
    prompt: "Review this week's work, unresolved risks, and the best next actions.",
    icon: CircleGauge,
  },
  {
    name: "Follow-up monitor",
    description: "Check for noteworthy updates every weekday.",
    cron: "0 9 * * 1-5",
    prompt: "Check this workspace for noteworthy updates and alert me only when action is needed.",
    icon: FileClock,
  },
];

const TASK_TABS = ["all", "active", "paused"] as const;

function taskInput(task: ScheduledTask, mcpServers: McpServer[]): ScheduledTaskInput {
  return {
    id: task.id,
    name: task.name,
    enabled: task.enabled,
    mode: task.mode,
    cron: task.cron,
    ...(task.trigger ? { trigger: task.trigger } : {}),
    ...(task.runAt !== undefined ? { runAt: task.runAt } : {}),
    ...(task.expiresAt !== undefined ? { expiresAt: task.expiresAt } : {}),
    ...(task.precheck ? { precheck: task.precheck } : {}),
    timezone: task.timezone,
    workspaceId: task.workspaceId,
    providerId: task.providerId,
    model: task.model,
    prompt: task.prompt,
    script: task.script,
    permission: task.permission,
    mcpServerIds:
      task.mcpServerIds ??
      (task.mode === "llm" &&
      task.permission === "full" &&
      task.executionProfile === undefined &&
      !task.workspaceId
        ? mcpServers.filter((server) => server.enabled).map((server) => server.id)
        : []),
    webSearchEnabled: task.webSearchEnabled ?? false,
    notify: task.notify,
  };
}

function newTask(
  settings: ScheduledTaskSettings | undefined,
  workspaceId: string | undefined,
  mcpServers: McpServer[],
  providers: Provider[] | undefined,
  hiddenModelsByProvider: HiddenModelsByProvider | undefined,
): ScheduledTaskInput {
  const mode = settings?.defaultMode ?? "llm";
  const permission = mode === "script" ? "full" : (settings?.defaultPermission ?? "read-only");
  const pinned =
    mode === "llm"
      ? scheduledTaskProviderPin(providers, readModelSelection(), hiddenModelsByProvider)
      : undefined;
  return {
    name: "",
    enabled: true,
    mode,
    cron: "0 9 * * 1-5",
    timezone:
      settings?.defaultTimezone ?? Intl.DateTimeFormat().resolvedOptions().timeZone ?? "UTC",
    workspaceId,
    ...(pinned ?? {}),
    prompt: "",
    script: "",
    permission,
    mcpServerIds:
      !workspaceId && mode === "llm" && permission === "full" && settings?.defaultMcpEnabled
        ? mcpServers.filter((server) => server.enabled).map((server) => server.id)
        : [],
    webSearchEnabled: false,
    notify: settings?.defaultNotify ?? true,
  };
}

function statusPresentation(task: ScheduledTask): {
  label: string;
  dot: string;
  badge: BadgeColor;
} {
  const status = scheduledTaskStatus(task);
  if (status === "error") return { label: "Needs attention", dot: "bg-red", badge: "red" };
  if (status === "paused") return { label: "Paused", dot: "bg-tertiary", badge: "gray" };
  return { label: "Active", dot: "bg-green", badge: "green" };
}

function usesLegacyInheritedMcp(task: ScheduledTask): boolean {
  return (
    task.mode === "llm" &&
    task.permission === "full" &&
    task.executionProfile === undefined &&
    task.mcpServerIds === undefined &&
    !task.workspaceId
  );
}

const QUIET_TIME_PATTERN = /^([01]\d|2[0-3]):[0-5]\d$/u;

function NotificationSettingsPopover({
  settings,
  disabled,
  onSave,
}: {
  settings: ScheduledTaskSettings | undefined;
  disabled: boolean;
  onSave: (
    patch: Pick<ScheduledTaskSettings, "quietHours" | "dailyNotificationLimit">,
  ) => Promise<void>;
}) {
  const [open, setOpen] = React.useState(false);
  const [quietEnabled, setQuietEnabled] = React.useState(false);
  const [quietStart, setQuietStart] = React.useState("22:00");
  const [quietEnd, setQuietEnd] = React.useState("07:00");
  const [dailyLimitText, setDailyLimitText] = React.useState("20");
  const [saving, setSaving] = React.useState(false);
  const wasOpenRef = React.useRef(false);

  React.useEffect(() => {
    const justOpened = open && !wasOpenRef.current;
    wasOpenRef.current = open;
    if (!justOpened) return;
    setQuietEnabled(settings?.quietHours?.enabled ?? false);
    setQuietStart(settings?.quietHours?.start ?? "22:00");
    setQuietEnd(settings?.quietHours?.end ?? "07:00");
    setDailyLimitText(String(settings?.dailyNotificationLimit ?? 20));
  }, [open, settings]);

  const parsedLimit = /^\d+$/u.test(dailyLimitText.trim())
    ? Number(dailyLimitText.trim())
    : Number.NaN;
  const limitValid = Number.isInteger(parsedLimit) && parsedLimit >= 0 && parsedLimit <= 50;
  const timesValid =
    !quietEnabled || (QUIET_TIME_PATTERN.test(quietStart) && QUIET_TIME_PATTERN.test(quietEnd));
  const canSave = limitValid && timesValid && !saving;

  const handleSave = async () => {
    if (!canSave) return;
    setSaving(true);
    try {
      await onSave({
        quietHours: {
          enabled: quietEnabled,
          start: quietStart,
          end: quietEnd,
        },
        dailyNotificationLimit: parsedLimit,
      });
      setOpen(false);
    } catch {
      // Keep the popover open so the user can adjust values; caller surfaces the toast.
    } finally {
      setSaving(false);
    }
  };

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button variant="filled" iconOnly aria-label="Notification settings" disabled={disabled}>
          <SlidersHorizontal className="size-4" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-80 p-4">
        <div className="grid gap-3">
          <div>
            <Text variant="strong">Notification settings</Text>
            <Text as="p" variant="small" color="secondary" className="mt-0.5">
              Defer notifications during quiet hours and limit daily alerts.
            </Text>
          </div>
          <Separator />
          <div className="flex items-center justify-between gap-3">
            <div className="min-w-0 flex-1">
              <Text variant="small-strong">Quiet hours</Text>
              <Text as="p" variant="small" color="secondary" className="mt-0.5">
                Hold notifications until quiet hours end.
              </Text>
            </div>
            <Switch
              checked={quietEnabled}
              onCheckedChange={setQuietEnabled}
              aria-label="Quiet hours"
            />
          </div>
          {quietEnabled ? (
            <div className="grid grid-cols-2 gap-2">
              <label className="grid gap-1">
                <Text variant="small" color="tertiary">
                  Start
                </Text>
                <Input
                  type="time"
                  value={quietStart}
                  onChange={(event) => setQuietStart(event.target.value)}
                  aria-label="Quiet hours start"
                  aria-invalid={!QUIET_TIME_PATTERN.test(quietStart)}
                />
              </label>
              <label className="grid gap-1">
                <Text variant="small" color="tertiary">
                  End
                </Text>
                <Input
                  type="time"
                  value={quietEnd}
                  onChange={(event) => setQuietEnd(event.target.value)}
                  aria-label="Quiet hours end"
                  aria-invalid={!QUIET_TIME_PATTERN.test(quietEnd)}
                />
              </label>
            </div>
          ) : null}
          <Separator />
          <div className="flex items-center justify-between gap-3">
            <div className="min-w-0 flex-1">
              <Text variant="small-strong">Daily notification limit</Text>
              <Text as="p" variant="small" color="secondary" className="mt-0.5">
                0 disables the cap (max 50).
              </Text>
            </div>
            <Input
              type="number"
              min={0}
              max={50}
              value={dailyLimitText}
              onChange={(event) => setDailyLimitText(event.target.value)}
              aria-label="Daily notification limit"
              aria-invalid={!limitValid}
              className="w-20"
            />
          </div>
          {!limitValid ? (
            <Text role="alert" variant="small" color="red">
              Enter a whole number from 0 to 50.
            </Text>
          ) : !timesValid ? (
            <Text role="alert" variant="small" color="red">
              Enter valid 24-hour HH:MM quiet hours.
            </Text>
          ) : null}
          <div className="flex justify-end gap-2 pt-1">
            <Button size="small" variant="transparent" onClick={() => setOpen(false)}>
              Cancel
            </Button>
            <Button
              size="small"
              variant="accent"
              disabled={!canSave}
              onClick={() => void handleSave()}
            >
              {saving ? "Saving…" : "Save"}
            </Button>
          </div>
        </div>
      </PopoverContent>
    </Popover>
  );
}

function ScheduledTaskDetail({
  task,
  workspaceName,
  busy,
  editDisabled,
  editDisabledReason,
  legacyMcpAccess,
  onClose,
  onEdit,
  onRun,
  onOpenChat,
  onToggle,
  onDelete,
}: {
  task: ScheduledTask;
  workspaceName: string;
  busy: boolean;
  editDisabled: boolean;
  editDisabledReason?: string;
  legacyMcpAccess: boolean;
  onClose: () => void;
  onEdit: () => void;
  onRun: () => void;
  onOpenChat: () => void;
  onToggle: () => void;
  onDelete: () => void;
}) {
  const status = statusPresentation(task);
  const cadence = formatTaskWhen(task);
  const codemodeCode =
    task.trigger?.kind === "watch" && task.trigger.source.type === "codemode"
      ? task.trigger.source.code
      : task.trigger?.kind === "mcp_event"
        ? task.trigger.code
        : undefined;
  const hasError = Boolean(task.lastError) || task.lastResult === "error";
  return (
    <aside
      className="scheduled-task-detail sticky top-4 min-w-0 self-start overflow-hidden rounded-card bg-well"
      data-state="open"
      aria-label={`Details for ${task.name}`}
    >
      <div className="flex flex-wrap items-center gap-2 px-4 py-3">
        <Badge color={status.badge}>{status.label}</Badge>
        {task.precheck ? <Badge>JS pre-check</Badge> : null}
        {task.completedAt !== undefined ? <Badge color="gray">Completed</Badge> : null}
        <span className="min-w-0 flex-1" />
        <Button variant="transparent" iconOnly aria-label="Close task details" onClick={onClose}>
          <X className="size-4" />
        </Button>
      </div>
      <div className="px-4 pb-4">
        <Text as="h2" variant="heading1" className="break-words">
          {task.name}
        </Text>
        <Text as="p" variant="small" color="secondary" className="mt-1">
          {task.completedAt !== undefined
            ? `Completed ${formatNextRun(task.completedAt)}`
            : !task.enabled
              ? "Automatic runs are paused"
              : task.trigger?.kind === "webhook"
                ? "Runs when its link is called"
                : task.trigger?.kind === "connector"
                  ? "Runs when a connected app has news"
                  : task.trigger?.kind === "mcp_event"
                    ? "Runs when an MCP event arrives"
                    : task.trigger
                      ? "Runs when something changes"
                      : task.runAt !== undefined
                        ? `Runs once ${formatNextRun(task.runAt)}`
                        : `Next run ${formatNextRun(task.nextRunAt)}`}
        </Text>

        <div className="mt-4 rounded-control bg-background px-3 py-2.5">
          <Text variant="small" color="tertiary">
            {task.mode === "llm" ? "What Aiden will do" : "Script"}
          </Text>
          <Text as="p" variant="small" className="mt-1 whitespace-pre-wrap break-words">
            {task.mode === "llm" ? task.prompt : task.script}
          </Text>
        </div>

        {codemodeCode ? (
          <div className="mt-3 rounded-control bg-background px-3 py-2.5">
            <Text variant="small" color="tertiary">
              {task.trigger?.kind === "mcp_event" ? "JS event filter" : "JS check (Codemode)"}
            </Text>
            <pre className="mt-1 max-h-36 overflow-auto whitespace-pre-wrap break-words font-mono text-small text-primary">
              {codemodeCode}
            </pre>
          </div>
        ) : null}

        {task.precheck ? (
          <div className="mt-3 rounded-control bg-background px-3 py-2.5">
            <Text variant="small" color="tertiary">
              Zero-token JS pre-check
            </Text>
            <pre className="mt-1 max-h-36 overflow-auto whitespace-pre-wrap break-words font-mono text-small text-primary">
              {task.precheck.code}
            </pre>
          </div>
        ) : null}

        <dl className="mt-4 divide-y divide-separator">
          <div className="flex items-start gap-3 py-3">
            <Clock3 className="mt-0.5 size-4 shrink-0 text-secondary" aria-hidden="true" />
            <div className="min-w-0 flex-1">
              <dt className="text-small text-tertiary">{task.trigger ? "When" : "Schedule"}</dt>
              <dd className="mt-0.5 text-small text-primary">{cadence}</dd>
              {task.runAt !== undefined ? (
                <dd className="mt-0.5 text-small text-secondary">
                  {formatOneShotSchedule(task.runAt, task.timezone)}
                </dd>
              ) : null}
              {task.expiresAt !== undefined ? (
                <dd className="mt-0.5 text-small text-secondary">
                  {formatExpiryLabel(task.expiresAt, task.timezone)}
                </dd>
              ) : null}
              {task.completedAt !== undefined ? (
                <dd className="mt-0.5 text-small text-secondary">
                  Completed{" "}
                  {formatOneShotSchedule(task.completedAt, task.timezone).replace(/^Once on /u, "")}
                </dd>
              ) : null}
            </div>
          </div>
          {task.trigger?.kind === "mcp_event" ? (
            <div className="flex items-start gap-3 py-3">
              <Radio className="mt-0.5 size-4 shrink-0 text-secondary" aria-hidden="true" />
              <div className="min-w-0 flex-1">
                <dt className="text-small text-tertiary">MCP event</dt>
                <dd className="mt-0.5 break-words text-small text-primary">
                  {task.trigger.serverId} · {task.trigger.event}
                </dd>
                {task.trigger.resourceUri ? (
                  <dd className="mt-0.5 break-all text-small text-secondary">
                    {task.trigger.resourceUri}
                  </dd>
                ) : null}
              </div>
            </div>
          ) : null}
          {task.precheck ? (
            <div className="flex items-start gap-3 py-3">
              <Code2 className="mt-0.5 size-4 shrink-0 text-secondary" aria-hidden="true" />
              <div className="min-w-0 flex-1">
                <dt className="text-small text-tertiary">Pre-check</dt>
                <dd className="mt-0.5 text-small text-primary">
                  Zero-token JS check runs before waking Aiden
                </dd>
              </div>
            </div>
          ) : null}
          <div className="flex items-start gap-3 py-3">
            <Folder className="mt-0.5 size-4 shrink-0 text-secondary" aria-hidden="true" />
            <div className="min-w-0 flex-1">
              <dt className="text-small text-tertiary">Workspace</dt>
              <dd className="mt-0.5 truncate text-small text-primary">{workspaceName}</dd>
            </div>
          </div>
          <div className="flex items-start gap-3 py-3">
            <ShieldCheck className="mt-0.5 size-4 shrink-0 text-secondary" aria-hidden="true" />
            <div className="min-w-0 flex-1">
              <dt className="text-small text-tertiary">Access</dt>
              <dd className="mt-0.5 text-small text-primary">
                {task.permission === "full" ? "Full access" : "Read-only"}
                {(task.mcpServerIds?.length ?? 0) > 0
                  ? ` · ${task.mcpServerIds?.length} MCP ${task.mcpServerIds?.length === 1 ? "server" : "servers"}`
                  : ""}
                {legacyMcpAccess ? " · All enabled connectors (legacy)" : ""}
                {task.webSearchEnabled ? " · Web Search" : ""}
              </dd>
            </div>
          </div>
          <div className="flex items-start gap-3 py-3">
            <Bell className="mt-0.5 size-4 shrink-0 text-secondary" aria-hidden="true" />
            <div className="min-w-0 flex-1">
              <dt className="text-small text-tertiary">Notifications</dt>
              <dd className="mt-0.5 text-small text-primary">
                {task.notify ? "After each completed run" : "Off"}
              </dd>
            </div>
          </div>
        </dl>

        {task.trigger?.kind === "webhook" ? (
          <ScheduledTaskLinkPanel taskId={task.id} busy={busy} />
        ) : null}

        {hasError ? (
          <Callout className="mb-3" color="red">
            <div className="grid gap-2">
              <Text variant="small" color="secondary" className="break-words">
                {task.lastError ?? "The last run failed."}
              </Text>
              <div className="flex justify-start">
                <Button
                  size="small"
                  variant="filled"
                  aria-label={`Fix ${task.name} with Aiden`}
                  disabled={busy}
                  onClick={() =>
                    requestAssistantAutomationComposer(buildFixScheduledTaskPrompt(task))
                  }
                >
                  <Wrench className="size-4" aria-hidden="true" />
                  Fix with Aiden
                </Button>
              </div>
            </div>
          </Callout>
        ) : null}

        <div className="grid grid-cols-2 gap-2">
          <Button
            variant="accent"
            onClick={onEdit}
            disabled={busy || editDisabled}
            title={editDisabledReason}
          >
            Edit
          </Button>
          <Button onClick={onRun} disabled={busy}>
            <Play className="size-4" />
            Run now
          </Button>
          <Button onClick={onOpenChat} disabled={busy}>
            <MessageSquare className="size-4" />
            Open chat
          </Button>
          <Button onClick={onToggle} disabled={busy}>
            {task.enabled ? "Pause" : "Resume"}
          </Button>
        </div>
        {editDisabledReason ? (
          <Text as="p" variant="small" color="secondary" className="mt-2">
            {editDisabledReason}
          </Text>
        ) : null}
        <Button variant="destructive" className="mt-3 w-full" onClick={onDelete} disabled={busy}>
          <Trash2 className="size-4" />
          Delete task
        </Button>
      </div>
    </aside>
  );
}

export function ScheduledTasksView() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { activeId, workspaces } = useActiveWorkspace();
  const capabilities = useAppCapabilities();
  const tasks = useScheduledTasks();
  const botRoutines = useAllBotRoutines(capabilities.bots);
  const [busyRoutineId, setBusyRoutineId] = React.useState<string | null>(null);
  const settings = useScheduledTaskSettings();
  const appSettings = useSettings();
  const providers = useProviders();
  const mcpServers = useMcpServers();
  const [query, setQuery] = React.useState("");
  const searchInputRef = React.useRef<HTMLInputElement>(null);
  const [tab, setTab] = React.useState<ScheduledTaskTab>("all");
  const requestedTaskId = (useSearch({ strict: false }) as { task?: unknown }).task;
  const [selectedTaskId, setSelectedTaskId] = React.useState<string | null>(
    typeof requestedTaskId === "string" ? requestedTaskId : null,
  );
  React.useEffect(() => {
    if (typeof requestedTaskId === "string") setSelectedTaskId(requestedTaskId);
  }, [requestedTaskId]);
  const [editing, setEditing] = React.useState<ScheduledTaskInput | null>(null);
  const [editingUpdatedAt, setEditingUpdatedAt] = React.useState<number | undefined>();
  const [removing, setRemoving] = React.useState<ScheduledTask | null>(null);
  const [busyTaskId, setBusyTaskId] = React.useState<string | null>(null);
  const [enablingAll, setEnablingAll] = React.useState(false);
  const [saving, setSaving] = React.useState(false);
  const assistantHandoffRef = React.useRef(false);
  const visible = React.useMemo(
    () => filterScheduledTasks(tasks.data ?? [], query, tab),
    [query, tab, tasks.data],
  );
  const visibleBotRoutines = React.useMemo(() => {
    const needle = query.trim().toLowerCase();
    return (botRoutines.data ?? []).filter(({ bot, routine }) => {
      if (tab === "active" && !routine.enabled) return false;
      if (tab === "paused" && routine.enabled) return false;
      if (!needle) return true;
      return (
        routine.name.toLowerCase().includes(needle) ||
        bot.name.toLowerCase().includes(needle) ||
        routine.label.toLowerCase().includes(needle)
      );
    });
  }, [botRoutines.data, query, tab]);
  const selectedTask = React.useMemo(
    () => tasks.data?.find((task) => task.id === selectedTaskId) ?? null,
    [selectedTaskId, tasks.data],
  );

  React.useEffect(() => {
    if (selectedTaskId && tasks.data && !tasks.data.some((task) => task.id === selectedTaskId)) {
      setSelectedTaskId(null);
    }
  }, [selectedTaskId, tasks.data]);

  const refresh = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: queryKeys.scheduledTasks }),
      queryClient.invalidateQueries({ queryKey: queryKeys.chats }),
    ]);
  };

  const toggle = async (task: ScheduledTask, enabled: boolean) => {
    if (busyTaskId) return;
    setBusyTaskId(task.id);
    try {
      if (enabled) await scheduleApi.resume(task.id, task.updatedAt);
      else await scheduleApi.pause(task.id, task.updatedAt);
      await refresh();
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't update this task.");
    } finally {
      setBusyTaskId(null);
    }
  };

  const runNow = async (task: ScheduledTask) => {
    if (busyTaskId) return;
    setBusyTaskId(task.id);
    try {
      const run = await scheduleApi.runNow(task.id, task.updatedAt);
      await refresh();
      if (run.result === "success") toast.success(`${task.name} finished.`);
      else if (run.result === "silent") toast.info(`${task.name} finished with no output.`);
      else if (run.result === "skipped") toast.info(run.output || `${task.name} was skipped.`);
      else toast.error(run.error ?? `${task.name} did not complete.`);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't run this task.");
    } finally {
      setBusyTaskId(null);
    }
  };

  const openChat = (task: ScheduledTask) => {
    // A task made in a chat posts there, so that is the chat to open.
    const chatId = task.originChatId ?? task.chatId;
    if (!chatId) {
      toast.info("Run this task once to create its dedicated chat.");
      return;
    }
    void navigate({ to: "/chat/$chatId", params: { chatId } });
  };

  const editingTask = editing?.id ? tasks.data?.find((task) => task.id === editing.id) : undefined;
  const originChats = useChats(editingTask?.originChatId ? editingTask.workspaceId : undefined);
  const editingOriginChatTitle = editingTask?.originChatId
    ? (originChats.data?.find((chat) => chat.id === editingTask.originChatId)?.title ??
      "the chat it was made in")
    : undefined;
  const moveToOwnChat = async () => {
    if (!editingTask) return;
    const saved = await scheduleApi.useOwnChat(editingTask.id, editingTask.updatedAt);
    // The draft's revision moves with the change, so saving the editor afterwards still works.
    setEditingUpdatedAt(saved.updatedAt);
    await refresh();
    toast.success(`${editingTask.name} will run in its own chat.`);
  };

  const globallyEnabled = settings.data?.enabled;
  const enableAll = async () => {
    if (enablingAll) return;
    setEnablingAll(true);
    try {
      const next = await scheduleApi.settings({ enabled: true });
      queryClient.setQueryData(queryKeys.scheduledSettings, next);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't enable scheduled tasks.");
    } finally {
      setEnablingAll(false);
    }
  };
  const saveNotificationSettings = async (
    patch: Pick<ScheduledTaskSettings, "quietHours" | "dailyNotificationLimit">,
  ) => {
    try {
      const next = await scheduleApi.settings(patch);
      queryClient.setQueryData(queryKeys.scheduledSettings, next);
      toast.success("Notification settings saved.");
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't save notification settings.");
      throw error;
    }
  };
  const manualCreationUnavailable =
    settings.isLoading ||
    settings.isError ||
    mcpServers.isLoading ||
    mcpServers.isError ||
    tasks.isError;
  // Scheduled tasks run prompts in the background: Aiden Live can read this
  // page but never create, resume or change a task.
  return (
    <LiveGuard guard="you">
      <ScrollArea
        title="Scheduled tasks"
        actions={
          <div className="flex items-center gap-1.5">
            <NotificationSettingsPopover
              settings={settings.data}
              disabled={settings.isLoading || settings.isError}
              onSave={saveNotificationSettings}
            />
            <Button variant="accent" onClick={() => requestAssistantAutomationComposer()}>
              Create with Aiden
            </Button>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="filled" iconOnly aria-label="More ways to create a scheduled task">
                  <ChevronDown className="size-4" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent
                align="end"
                className="w-64"
                onCloseAutoFocus={(event) => {
                  if (!assistantHandoffRef.current) return;
                  assistantHandoffRef.current = false;
                  event.preventDefault();
                  requestAssistantAutomationComposer();
                }}
              >
                <DropdownMenuItem
                  onSelect={() => {
                    assistantHandoffRef.current = true;
                  }}
                >
                  Ask Aiden in chat
                </DropdownMenuItem>
                <DropdownMenuItem
                  disabled={manualCreationUnavailable}
                  onSelect={() => {
                    setEditingUpdatedAt(undefined);
                    setEditing(
                      newTask(
                        settings.data,
                        activeId,
                        mcpServers.data ?? [],
                        providers.data,
                        appSettings.data?.hiddenModelsByProvider,
                      ),
                    );
                  }}
                >
                  Set up with controls
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        }
      >
        <main className="mx-auto w-full max-w-6xl px-5 pb-10 pt-4">
          <div className="mb-5 flex items-start gap-3 rounded-card bg-well px-4 py-3.5">
            <div className="min-w-0 flex-1">
              <Text variant="strong">Describe it in your own words</Text>
              <Text as="p" variant="small" color="secondary" className="mt-0.5 max-w-2xl">
                Ask Aiden in any chat to create, change, pause, or remove scheduled work. Aiden
                proposes the timing and access for you to review before anything is saved.
              </Text>
            </div>
            <Button
              size="small"
              onClick={() => requestAssistantAutomationComposer()}
              className="max-[720px]:hidden"
            >
              Ask Aiden
            </Button>
          </div>

          {tasks.isError || settings.isError ? (
            <Callout className="mb-4 flex-row items-center justify-between gap-4" color="red">
              <div>
                <Text variant="strong">Scheduled tasks are unavailable</Text>
                <Text as="p" variant="small" color="secondary" className="mt-0.5">
                  Aiden could not load the authoritative task state. Retry before making changes.
                </Text>
              </div>
              <Button
                size="small"
                onClick={() => void Promise.all([tasks.refetch(), settings.refetch()])}
              >
                Retry
              </Button>
            </Callout>
          ) : globallyEnabled === false ? (
            <Callout className="mb-4 flex-row items-center justify-between gap-4">
              <div>
                <Text variant="strong">Automatic runs are paused</Text>
                <Text as="p" variant="small" color="secondary" className="mt-0.5">
                  Your tasks are preserved. Turn them back on from Scheduled tasks settings.
                </Text>
              </div>
              <Button size="small" onClick={() => void enableAll()} disabled={enablingAll}>
                Turn on
              </Button>
            </Callout>
          ) : null}

          <div
            className={
              selectedTask
                ? "grid grid-cols-[minmax(0,1fr)_minmax(280px,340px)] items-start gap-5 max-[900px]:grid-cols-1"
                : "grid grid-cols-1"
            }
          >
            <div className="min-w-0">
              <div className="mb-4 flex flex-wrap items-center gap-3">
                <div className="min-w-[220px] flex-1">
                  <ListSearchField
                    noun="scheduled tasks"
                    value={query}
                    onChange={setQuery}
                    placeholder="Search scheduled tasks"
                    fullWidth
                    clearable
                    clearLabel="Clear scheduled task search"
                    inputRef={searchInputRef}
                  />
                </div>
                <Segmented
                  aria-label="Scheduled task status"
                  value={tab}
                  onValueChange={setTab}
                  options={TASK_TABS.map((value) => ({
                    value,
                    label: value === "all" ? "All" : value === "active" ? "Active" : "Paused",
                  }))}
                />
              </div>

              {tasks.isLoading ? (
                <div className="grid gap-px overflow-hidden rounded-card bg-separator">
                  {[0, 1, 2].map((row) => (
                    <div className="flex min-h-20 items-center gap-3 bg-well px-4 py-3" key={row}>
                      <span className="size-2 rounded-full bg-control" />
                      <span className="grid min-w-0 flex-1 gap-2">
                        <span className="h-3 w-40 rounded-full bg-control motion-safe:animate-pulse" />
                        <span className="h-2.5 w-56 max-w-full rounded-full bg-control motion-safe:animate-pulse" />
                      </span>
                    </div>
                  ))}
                </div>
              ) : tasks.isError ? null : visible.length === 0 && visibleBotRoutines.length === 0 ? (
                <div className="rounded-card bg-well">
                  <EmptyState
                    title={
                      query.trim() || tab !== "all" ? "No matching tasks" : "No scheduled tasks"
                    }
                    description={
                      query.trim() || tab !== "all"
                        ? "Try another search or status."
                        : "Ask Aiden in a chat, or start from a suggestion below."
                    }
                  />
                </div>
              ) : visible.length === 0 ? null : (
                <div className="overflow-visible rounded-card bg-well">
                  {visible.map((task, index) => {
                    const status = statusPresentation(task);
                    const busy = busyTaskId === task.id;
                    const legacyMcpInventoryUnavailable =
                      usesLegacyInheritedMcp(task) && (mcpServers.isLoading || mcpServers.isError);
                    return (
                      <React.Fragment key={task.id}>
                        {index > 0 ? <Separator /> : null}
                        <div
                          className={`flex min-h-20 items-center gap-3 px-4 py-3 transition-colors duration-(--motion-duration) ease-standard motion-reduce:transition-none ${
                            selectedTaskId === task.id ? "bg-list-selection" : "hover:bg-list-hover"
                          }`}
                        >
                          <span
                            className={`size-2 shrink-0 rounded-pill ${status.dot}`}
                            aria-hidden="true"
                          />
                          <button
                            type="button"
                            aria-pressed={selectedTaskId === task.id}
                            className="min-w-0 flex-1 rounded-control text-left outline-none focus-visible:bg-list-selection focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
                            onClick={() => setSelectedTaskId(task.id)}
                          >
                            <span className="flex items-center gap-2">
                              <Text variant="strong" truncate>
                                {task.name}
                              </Text>
                              <Badge color={status.badge}>{status.label}</Badge>
                              {(task.mcpServerIds?.length ?? 0) > 0 ||
                              (task.mcpServerIds === undefined &&
                                task.permission === "full" &&
                                task.executionProfile === undefined &&
                                (mcpServers.data ?? []).some((server) => server.enabled)) ? (
                                <Badge>MCP</Badge>
                              ) : null}
                              {task.precheck ? <Badge>Pre-check</Badge> : null}
                            </span>
                            <Text variant="small" color="secondary" truncate className="mt-1 block">
                              {formatTaskWhen(task)}
                              {task.mode === "script" && task.script ? ` · ${task.script}` : ""}
                              {task.completedAt !== undefined
                                ? ""
                                : !task.enabled
                                  ? " · Automatic runs paused"
                                  : task.trigger && task.nextRunAt === undefined
                                    ? ""
                                    : ` · Next run ${formatNextRun(task.nextRunAt)}`}
                            </Text>
                            {task.lastError ? (
                              <Text variant="small" color="red" truncate className="mt-1 block">
                                {task.lastError}
                              </Text>
                            ) : null}
                          </button>
                          <Switch
                            checked={task.enabled}
                            onCheckedChange={(enabled) => void toggle(task, enabled)}
                            disabled={busy || Boolean(busyTaskId)}
                            aria-label={`${task.enabled ? "Pause" : "Resume"} ${task.name}`}
                          />
                          <DropdownMenu>
                            <DropdownMenuTrigger asChild>
                              <Button
                                variant="transparent"
                                iconOnly
                                aria-label={`Actions for ${task.name}`}
                                disabled={busy}
                              >
                                <MoreHorizontal />
                              </Button>
                            </DropdownMenuTrigger>
                            <DropdownMenuContent align="end">
                              <DropdownMenuItem
                                disabled={legacyMcpInventoryUnavailable}
                                onSelect={() => {
                                  setEditingUpdatedAt(task.updatedAt);
                                  setEditing(taskInput(task, mcpServers.data ?? []));
                                }}
                              >
                                Edit
                              </DropdownMenuItem>
                              <DropdownMenuItem onSelect={() => void runNow(task)}>
                                <Play className="size-4" />
                                Run now
                              </DropdownMenuItem>
                              <DropdownMenuItem onSelect={() => openChat(task)}>
                                <MessageSquare className="size-4" />
                                Open chat
                              </DropdownMenuItem>
                              <DropdownMenuItem onSelect={() => void toggle(task, !task.enabled)}>
                                {task.enabled ? "Pause" : "Resume"}
                              </DropdownMenuItem>
                              <DropdownMenuSeparator />
                              <DropdownMenuItem
                                color="red"
                                icon="trash"
                                onSelect={() => setRemoving(task)}
                              >
                                <Trash2 className="size-4" />
                                Delete
                              </DropdownMenuItem>
                            </DropdownMenuContent>
                          </DropdownMenu>
                        </div>
                      </React.Fragment>
                    );
                  })}
                </div>
              )}

              {visibleBotRoutines.length > 0 ? (
                <section
                  className={visible.length > 0 ? "mt-8" : undefined}
                  aria-labelledby="scheduled-bot-routines"
                >
                  <Text id="scheduled-bot-routines" as="h2" variant="strong">
                    Bot routines
                  </Text>
                  <div className="mt-3 overflow-hidden rounded-card bg-well">
                    {visibleBotRoutines.map(({ bot, routine }, index) => (
                      <React.Fragment key={`${bot.id}:${routine.id}`}>
                        {index > 0 ? <Separator /> : null}
                        <div className="flex items-center gap-3 px-4 py-3 transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover motion-reduce:transition-none">
                          <button
                            type="button"
                            onClick={() =>
                              void navigate({
                                to: "/bots/$botId/chat",
                                params: { botId: bot.id },
                              })
                            }
                            className="min-w-0 flex-1 rounded-control text-left outline-none focus-visible:bg-list-selection focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
                          >
                            <span className="flex flex-wrap items-center gap-2">
                              <Text variant="strong" truncate>
                                {routine.name}
                              </Text>
                              <Badge>{bot.name}</Badge>
                              <Badge>{routine.label}</Badge>
                            </span>
                          </button>
                          <Button
                            size="small"
                            variant="transparent"
                            disabled={busyRoutineId === routine.id}
                            aria-label={`Run ${routine.name} for ${bot.name} now`}
                            onClick={() => {
                              setBusyRoutineId(routine.id);
                              void botsApi.routines
                                .runNow(bot.id, routine.id, routine.updatedAt)
                                .then(() => {
                                  toast.success(`Started ${routine.name}`);
                                })
                                .catch((error: unknown) => {
                                  toast.error(
                                    error instanceof Error
                                      ? error.message
                                      : "Could not start routine.",
                                  );
                                })
                                .finally(() => setBusyRoutineId(null));
                            }}
                          >
                            <Play className="size-3.5" aria-hidden="true" />
                            Run now
                          </Button>
                          <Switch
                            checked={routine.enabled}
                            disabled={busyRoutineId === routine.id}
                            aria-label={`${routine.enabled ? "Pause" : "Resume"} ${routine.name} for ${bot.name}`}
                            onCheckedChange={(enabled) => {
                              setBusyRoutineId(routine.id);
                              void botsApi.routines
                                .update({
                                  botId: bot.id,
                                  id: routine.id,
                                  expectedUpdatedAt: routine.updatedAt,
                                  enabled,
                                })
                                .then(() =>
                                  Promise.all([
                                    queryClient.invalidateQueries({
                                      queryKey: queryKeys.botRoutines(bot.id),
                                    }),
                                    queryClient.invalidateQueries({
                                      queryKey: queryKeys.allBotRoutinesPrefix,
                                    }),
                                  ]),
                                )
                                .catch((error: unknown) => {
                                  toast.error(
                                    error instanceof Error
                                      ? error.message
                                      : "Could not update routine.",
                                  );
                                })
                                .finally(() => setBusyRoutineId(null));
                            }}
                          />
                        </div>
                      </React.Fragment>
                    ))}
                  </div>
                </section>
              ) : null}

              {tab === "all" && !query.trim() ? (
                <section className="mt-8" aria-labelledby="scheduled-suggestions">
                  <Text id="scheduled-suggestions" as="h2" variant="strong">
                    Suggestions
                  </Text>
                  <div className="mt-3 overflow-hidden rounded-card bg-well">
                    {TEMPLATES.map((template, index) => {
                      const Icon = template.icon;
                      return (
                        <React.Fragment key={template.name}>
                          {index > 0 ? <Separator /> : null}
                          <button
                            type="button"
                            onClick={() => {
                              requestAssistantAutomationComposer(
                                `Create an automation named "${template.name}". ${template.prompt} Schedule: ${formatSchedule(template.cron, settings.data?.defaultTimezone ?? Intl.DateTimeFormat().resolvedOptions().timeZone ?? "UTC")}.`,
                              );
                            }}
                            className="flex w-full items-center gap-3 px-4 py-3 text-left outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover focus-visible:bg-list-selection [--keyboard-focus-offset:-2px] disabled:pointer-events-none disabled:opacity-45 motion-reduce:transition-none"
                          >
                            <span className="grid size-9 shrink-0 place-items-center rounded-control bg-control text-secondary">
                              <Icon className="size-4" />
                            </span>
                            <span className="min-w-0 flex-1">
                              <span className="flex flex-wrap items-center gap-2">
                                <Text variant="strong">{template.name}</Text>
                                <Badge>
                                  {formatSchedule(
                                    template.cron,
                                    settings.data?.defaultTimezone ??
                                      Intl.DateTimeFormat().resolvedOptions().timeZone ??
                                      "UTC",
                                  )}
                                </Badge>
                              </span>
                              <Text variant="small" color="secondary" className="mt-0.5 block">
                                {template.description}
                              </Text>
                            </span>
                          </button>
                        </React.Fragment>
                      );
                    })}
                  </div>
                </section>
              ) : null}
            </div>
            {selectedTask ? (
              <ScheduledTaskDetail
                task={selectedTask}
                workspaceName={
                  selectedTask.workspaceId
                    ? (workspaces.find((workspace) => workspace.id === selectedTask.workspaceId)
                        ?.name ?? "Unavailable workspace")
                    : "No workspace"
                }
                busy={Boolean(busyTaskId)}
                editDisabled={
                  usesLegacyInheritedMcp(selectedTask) &&
                  (mcpServers.isLoading || mcpServers.isError)
                }
                editDisabledReason={
                  usesLegacyInheritedMcp(selectedTask) &&
                  (mcpServers.isLoading || mcpServers.isError)
                    ? "Connector access could not be loaded. You can inspect and run this task, but editing is unavailable until access details load."
                    : undefined
                }
                legacyMcpAccess={usesLegacyInheritedMcp(selectedTask)}
                onClose={() => setSelectedTaskId(null)}
                onEdit={() => {
                  setEditingUpdatedAt(selectedTask.updatedAt);
                  setEditing(taskInput(selectedTask, mcpServers.data ?? []));
                }}
                onRun={() => void runNow(selectedTask)}
                onOpenChat={() => openChat(selectedTask)}
                onToggle={() => void toggle(selectedTask, !selectedTask.enabled)}
                onDelete={() => setRemoving(selectedTask)}
              />
            ) : null}
          </div>
        </main>
      </ScrollArea>

      {editing ? (
        <ScheduledTaskEditor
          open
          initial={editing}
          workspaces={workspaces}
          mcpServers={mcpServers.data ?? []}
          mcpServersUnavailable={mcpServers.isError}
          providers={providers.data ?? []}
          hiddenModelsByProvider={appSettings.data?.hiddenModelsByProvider}
          lastProviderId={appSettings.data?.lastProviderId}
          assistantOwned={Boolean(
            editing.id &&
            tasks.data?.some(
              (task) => task.id === editing.id && task.executionProfile === "assistant",
            ),
          )}
          busy={saving}
          postsIn={
            editingOriginChatTitle !== undefined
              ? { chatTitle: editingOriginChatTitle, onUseOwnChat: moveToOwnChat }
              : undefined
          }
          onOpenChange={(open) => {
            if (!open && !saving) {
              setEditing(null);
              setEditingUpdatedAt(undefined);
            }
          }}
          onSave={async (input) => {
            setSaving(true);
            try {
              await scheduleApi.save(input, editingUpdatedAt);
              await refresh();
              setEditing(null);
              setEditingUpdatedAt(undefined);
              toast.success(input.id ? "Scheduled task updated." : "Scheduled task created.");
            } catch (error) {
              toast.error(error instanceof Error ? error.message : "Couldn't save this task.");
              throw error;
            } finally {
              setSaving(false);
            }
          }}
        />
      ) : null}

      <AlertDialog
        open={removing !== null}
        onOpenChange={(open) => !open && setRemoving(null)}
        title="Delete this scheduled task?"
        description={
          removing ? `“${removing.name}” and its run history will be removed.` : undefined
        }
        confirmLabel="Delete"
        confirmVariant="destructive"
        onConfirm={async () => {
          if (!removing) return;
          try {
            await scheduleApi.remove(removing.id, removing.updatedAt);
            await refresh();
            setSelectedTaskId((selected) => (selected === removing.id ? null : selected));
            setRemoving(null);
          } catch (error) {
            await refresh();
            toast.error(error instanceof Error ? error.message : "Couldn't delete this task.");
          }
        }}
      />
    </LiveGuard>
  );
}
