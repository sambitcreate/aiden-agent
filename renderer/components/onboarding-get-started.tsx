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
import type { FeatureGroupId } from "./onboarding-feature-gallery";
import { Button, Dialog, Input, Text } from "./ui";

type FeatureGalleryModule = typeof import("./onboarding-feature-gallery");
type BotTemplatesDialogModule = typeof import("../main/bots/bot-templates-dialog");

let featureGalleryModuleCache: FeatureGalleryModule | null = null;
let featureGalleryModulePromise: Promise<FeatureGalleryModule> | null = null;

function loadFeatureGalleryModule(): Promise<FeatureGalleryModule> {
  if (featureGalleryModuleCache) return Promise.resolve(featureGalleryModuleCache);
  featureGalleryModulePromise ??= import("./onboarding-feature-gallery")
    .then((mod) => {
      featureGalleryModuleCache = mod;
      return mod;
    })
    .catch((error) => {
      featureGalleryModulePromise = null;
      throw error;
    });
  return featureGalleryModulePromise;
}

let botTemplatesDialogCache: BotTemplatesDialogModule["BotTemplatesDialog"] | null = null;
let botTemplatesDialogPromise: Promise<BotTemplatesDialogModule["BotTemplatesDialog"]> | null =
  null;

function loadBotTemplatesDialog(): Promise<BotTemplatesDialogModule["BotTemplatesDialog"]> {
  if (botTemplatesDialogCache) return Promise.resolve(botTemplatesDialogCache);
  botTemplatesDialogPromise ??= import("../main/bots/bot-templates-dialog")
    .then((mod) => {
      botTemplatesDialogCache = mod.BotTemplatesDialog;
      return mod.BotTemplatesDialog;
    })
    .catch((error) => {
      botTemplatesDialogPromise = null;
      throw error;
    });
  return botTemplatesDialogPromise;
}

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
  const [galleryModule, setGalleryModule] = React.useState<FeatureGalleryModule | null>(
    () => featureGalleryModuleCache,
  );

  React.useEffect(() => {
    if (!open) {
      setQuery("");
      setSelectedGroup("all");
      return;
    }
    if (galleryModule) return;
    let cancelled = false;
    void loadFeatureGalleryModule().then((mod) => {
      if (!cancelled) setGalleryModule(mod);
    });
    return () => {
      cancelled = true;
    };
  }, [galleryModule, open]);

  const availableFeatures = React.useMemo(
    () =>
      galleryModule
        ? visibleOnboardingFeatures(galleryModule.onboardingFeatures, {
            bots: capabilities.bots,
            botComputers: capabilities.botComputers,
            computerUse: capabilities.computerUse,
            designMode: capabilities.designMode,
            designLive: capabilities.designLive,
            mcpServer: capabilities.mcpServer,
            childChats: capabilities.childChats,
            platform: capabilities.platform,
          })
        : [],
    [
      capabilities.bots,
      capabilities.botComputers,
      capabilities.childChats,
      capabilities.computerUse,
      capabilities.designLive,
      capabilities.designMode,
      capabilities.mcpServer,
      capabilities.platform,
      galleryModule,
    ],
  );

  const filteredFeatures = React.useMemo(
    () =>
      galleryModule
        ? galleryModule.filterOnboardingFeatures(availableFeatures, {
            group: selectedGroup,
            query,
            platform: capabilities.platform,
          })
        : [],
    [availableFeatures, capabilities.platform, galleryModule, query, selectedGroup],
  );

  const OnboardingFeatureGallery = galleryModule?.OnboardingFeatureGallery;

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
          {(galleryModule?.ONBOARDING_FEATURE_GROUPS ?? []).map((group) => {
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
          {OnboardingFeatureGallery ? (
            <OnboardingFeatureGallery
              features={filteredFeatures}
              platform={capabilities.platform}
            />
          ) : null}
        </div>
      </div>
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
  const [BotTemplatesDialogComp, setBotTemplatesDialogComp] = React.useState<
    BotTemplatesDialogModule["BotTemplatesDialog"] | null
  >(() => botTemplatesDialogCache);
  const botsTriggerRef = React.useRef<HTMLButtonElement | null>(null);
  const capabilitiesTriggerRef = React.useRef<HTMLButtonElement | null>(null);

  React.useEffect(() => {
    if (!botsOpen || BotTemplatesDialogComp) return;
    let cancelled = false;
    void loadBotTemplatesDialog().then((comp) => {
      if (!cancelled) setBotTemplatesDialogComp(() => comp);
    });
    return () => {
      cancelled = true;
    };
  }, [BotTemplatesDialogComp, botsOpen]);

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
      {capabilities.bots && BotTemplatesDialogComp ? (
        <BotTemplatesDialogComp
          open={botsOpen}
          onOpenChange={setBotsOpen}
          returnFocus={() => botsTriggerRef.current}
          onOpenChat={(bot) => {
            (document.activeElement as HTMLElement | null)?.blur?.();
            onOpenBotChat(bot.id);
            focusRegionWhenShown("composer");
          }}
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
