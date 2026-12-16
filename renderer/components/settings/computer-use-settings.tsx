import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, Loader2, RefreshCw, ShieldAlert, TriangleAlert } from "lucide-react";
import {
  Badge,
  Button,
  Callout,
  Dialog,
  Field,
  FieldSet,
  Switch,
  Text,
  Tooltip,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { computerUseApi, formFillApi } from "../../lib/ipc-settings";
import { settingsApi } from "../../lib/ipc";
import { reduceComputerUseRefreshState } from "../../lib/computer-use-readiness";
import { useRequestComputerUsePermissions } from "../computer-use-access-approval";
import { queryKeys, useSettings } from "../../lib/queries";
import { useComputerUseStatus, useFormFillStatus } from "../../lib/queries-settings";
import type { AppSettings, ComputerUseStatus, FormFillSettingsView } from "../../lib/types";

function statusPresentation(status: ComputerUseStatus | undefined, failed: boolean) {
  if (failed) {
    return {
      label: "Check failed",
      color: "red",
      icon: TriangleAlert,
      iconClass: "text-status-red",
    };
  }
  if (!status) {
    return {
      label: "Checking…",
      color: undefined,
      icon: Loader2,
      iconClass: "motion-safe:animate-spin",
    };
  }
  if (status.state === "ready") {
    return { label: "Ready", color: "green", icon: CheckCircle2, iconClass: "text-status-green" };
  }
  if (status.state === "permission_required") {
    return {
      label: "Permission needed",
      color: undefined,
      icon: ShieldAlert,
      iconClass: "text-status-warning",
    };
  }
  if (status.state === "disabled") {
    return { label: "Off", color: undefined, icon: ShieldAlert, iconClass: "text-tertiary" };
  }
  return { label: "Unavailable", color: "red", icon: TriangleAlert, iconClass: "text-status-red" };
}

function AlwaysAllowField() {
  const queryClient = useQueryClient();
  const settingsQuery = useSettings();
  const [pending, setPending] = React.useState<boolean | null>(null);
  const checked = pending ?? settingsQuery.data?.computerUseAlwaysAllow === true;
  const change = async (next: boolean) => {
    setPending(next);
    try {
      await settingsApi.set({ computerUseAlwaysAllow: next });
      queryClient.setQueryData<AppSettings | undefined>(queryKeys.settings, (current) =>
        current ? { ...current, computerUseAlwaysAllow: next } : current,
      );
      await queryClient.invalidateQueries({ queryKey: queryKeys.settings });
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn’t change Always allow.");
    } finally {
      setPending(null);
    }
  };
  return (
    <Field
      label="Always allow in every chat"
      description="Skip the once-per-chat permission prompt. Aiden can then use your computer in any chat without asking."
    >
      <Switch
        aria-label="Always allow Computer Use in every chat"
        checked={checked}
        disabled={pending !== null || settingsQuery.isLoading}
        onCheckedChange={(next) => void change(next)}
      />
    </Field>
  );
}

function ResetChatGrantsField() {
  const queryClient = useQueryClient();
  const [resetting, setResetting] = React.useState(false);
  const reset = async () => {
    if (resetting) return;
    setResetting(true);
    try {
      const { cleared } = await computerUseApi.resetChatGrants();
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.settings }),
        queryClient.invalidateQueries({ queryKey: queryKeys.chats }),
        queryClient.invalidateQueries({ queryKey: ["chat"] }),
        queryClient.invalidateQueries({ queryKey: ["bot-chats"] }),
      ]);
      toast.success(
        `Reset Computer Use permissions for ${cleared} ${cleared === 1 ? "chat" : "chats"}.`,
      );
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn’t reset chat permissions.");
    } finally {
      setResetting(false);
    }
  };
  return (
    <Field
      label="Reset chat permissions"
      description="In Ask and Auto, every chat asks again before Aiden uses your computer, and Always allow turns off. Never ask still goes ahead."
    >
      <Button size="small" variant="transparent" onClick={() => void reset()} disabled={resetting}>
        {resetting ? "Resetting…" : "Reset"}
      </Button>
    </Field>
  );
}

function FormFillSpecialistField() {
  const queryClient = useQueryClient();
  const formFillQuery = useFormFillStatus();
  const [removing, setRemoving] = React.useState(false);
  const status = formFillQuery.data?.status;
  const remove = async () => {
    setRemoving(true);
    try {
      const status = await formFillApi.remove();
      queryClient.setQueryData<FormFillSettingsView>(queryKeys.formFillStatus, {
        enabled: false,
        status,
      });
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't remove the model.");
    } finally {
      setRemoving(false);
    }
  };
  // With no model on disk this row has nothing to act on.
  if (!status || status.state === "not-downloaded") return null;
  return (
    <Field
      label="Form fill specialist"
      description="Unavailable until Computer Use can keep each fill bound to the document you approved. Existing downloaded model files can be removed."
    >
      <Button size="small" variant="transparent" onClick={() => void remove()} disabled={removing}>
        {removing ? "Removing…" : "Remove model"}
      </Button>
    </Field>
  );
}

export function ComputerUseSettings() {
  const queryClient = useQueryClient();
  const statusQuery = useComputerUseStatus();
  const settingsQuery = useSettings();
  const [enableReview, setEnableReview] = React.useState(false);
  const [enableError, setEnableError] = React.useState<string | null>(null);
  const [saving, setSaving] = React.useState(false);
  const [pendingEnabled, setPendingEnabled] = React.useState<boolean | null>(null);
  const permissionRequest = useRequestComputerUsePermissions();
  const requesting = permissionRequest.pending;
  const [refreshState, updateRefreshState] = React.useReducer(reduceComputerUseRefreshState, {
    refreshing: false,
    error: null,
  });
  const { refreshing, error: refreshError } = refreshState;
  React.useEffect(() => {
    if (statusQuery.isSuccess && statusQuery.dataUpdatedAt > 0) {
      updateRefreshState({ type: "succeeded" });
    }
  }, [statusQuery.dataUpdatedAt, statusQuery.isSuccess]);
  const status = statusQuery.data;
  const persistedEnabled = status
    ? status.enabled
    : settingsQuery.data?.computerUseEnabled === true;
  const enabled = pendingEnabled ?? persistedEnabled;
  const statusFailed = statusQuery.isError || refreshError !== null;
  const presentation = refreshing
    ? { label: "Checking…", color: undefined, icon: Loader2, iconClass: "motion-safe:animate-spin" }
    : statusPresentation(status, statusFailed);
  const StatusIcon = presentation.icon;

  const commitStatus = React.useCallback(
    (next: ComputerUseStatus) => {
      updateRefreshState({ type: "succeeded" });
      queryClient.setQueryData(queryKeys.computerUseStatus, next);
      queryClient.setQueryData<AppSettings | undefined>(queryKeys.settings, (current) =>
        current ? { ...current, computerUseEnabled: next.enabled } : current,
      );
      void queryClient.invalidateQueries({ queryKey: queryKeys.settings });
    },
    [queryClient],
  );

  const toggle = async (enabled: boolean) => {
    if (saving) return;
    setSaving(true);
    setEnableError(null);
    setPendingEnabled(enabled);
    try {
      await queryClient.cancelQueries({ queryKey: queryKeys.computerUseStatus });
      const next = await computerUseApi.setEnabled(enabled);
      commitStatus(next);
      setEnableReview(false);
      if (enabled && next.state !== "ready" && next.state !== "permission_required") {
        toast.error(next.detail);
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : "Couldn't update Computer Use.";
      setEnableError(message);
      toast.error(message);
      void Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.settings }),
        queryClient.invalidateQueries({ queryKey: queryKeys.computerUseStatus }),
      ]);
    } finally {
      setPendingEnabled(null);
      setSaving(false);
    }
  };

  const refresh = async () => {
    if (refreshing) return;
    updateRefreshState({ type: "start" });
    try {
      commitStatus(await computerUseApi.status(true));
    } catch (error) {
      const message = error instanceof Error ? error.message : "Couldn't check Computer Use.";
      updateRefreshState({ type: "failed", error: message });
      toast.error(message);
    }
  };

  const requestPermissions = async () => {
    try {
      const next = await permissionRequest.request();
      if (!next) return;
      commitStatus(next);
      if (!next.ready) toast.info(next.detail);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't request access.");
    }
  };

  return (
    <>
      <FieldSet
        title={
          <span className="inline-flex items-center gap-2">
            Desktop control <Badge color="blue">Beta</Badge>
          </span>
        }
      >
        <Field
          label="Enable Computer Use"
          description="Let Aiden see your screen and help with apps. Aiden asks once in each chat before it starts."
        >
          <div className="flex justify-end">
            <Switch
              checked={enabled}
              onCheckedChange={(checked) => (checked ? setEnableReview(true) : void toggle(false))}
              disabled={saving || settingsQuery.isLoading}
              aria-label="Enable Computer Use beta"
            />
            {saving ? (
              <Text role="status" variant="small" color="secondary" className="ml-2">
                Saving…
              </Text>
            ) : null}
          </div>
        </Field>
        <Field
          label="Allow access on your Mac"
          description="macOS will ask you to allow Aiden Computer Use to see the screen and interact with apps."
          orientation="vertical"
        >
          <Callout
            aria-live="polite"
            aria-busy={refreshing}
            role={statusFailed ? "alert" : undefined}
          >
            <div className="flex items-start justify-between gap-3">
              <div className="flex min-w-0 items-start gap-2.5">
                <StatusIcon className={`mt-0.5 size-4 shrink-0 ${presentation.iconClass}`} />
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <Text variant="small-strong">{presentation.label}</Text>
                  </div>
                  <Text as="p" variant="small" color="secondary" className="mt-1">
                    {refreshError ??
                      (statusQuery.isError
                        ? "Aiden couldn’t check the signed Computer Use helper. Try again."
                        : (status?.detail ?? "Checking the signed Computer Use helper…"))}
                  </Text>
                </div>
              </div>
              {enabled || statusQuery.isError ? (
                <Tooltip content="Check again">
                  <Button
                    size="small"
                    variant="transparent"
                    iconOnly
                    onClick={() => void refresh()}
                    disabled={refreshing || statusQuery.isFetching || requesting || saving}
                    aria-label="Check Computer Use again"
                  >
                    <RefreshCw
                      className={
                        refreshing || statusQuery.isFetching
                          ? "motion-safe:animate-spin"
                          : undefined
                      }
                    />
                  </Button>
                </Tooltip>
              ) : null}
            </div>
            {status?.canRequestPermissions ? (
              <div className="mt-3 flex justify-end">
                <Button
                  size="small"
                  onClick={() => void requestPermissions()}
                  disabled={requesting}
                >
                  {requesting ? <Loader2 className="motion-safe:animate-spin" /> : <ShieldAlert />}
                  {requesting ? "Requesting…" : "Open Mac permissions"}
                </Button>
              </div>
            ) : null}
          </Callout>
        </Field>
        {enabled ? <AlwaysAllowField /> : null}
        {enabled ? <ResetChatGrantsField /> : null}
        <FormFillSpecialistField />
      </FieldSet>

      <Dialog
        open={enableReview}
        onOpenChange={setEnableReview}
        title="Let Aiden help with apps?"
        description="Aiden asks in each chat before it uses your computer."
        confirmLabel="Enable Computer Use"
        busy={saving}
        onConfirm={() => toggle(true)}
      >
        <Text as="p" color="secondary">
          In a chat where you allow it, the selected AI provider may receive screenshots and text
          visible in your apps, and Aiden can click and type for you. You can stop it or turn it off
          at any time.
        </Text>
        <Text as="p" color="secondary">
          Next, allow Screen Recording and Accessibility in macOS. Enabling this feature alone does
          not share your screen.
        </Text>
        {enableError ? (
          <Callout color="red" role="alert">
            {enableError}
          </Callout>
        ) : null}
      </Dialog>
      <div className="flex items-start gap-1.5 px-4">
        <Text as="p" variant="small" color="secondary" className="max-w-[46rem] text-pretty">
          In an allowed chat, your selected model may receive screenshots, window details and
          accessibility text, and Aiden can click and type without asking again. Aiden doesn’t save
          that content; your provider’s data policy applies.
        </Text>
        <InfoHint topic="how Computer Use behaves">
          Aiden asks once in each chat unless you turn on Always allow.
        </InfoHint>
      </div>
    </>
  );
}
