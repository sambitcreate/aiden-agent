import * as React from "react";
import { useSettings } from "../../lib/queries";
import { useSettingsSave } from "../../lib/use-settings-save";
import { aidenLivePreferences } from "../../shared/aiden-live-settings";
import { Field, FieldSet, Switch } from "../ui";
import { SettingsSaveBanner } from "./settings-save-banner";

/** The "Chats" group: one switch for Live's chat tools. */
export function LiveChatAccessSwitch({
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
    <FieldSet title="Chats">
      <Field
        label="Let Live use the open chat"
        description="Live can read the chat on screen, send to it, stop it, open other chats and start new ones. Messages it sends show “By voice”."
      >
        <Switch
          aria-label="Let Live use the open chat"
          checked={checked}
          disabled={disabled}
          aria-busy={busy}
          onCheckedChange={onChange}
        />
      </Field>
    </FieldSet>
  );
}

/** Settings → Aiden Live → Chats, saved straight to AppSettings. */
export function LiveChatAccessSettings(): React.ReactElement {
  const settings = useSettings();
  const saveState = useSettingsSave({ optimistic: false });
  const preferences = aidenLivePreferences(settings.data);
  return (
    <>
      <SettingsSaveBanner save={saveState} className="mb-4" />
      <LiveChatAccessSwitch
        checked={preferences.chatAccess}
        disabled={settings.isLoading}
        busy={saveState.saving}
        onChange={(checked) =>
          void saveState.save(
            { aidenLiveChatAccess: checked },
            "Couldn’t change whether Live can use the open chat.",
          )
        }
      />
    </>
  );
}
