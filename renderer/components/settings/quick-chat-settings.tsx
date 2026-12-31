// Quick Chat preferences card rendered inside Settings → Appearance.
// Follows docs/settings-design-system.md (FieldSet, Field, Select, Switch).

import {
  Field,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  SettingsDisclosure,
  Switch,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { useSettings } from "../../lib/queries";
import { useSettingsSave } from "../../lib/use-settings-save";
import {
  QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES,
  parseQuickChatDefaultPersistence,
  type QuickChatDefaultPersistence,
} from "../../shared/quick-chat";
import { useOptionalShortcutLabel } from "../../lib/command-system";
import { SettingsSaveBanner } from "./settings-save-banner";

const DEFAULT_PERSISTENCE_LABELS: Record<QuickChatDefaultPersistence, string> = {
  ephemeral: "Temporary",
  noWorkspace: "No workspace",
  lastWorkspace: "Last used workspace",
};

export function QuickChatSettings() {
  const settings = useSettings();
  const { saving, error, canRetry, save, retry, dismiss } = useSettingsSave();
  const shortcutLabel = useOptionalShortcutLabel("quickChat.toggle");

  const defaultPersistence: QuickChatDefaultPersistence =
    parseQuickChatDefaultPersistence(settings.data?.quickChatDefaultPersistence) ?? "ephemeral";
  const keepOpenOnBlur = settings.data?.quickChatKeepOpenOnBlur !== false;

  const savePatch = (patch: {
    quickChatDefaultPersistence?: QuickChatDefaultPersistence;
    quickChatKeepOpenOnBlur?: boolean;
  }) => {
    const failure =
      patch.quickChatDefaultPersistence !== undefined
        ? "Couldn’t change the default Quick Chat mode."
        : "Couldn’t change whether Quick Chat stays open when clicking outside.";
    void save(patch, failure);
  };

  const summary = `${DEFAULT_PERSISTENCE_LABELS[defaultPersistence]} · ${
    keepOpenOnBlur ? "Stays open" : "Hides on click outside"
  }`;

  return (
    <>
      <SettingsSaveBanner
        error={error}
        onRetry={canRetry ? retry : undefined}
        onDismiss={dismiss}
        retrying={saving}
      />
      <SettingsDisclosure title="Quick Chat" summary={summary}>
        <Field
          label="Default chat mode"
          description={
            shortcutLabel
              ? `Where new chats opened with ${shortcutLabel} start. Temporary chats stay out of your sidebar until you save or attach them.`
              : "Where new floating Quick Chats start. Temporary chats stay out of your sidebar until you save or attach them."
          }
        >
          <Select
            value={defaultPersistence}
            disabled={settings.isLoading}
            onValueChange={(value) => {
              const parsed = parseQuickChatDefaultPersistence(value);
              if (!parsed || parsed === defaultPersistence) return;
              savePatch({ quickChatDefaultPersistence: parsed });
            }}
          >
            <SelectTrigger
              size="small"
              className="w-48 max-w-full"
              aria-label="Default Quick Chat mode"
            >
              <SelectValue>{DEFAULT_PERSISTENCE_LABELS[defaultPersistence]}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES.map((mode) => (
                <SelectItem key={mode} value={mode}>
                  {DEFAULT_PERSISTENCE_LABELS[mode]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Field
          label="Keep mini-modal open when clicking outside"
          hint={
            <InfoHint topic="Quick Chat pinning">
              Press Escape or the close button to hide the pinned conversation.
            </InfoHint>
          }
          description="Keep Quick Chat pinned on screen after sending a message while switching apps."
        >
          <Switch
            checked={keepOpenOnBlur}
            disabled={settings.isLoading}
            onCheckedChange={(checked) => savePatch({ quickChatKeepOpenOnBlur: checked })}
            aria-label="Keep mini-modal open when clicking outside"
          />
        </Field>
      </SettingsDisclosure>
    </>
  );
}
