import {
  Callout,
  Field,
  FieldSet,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { useProviders, useSettings } from "../../lib/queries";
import { combineSettingsSaveControllers, useSettingsSave } from "../../lib/use-settings-save";
import {
  anySpendingLimitSet,
  DEFAULT_SPENDING_MONTH_START_DAY,
  meteredProviderConnected,
  ordinalDay,
  parseSpendingLimitsSettings,
  SPENDING_MONTH_START_DAY_MAX,
  type SpendingLimitsSettings,
} from "../../shared/spending";
import { SpendingAmountSelect } from "../spending/spending-amount-select";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { localComputerNoun } from "../../shared/computer-noun";
import {
  AutomaticCompactionGroup,
  CompactionBudgetGroup,
  PromptCacheGroup,
} from "./context-settings";
import { SettingsSaveBanner } from "./settings-save-banner";
import {
  DEFAULT_USAGE_LIMIT_WAIT_HOURS,
  isUsageLimitWaitHours,
  USAGE_LIMIT_WAIT_HOURS,
  type UsageLimitWaitHours,
} from "../../shared/usage-limits";

const WAIT_LABELS: Record<UsageLimitWaitHours, string> = {
  0: "Don’t wait",
  1: "Up to 1 hour",
  6: "Up to 6 hours",
  12: "Up to 12 hours",
  24: "Up to 24 hours",
};

const MONTH_DAYS = Array.from({ length: SPENDING_MONTH_START_DAY_MAX }, (_, index) => index + 1);

/** Settings → Context & Limits: how long chats stay in context, how replies wait out usage limits, and what they may spend. */
export function LimitsSettings() {
  const settings = useSettings();
  const providers = useProviders();
  const { platform } = useAppCapabilities();
  const saveState = useSettingsSave();
  const { save } = saveState;
  const compactionSave = useSettingsSave();
  const warmingSave = useSettingsSave();
  const hourSave = useSettingsSave();
  const pageSave = combineSettingsSaveControllers([
    saveState,
    compactionSave,
    warmingSave,
    hourSave,
  ]);
  const stored = settings.data?.usageLimitWaitHours;
  const waitHours = isUsageLimitWaitHours(stored) ? stored : DEFAULT_USAGE_LIMIT_WAIT_HOURS;
  const limits: SpendingLimitsSettings =
    parseSpendingLimitsSettings(settings.data?.spendingLimits) ?? {};
  const monthStartDay = limits.monthStartDay ?? DEFAULT_SPENDING_MONTH_START_DAY;

  const setWaitHours = (hours: UsageLimitWaitHours) => {
    if (hours !== waitHours)
      void save({ usageLimitWaitHours: hours }, "Couldn’t change how long Aiden waits.");
  };

  const setLimit = (key: "chatUsd" | "botMonthUsd" | "routineRunUsd", value: string) => {
    const next: SpendingLimitsSettings = { ...limits };
    const amount = Number(value);
    if (value === "none" || !Number.isFinite(amount) || amount <= 0) delete next[key];
    else next[key] = amount;
    const label =
      key === "chatUsd"
        ? "the spending limit for each chat"
        : key === "botMonthUsd"
          ? "the spending limit for each Bot per month"
          : "the spending limit for each routine run";
    void save({ spendingLimits: next }, `Couldn’t change ${label}.`);
  };

  const setMonthStartDay = (day: number) => {
    const next: SpendingLimitsSettings = { ...limits, monthStartDay: day };
    if (day === DEFAULT_SPENDING_MONTH_START_DAY) delete next.monthStartDay;
    void save({ spendingLimits: next }, "Couldn’t change when a Bot’s month starts.");
  };
  // Spending limits save as a whole, so nothing can change until they've loaded.
  const locked = !settings.data;
  const amountValue = (amount: number | undefined) =>
    amount === undefined ? "none" : String(amount);
  // Only API key requests cost money, so the limits wait for a provider that bills by the request. A limit
  // already set keeps them in reach, and settings or a provider list that can't be read show them rather than
  // hiding one. "Nothing here costs money yet" needs both read: until then, neither shows.
  const showSpending =
    providers.isError ||
    settings.isError ||
    meteredProviderConnected(providers.data ?? []) ||
    anySpendingLimitSet(limits);
  const nothingCosts = !showSpending && providers.isSuccess && settings.data !== undefined;

  return (
    <div>
      <SettingsSaveBanner save={pageSave} />
      <AutomaticCompactionGroup saveState={compactionSave} />
      <PromptCacheGroup saveState={warmingSave} secondSaveState={hourSave} />
      <CompactionBudgetGroup />
      {settings.isError ? (
        <Callout color="red" role="alert" className="mb-7">
          Couldn’t load your limits, so they can’t be changed right now.
        </Callout>
      ) : null}
      <FieldSet
        title="Usage limits"
        hint={
          <InfoHint topic="usage limits">
            Aiden tries once when the limit resets, then lets waiting replies go one at a time.
            Weekly caps and billing problems fail right away.
          </InfoHint>
        }
      >
        <Field
          label="Wait for a limit to clear"
          description="When a provider’s rate limit or plan limit turns a reply away before it starts, Aiden waits and sends it again with the same model. Chats, Bots and routines all wait."
        >
          <Select
            value={String(waitHours)}
            disabled={locked}
            onValueChange={(value) => {
              const hours = Number(value);
              if (isUsageLimitWaitHours(hours)) void setWaitHours(hours);
            }}
          >
            <SelectTrigger
              size="small"
              aria-label="Longest wait for a usage limit"
              className="justify-self-end @[540px]:max-w-48"
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {USAGE_LIMIT_WAIT_HOURS.map((hours) => (
                <SelectItem key={hours} value={String(hours)}>
                  {WAIT_LABELS[hours]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      </FieldSet>
      {showSpending ? (
        <FieldSet
          title="Spending limits"
          hint={
            <InfoHint topic="spending limits">
              Only API key requests count; sign-ins and local models are $0. At a limit, the reply
              finishes its step and stops until you allow more.
            </InfoHint>
          }
        >
          <Field label="Each chat" description="The whole chat, with the helpers it starts.">
            <SpendingAmountSelect
              label="Spending limit for each chat"
              value={amountValue(limits.chatUsd)}
              disabled={locked}
              onChange={(value) => setLimit("chatUsd", value)}
            />
          </Field>
          <Field
            label="Each Bot, per month"
            description="A Bot can set its own limit on its Profile."
          >
            <SpendingAmountSelect
              label="Spending limit for each Bot per month"
              value={amountValue(limits.botMonthUsd)}
              disabled={locked}
              onChange={(value) => setLimit("botMonthUsd", value)}
            />
          </Field>
          <Field label="Each routine run" description="Also counts toward its Bot’s month.">
            <SpendingAmountSelect
              label="Spending limit for each routine run"
              value={amountValue(limits.routineRunUsd)}
              disabled={locked}
              onChange={(value) => setLimit("routineRunUsd", value)}
            />
          </Field>
          <Field label="A Bot’s month starts on">
            <Select
              value={String(monthStartDay)}
              disabled={locked}
              onValueChange={(value) => {
                const day = Number(value);
                if (Number.isInteger(day)) setMonthStartDay(day);
              }}
            >
              <SelectTrigger
                size="small"
                aria-label="The day a Bot’s month starts"
                className="justify-self-end @[540px]:max-w-48"
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {MONTH_DAYS.map((day) => (
                  <SelectItem key={day} value={String(day)}>
                    {`The ${ordinalDay(day)}`}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        </FieldSet>
      ) : nothingCosts ? (
        <FieldSet title="Spending limits">
          <Field
            label="Nothing here costs money yet"
            description={`Sign-ins and models on this ${localComputerNoun(platform)} are $0. Spending limits appear once you add a provider with an API key.`}
          />
        </FieldSet>
      ) : null}
    </div>
  );
}
