// Settings → Notifications: desktop OS notification banner preview privacy
// toggle, live non-sensitive banner preview card, and navigation rows to
// Scheduled tasks and Bots interruption controls.

import { useNavigate } from "@tanstack/react-router";
import { ChevronRight, Sparkles } from "lucide-react";
import { Field, FieldRowButton, FieldSet, Switch } from "../ui";
import { useSettings } from "../../lib/queries";
import { settingsLocation, type SettingsSection } from "../../lib/settings-section";
import { useSettingsSave } from "../../lib/use-settings-save";
import { SettingsSaveBanner } from "./settings-save-banner";

const SAMPLE_SENDER = "Ada";
const SAMPLE_BODY_WITH_PREVIEWS = "Drafted the Q3 summary — ready for your review.";
const SAMPLE_BODY_WITHOUT_PREVIEWS = "Needs your input";

export function NotificationsSettingsPage() {
  const navigate = useNavigate();
  return (
    <NotificationsSettings
      onOpenSection={(section) => void navigate({ ...settingsLocation(section), replace: true })}
    />
  );
}

export function NotificationsSettings({
  onOpenSection,
}: {
  onOpenSection?: (section: SettingsSection) => void;
} = {}) {
  const settings = useSettings();
  // Privacy control: wait for main to confirm before updating the toggle or preview.
  const saveState = useSettingsSave({ optimistic: false });

  // Previews default to on unless explicitly set to `false`.
  const previewsEnabled = settings.data?.notificationPreviews !== false;

  const savePreviews = (next: boolean) => {
    void saveState.save(
      { notificationPreviews: next },
      "Couldn't save the notification previews setting.",
    );
  };

  return (
    <>
      <SettingsSaveBanner save={saveState} className="mb-4" />
      <FieldSet title="Privacy">
        <Field
          label="Message previews"
          description="Show a clean single-line summary of Bot replies, routine outputs, handoffs, and goal updates. Turn off to hide content during screen sharing or on locked displays."
        >
          <Switch
            checked={previewsEnabled}
            disabled={settings.isLoading}
            aria-busy={saveState.saving}
            onCheckedChange={savePreviews}
            aria-label="Message previews"
          />
        </Field>
        <Field
          orientation="vertical"
          label="Banner preview"
          description={
            previewsEnabled
              ? "How banners appear right now with previews turned on."
              : "How banners appear right now with previews turned off."
          }
        >
          <div className="flex w-full items-center justify-center rounded-card bg-control/60 p-5">
            <div
              role="region"
              aria-label="Desktop notification banner preview"
              className="flex w-full max-w-[360px] items-start gap-3 rounded-card bg-popover p-3.5 shadow-control"
            >
              <div
                aria-hidden="true"
                className="flex size-9 shrink-0 items-center justify-center rounded-control bg-accent text-accent-foreground shadow-control"
              >
                <Sparkles className="size-4.5" />
              </div>
              <div className="min-w-0 flex-1">
                <div className="flex items-baseline justify-between gap-2">
                  <span className="truncate text-regular-strong text-primary">{SAMPLE_SENDER}</span>
                  <span className="shrink-0 text-small text-tertiary">now</span>
                </div>
                <p
                  data-testid="notification-banner-preview-body"
                  className="mt-0.5 truncate text-small text-secondary"
                >
                  {previewsEnabled ? SAMPLE_BODY_WITH_PREVIEWS : SAMPLE_BODY_WITHOUT_PREVIEWS}
                </p>
              </div>
            </div>
          </div>
        </Field>
      </FieldSet>

      <FieldSet title="Where schedules live">
        <FieldRowButton
          title="Scheduled tasks"
          description="Default notify, quiet hours, and daily limit"
          trailing={<ChevronRight aria-hidden="true" className="size-4 shrink-0 text-tertiary" />}
          onClick={() => onOpenSection?.("scheduledTasks")}
        />
        <FieldRowButton
          title="Bots"
          description="Per-Bot quiet hours and daily limits in each Bot's Settings tab"
          trailing={<ChevronRight aria-hidden="true" className="size-4 shrink-0 text-tertiary" />}
          onClick={() => onOpenSection?.("bots")}
        />
      </FieldSet>
    </>
  );
}
