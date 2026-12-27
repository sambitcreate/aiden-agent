import * as React from "react";
import { useSettings } from "../../lib/queries";
import { useSettingsSave, type SettingsSaveController } from "../../lib/use-settings-save";
import { aidenLivePreferences } from "../../shared/aiden-live-settings";
import { Field, Switch } from "../ui";
import { SettingsSaveBanner } from "./settings-save-banner";

/** Row-only "Let Live use the open chat" switch for the consolidated Permissions group. */
export function LiveChatAccessField({
  saveState: sharedSaveState,
}: {
  saveState?: SettingsSaveController;
} = {}): React.ReactElement {
  const settings = useSettings();
  const ownSaveState = useSettingsSave({ optimistic: false });
  const saveState = sharedSaveState ?? ownSaveState;
  const preferences = aidenLivePreferences(settings.data);
  return (
    <>
      {!sharedSaveState ? <SettingsSaveBanner save={saveState} className="mb-4" /> : null}
      <Field
        label="Let Live use the open chat"
        description="Live can read the chat on screen, send to it, stop it, open other chats and start new ones. Messages it sends show “By voice”."
      >
        <Switch
          aria-label="Let Live use the open chat"
          checked={preferences.chatAccess}
          disabled={settings.isLoading}
          aria-busy={saveState.saving}
          onCheckedChange={(checked) =>
            void saveState.save(
              { aidenLiveChatAccess: checked },
              "Couldn’t change whether Live can use the open chat.",
            )
          }
        />
      </Field>
    </>
  );
}
