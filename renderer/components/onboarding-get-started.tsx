import * as React from "react";
import { Bot, Compass, FolderOpen, X } from "lucide-react";
import { useAppCapabilities } from "../lib/app-capabilities";
import { focusRegionWhenShown } from "../lib/focus-regions";
import { visibleOnboardingFeatures } from "../lib/onboarding-provider";
import {
  dismissGetStarted,
  isGetStartedDismissed,
  ONBOARDING_GET_STARTED_CHANGE_EVENT,
} from "../lib/onboarding-state";
import { BotStarterCarousel } from "../main/bots/bot-starter-carousel";
import {
  filterOnboardingFeatures,
  ONBOARDING_FEATURE_GROUPS,
  OnboardingFeatureGallery,
  onboardingFeatures,
  type FeatureGroupId,
} from "./onboarding-feature-gallery";
import { Button, Dialog, Input, Text } from "./ui";

export function useGetStartedDismissed(): boolean {
  const [dismissed, setDismissed] = React.useState(() => isGetStartedDismissed());

  React.useEffect(() => {
    const sync = () => setDismissed(isGetStartedDismissed());
    sync();
    window.addEventListener(ONBOARDING_GET_STARTED_CHANGE_EVENT, sync);
    window.addEventListener("storage", sync);
    return () => {
      window.removeEventListener(ONBOARDING_GET_STARTED_CHANGE_EVENT, sync);
      window.removeEventListener("storage", sync);
    };
  }, []);

  return dismissed;
}

export function CapabilityStudioDialog({
  open,
  onOpenChange,
  returnFocus,
}: {
  open: boolean;
  onOpenChange(open: boolean): void;
  returnFocus?: () => HTMLElement | null;
}) {
  const capabilities = useAppCapabilities();
  const [query, setQuery] = React.useState("");
  const [selectedGroup, setSelectedGroup] = React.useState<FeatureGroupId | "all">("all");

  React.useEffect(() => {
    if (!open) {
      setQuery("");
      setSelectedGroup("all");
    }
  }, [open]);

  const availableFeatures = React.useMemo(
    () =>
      visibleOnboardingFeatures(onboardingFeatures, {
        bots: capabilities.bots,
        botComputers: capabilities.botComputers,
        computerUse: capabilities.computerUse,
        platform: capabilities.platform,
      }),
    [capabilities.bots, capabilities.botComputers, capabilities.computerUse, capabilities.platform],
  );

  const filteredFeatures = React.useMemo(
    () => filterOnboardingFeatures(availableFeatures, { group: selectedGroup, query }),
    [availableFeatures, query, selectedGroup],
  );

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      size="wide"
      confirmHidden
      returnFocus={returnFocus}
      title="Capabilities"
      description="Explore what Aiden can do across your workspace, models, and automations."
    >
      <div className="flex min-h-0 flex-col gap-3">
        <Input
          placeholder="Search capabilities…"
          value={query}
          onChange={(event) => setQuery(event.currentTarget.value)}
          aria-label="Search capabilities"
        />
        <div
          role="group"
          aria-label="Capability categories"
          className="flex flex-wrap items-center gap-1.5"
        >
          <Button
            size="small"
            variant={selectedGroup === "all" ? "filled" : "muted"}
            aria-pressed={selectedGroup === "all"}
            onClick={() => setSelectedGroup("all")}
          >
            All
          </Button>
          {ONBOARDING_FEATURE_GROUPS.map((group) => {
            const active = selectedGroup === group.id;
            return (
              <Button
                key={group.id}
                size="small"
                variant={active ? "filled" : "muted"}
                aria-pressed={active}
                onClick={() => setSelectedGroup(group.id)}
              >
                {group.title}
              </Button>
            );
          })}
        </div>
        <div className="max-h-[52vh] min-h-0 overflow-y-auto pr-1 [&_[data-onboarding-bento]]:mt-1">
          <OnboardingFeatureGallery features={filteredFeatures} platform={capabilities.platform} />
        </div>
      </div>
    </Dialog>
  );
}

export function StarterBotsDialog({
  open,
  onOpenChange,
  onOpenBotChat,
  returnFocus,
}: {
  open: boolean;
  onOpenChange(open: boolean): void;
  onOpenBotChat(botId: string): void;
  returnFocus?: () => HTMLElement | null;
}) {
  const openingBotRef = React.useRef(false);

  React.useEffect(() => {
    if (open) openingBotRef.current = false;
  }, [open]);

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      size="wide"
      confirmHidden
      returnFocus={() =>
        openingBotRef.current ? document.body : (returnFocus?.() ?? null)
      }
      title="Meet your first Bot"
      description="Bots hand you the steps only you should do, and follow rules you set."
    >
      <BotStarterCarousel
        onOpenChat={(bot) => {
          openingBotRef.current = true;
          (document.activeElement as HTMLElement | null)?.blur?.();
          onOpenChange(false);
          onOpenBotChat(bot.id);
          focusRegionWhenShown("composer");
        }}
      />
    </Dialog>
  );
}

export function OnboardingGetStartedStrip({
  onOpenFolder,
  onOpenBotChat,
}: {
  onOpenFolder(): void | Promise<void>;
  onOpenBotChat(botId: string): void;
}) {
  const capabilities = useAppCapabilities();
  const dismissed = useGetStartedDismissed();
  const [botsOpen, setBotsOpen] = React.useState(false);
  const [capabilitiesOpen, setCapabilitiesOpen] = React.useState(false);
  const botsTriggerRef = React.useRef<HTMLButtonElement | null>(null);
  const capabilitiesTriggerRef = React.useRef<HTMLButtonElement | null>(null);

  if (dismissed) return null;

  return (
    <>
      <section
        data-get-started-strip
        aria-label="Get started"
        className="rounded-card bg-well px-3.5 py-2.5"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 flex-wrap items-center gap-1.5">
            <Text variant="small-strong" color="secondary" className="mr-1 shrink-0">
              Get started
            </Text>
            <Button variant="muted" size="small" onClick={() => void onOpenFolder()}>
              <FolderOpen aria-hidden="true" />
              Open folder
            </Button>
            {capabilities.bots ? (
              <Button
                ref={botsTriggerRef}
                variant="muted"
                size="small"
                onClick={() => setBotsOpen(true)}
              >
                <Bot aria-hidden="true" />
                Try a Bot
              </Button>
            ) : null}
            <Button
              ref={capabilitiesTriggerRef}
              variant="muted"
              size="small"
              onClick={() => setCapabilitiesOpen(true)}
            >
              <Compass aria-hidden="true" />
              Explore capabilities
            </Button>
          </div>
          <Button
            variant="transparent"
            size="small"
            iconOnly
            aria-label="Dismiss get started"
            className="shrink-0 self-start text-tertiary hover:text-primary"
            onClick={() => dismissGetStarted()}
          >
            <X aria-hidden="true" />
          </Button>
        </div>
      </section>
      {capabilities.bots ? (
        <StarterBotsDialog
          open={botsOpen}
          onOpenChange={setBotsOpen}
          onOpenBotChat={onOpenBotChat}
          returnFocus={() => botsTriggerRef.current}
        />
      ) : null}
      <CapabilityStudioDialog
        open={capabilitiesOpen}
        onOpenChange={setCapabilitiesOpen}
        returnFocus={() => capabilitiesTriggerRef.current}
      />
    </>
  );
}
