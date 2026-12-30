import * as React from "react";
import { formatScheduledTaskTriggerLabel } from "../../shared/scheduled-task-trigger";
import { useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { Clock3, ExternalLink, Trash2 } from "lucide-react";
import {
  AlertDialog,
  Button,
  Callout,
  Field,
  FieldSet,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Separator,
  SettingsDisclosure,
  Switch,
  Text,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { scheduleApi } from "../../lib/ipc-schedule";
import { errorMessage } from "../../lib/ipc-error";
import { queryKeys } from "../../lib/queries";
import {
  useKeepAwakeStatus,
  useScheduledTasks,
  useScheduledTaskSettings,
} from "../../lib/queries-schedule";
import { useMcpServers } from "../../lib/queries-settings";
import type { ScheduledTask, ScheduledTaskSettings } from "../../lib/types";
import { keepAwakeStatusLine } from "../../shared/keep-awake";
import { SettingsSaveBanner } from "./settings-save-banner";

function scheduledSaveFailure(patch: Partial<ScheduledTaskSettings>): string {
  if (patch.enabled !== undefined) return "Couldn’t change whether scheduled tasks are enabled.";
  if (patch.defaultMode !== undefined) return "Couldn’t change the default task mode.";
  if (patch.defaultPermission !== undefined) return "Couldn’t change the default permission.";
  if (patch.defaultMcpEnabled !== undefined) return "Couldn’t change default connector access.";
  if (patch.defaultNotify !== undefined) return "Couldn’t change scheduled task notifications.";
  if (patch.defaultTimezone !== undefined) return "Couldn’t save the default timezone.";
  if (patch.keepAwakeWhileWorking !== undefined)
    return "Couldn’t change whether Aiden keeps this computer awake.";
  if (patch.chatCheckBacks !== undefined) return "Couldn’t change whether chats can check back.";
  return "Couldn’t update scheduled task settings.";
}

export function ScheduledTasksSettings() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const settings = useScheduledTaskSettings();
  const tasks = useScheduledTasks();
  const mcpServers = useMcpServers();
  const keepAwake = useKeepAwakeStatus();
  const [saving, setSaving] = React.useState(false);
  const [removing, setRemoving] = React.useState<ScheduledTask | null>(null);
  const [removeBusy, setRemoveBusy] = React.useState(false);
  const [removeError, setRemoveError] = React.useState<string | null>(null);
  const [timezone, setTimezone] = React.useState("");
  const [timezoneError, setTimezoneError] = React.useState<string | null>(null);
  const [saveError, setSaveError] = React.useState<{
    message: string;
    patch: Partial<ScheduledTaskSettings>;
  } | null>(null);
  const timezoneFeedbackId = React.useId();

  React.useEffect(() => {
    if (settings.data?.defaultTimezone) {
      setTimezone(settings.data.defaultTimezone);
      setTimezoneError(null);
    }
  }, [settings.data?.defaultTimezone]);

  const saveChainRef = React.useRef<Promise<void>>(Promise.resolve());
  const pendingSavesRef = React.useRef(0);

  const save = (
    patch: Partial<ScheduledTaskSettings>,
    options: { retry?: boolean } = {},
  ): Promise<boolean> => {
    pendingSavesRef.current += 1;
    setSaving(true);
    if (!options.retry) setSaveError(null);
    const task = saveChainRef.current.then(async () => {
      try {
        const next = await scheduleApi.settings(patch);
        queryClient.setQueryData(queryKeys.scheduledSettings, next);
        // The switch is stored in app settings too, where Aiden Live reads it.
        void queryClient.invalidateQueries({ queryKey: queryKeys.settings });
        setSaveError(null);
        return true;
      } catch (error) {
        const cause = error instanceof Error && error.message.trim() ? error.message.trim() : "";
        const failure = scheduledSaveFailure(patch);
        setSaveError({
          message: cause && cause !== failure ? `${failure} ${cause}` : failure,
          patch,
        });
        return false;
      } finally {
        pendingSavesRef.current -= 1;
        if (pendingSavesRef.current === 0) setSaving(false);
      }
    });
    saveChainRef.current = task.then(
      () => undefined,
      () => undefined,
    );
    return task;
  };

  const commitTimezone = async () => {
    const next = timezone.trim();
    if (!next) {
      setTimezoneError("Enter an IANA timezone such as America/New_York.");
      return;
    }
    setTimezoneError(null);
    if (next === value?.defaultTimezone) return;
    await save({ defaultTimezone: next });
  };

  const value = settings.data;
  const enabledMcpCount = (mcpServers.data ?? []).filter((server) => server.enabled).length;
  const authoritativeError = settings.isError || tasks.isError;
  // The host says whether it can keep itself awake (macOS and Linux).
  const showKeepAwake = keepAwake.data?.supported !== false;
  const keepAwakeLine = keepAwake.data ? keepAwakeStatusLine(keepAwake.data) : null;
  const defaultModeLabel = (value?.defaultMode ?? "llm") === "script" ? "Run script" : "Ask Aiden";
  const defaultPermissionLabel =
    (value?.defaultPermission ?? "read-only") === "full" ? "Full" : "Read-only";
  const defaultTimezoneLabel = timezone.trim() || value?.defaultTimezone || "";
  const newTaskDefaultsSummary = [defaultModeLabel, defaultPermissionLabel, defaultTimezoneLabel]
    .filter(Boolean)
    .join(" · ");
  const openDefaults = mcpServers.isError || value?.defaultPermission === "full";
  return (
    <>
      {authoritativeError ? (
        <Callout className="mb-7 flex-row items-center justify-between gap-4" color="red">
          <div>
            <Text variant="strong">Scheduled task settings are unavailable</Text>
            <Text as="p" variant="small" color="secondary" className="mt-0.5">
              Aiden could not load the authoritative state. Retry before changing settings.
            </Text>
          </div>
          <Button
            size="small"
            onClick={() => void Promise.all([settings.refetch(), tasks.refetch()])}
          >
            Retry
          </Button>
        </Callout>
      ) : null}
      {saveError ? (
        <SettingsSaveBanner
          error={saveError.message}
          onRetry={() => void save(saveError.patch, { retry: true })}
          onDismiss={() => setSaveError(null)}
          retrying={saving}
        />
      ) : null}
      <FieldSet title="Background execution">
        <Field
          label="Enable scheduled tasks"
          description="Pause or resume every automatic task without deleting its schedule."
        >
          <div className="flex justify-end">
            <Switch
              checked={value?.enabled ?? false}
              onCheckedChange={(enabled) => void save({ enabled })}
              disabled={settings.isLoading || saving || authoritativeError}
              aria-label="Enable scheduled tasks"
            />
          </div>
        </Field>
      </FieldSet>

      <SettingsDisclosure
        title="New task defaults"
        summary={newTaskDefaultsSummary}
        defaultOpen={openDefaults}
      >
        <Field label="Default task mode" description="Used when Aiden creates a new task.">
          <Select
            value={value?.defaultMode ?? "llm"}
            onValueChange={(defaultMode) =>
              void save({ defaultMode: defaultMode === "script" ? "script" : "llm" })
            }
            disabled={settings.isLoading || saving || authoritativeError}
          >
            <SelectTrigger size="small" aria-label="Default scheduled task mode">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="llm">Ask Aiden</SelectItem>
              <SelectItem value="script">Run script</SelectItem>
            </SelectContent>
          </Select>
        </Field>
        <Field
          label="Default permission"
          description="Read-only can inspect context. Full can edit files and run commands without asking."
        >
          <Select
            value={value?.defaultPermission ?? "read-only"}
            onValueChange={(defaultPermission) => {
              const permission = defaultPermission === "full" ? "full" : "read-only";
              void save({
                defaultPermission: permission,
                ...(permission === "read-only" ? { defaultMcpEnabled: false } : {}),
              });
            }}
            disabled={settings.isLoading || saving || authoritativeError}
          >
            <SelectTrigger size="small" aria-label="Default scheduled task permission">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="read-only">Read-only</SelectItem>
              <SelectItem value="full">Full</SelectItem>
            </SelectContent>
          </Select>
        </Field>
        <Field
          label="Default connector access"
          description="Preselect every currently enabled connector for new Full Ask Aiden tasks."
        >
          <div className="flex flex-col items-end gap-1">
            <Switch
              checked={value?.defaultPermission === "full" && value?.defaultMcpEnabled === true}
              onCheckedChange={(defaultMcpEnabled) =>
                void save({
                  defaultMcpEnabled,
                  ...(defaultMcpEnabled ? { defaultPermission: "full" } : {}),
                })
              }
              disabled={
                settings.isLoading ||
                saving ||
                authoritativeError ||
                mcpServers.isError ||
                enabledMcpCount === 0
              }
              aria-label="Enable connector access for new scheduled tasks"
            />
            <Text variant="small" color={mcpServers.isError ? "red" : "tertiary"}>
              {mcpServers.isError
                ? "Connectors unavailable"
                : enabledMcpCount === 0
                  ? "No enabled connectors"
                  : `${enabledMcpCount} enabled ${enabledMcpCount === 1 ? "connector" : "connectors"}`}
            </Text>
          </div>
        </Field>
        <Field label="Notifications" description="Notify after non-silent task runs.">
          <div className="flex justify-end">
            <Switch
              checked={value?.defaultNotify ?? true}
              onCheckedChange={(defaultNotify) => void save({ defaultNotify })}
              disabled={settings.isLoading || saving || authoritativeError}
              aria-label="Notify for new scheduled tasks"
            />
          </div>
        </Field>
        <Field label="Default timezone" description="An IANA timezone such as America/New_York.">
          <div className="flex w-full flex-col gap-1">
            <Input
              aria-label="Default timezone"
              aria-invalid={timezoneError ? true : undefined}
              aria-describedby={timezoneError ? timezoneFeedbackId : undefined}
              value={timezone}
              onChange={(event) => {
                setTimezone(event.target.value);
                if (timezoneError) setTimezoneError(null);
              }}
              onBlur={() => void commitTimezone()}
              onKeyDown={(event) => {
                if (event.key === "Enter") event.currentTarget.blur();
              }}
              disabled={settings.isLoading || authoritativeError}
              aria-busy={saving}
              placeholder="America/New_York"
            />
            {timezoneError ? (
              <Text id={timezoneFeedbackId} as="p" role="alert" variant="small" color="red">
                {timezoneError}
              </Text>
            ) : timezone.trim() !== (value?.defaultTimezone ?? "") && timezone.trim().length > 0 ? (
              <Text as="p" variant="small" color="tertiary">
                Press Enter or leave the field to save.
              </Text>
            ) : null}
          </div>
        </Field>
        <Field
          label="Script folders"
          description="Workspace scripts take precedence over global scripts with the same file name."
          orientation="vertical"
        >
          <div className="rounded-control bg-well px-3 py-2 font-mono text-small text-secondary">
            &lt;workspace&gt;/.aiden/scripts/
            <br />
            ~/.aiden/scripts/
          </div>
        </Field>
      </SettingsDisclosure>

      <FieldSet title="While you're away">
        {showKeepAwake ? (
          <Field
            label="Keep this computer awake while Aiden works"
            description={
              <>
                <span className="block">
                  Stops idle sleep while a chat answers or a build, test or check runs, and, when
                  plugged in, for the hour before a check-back or Bot wake-up is due. After 4 hours
                  with nobody at the computer it lets go, except for a check-back or wake-up that is
                  due. The display can still sleep, and closing a laptop&apos;s lid still puts it to
                  sleep.
                </span>
                {keepAwakeLine ? (
                  <span className="mt-1 block text-tertiary" aria-live="polite">
                    {keepAwakeLine}
                  </span>
                ) : null}
              </>
            }
          >
            <div className="flex justify-end">
              <Switch
                checked={value?.keepAwakeWhileWorking ?? true}
                onCheckedChange={(keepAwakeWhileWorking) => void save({ keepAwakeWhileWorking })}
                disabled={settings.isLoading || saving || authoritativeError}
                aria-label="Keep this computer awake while Aiden works"
              />
            </div>
          </Field>
        ) : null}
        {showKeepAwake && (value?.keepAwakeWhileWorking ?? true) ? (
          <Field
            label="Keep awake for upcoming Bot routines"
            description="When plugged in, hold idle sleep within an hour of a scheduled Bot routine so recurring briefings run on time."
          >
            <div className="flex justify-end">
              <Switch
                checked={value?.keepAwakeForBotRoutines === true}
                onCheckedChange={(keepAwakeForBotRoutines) =>
                  void save({ keepAwakeForBotRoutines })
                }
                disabled={settings.isLoading || saving || authoritativeError}
                aria-label="Keep awake for upcoming Bot routines"
              />
            </div>
          </Field>
        ) : null}
        <Field
          label="Let chats check back later"
          hint={
            <InfoHint topic="chat check-backs">
              Aiden can look again later (such as checking a deploy in 20 minutes) and post its note
              in the chat.
            </InfoHint>
          }
          description="Allow chats to schedule follow-up checks. Turning this off cancels pending check-backs."
        >
          <div className="flex justify-end">
            <Switch
              checked={value?.chatCheckBacks ?? true}
              onCheckedChange={(chatCheckBacks) => void save({ chatCheckBacks })}
              disabled={settings.isLoading || saving || authoritativeError}
              aria-label="Let chats check back later"
            />
          </div>
        </Field>
      </FieldSet>

      <FieldSet title="Current tasks">
        {tasks.isError ? (
          <div className="p-4">
            <Text variant="small" color="secondary">
              Current tasks could not be loaded.
            </Text>
          </div>
        ) : (tasks.data ?? []).length === 0 ? (
          <div className="flex items-center gap-3 p-4">
            <Clock3 className="size-4 shrink-0 text-tertiary" />
            <Text variant="small" color="secondary">
              No scheduled tasks yet.
            </Text>
          </div>
        ) : (
          (tasks.data ?? []).slice(0, 6).map((task, index) => (
            <React.Fragment key={task.id}>
              {index > 0 ? <Separator className="mx-4 w-auto" /> : null}
              <div className="flex items-center gap-3 px-4 py-3">
                <span
                  className={`size-2 shrink-0 rounded-full ${
                    task.lastResult === "error" || task.lastResult === "blocked"
                      ? "bg-status-red"
                      : task.enabled
                        ? "bg-status-green"
                        : "bg-tertiary"
                  }`}
                  aria-hidden="true"
                />
                <div className="min-w-0 flex-1">
                  <Text variant="strong" truncate>
                    {task.name}
                  </Text>
                  <Text variant="small" color="tertiary" truncate className="mt-0.5 block">
                    {task.enabled
                      ? task.trigger
                        ? formatScheduledTaskTriggerLabel(task.trigger)
                        : task.cron
                      : "Paused"}
                  </Text>
                </div>
                <Button
                  size="small"
                  variant="transparent"
                  iconOnly
                  aria-label={`Manage ${task.name}`}
                  onClick={() => void navigate({ to: "/scheduled" })}
                >
                  <ExternalLink />
                </Button>
                <Button
                  size="small"
                  variant="transparent"
                  iconOnly
                  aria-label={`Delete ${task.name}`}
                  onClick={() => setRemoving(task)}
                  disabled={authoritativeError}
                >
                  <Trash2 />
                </Button>
              </div>
            </React.Fragment>
          ))
        )}
      </FieldSet>

      <AlertDialog
        open={removing !== null}
        onOpenChange={(open) => {
          if (!open) {
            setRemoving(null);
            setRemoveError(null);
          }
        }}
        title="Delete this scheduled task?"
        description={
          removing ? (
            <>
              “{removing.name}” and its run history will be removed.
              {removeError ? (
                <Text as="p" variant="small" color="status-red" role="alert" className="mt-2">
                  Couldn’t delete this scheduled task: {removeError}
                </Text>
              ) : null}
            </>
          ) : undefined
        }
        confirmLabel={removeBusy ? "Deleting…" : removeError ? "Try again" : "Delete"}
        confirmVariant="destructive"
        busy={removeBusy}
        keepOpenOnConfirm
        onConfirm={async () => {
          if (!removing) return;
          setRemoveBusy(true);
          setRemoveError(null);
          try {
            await scheduleApi.remove(removing.id, removing.updatedAt);
            setRemoving(null);
            await queryClient.invalidateQueries({ queryKey: queryKeys.scheduledTasks });
          } catch (error) {
            setRemoveError(errorMessage(error, "Please try again."));
          } finally {
            setRemoveBusy(false);
          }
        }}
      />
    </>
  );
}
