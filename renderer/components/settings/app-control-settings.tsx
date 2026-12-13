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
  const confirmedRef = React.useRef<{ policy: AppControlPolicy; remote: boolean }>({
    policy: "safe",
    remote: false,
  });

  const applySettings = React.useCallback(
    (settings: AppSettings) => {
      const nextPolicy = resolveAppControlPolicy(settings);
      const nextRemote = settings.remoteAppControlsEnabled === true;
      confirmedRef.current = { policy: nextPolicy, remote: nextRemote };
      setPolicy(nextPolicy);
      setRemote(nextRemote);
      setReady(true);
      queryClient?.setQueryData<AppSettings>(queryKeys.settings, settings);
    },
    [queryClient],
  );

  const settingsSave = useSettingsSave();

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
    if (patch.appControlPolicy !== undefined) setPolicy(patch.appControlPolicy);
    if (patch.remoteAppControlsEnabled !== undefined) setRemote(patch.remoteAppControlsEnabled);
    void settingsSave.save(patch, "App-control settings could not be saved.", {
      errorText: false,
      onSuccess: (saved) => {
        if (saved) applySettings(saved);
      },
      onError: () => {
        setPolicy(confirmedRef.current.policy);
        setRemote(confirmedRef.current.remote);
      },
    });
  };

  return (
    <>
      <SettingsSaveBanner
        error={settingsSave.error ?? loadError}
        title={loadError && !settingsSave.error ? "Could not load settings" : undefined}
        onRetry={
          settingsSave.error
            ? settingsSave.canRetry
              ? settingsSave.retry
              : undefined
            : loadError
              ? refresh
              : undefined
        }
        onDismiss={() => {
          settingsSave.dismiss();
          setLoadError(null);
        }}
        retrying={settingsSave.saving}
      />
      <FieldSet>
        <Field
          label="Agent app actions"
          description="Safe controls permits reversible presentation changes and turning features off. Enablement requires your foreground choice. Workspace file access grants no app authority."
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
