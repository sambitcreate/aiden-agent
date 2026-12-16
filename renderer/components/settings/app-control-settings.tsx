import * as React from "react";
import { settingsApi } from "../../lib/ipc";
import { appControlsApi } from "../../lib/ipc-settings";
import {
  Button,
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
export function AppControlSettings() {
  const { platform } = useAppCapabilities();
  const [policy, setPolicy] = React.useState<AppControlPolicy>("safe");
  const [remote, setRemote] = React.useState(false);
  const [ready, setReady] = React.useState(false);
  const [busy, setBusy] = React.useState(false);
  const [confirm, setConfirm] = React.useState(false);
  const [error, setError] = React.useState("");
  React.useEffect(() => {
    let current = true;
    const refresh = async () => {
      try {
        const settings = await settingsApi.get();
        if (current) {
          setPolicy(resolveAppControlPolicy(settings));
          setRemote(settings.remoteAppControlsEnabled === true);
          setReady(true);
        }
      } catch {
        if (current) setError("App-control settings could not be loaded.");
      }
    };
    void refresh();
    const unsubscribe = appControlsApi.onChanged(() => {
      void refresh();
    });
    return () => {
      current = false;
      unsubscribe();
    };
  }, []);
  const save = async (patch: {
    appControlPolicy?: AppControlPolicy;
    remoteAppControlsEnabled?: boolean;
  }) => {
    setBusy(true);
    setError("");
    try {
      const settings = await settingsApi.set(patch);
      setPolicy(resolveAppControlPolicy(settings));
      setRemote(settings.remoteAppControlsEnabled === true);
    } catch {
      setError("App-control settings could not be saved.");
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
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
            disabled={!ready || busy}
            onValueChange={(value) => {
              void save({ appControlPolicy: value as AppControlPolicy });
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
            disabled={!ready || busy}
            onCheckedChange={(value) => {
              if (value) setConfirm(true);
              else void save({ remoteAppControlsEnabled: false });
            }}
          />
        </Field>
      </FieldSet>
      {error ? (
        <div role="alert" className="mb-7 flex items-center gap-2 text-small text-status-red">
          {error}
          <Button
            size="small"
            variant="transparent"
            onClick={() => {
              void settingsApi.get().then(
                (settings) => {
                  setPolicy(resolveAppControlPolicy(settings));
                  setRemote(settings.remoteAppControlsEnabled === true);
                  setReady(true);
                  setError("");
                },
                () => setError("App-control settings could not be loaded."),
              );
            }}
          >
            Retry
          </Button>
        </div>
      ) : null}
      <Dialog
        open={confirm}
        onOpenChange={setConfirm}
        title="Allow paired-device chat controls?"
        description={`Paired clients may request access to theme, chat width, Memory, Web Search and Skills controls on this ${localComputerNoun(platform)}. Their pairing and workspace grants, app policy and existing setup requirements still apply. This does not allow credentials, terminal access or arbitrary app administration.`}
        confirmLabel="Allow chat controls"
        onConfirm={() => {
          setConfirm(false);
          void save({ remoteAppControlsEnabled: true });
        }}
      />
    </>
  );
}
