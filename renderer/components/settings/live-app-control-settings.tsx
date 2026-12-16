import * as React from "react";
import { useSettings } from "../../lib/queries";
import { useSettingsSave } from "../../lib/use-settings-save";
import { aidenLivePreferences } from "../../shared/aiden-live-settings";
import { Field, FieldSet, Switch } from "../ui";
import { SettingsSaveBanner } from "./settings-save-banner";

export const LIVE_APP_CONTROL_LABEL = "Let Live move through Aiden";

/** The "Let Live move through Aiden" row: Live may look at and use Aiden's own window. */
export function LiveAppControlSwitch({
  checked,
  disabled = false,
  busy = false,
  onChange,
}: {
  checked: boolean;
  disabled?: boolean;
  busy?: boolean;
  onChange(checked: boolean): void;
}): React.ReactElement {
  return (
    <FieldSet title="In Aiden">
      <Field
        label={LIVE_APP_CONTROL_LABEL}
        description="Live can open pages, press buttons and fill in fields in this window. It asks you before deleting or signing out, and never answers approvals or touches keys."
      >
        <Switch
          data-live-guard="you"
          aria-label={LIVE_APP_CONTROL_LABEL}
          checked={checked}
          disabled={disabled}
          aria-busy={busy}
          onCheckedChange={onChange}
        />
      </Field>
    </FieldSet>
  );
}

export function LiveAppControlSettings(): React.ReactElement {
  const settings = useSettings();
  const saveState = useSettingsSave({ optimistic: false });
  return (
    <>
      <SettingsSaveBanner save={saveState} className="mb-4" />
      <LiveAppControlSwitch
        checked={aidenLivePreferences(settings.data).appControl}
        disabled={settings.isLoading}
        busy={saveState.saving}
        onChange={(checked) =>
          void saveState.save(
            { aidenLiveAppControl: checked },
            "Couldn’t change whether Live can move through Aiden.",
          )
        }
      />
    </>
  );
}
