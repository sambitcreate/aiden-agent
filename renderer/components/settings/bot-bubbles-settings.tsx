// Settings → Bots → General (docs/bot-bubbles.md, docs/bot-messaging.md). Follows
// docs/settings-design-system.md: FieldSets, Field rows, trailing Switches, and FieldRowButton links.

import * as React from "react";
import { useNavigate } from "@tanstack/react-router";
import { ChevronRight } from "lucide-react";
import { Field, FieldRowButton, FieldSet, Switch } from "../ui";
import { InfoHint } from "../ui-info-hint";
import { SettingsAnchorContext } from "./settings-page";
import { useProviders, useSettings } from "../../lib/queries";
import { useSettingsSave } from "../../lib/use-settings-save";
import { SettingsSaveBanner } from "./settings-save-banner";
import { useBotBubbles } from "../../lib/bot-bubbles-api";
import { isUsable } from "../../lib/model-picker-data";
import { prefersReducedMotion } from "../../lib/appearance-runtime";
import { glideIntoView } from "../../lib/scroll-into-view";
import { settingsLocation, type SettingsSection } from "../../lib/settings-section";
import { botMessagingEnabled } from "../../shared/bot-messages";
import { APPROVAL_MODE_LABELS, effectiveApprovalMode } from "../../shared/approval-mode";
import {
  anySpendingLimitSet,
  formatUsd,
  meteredProviderConnected,
  parseSpendingLimitsSettings,
} from "../../shared/spending";

type BotBubblesPatch = { botBubblesEnabled?: boolean; botBubblesFloatOverApps?: boolean };

function formatBotMonthlyCap(amountUsd: number | undefined): string {
  if (amountUsd === undefined) return "No limit";
  const amount = Number.isInteger(amountUsd)
    ? `$${amountUsd.toLocaleString("en-US")}`
    : formatUsd(amountUsd);
  return `${amount} / mo`;
}

export function BotsGeneralSettings() {
  const navigate = useNavigate();
  return (
    <BotBubblesSettings
      onOpenSection={(section) => void navigate({ ...settingsLocation(section), replace: true })}
    />
  );
}

export function BotBubblesSettings({
  onOpenSection,
}: {
  onOpenSection?: (section: SettingsSection) => void;
} = {}) {
  const settings = useSettings();
  const providers = useProviders();
  const bubbles = useBotBubbles();
  const saveState = useSettingsSave();
  const { saving } = saveState;

  const saved = settings.data as BotBubblesPatch | undefined;
  // Both bubble switches are on unless the person turned them off.
  const enabled = saved?.botBubblesEnabled !== false;
  const floatOverApps = saved?.botBubblesFloatOverApps !== false;
  const bubblesDisabled = settings.isLoading;

  const usableModel = (providers.data ?? []).some(isUsable);
  const approvalMode = effectiveApprovalMode(settings.data, usableModel);
  const spendingLimits = parseSpendingLimitsSettings(settings.data?.spendingLimits) ?? {};
  const monthlyCapSummary = formatBotMonthlyCap(spendingLimits.botMonthUsd);
  // Context & Limits only shows the Spending limits group under these conditions (see
  // limits-settings.tsx); hiding the row otherwise avoids a link to a page with nothing to set.
  const showSpendingLimits =
    providers.isError ||
    settings.isError ||
    meteredProviderConnected(providers.data ?? []) ||
    anySpendingLimitSet(spendingLimits);

  const anchor = React.useContext(SettingsAnchorContext);
  const scrollRequest = anchor?.section === "botBubbles" ? anchor.request : null;
  const bubblesSectionRef = React.useRef<HTMLDivElement>(null);

  React.useEffect(() => {
    if (scrollRequest === null || !bubblesSectionRef.current) return;
    return glideIntoView(bubblesSectionRef.current, { animate: !prefersReducedMotion() });
  }, [scrollRequest]);

  const saveBubbles = (patch: BotBubblesPatch) => {
    const failure =
      patch.botBubblesEnabled !== undefined
        ? "Aiden couldn’t change Allow bubbles."
        : "Aiden couldn’t change Float over other apps.";
    void saveState.save(patch, failure);
  };

  const saveBotMessaging = (next: boolean) => {
    // Bot-to-bot messaging is a security setting: wait for main to confirm.
    void saveState.save({ botMessaging: next }, "Couldn’t change Bot messaging.", {
      optimistic: false,
    });
  };

  return (
    <>
      <SettingsSaveBanner save={saveState} className="mb-4" />
      <div ref={bubblesSectionRef}>
        <FieldSet title="Bubbles">
          <Field
            label="Allow bubbles"
            description="Bot chats can shrink into floating heads you can open from anywhere. Off hides every head and the bubble button."
          >
            <Switch
              checked={enabled}
              disabled={bubblesDisabled}
              aria-busy={saving}
              onCheckedChange={(checked) => saveBubbles({ botBubblesEnabled: checked })}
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
                disabled={bubblesDisabled || !enabled}
                aria-busy={saving}
                onCheckedChange={(checked) => saveBubbles({ botBubblesFloatOverApps: checked })}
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
      </div>

      <FieldSet title="Messaging">
        <Field
          label="Bot messaging"
          hint={
            <InfoHint topic="Bot messaging">
              You can still turn messaging off for any Bot in its own Settings tab.
            </InfoHint>
          }
          description="Bots can ask each other for help and bring the answer back to their chat."
        >
          <Switch
            aria-label="Bot messaging"
            checked={botMessagingEnabled(settings.data)}
            disabled={settings.isLoading}
            aria-busy={saving}
            onCheckedChange={saveBotMessaging}
          />
        </Field>
      </FieldSet>

      <FieldSet title="Related settings">
        {showSpendingLimits ? (
          <FieldRowButton
            title="Bot spending limits"
            description="Monthly caps and routine limits in Context & Limits"
            trailing={
              <>
                <span>{monthlyCapSummary}</span>
                <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
              </>
            }
            onClick={() => onOpenSection?.("limits")}
          />
        ) : null}
        <FieldRowButton
          title="Approvals"
          description="When Bots ask before acting"
          trailing={
            <>
              <span>{APPROVAL_MODE_LABELS[approvalMode]}</span>
              <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
            </>
          }
          onClick={() => onOpenSection?.("approvals")}
        />
      </FieldSet>
    </>
  );
}
