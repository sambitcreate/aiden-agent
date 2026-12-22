import * as React from "react";
import { QueryClientContext } from "@tanstack/react-query";
import { settingsApi } from "../../lib/ipc";
import { appControlsApi } from "../../lib/ipc-settings";
import { queryKeys } from "../../lib/queries";
import { useSettingsSave } from "../../lib/use-settings-save";
import type { AppSettings } from "../../lib/types";
import {
  Field,
  FieldSet,
  Switch,
  Select,
  SelectTrigger,
  SelectValue,
  SelectContent,
  SelectItem,
  Dialog,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { resolveAppControlPolicy, type AppControlPolicy } from "../../shared/app-controls";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { localComputerNoun } from "../../shared/computer-noun";
import { SettingsSaveBanner } from "./settings-save-banner";

export function AppControlSettings() {
  const queryClient = React.useContext(QueryClientContext);
  const { platform } = useAppCapabilities();
  const [policy, setPolicy] = React.useState<AppControlPolicy>("safe");
  const [remote, setRemote] = React.useState(false);
  const [ready, setReady] = React.useState(false);
  const [confirm, setConfirm] = React.useState(false);
  const [loadError, setLoadError] = React.useState<string | null>(null);

  const applySettings = React.useCallback(
    (settings: AppSettings) => {
      const nextPolicy = resolveAppControlPolicy(settings);
      const nextRemote = settings.remoteAppControlsEnabled === true;
      setPolicy(nextPolicy);
      setRemote(nextRemote);
      setReady(true);
      // Merge only this page's keys so sibling settings writes stay intact.
      queryClient?.setQueryData<AppSettings>(queryKeys.settings, (current) =>
        current
          ? {
              ...current,
              appControlPolicy: settings.appControlPolicy,
              remoteAppControlsEnabled: settings.remoteAppControlsEnabled,
            }
          : settings,
      );
    },
    [queryClient],
  );

  // App control policy and paired-device controls are security settings: wait
  // for main to confirm the persisted value before showing the new state.
  const settingsSave = useSettingsSave({ optimistic: false });

  const refresh = React.useCallback(async () => {
    try {
      const settings = await settingsApi.get();
      applySettings(settings);
      setLoadError(null);
    } catch {
      setLoadError("App-control settings could not be loaded.");
    }
  }, [applySettings]);

  React.useEffect(() => {
    let current = true;
    const load = async () => {
      try {
        const settings = await settingsApi.get();
        if (current) {
          applySettings(settings);
          setLoadError(null);
        }
      } catch {
        if (current) setLoadError("App-control settings could not be loaded.");
      }
    };
    void load();
    const unsubscribe = appControlsApi.onChanged(() => {
      void load();
    });
    return () => {
      current = false;
      unsubscribe();
    };
  }, [applySettings]);

  const save = (patch: {
    appControlPolicy?: AppControlPolicy;
    remoteAppControlsEnabled?: boolean;
  }) => {
    setLoadError(null);
    const failure =
      patch.appControlPolicy !== undefined
        ? "Couldn’t change the Agent app actions policy."
        : patch.remoteAppControlsEnabled
          ? "Couldn’t allow paired-device chat controls."
          : "Couldn’t turn off paired-device chat controls.";
    void settingsSave.save(patch, failure, {
      onSuccess: (saved) => {
        if (saved) applySettings(saved);
      },
    });
  };

  return (
    <>
      <SettingsSaveBanner
        save={settingsSave}
        error={loadError && !settingsSave.error ? loadError : undefined}
        title={loadError && !settingsSave.error ? "Could not load settings" : undefined}
        onRetry={loadError && !settingsSave.error ? refresh : undefined}
        onDismiss={() => {
          settingsSave.dismiss();
          setLoadError(null);
        }}
      />
      <FieldSet>
        <Field
          label="Agent app actions"
          hint={
            <InfoHint topic="agent app actions">
              Safe controls permits reversible presentation changes and turning features off.
              Enabling features still requires your foreground choice.
            </InfoHint>
          }
          description="Controls which app settings agents may change. Workspace file access grants no app authority."
        >
          <Select
            value={policy}
            disabled={!ready}
            onValueChange={(value) => {
              save({ appControlPolicy: value as AppControlPolicy });
            }}
          >
            <SelectTrigger size="small" aria-label="Agent app actions">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="disabled">Disabled</SelectItem>
              <SelectItem value="ask">Ask every time</SelectItem>
              <SelectItem value="safe">Safe controls</SelectItem>
            </SelectContent>
          </Select>
        </Field>
        <Field
          label="Paired-device chat controls"
          description={`Allow paired clients to request access to supported settings on this ${localComputerNoun(platform)} through chat. A phone's own appearance stays separate.`}
        >
          <Switch
            aria-label="Paired-device chat controls"
            checked={remote}
            disabled={!ready}
            onCheckedChange={(value) => {
              if (value) setConfirm(true);
              else save({ remoteAppControlsEnabled: false });
            }}
          />
        </Field>
      </FieldSet>
      <Dialog
        open={confirm}
        onOpenChange={setConfirm}
        title="Allow paired-device chat controls?"
        description={`Paired clients may request access to theme, chat width, Memory, Web Search and Skills controls on this ${localComputerNoun(platform)}. Their pairing and workspace grants, app policy and existing setup requirements still apply. This does not allow credentials, terminal access or arbitrary app administration.`}
        confirmLabel="Allow chat controls"
        onConfirm={() => {
          setConfirm(false);
          save({ remoteAppControlsEnabled: true });
        }}
      />
    </>
  );
}
