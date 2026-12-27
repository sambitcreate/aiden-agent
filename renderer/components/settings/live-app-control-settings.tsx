import * as React from "react";
import { useSettings } from "../../lib/queries";
import { useSettingsSave, type SettingsSaveController } from "../../lib/use-settings-save";
import { aidenLivePreferences } from "../../shared/aiden-live-settings";
import { Field, Switch } from "../ui";
import { SettingsSaveBanner } from "./settings-save-banner";

export const LIVE_APP_CONTROL_LABEL = "Let Live move through Aiden";

/** Row-only "Let Live move through Aiden" switch for the consolidated Permissions group. */
export function LiveAppControlField({
  saveState: sharedSaveState,
}: {
  saveState?: SettingsSaveController;
} = {}): React.ReactElement {
  const settings = useSettings();
  const ownSaveState = useSettingsSave({ optimistic: false });
  const saveState = sharedSaveState ?? ownSaveState;
  return (
    <>
      {!sharedSaveState ? <SettingsSaveBanner save={saveState} className="mb-4" /> : null}
      <Field
        label={LIVE_APP_CONTROL_LABEL}
        description="Live can open pages, press buttons and fill in fields in this window. It asks you before deleting or signing out, and never answers approvals or touches keys."
      >
        <Switch
          data-live-guard="you"
          aria-label={LIVE_APP_CONTROL_LABEL}
          checked={aidenLivePreferences(settings.data).appControl}
          disabled={settings.isLoading}
          aria-busy={saveState.saving}
          onCheckedChange={(checked) =>
            void saveState.save(
              { aidenLiveAppControl: checked },
              "Couldn’t change whether Live can move through Aiden.",
            )
          }
        />
      </Field>
    </>
  );
}
