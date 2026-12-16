import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  Button,
  Callout,
  Field,
  FieldSet,
  RadioChoiceCard,
  RadioGroup,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  SettingsDisclosure,
  Switch,
  Text,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { SettingsAnchorContext } from "./settings-page";
import { settingsApi } from "../../lib/ipc";
import { isUsable } from "../../lib/model-picker-data";
import { queryKeys, useProviders, useSettings } from "../../lib/queries";
import type { AppSettings } from "../../lib/types";
import { prefersReducedMotion } from "../../lib/appearance-runtime";
import { glideIntoView } from "../../lib/scroll-into-view";
import { botMessagingEnabled } from "../../shared/bot-messages";
import { botRoutinesGoAhead } from "../../shared/bot-rules";
import { childChatsEnabled } from "../../shared/child-chats";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { localComputerNoun } from "../../shared/computer-noun";
import {
  APPROVAL_MODE_LABELS,
  APPROVAL_MODES,
  approvalModeHelp,
  effectiveApprovalMode,
  parseApprovalModel,
  type ApprovalMode,
} from "../../shared/approval-mode";

/**
 * The rules page under the mode reports here once its first read settled, so a
 * search that lands on Bot messaging scrolls after the rows above it have their
 * height, not before (when they would push the row back out of view).
 */
export const ApprovalsContentSettledContext = React.createContext<(() => void) | null>(null);

const CHAT_MODEL = "chat";
const modelValue = (providerId: string, model: string) => `${providerId}::${model}`;

/** Saves a settings patch, showing it at once and rolling it back if saving fails. */
function useSettingsPatch() {
  const queryClient = useQueryClient();
  const [saving, setSaving] = React.useState(false);
  const save = async (
    patch: Omit<Partial<AppSettings>, "approvalModel"> & {
      approvalModel?: AppSettings["approvalModel"] | null;
    },
    failure: string,
  ) => {
    const previous = queryClient.getQueryData<AppSettings>(queryKeys.settings);
    queryClient.setQueryData<AppSettings>(queryKeys.settings, (current) => {
      const next = { ...(current ?? {}), ...patch } as AppSettings & { approvalModel?: unknown };
      if (patch.approvalModel === null) delete next.approvalModel;
      return next as AppSettings;
    });
    setSaving(true);
    try {
      queryClient.setQueryData<AppSettings>(
        queryKeys.settings,
        await settingsApi.set(patch as Partial<AppSettings>),
      );
    } catch {
      queryClient.setQueryData(queryKeys.settings, previous);
      toast.error(failure);
    } finally {
      setSaving(false);
    }
  };
  return { save, saving };
}

/**
 * Settings → Approvals (plan §3.1): one mode for the whole Mac. Auto shows only
 * when a usable model exists. A one-time note explains what changed for an
 * install that was already in use, and Advanced holds the approval model, Bot
 * messaging for every Bot (its `bots` anchor scrolls there) and the legacy
 * routines switch for people who had it on.
 */
export function ApprovalModeSettings({
  children,
}: { /** The rules page, under the mode and above Advanced. */ children?: React.ReactNode } = {}) {
  const settings = useSettings();
  const providers = useProviders();
  const { save, saving } = useSettingsPatch();
  const usable = (providers.data ?? []).filter(isUsable);
  const usableModel = usable.length > 0;
  const mode = effectiveApprovalMode(settings.data, usableModel);
  const platform = useAppCapabilities().platform;
  const computer = localComputerNoun(platform);
  // Matches `childChats` in host-platform-capabilities: the Mac and Linux desktop.
  const offersChildChats = platform !== "other";
  const modes = APPROVAL_MODES.filter((value) => value !== "auto" || usableModel);
  const showChanges =
    settings.data?.approvalModeOrigin === "upgrade" && settings.data.approvalChangesSeen !== true;
  const legacyRoutines = botRoutinesGoAhead(settings.data);
  const approvalModel = parseApprovalModel(settings.data?.approvalModel);
  const approvalModelAvailable = Boolean(
    approvalModel &&
    usable.some(
      (provider) =>
        provider.id === approvalModel.providerId && provider.models.includes(approvalModel.model),
    ),
  );
  const modelChoice = approvalModel
    ? modelValue(approvalModel.providerId, approvalModel.model)
    : CHAT_MODEL;
  const settingsLoaded = settings.data !== undefined;
  const botMessaging = botMessagingEnabled(settings.data);
  const childChats = childChatsEnabled(settings.data);
  const approvalModelSummary = !approvalModel
    ? "The chat's model"
    : approvalModelAvailable
      ? approvalModel.model
      : `${approvalModel.model} (unavailable)`;
  const advancedSummary = !settingsLoaded
    ? settings.isLoading
      ? "Loading…"
      : "Settings unavailable"
    : [
        approvalModelSummary,
        botMessaging ? "Bot messaging on" : "Bot messaging off",
        ...(offersChildChats
          ? [childChats ? "Chats can start other chats on" : "Chats can start other chats off"]
          : []),
        ...(legacyRoutines ? ["Routines go ahead on"] : []),
      ].join(" · ");
  const anchor = React.useContext(SettingsAnchorContext);
  const scrollRequest = anchor?.section === "bots" ? anchor.request : null;
  const [advancedOpen, setAdvancedOpen] = React.useState(scrollRequest !== null || legacyRoutines);
  const [advancedTouched, setAdvancedTouched] = React.useState(false);
  if (legacyRoutines && !advancedOpen && !advancedTouched) {
    setAdvancedOpen(true);
  }
  React.useEffect(() => {
    if (scrollRequest !== null) {
      setAdvancedOpen(true);
    }
  }, [scrollRequest]);
  const messagingRow = React.useRef<HTMLDivElement>(null);
  const [childrenSettled, setChildrenSettled] = React.useState(children === undefined);
  const settleChildren = React.useCallback(() => setChildrenSettled(true), []);
  // Everything above the row changes height as it loads: the What changed
  // note (settings), Auto's row (providers) and the rules list.
  const settled = childrenSettled && !settings.isLoading && !providers.isLoading;
  React.useEffect(() => {
    if (scrollRequest === null || !settled || !advancedOpen || !messagingRow.current) return;
    return glideIntoView(messagingRow.current, { animate: !prefersReducedMotion() });
  }, [scrollRequest, settled, advancedOpen]);

  const choose = (next: ApprovalMode) => {
    if (next === mode && settings.data?.approvalMode !== undefined) return;
    void save({ approvalMode: next }, "Couldn't change approvals.");
  };

  return (
    <>
      {showChanges ? (
        <Callout role="note" aria-label="What changed" className="mb-7 gap-2 p-4">
          <Text variant="strong">What changed</Text>
          <ul className="flex list-disc flex-col gap-1 pl-5 text-small text-secondary">
            <li>
              Approvals now follow one mode for this {computer}. You're on{" "}
              {APPROVAL_MODE_LABELS[mode]}, so Aiden asks as before.
            </li>
            <li>
              Auto lets a model approve routine actions and ask you about the rest. It's your choice
              and never turns on by itself.
            </li>
            <li>
              Workspaces with Full access now use Never ask, with commands and file changes still
              allowed there.
            </li>
            <li>
              A routine no longer waits for your OK. A step that needs it is skipped and the Bot
              tells you.
            </li>
          </ul>
          <div>
            <Button
              size="small"
              variant="filled"
              onClick={() => void save({ approvalChangesSeen: true }, "Couldn't save that.")}
            >
              Got it
            </Button>
          </div>
        </Callout>
      ) : null}
      <FieldSet
        title="When Aiden asks"
        hint={
          <InfoHint topic="approval modes">
            Every Bot and workspace follows this, unless a workspace has its own in Workspace
            settings. Passwords and codes always come to you. Purchases and money do too, except in
            Never ask.
          </InfoHint>
        }
      >
        <RadioGroup
          orientation="vertical"
          aria-label="Approval mode"
          value={mode}
          onValueChange={(value) => choose(value as ApprovalMode)}
          disabled={settings.isLoading}
          aria-busy={saving}
          className="gap-1 p-2"
        >
          {modes.map((value) => (
            <RadioChoiceCard
              key={value}
              value={value}
              title={APPROVAL_MODE_LABELS[value]}
              description={approvalModeHelp(value, computer)}
              radioProps={{ "aria-label": APPROVAL_MODE_LABELS[value] }}
            />
          ))}
        </RadioGroup>
        <div className="flex flex-col gap-1.5 px-4 pb-4">
          <Text as="p" variant="small" color="secondary" className="text-pretty">
            In Auto, each action it reviews is sent to the approval model, with typed text,
            passwords and card details left out.
          </Text>
          {!usableModel && !providers.isLoading ? (
            <Text as="p" variant="small" color="secondary" className="text-pretty">
              Auto appears once a model is connected in Providers.
            </Text>
          ) : null}
        </div>
      </FieldSet>
      <ApprovalsContentSettledContext.Provider value={settleChildren}>
        {children}
      </ApprovalsContentSettledContext.Provider>
      <SettingsDisclosure
        title="Advanced"
        summary={advancedSummary}
        open={advancedOpen}
        onOpenChange={(next) => {
          setAdvancedTouched(true);
          setAdvancedOpen(next);
        }}
      >
        <Field
          label="Approval model"
          hint={
            <InfoHint topic="approval model">
              The model Auto asks before an action runs. By default it uses the chat's or Bot's own
              model so nothing goes elsewhere.
            </InfoHint>
          }
        >
          <Select
            value={modelChoice}
            disabled={!usableModel}
            onValueChange={(value) => {
              if (value === modelChoice) return;
              if (value === CHAT_MODEL) {
                void save({ approvalModel: null }, "Couldn't change the approval model.");
                return;
              }
              const [providerId, ...rest] = value.split("::");
              void save(
                { approvalModel: { providerId: providerId!, model: rest.join("::") } },
                "Couldn't change the approval model.",
              );
            }}
          >
            <SelectTrigger size="small" aria-label="Approval model">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={CHAT_MODEL}>The chat's model</SelectItem>
              {usable.flatMap((provider) =>
                provider.models.map((model) => (
                  <SelectItem
                    key={modelValue(provider.id, model)}
                    value={modelValue(provider.id, model)}
                  >
                    {`${provider.label} · ${model}`}
                  </SelectItem>
                )),
              )}
              {approvalModel && !approvalModelAvailable ? (
                <SelectItem
                  value={modelChoice}
                >{`${approvalModel.model} (unavailable)`}</SelectItem>
              ) : null}
            </SelectContent>
          </Select>
        </Field>
        <Field
          label="Bot messaging"
          hint={
            <InfoHint topic="Bot messaging">
              Each Bot can still be turned off in its own Settings tab.
            </InfoHint>
          }
          description="Bots can ask each other for help and bring answers back."
        >
          <div ref={messagingRow} className="flex">
            <Switch
              aria-label="Bot messaging"
              checked={botMessaging}
              disabled={settings.isLoading || saving}
              onCheckedChange={(next) =>
                void save({ botMessaging: next }, "Couldn't change Bot messaging.")
              }
            />
          </div>
        </Field>
        {offersChildChats ? (
          <Field
            label="Chats can start other chats"
            hint={
              <InfoHint topic="chats starting other chats">
                Started chats can't do more than the chat that started them.
              </InfoHint>
            }
            description="A chat can start follow-up chats in its workspace; their approvals still come to you."
          >
            <Switch
              aria-label="Chats can start other chats"
              checked={childChats}
              disabled={settings.isLoading || saving}
              onCheckedChange={(next) =>
                void save(
                  { childChats: next },
                  "Couldn't change whether chats can start other chats.",
                )
              }
            />
          </Field>
        ) : null}
        {legacyRoutines ? (
          <Field
            label="Routines go ahead without asking"
            hint={
              <InfoHint topic="routines going ahead">
                An older setting you turned on. Once off, it can't be turned back on; use Never ask
                instead.
              </InfoHint>
            }
            description="Routines run Ask first steps and connected-app changes without asking."
          >
            <Switch
              aria-label="Let routines go ahead without asking"
              checked
              disabled={saving}
              onCheckedChange={(next) => {
                if (!next)
                  void save(
                    { botRoutinesGoAhead: false },
                    "Couldn't change how routines handle these steps.",
                  );
              }}
            />
          </Field>
        ) : null}
      </SettingsDisclosure>
    </>
  );
}
