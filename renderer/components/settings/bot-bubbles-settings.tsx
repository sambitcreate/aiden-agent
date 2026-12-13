// Settings → Bots → Bubbles (docs/bot-bubbles.md). Follows
// docs/settings-design-system.md: one FieldSet, Field rows, trailing Switches.

import { Field, FieldSet, Switch } from "../ui";
import { userFacingErrorMessage } from "../../lib/ipc-error";
import { useSettings } from "../../lib/queries";
import { useSettingsSave } from "../../lib/use-settings-save";
import { useBotBubbles } from "../../lib/bot-bubbles-api";
import { SettingsSaveBanner } from "./settings-save-banner";

type BotBubblesPatch = { botBubblesEnabled?: boolean; botBubblesFloatOverApps?: boolean };

export function BotBubblesSettings() {
  const settings = useSettings();
  const bubbles = useBotBubbles();
  const { saving, error, canRetry, save, retry, dismiss } = useSettingsSave({
    formatError: userFacingErrorMessage,
  });
  const saved = settings.data as BotBubblesPatch | undefined;
  // Both are on unless the person turned them off.
  const enabled = saved?.botBubblesEnabled !== false;
  const floatOverApps = saved?.botBubblesFloatOverApps !== false;
  const disabled = settings.isLoading;

  const savePatch = (patch: BotBubblesPatch) => {
    void save(patch, "Aiden couldn’t save the bubble setting.");
  };

  return (
    <>
      <SettingsSaveBanner
        error={error}
        onRetry={canRetry ? retry : undefined}
        onDismiss={dismiss}
        retrying={saving}
      />
      <FieldSet title="Bubbles">
        <Field
          label="Allow bubbles"
          description="Bot chats can shrink into floating heads you can open from anywhere. Off hides every head and the bubble button."
        >
          <Switch
            checked={enabled}
            disabled={disabled}
            onCheckedChange={(checked) => savePatch({ botBubblesEnabled: checked })}
            aria-label="Allow bubbles"
          />
        </Field>
        {bubbles.floatOverAppsAvailable ? (
          <Field
            label="Float over other apps"
            description="Heads stay on top of other apps. Off keeps them inside the Aiden window."
          >
            <Switch
              checked={floatOverApps}
              disabled={disabled || !enabled}
              onCheckedChange={(checked) => savePatch({ botBubblesFloatOverApps: checked })}
              aria-label="Float over other apps"
            />
          </Field>
        ) : (
          <Field
            orientation="vertical"
            description="On this desktop, heads stay inside the Aiden window."
          />
        )}
      </FieldSet>
    </>
  );
}
