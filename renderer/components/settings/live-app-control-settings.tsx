import * as React from "react";
import { useSettings } from "../../lib/queries";
import { useSettingsSave } from "../../lib/use-settings-save";
import { aidenLivePreferences } from "../../shared/aiden-live-settings";
import { Field, Switch } from "../ui";

export const LIVE_APP_CONTROL_LABEL = "Let Live move through Aiden";

/** Row-only "Let Live move through Aiden" switch for the consolidated Permissions group. */
export function LiveAppControlField(): React.ReactElement {
  const settings = useSettings();
  const { saving, save } = useSettingsSave({ guard: "state" });
  return (
    <Field
      label={LIVE_APP_CONTROL_LABEL}
      description="Live can open pages, press buttons and fill in fields in this window. It asks you before deleting or signing out, and never answers approvals or touches keys."
    >
      <Switch
        data-live-guard="you"
        aria-label={LIVE_APP_CONTROL_LABEL}
        checked={aidenLivePreferences(settings.data).appControl}
        disabled={settings.isLoading || saving}
        onCheckedChange={(checked) =>
          void save({ aidenLiveAppControl: checked }, "Couldn’t update Aiden Live settings.")
        }
      />
    </Field>
  );
}
