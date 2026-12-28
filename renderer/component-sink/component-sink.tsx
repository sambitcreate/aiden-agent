// Component sink: every shared primitive in its states on one page, with a
// toolbar for the theme preset, light/dark, contrast, reduce motion, UI font
// size, and a dev-only "Demo data / Worst case" break-ui stress toggle.
// Development only: the Vite dev server serves it at /component-sink.html, and
// the production build has no entry for that page, so nothing in the packaged
// app can reach it.

import * as React from "react";
import "../main/settings/settings.css";
import {
  Bell,
  ChevronDown,
  ChevronRight,
  Contrast,
  Copy,
  FlaskConical,
  Info,
  LoaderCircle,
  Palette,
  Plus,
  Sparkles,
  Trash2,
  TriangleAlert,
} from "lucide-react";
import {
  ComposerBanner,
  ComposerBannerActions,
  ComposerBannerContent,
  ComposerBannerDismiss,
  ComposerBannerIcon,
  ComposerBannerNoticeText,
  ComposerBannerTitle,
} from "../components/composer-banner";
import { ComposerBannerSlot, ComposerBannerStack } from "../components/composer-banner-stack";
import {
  AidenIcon,
  AlertDialog,
  Badge,
  Button,
  Callout,
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuSub,
  ContextMenuSubContent,
  ContextMenuSubTrigger,
  ContextMenuTrigger,
  Dialog,
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
  EmptyState,
  ErrorBoundaryView,
  Field,
  FieldRowButton,
  FieldSet,
  HoverCard,
  HoverCardContent,
  HoverCardTrigger,
  InlineMetadata,
  Input,
  Label,
  Popover,
  PopoverAnchor,
  PopoverContent,
  PopoverTrigger,
  RadioChoiceCard,
  RadioGroup,
  RadioGroupItem,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Separator,
  SettingsDisclosure,
  SidebarList,
  SidebarListGroup,
  SidebarListItem,
  Status,
  Switch,
  Text,
  Textarea,
  Toaster,
  TooltipProvider,
  toast,
  type BadgeColor,
} from "../components/ui";
import {
  Checkbox,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  DataTable,
  Disclosure,
  Kbd,
  Progress,
  Segmented,
  Slider,
  Stat,
  Tabs,
  Tooltip,
} from "../components/ui-primitives";
import { AidenActivityMark } from "../components/aiden-activity-mark";
import { ListSearchField } from "../components/list-search-field";
import { MemoryCardIcon } from "../components/memory-card-icon";
import { ProviderIcon } from "../components/provider-icon";
import { InfoHint } from "../components/ui-info-hint";
import {
  SettingsPage,
  SettingsPageTabs,
  SettingsSubpage,
} from "../components/settings/settings-page";
import { ResilientImage } from "../images/resilient-image";
import {
  APPEARANCE_STORAGE_KEY,
  applyAppearanceConfig,
  effectiveAppearanceScheme,
  readCachedAppearance,
} from "../lib/appearance-runtime";
import { SETTINGS_PAGES, type SettingsSection } from "../lib/settings-section";
import { cn } from "../lib/ui-utils";
import {
  createDefaultAppearanceConfig,
  getPresetVariant,
  THEME_PRESETS,
  type AppearanceScheme,
  type ThemePresetId,
} from "../shared/appearance";

type SinkDataMode = "demo" | "worst";

interface SinkAppearanceState {
  preset: ThemePresetId;
  scheme: AppearanceScheme;
  highContrast: boolean;
  reduceMotion: boolean;
  uiFontSize: number;
}

const BUTTON_VARIANTS = [
  "filled",
  "muted",
  "transparent",
  "glass",
  "toolbar",
  "bar",
  "glassAccent",
  "accent",
  "destructive",
] as const;
const BADGE_COLORS: readonly BadgeColor[] = ["gray", "green", "red", "blue", "warning"];
const UI_FONT_SIZES = [12, 14, 16, 18] as const;
const ACTIVITY_MARKS = [
  "tri-step",
  "quad-shuffle",
  "compose",
  "scan-grid",
  "glance",
  "bounce",
  "helix-duplex",
] as const;

const WORST = {
  longName: "plugin:northwind-enterprise-monorepo-compliance-reviewer-v2-extended",
  longModel: "openrouter/anthropic/claude-opus-4-1-20250805:extended-thinking",
  longPath:
    "/Users/aleksandra-wisniewska/Documents/client-work/northwind-enterprise-monorepo/packages/billing-reconciliation-v2",
  multilingual: "👩🏽‍💻 Priya — Daily Ops & Escalation Triage · 東京/العربية · José Muñoz III",
  hugeCount: "1,284,910",
  hugeCost: "$4,829.50",
} as const;

/**
 * Applies appearance overrides through the app's own `applyAppearanceConfig`.
 * That call also caches what it applies, so the cached value is put back
 * afterwards and the sink never changes this origin's saved appearance.
 */
function applySinkAppearance(state: SinkAppearanceState): void {
  let cached: string | null = null;
  try {
    cached = localStorage.getItem(APPEARANCE_STORAGE_KEY);
  } catch {
    // Storage is unavailable: nothing to put back.
  }
  const base = readCachedAppearance() ?? createDefaultAppearanceConfig();
  const variant = getPresetVariant(state.preset, state.scheme);
  applyAppearanceConfig(
    {
      ...base,
      mode: state.scheme,
      reduceMotion: state.reduceMotion ? "on" : "off",
      uiFontSize: state.uiFontSize,
      [state.scheme]: {
        ...variant,
        contrast: state.highContrast ? 100 : variant.contrast,
      },
    },
    state.scheme === "dark",
    state.highContrast,
  );
  try {
    if (cached === null) localStorage.removeItem(APPEARANCE_STORAGE_KEY);
    else localStorage.setItem(APPEARANCE_STORAGE_KEY, cached);
  } catch {
    // Same as above.
  }
}

function initialAppearance(): SinkAppearanceState {
  const config = readCachedAppearance() ?? createDefaultAppearanceConfig();
  const scheme = effectiveAppearanceScheme(config);
  const preset = config[scheme].preset;
  return {
    scheme,
    preset: preset === "custom" ? "aiden" : preset,
    highContrast: false,
    reduceMotion: config.reduceMotion === "on",
    uiFontSize: config.uiFontSize,
  };
}

function initialDataMode(): SinkDataMode {
  if (typeof window === "undefined") return "demo";
  try {
    return new URLSearchParams(window.location.search).get("data") === "worst" ? "worst" : "demo";
  } catch {
    return "demo";
  }
}

/** One labelled group of cases. */
function SinkSection({ title, children }: React.PropsWithChildren<{ title: string }>) {
  return (
    <section aria-labelledby={`sink-${title}`} className="flex flex-col gap-4">
      <Text as="h2" id={`sink-${title}`} variant="heading2">
        {title}
      </Text>
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">{children}</div>
    </section>
  );
}

/**
 * One case. `covers` lists the shared exports it shows, space-separated, in
 * `data-sink`; the sink test checks it against the core modules' real exports.
 * Supplemental cases outside those four modules omit `covers`.
 */
function SinkCase({
  covers,
  title,
  children,
}: React.PropsWithChildren<{ covers?: string; title: string }>) {
  return (
    <div data-sink={covers} className="flex min-w-0 flex-col gap-3 rounded-card bg-well p-4">
      <Text variant="small-strong" color="secondary">
        {title}
      </Text>
      <div className="flex min-w-0 flex-wrap items-center gap-3">{children}</div>
    </div>
  );
}

function Toolbar({
  appearance,
  dataMode,
  onAppearance,
  onDataMode,
}: {
  appearance: SinkAppearanceState;
  dataMode: SinkDataMode;
  onAppearance: (patch: Partial<SinkAppearanceState>) => void;
  onDataMode: (mode: SinkDataMode) => void;
}) {
  const label =
    THEME_PRESETS.find((entry) => entry.id === appearance.preset)?.label ?? appearance.preset;
  return (
    <header className="sticky top-0 z-10 flex flex-wrap items-center gap-2 border-b border-separator bg-background px-6 py-3">
      <AidenIcon />
      <Text variant="strong">Component sink</Text>
      <InlineMetadata>Development only</InlineMetadata>
      <div className="ml-auto flex flex-wrap items-center gap-2">
        <Segmented
          aria-label="Fixture data"
          value={dataMode}
          onValueChange={onDataMode}
          options={[
            { value: "demo", label: "Demo data" },
            { value: "worst", label: "Worst case" },
          ]}
        />
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button variant="filled" size="small" aria-label={`Theme preset: ${label}`}>
              <Palette aria-hidden="true" />
              {label}
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuLabel>Theme preset</DropdownMenuLabel>
            <DropdownMenuRadioGroup
              value={appearance.preset}
              onValueChange={(next) => onAppearance({ preset: next as ThemePresetId })}
            >
              {THEME_PRESETS.map((entry) => (
                <DropdownMenuRadioItem key={entry.id} value={entry.id}>
                  {entry.label}
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
          </DropdownMenuContent>
        </DropdownMenu>
        <Segmented
          aria-label="Scheme"
          value={appearance.scheme}
          onValueChange={(scheme) => onAppearance({ scheme })}
          options={[
            { value: "light", label: "Light" },
            { value: "dark", label: "Dark" },
          ]}
        />
        <Select
          value={String(appearance.uiFontSize)}
          onValueChange={(value) => onAppearance({ uiFontSize: Number(value) })}
        >
          <SelectTrigger size="small" aria-label="UI font size" className="w-20 tabular-nums">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {UI_FONT_SIZES.map((size) => (
              <SelectItem key={size} value={String(size)}>
                {`${size}px`}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button
          variant="bar"
          size="small"
          aria-pressed={appearance.highContrast}
          onClick={() => onAppearance({ highContrast: !appearance.highContrast })}
        >
          <Contrast aria-hidden="true" />
          Contrast
        </Button>
        <Button
          variant="bar"
          size="small"
          aria-pressed={appearance.reduceMotion}
          onClick={() => onAppearance({ reduceMotion: !appearance.reduceMotion })}
        >
          <Sparkles aria-hidden="true" />
          Reduce motion
        </Button>
      </div>
    </header>
  );
}

function ButtonCases() {
  return (
    <>
      <SinkCase covers="Button" title="Variants: rest, disabled, loading">
        <div className="grid w-full grid-cols-[auto_repeat(3,max-content)] items-center gap-x-3 gap-y-2 overflow-x-auto">
          {BUTTON_VARIANTS.map((variant) => (
            <React.Fragment key={variant}>
              <InlineMetadata>{variant}</InlineMetadata>
              <Button variant={variant}>Save</Button>
              <Button variant={variant} disabled>
                Save
              </Button>
              <Button variant={variant} disabled aria-busy="true">
                <LoaderCircle
                  className="motion-safe:animate-spin motion-reduce:animate-none"
                  aria-hidden="true"
                />
                Saving…
              </Button>
            </React.Fragment>
          ))}
        </div>
      </SinkCase>
      <SinkCase covers="Button" title="Sizes, icon-only, link, joined squircle group">
        <Button size="small">Small</Button>
        <Button size="medium">Medium</Button>
        <Button size="large">Large</Button>
        <Button iconOnly aria-label="Add">
          <Plus aria-hidden="true" />
        </Button>
        <Button iconOnly variant="bar" size="small" aria-label="Notifications" aria-pressed="true">
          <Bell aria-hidden="true" />
        </Button>
        <Button pressFeedback variant="accent">
          Press feedback
        </Button>
        <Button asChild variant="transparent">
          <a href="#sink-Buttons">Button link</a>
        </Button>
        <div className="squircle-control squircle-action-group inline-flex overflow-visible">
          <Button variant="accent" size="small">
            Allow once
          </Button>
          <Button variant="accent" size="small" iconOnly aria-label="More allow scopes">
            <ChevronDown aria-hidden="true" />
          </Button>
        </div>
      </SinkCase>
    </>
  );
}

function InputCases({ worst }: { worst: boolean }) {
  const [select, setSelect] = React.useState("balanced");
  const [query, setQuery] = React.useState(worst ? WORST.longModel : "");
  return (
    <>
      <SinkCase covers="Input Label" title="Input: empty, filled, disabled, invalid">
        <div className="grid w-full grid-cols-1 gap-2">
          <Label htmlFor="sink-input-empty">Empty</Label>
          <Input id="sink-input-empty" placeholder={worst ? WORST.longPath : "Search chats"} />
          <Input aria-label="Filled" defaultValue="Weekly report" />
          <Input
            aria-label="Disabled"
            defaultValue={worst ? WORST.longPath : "Read only"}
            disabled
          />
          <Input aria-label="Invalid" defaultValue="not a url" aria-invalid="true" />
        </div>
      </SinkCase>
      <SinkCase covers="Textarea" title="Textarea: empty, filled, compact, disabled, invalid">
        <div className="grid w-full grid-cols-1 gap-2">
          <Textarea aria-label="Empty textarea" placeholder="Add instructions" />
          <Textarea
            aria-label="Filled textarea"
            defaultValue={worst ? `${WORST.multilingual}\n${WORST.longPath}` : "Line one\nLine two"}
          />
          <Textarea aria-label="Compact textarea" density="compact" placeholder="Compact" />
          <Textarea aria-label="Disabled textarea" defaultValue="Read only" disabled />
          <Textarea aria-label="Invalid textarea" defaultValue="Too long" aria-invalid="true" />
        </div>
      </SinkCase>
      <SinkCase
        covers="Select SelectTrigger SelectValue SelectContent SelectItem"
        title="Select: default, small, disabled"
      >
        <div className="grid w-full grid-cols-1 gap-2">
          <Select value={select} onValueChange={setSelect}>
            <SelectTrigger aria-label="Thinking">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="fast">Fast</SelectItem>
              <SelectItem value="balanced">{worst ? WORST.longModel : "Balanced"}</SelectItem>
              <SelectItem value="deep">Deep</SelectItem>
              <SelectItem value="off" disabled>
                Off (unavailable)
              </SelectItem>
            </SelectContent>
          </Select>
          <Select defaultValue="end">
            <SelectTrigger size="small" aria-label="Path format">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="end">End</SelectItem>
              <SelectItem value="middle">Middle</SelectItem>
            </SelectContent>
          </Select>
          <Select defaultValue="end" disabled>
            <SelectTrigger aria-label="Disabled select">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="end">Disabled</SelectItem>
            </SelectContent>
          </Select>
        </div>
      </SinkCase>
      <SinkCase title="ListSearchField: compact & fullWidth clearable">
        <div className="flex w-full min-w-0 flex-col gap-2">
          <ListSearchField noun="models" value={query} onChange={setQuery} clearable />
          <ListSearchField
            noun="settings"
            value={query}
            onChange={setQuery}
            placeholder={worst ? `Filter ${WORST.longName}` : "Search settings"}
            fullWidth
            clearable
          />
        </div>
      </SinkCase>
    </>
  );
}

function ChoiceCases({ worst }: { worst: boolean }) {
  const [checked, setChecked] = React.useState(true);
  const [segment, setSegment] = React.useState<"all" | "active" | "paused">("all");
  const [tab, setTab] = React.useState<"general" | "advanced">("general");
  const [choiceCard, setChoiceCard] = React.useState("ask");
  const [slider, setSlider] = React.useState(40);
  return (
    <>
      <SinkCase covers="Switch" title="Switch: off, on, disabled">
        <Switch aria-label="Off" />
        <Switch aria-label="On" defaultChecked />
        <Switch aria-label="Disabled off" disabled />
        <Switch aria-label="Disabled on" defaultChecked disabled />
      </SinkCase>
      <SinkCase covers="Checkbox" title="Checkbox: off, on, disabled">
        <Checkbox label="Unchecked" checked={false} onCheckedChange={() => undefined} />
        <Checkbox
          label={worst ? WORST.multilingual : "Toggle me"}
          checked={checked}
          onCheckedChange={setChecked}
        />
        <Checkbox label="Disabled" checked disabled onCheckedChange={() => undefined} />
      </SinkCase>
      <SinkCase covers="RadioGroup RadioGroupItem" title="Radio: vertical, disabled item">
        <RadioGroup defaultValue="queue" orientation="vertical" aria-label="Busy sends">
          {[
            { value: "queue", label: "Queue" },
            { value: "steer", label: "Steer" },
            { value: "off", label: "Unavailable", disabled: true },
          ].map((item) => (
            <Label key={item.value}>
              <RadioGroupItem value={item.value} disabled={item.disabled} />
              {item.label}
            </Label>
          ))}
        </RadioGroup>
      </SinkCase>
      <SinkCase covers="RadioChoiceCard" title="RadioChoiceCard: borderless selection cards">
        <RadioGroup
          value={choiceCard}
          onValueChange={setChoiceCard}
          orientation="vertical"
          aria-label="Approval policy"
          className="w-full gap-2"
        >
          <RadioChoiceCard
            value="ask"
            title={worst ? WORST.longName : "Ask before running"}
            description={
              worst ? WORST.longPath : "Review commands and edits before Aiden applies them."
            }
            badge={
              <Badge size="compact" color="blue">
                Recommended
              </Badge>
            }
          />
          <RadioChoiceCard
            value="full"
            title="Full access"
            description="Run workspace commands without pausing for approval."
            badge={
              <Badge size="compact" color="warning">
                Elevated
              </Badge>
            }
          />
          <RadioChoiceCard
            value="locked"
            title="Managed by organization"
            description="Unavailable in this profile."
            disabled
          />
        </RadioGroup>
      </SinkCase>
      <SinkCase covers="Segmented Tabs" title="Segmented, Tabs">
        <Segmented
          aria-label="Filter"
          value={segment}
          onValueChange={setSegment}
          options={[
            { value: "all", label: "All" },
            { value: "active", label: "Active" },
            { value: "paused", label: "Paused" },
          ]}
        />
        <Segmented
          aria-label="Disabled filter"
          disabled
          value="all"
          onValueChange={() => undefined}
          options={[{ value: "all", label: "Disabled" }]}
        />
        <Tabs
          aria-label="Sections"
          value={tab}
          onValueChange={setTab}
          items={[
            { value: "general", label: "General" },
            { value: "advanced", label: "Advanced" },
          ]}
        />
      </SinkCase>
      <SinkCase covers="Slider Progress" title="Slider, Progress">
        <div className="grid w-full grid-cols-1 gap-3">
          <Slider
            label="Volume"
            value={slider}
            onValueChange={setSlider}
            valueLabel={`${slider}%`}
          />
          <Slider label="Disabled" value={60} disabled onValueChange={() => undefined} />
          <Progress label="Download" value={65} />
          <Progress label="Preparing" indeterminate />
        </div>
      </SinkCase>
    </>
  );
}

function StatusCases({ worst }: { worst: boolean }) {
  return (
    <>
      <SinkCase covers="Badge" title="Badge: every color, with and without icon">
        {BADGE_COLORS.map((color) => (
          <Badge key={color} color={color}>
            {color}
          </Badge>
        ))}
        {BADGE_COLORS.map((color) => (
          <Badge key={`${color}-icon`} color={color} icon={<Bell />}>
            {color}
          </Badge>
        ))}
      </SinkCase>
      <SinkCase title="Badge: compact size">
        {BADGE_COLORS.map((color) => (
          <Badge key={`compact-${color}`} size="compact" color={color}>
            {color === "warning" ? "Needs you" : color === "blue" ? "Beta" : color}
          </Badge>
        ))}
        <Badge size="compact" color="blue" icon={<Bell />}>
          {worst ? WORST.hugeCount : "12"}
        </Badge>
      </SinkCase>
      <SinkCase covers="Status" title="Status: default, error">
        <Status>Connected</Status>
        <Status variant="error">Failed</Status>
      </SinkCase>
      <SinkCase covers="Callout" title="Callout: neutral and status fills">
        <div className="grid w-full grid-cols-1 gap-2">
          {([undefined, "blue", "green", "warning", "red"] as const).map((color) => (
            <Callout key={color ?? "neutral"} color={color}>
              <Text variant="small-strong" className="text-current">
                {color ?? "neutral"}
              </Text>
              <Text variant="small" className="text-current">
                {worst ? WORST.longPath : "A short explanation of what happened."}
              </Text>
            </Callout>
          ))}
        </div>
      </SinkCase>
      <SinkCase
        covers="ComposerBannerStack ComposerBannerSlot ComposerBanner ComposerBannerIcon ComposerBannerContent ComposerBannerTitle ComposerBannerNoticeText ComposerBannerActions ComposerBannerDismiss"
        title="ComposerBannerStack: attached seam-joined & detached priority groups"
      >
        <div className={cn("flex w-full min-w-0 flex-col gap-3", worst && "max-w-[360px]")}>
          <ComposerBannerStack layout="attached" className="w-full max-w-none px-0">
            <ComposerBannerSlot key="env" group="environment">
              <ComposerBanner tone="warning">
                <ComposerBannerIcon tone="warning">
                  <TriangleAlert />
                </ComposerBannerIcon>
                <ComposerBannerContent>
                  <ComposerBannerTitle>Workspace folder missing</ComposerBannerTitle>
                  <ComposerBannerNoticeText
                    details={
                      worst
                        ? WORST.longPath
                        : "Select a replacement folder or restore the worktree to continue."
                    }
                  >
                    {worst
                      ? WORST.longPath
                      : "The original workspace directory could not be found."}
                  </ComposerBannerNoticeText>
                </ComposerBannerContent>
                <ComposerBannerActions>
                  <Button size="small" variant="filled">
                    Choose folder
                  </Button>
                  <ComposerBannerDismiss onClick={() => undefined} />
                </ComposerBannerActions>
              </ComposerBanner>
            </ComposerBannerSlot>
            <ComposerBannerSlot key="status" group="status">
              <ComposerBanner tone="info">
                <ComposerBannerIcon tone="info">
                  <Info />
                </ComposerBannerIcon>
                <ComposerBannerContent>
                  <ComposerBannerNoticeText>
                    {worst ? WORST.multilingual : "1 follow-up queued while this run finishes."}
                  </ComposerBannerNoticeText>
                </ComposerBannerContent>
              </ComposerBanner>
            </ComposerBannerSlot>
          </ComposerBannerStack>
          <ComposerBannerStack layout="detached">
            <ComposerBannerSlot key="detached-neutral" group="status">
              <ComposerBanner tone="neutral">
                <ComposerBannerContent>
                  <ComposerBannerNoticeText>
                    {worst ? WORST.longName : "Detached banner for floating windows."}
                  </ComposerBannerNoticeText>
                </ComposerBannerContent>
                <ComposerBannerActions>
                  <Button size="small" variant="transparent">
                    Clear
                  </Button>
                </ComposerBannerActions>
              </ComposerBanner>
            </ComposerBannerSlot>
          </ComposerBannerStack>
        </div>
      </SinkCase>
      <SinkCase covers="EmptyState Stat" title="EmptyState, Stat">
        <EmptyState
          placement="inline"
          title="No chats yet"
          description="Start one from the message box."
          action={<Button variant="accent">New chat</Button>}
        />
        <Stat
          label="Tokens"
          value={worst ? WORST.hugeCount : "12.4k"}
          trend={0.12}
          caption="this week"
        />
        <Stat label="Cost" value={worst ? WORST.hugeCost : "$3.10"} trend={-0.4} />
      </SinkCase>
      <SinkCase title="AidenActivityMark, ProviderIcon, MemoryCardIcon & broken-image fallback">
        <div className="flex w-full flex-col gap-3">
          <div className="flex flex-wrap items-center gap-3">
            {ACTIVITY_MARKS.map((mark) => (
              <span
                key={mark}
                className="inline-flex items-center gap-1.5 text-small text-secondary"
              >
                <AidenActivityMark mark={mark} size={18} className="text-primary" />
                <span>{mark}</span>
              </span>
            ))}
            <span className="inline-flex items-center gap-1.5 text-small text-secondary">
              <AidenActivityMark
                mark="tri-step"
                size={18}
                active={false}
                className="text-tertiary"
              />
              <span>frozen</span>
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-3">
            <ProviderIcon
              providerId="anthropic"
              providerLabel="Anthropic"
              className="size-4 text-primary"
            />
            <ProviderIcon
              providerId="openai"
              providerLabel="OpenAI"
              className="size-4 text-primary"
            />
            <ProviderIcon
              providerId="google"
              providerLabel="Google"
              className="size-4 text-primary"
            />
            <ProviderIcon
              providerId="openrouter"
              providerLabel="OpenRouter"
              className="size-4 text-primary"
            />
            <ProviderIcon
              providerId="custom-gateway"
              providerLabel="Northwind"
              className="size-4 text-secondary"
            />
            <Separator orientation="vertical" className="h-4" />
            <span className="inline-flex items-center gap-1.5 text-small text-primary">
              <MemoryCardIcon className="size-4 text-secondary" />
              Memory
            </span>
            {worst ? (
              <div className="size-10 overflow-hidden rounded-control">
                <ResilientImage
                  src="broken://missing-thumbnail.png"
                  alt="Broken thumbnail stress sample"
                />
              </div>
            ) : null}
          </div>
        </div>
      </SinkCase>
      <SinkCase
        covers="ErrorBoundaryView"
        title="ErrorBoundaryView (full-window crash screen, clipped)"
      >
        <div className="h-56 w-full overflow-hidden rounded-card bg-background [&>div]:h-full">
          <ErrorBoundaryView error={new Error("Example failure")} reset={() => undefined} />
        </div>
      </SinkCase>
    </>
  );
}

function TypeCases({ worst }: { worst: boolean }) {
  return (
    <SinkCase
      covers="Text InlineMetadata Kbd Separator AidenIcon"
      title="Text ladder, colors, metadata, keys, separator, icon"
    >
      <div className="flex w-full min-w-0 flex-col gap-1">
        {(
          [
            "heading1",
            "heading2",
            "large-strong",
            "strong",
            "regular",
            "small",
            "small-strong",
            "mini",
          ] as const
        ).map((variant) => (
          <Text key={variant} variant={variant} truncate>
            {worst && variant === "strong" ? WORST.multilingual : variant}
          </Text>
        ))}
        <div className="flex flex-wrap gap-3">
          {(["primary", "secondary", "tertiary", "quaternary", "red", "status-red"] as const).map(
            (color) => (
              <Text key={color} color={color}>
                {color}
              </Text>
            ),
          )}
          <span className="text-regular text-accent-text">accent-text</span>
          <mark className="bg-transparent text-regular text-match">match</mark>
        </div>
        <InlineMetadata className="tabular-nums">
          {worst ? `${WORST.hugeCount} tokens · ${WORST.hugeCost}` : "Edited 2 minutes ago"}
        </InlineMetadata>
        <Separator className="my-2" />
        <div className="flex items-center gap-2">
          <Kbd>⌘</Kbd>
          <Kbd>K</Kbd>
          <Separator orientation="vertical" className="h-4" />
          <AidenIcon />
        </div>
      </div>
    </SinkCase>
  );
}

/** A popover opened from elsewhere (a menu item, say) at an anchor that isn't its trigger. */
function AnchoredPopoverCase() {
  const [open, setOpen] = React.useState(false);
  return (
    <SinkCase covers="PopoverAnchor" title="Popover at an anchor">
      <Popover open={open} onOpenChange={setOpen}>
        <div className="flex items-center gap-3">
          <PopoverAnchor asChild>
            <Text variant="small" color="secondary">
              Anchor
            </Text>
          </PopoverAnchor>
          <Button variant="muted" onClick={() => setOpen(true)}>
            Open at the anchor
          </Button>
        </div>
        <PopoverContent className="w-64 p-3">
          <Text variant="small">Popover content placed at the anchor, not the button.</Text>
        </PopoverContent>
      </Popover>
    </SinkCase>
  );
}

function OverlayCases() {
  const [dialog, setDialog] = React.useState<"plain" | "busy" | "blocked" | null>(null);
  const [alert, setAlert] = React.useState(false);
  const [pinned, setPinned] = React.useState(true);
  const [sort, setSort] = React.useState("recent");
  return (
    <>
      <SinkCase
        covers="Tooltip InfoHint HoverCard HoverCardTrigger HoverCardContent"
        title="Tooltip, InfoHint, HoverCard"
      >
        <Tooltip content="Copy link">
          <Button iconOnly aria-label="Copy link">
            <Copy aria-hidden="true" />
          </Button>
        </Tooltip>
        <InfoHint topic="context usage">How much of the model's context this chat uses.</InfoHint>
        <HoverCard openDelay={200}>
          <HoverCardTrigger asChild>
            <Button variant="transparent">Hover for details</Button>
          </HoverCardTrigger>
          <HoverCardContent>
            <Text variant="strong">Claude</Text>
            <Text as="p" variant="small" color="secondary">
              A hover card with a short summary.
            </Text>
          </HoverCardContent>
        </HoverCard>
      </SinkCase>
      <SinkCase covers="Popover PopoverTrigger PopoverContent" title="Popover">
        <Popover>
          <PopoverTrigger asChild>
            <Button>Open popover</Button>
          </PopoverTrigger>
          <PopoverContent className="w-64 p-3">
            <Text variant="small">Popover content with a control.</Text>
            <Input aria-label="Popover field" className="mt-2" placeholder="Name" />
          </PopoverContent>
        </Popover>
      </SinkCase>
      <AnchoredPopoverCase />
      <SinkCase
        covers="DropdownMenu DropdownMenuTrigger DropdownMenuContent DropdownMenuLabel DropdownMenuItem DropdownMenuSeparator DropdownMenuCheckboxItem DropdownMenuRadioGroup DropdownMenuRadioItem DropdownMenuSub DropdownMenuSubTrigger DropdownMenuSubContent"
        title="Dropdown menu: items, disabled, destructive, check, radio, submenu"
      >
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button>Open menu</Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent>
            <DropdownMenuLabel>Chat</DropdownMenuLabel>
            <DropdownMenuItem>Rename</DropdownMenuItem>
            <DropdownMenuItem disabled>Share (unavailable)</DropdownMenuItem>
            <DropdownMenuCheckboxItem
              checked={pinned}
              onCheckedChange={setPinned}
              sublabel="Keeps it at the top"
            >
              Pinned
            </DropdownMenuCheckboxItem>
            <DropdownMenuSeparator />
            <DropdownMenuRadioGroup value={sort} onValueChange={setSort}>
              <DropdownMenuRadioItem value="recent">Recent first</DropdownMenuRadioItem>
              <DropdownMenuRadioItem value="name">By name</DropdownMenuRadioItem>
            </DropdownMenuRadioGroup>
            <DropdownMenuSub>
              <DropdownMenuSubTrigger>Move to</DropdownMenuSubTrigger>
              <DropdownMenuSubContent>
                <DropdownMenuItem>Inbox</DropdownMenuItem>
                <DropdownMenuItem>Archive</DropdownMenuItem>
              </DropdownMenuSubContent>
            </DropdownMenuSub>
            <DropdownMenuSeparator />
            <DropdownMenuItem color="red">
              <Trash2 aria-hidden="true" />
              Delete
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </SinkCase>
      <SinkCase
        covers="ContextMenu ContextMenuTrigger ContextMenuContent ContextMenuItem ContextMenuSeparator ContextMenuSub ContextMenuSubTrigger ContextMenuSubContent"
        title="Context menu"
      >
        <ContextMenu>
          <ContextMenuTrigger asChild>
            <div className="grid h-16 w-full place-items-center rounded-card bg-control text-small text-secondary">
              Right-click here
            </div>
          </ContextMenuTrigger>
          <ContextMenuContent>
            <ContextMenuItem>Open</ContextMenuItem>
            <ContextMenuItem disabled>Duplicate (unavailable)</ContextMenuItem>
            <ContextMenuSub>
              <ContextMenuSubTrigger>Share</ContextMenuSubTrigger>
              <ContextMenuSubContent>
                <ContextMenuItem>Copy link</ContextMenuItem>
              </ContextMenuSubContent>
            </ContextMenuSub>
            <ContextMenuSeparator />
            <ContextMenuItem>Remove</ContextMenuItem>
          </ContextMenuContent>
        </ContextMenu>
      </SinkCase>
      <SinkCase
        covers="Dialog AlertDialog"
        title="Dialog: plain, busy, confirm off; destructive alert"
      >
        <Button onClick={() => setDialog("plain")}>Open dialog</Button>
        <Button onClick={() => setDialog("busy")}>Busy dialog</Button>
        <Button onClick={() => setDialog("blocked")}>Confirm off</Button>
        <Button variant="destructive" onClick={() => setAlert(true)}>
          Delete…
        </Button>
        <Dialog
          open={dialog !== null}
          onOpenChange={(open) => !open && setDialog(null)}
          title="Rename chat"
          description="Names show in the sidebar and the palette."
          confirmLabel="Rename"
          busy={dialog === "busy"}
          allowCancelWhileBusy
          confirmDisabled={dialog === "blocked"}
          submitOnEnter
          onConfirm={() => setDialog(null)}
        >
          <Input aria-label="Chat name" defaultValue="Weekly report" />
        </Dialog>
        <AlertDialog
          open={alert}
          onOpenChange={setAlert}
          title="Delete this chat?"
          description="This can't be undone."
          confirmLabel="Delete"
          confirmVariant="destructive"
          onConfirm={() => setAlert(false)}
        />
      </SinkCase>
      <SinkCase covers="Toaster" title="Toasts">
        <Button onClick={() => toast("Copied to clipboard")}>Toast</Button>
        <Button onClick={() => toast.success("Saved")}>Success</Button>
        <Button onClick={() => toast.error("Couldn't save")}>Error</Button>
        <Button
          onClick={() =>
            toast("Marked done", { action: { label: "Undo", onClick: () => undefined } })
          }
        >
          With action
        </Button>
      </SinkCase>
    </>
  );
}

function ListCases({ worst }: { worst: boolean }) {
  return (
    <>
      <SinkCase
        covers="SidebarList SidebarListGroup SidebarListItem"
        title="Sidebar rows: rest, selected, trailing"
      >
        <SidebarList className="w-full px-0 pb-0">
          <SidebarListGroup title="Today">
            <SidebarListItem title={worst ? WORST.longName : "Selected chat"} selected />
            <SidebarListItem
              icon={<Bell />}
              title={worst ? WORST.multilingual : "Chat with an icon"}
            />
            <SidebarListItem
              title="Chat with trailing"
              trailing={<Badge color="blue">{worst ? WORST.hugeCount : "2"}</Badge>}
            />
            <SidebarListItem title="Disabled chat" disabled />
          </SidebarListGroup>
        </SidebarList>
      </SinkCase>
      <SinkCase
        covers="DataTable Disclosure Collapsible CollapsibleTrigger CollapsibleContent"
        title="DataTable, Disclosure, Collapsible"
      >
        <DataTable
          className="w-full"
          caption="Models"
          columns={[
            { key: "model", label: "Model" },
            { key: "tokens", label: "Tokens", align: "end" },
          ]}
          rows={[
            { model: worst ? WORST.longModel : "Fast", tokens: worst ? WORST.hugeCount : "1,204" },
            { model: "Deep", tokens: "88,310" },
          ]}
        />
        <Disclosure title="Show details">
          <Text variant="small" color="secondary">
            Folded content stays out of the way until opened.
          </Text>
        </Disclosure>
        <Collapsible>
          <CollapsibleTrigger asChild>
            <Button variant="transparent" size="small" className="self-start">
              <ChevronRight aria-hidden="true" className="size-3.5" />
              Composed disclosure
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent>
            <Text variant="small" color="secondary">
              Trigger and content can sit in different sections.
            </Text>
          </CollapsibleContent>
        </Collapsible>
      </SinkCase>
      <SinkCase
        covers="Command CommandInput CommandList CommandEmpty CommandGroup CommandItem CommandSeparator"
        title="Command list in a popover, as the pickers use it"
      >
        {/* Inline, cmdk scrolls its selected row into view on mount and drags the page with it. */}
        <Popover>
          <PopoverTrigger asChild>
            <Button>Open command list</Button>
          </PopoverTrigger>
          <PopoverContent className="w-72 p-0">
            <Command label="Sink commands">
              <CommandInput placeholder="Type a command" />
              <CommandList>
                <CommandEmpty>No results</CommandEmpty>
                <CommandGroup heading="Chats">
                  <CommandItem>New chat</CommandItem>
                  <CommandItem>Search chats</CommandItem>
                </CommandGroup>
                <CommandSeparator />
                <CommandGroup heading="Settings">
                  <CommandItem>Appearance</CommandItem>
                  <CommandItem disabled>Unavailable</CommandItem>
                </CommandGroup>
              </CommandList>
            </Command>
          </PopoverContent>
        </Popover>
      </SinkCase>
    </>
  );
}

function SettingsCases({ worst }: { worst: boolean }) {
  const tabbedPage = SETTINGS_PAGES.find((page) => page.tabs.length > 1);
  const [section, setSection] = React.useState<SettingsSection | undefined>(tabbedPage?.tabs[0]);
  return (
    <div
      data-sink="SettingsPage SettingsPageHeading SettingsPageTabs FieldSet Field FieldRowButton SettingsDisclosure"
      className={cn("settings-responsive min-w-0", worst && "max-w-[360px]")}
    >
      <SettingsPage
        title={worst ? "Narrow 360px Settings container" : "Settings page"}
        description={worst ? WORST.longPath : "The shared heading, grouped cards, rows and folds."}
      >
        {tabbedPage && section ? (
          <SettingsPageTabs page={tabbedPage} section={section} onSelect={setSection}>
            <InlineMetadata>Panel for {section}</InlineMetadata>
          </SettingsPageTabs>
        ) : null}
        <FieldSet
          title="Group"
          hint={<InfoHint topic="this group">A short hint beside the group title.</InfoHint>}
          action={
            <Button size="small" variant="muted">
              Group action
            </Button>
          }
        >
          <Field
            label="Trailing switch"
            description="A row with a direct switch keeps it on the right."
          >
            <Switch aria-label="Trailing switch" defaultChecked />
          </Field>
          <Field
            label="Text field"
            hint={<InfoHint topic="text field">Hints sit beside the label.</InfoHint>}
          >
            <Input aria-label="Text field" placeholder={worst ? WORST.longModel : "Value"} />
          </Field>
          <Field label="Disabled row" description="Controls show their disabled state.">
            <Switch aria-label="Disabled row" disabled />
          </Field>
          <Field
            label="Vertical row"
            description="Editors and lists stack under the label."
            orientation="vertical"
          >
            <Textarea aria-label="Vertical row" placeholder="Notes" />
          </Field>
        </FieldSet>
        <FieldSet title="Interactive row buttons">
          <FieldRowButton
            leading={<MemoryCardIcon className="size-4" />}
            title={worst ? WORST.longName : "Workspace memory"}
            description={
              worst ? WORST.longPath : "Inset focus ring and flush row hover inside a grouped card."
            }
            trailing={
              <span className="inline-flex items-center gap-2">
                <Badge size="compact" color="green">
                  Active
                </Badge>
                <ChevronRight aria-hidden="true" className="size-4 text-tertiary" />
              </span>
            }
          />
          <FieldRowButton
            leading={<FlaskConical className="size-4" />}
            title="Disabled row button"
            description="Disabled rows dim cleanly without losing layout."
            disabled
          />
        </FieldSet>
        <SettingsDisclosure title="Folded group" summary="Two reference rows inside">
          <Field label="Inside the fold">
            <Button size="small">Action</Button>
          </Field>
        </SettingsDisclosure>
        <SettingsDisclosure
          title="Fold with a badge"
          summary="Opens by default"
          badge={<Badge color="warning">Needs attention</Badge>}
          defaultOpen
        >
          <Field label="Visible row">
            <Switch aria-label="Visible row" />
          </Field>
        </SettingsDisclosure>
      </SettingsPage>
      <div data-sink="SettingsSubpage" className="mt-8">
        <SettingsSubpage
          backLabel="Back to Settings"
          onBack={() => {}}
          title="Subpage detail"
          description="Drill-down subpages replace the parent page heading and tab strip with a single h1."
          autoFocus={false}
          actions={
            <Button size="small" variant="muted">
              Subpage action
            </Button>
          }
        >
          <FieldSet title="Subpage group">
            <Field label="Subpage row" description="Grouped rows inside a subpage.">
              <Switch aria-label="Subpage row" defaultChecked />
            </Field>
          </FieldSet>
        </SettingsSubpage>
      </div>
    </div>
  );
}

export function ComponentSink() {
  const [appearance, setAppearance] = React.useState(initialAppearance);
  const [dataMode, setDataMode] = React.useState<SinkDataMode>(initialDataMode);
  const worst = dataMode === "worst";

  React.useEffect(() => {
    applySinkAppearance(appearance);
  }, [appearance]);

  const updateDataMode = React.useCallback((next: SinkDataMode) => {
    setDataMode(next);
    if (typeof window === "undefined" || !window.history?.replaceState) return;
    try {
      const url = new URL(window.location.href);
      if (next === "worst") url.searchParams.set("data", "worst");
      else url.searchParams.delete("data");
      window.history.replaceState(null, "", url.toString());
    } catch {
      // Ignore synthetic test URLs that cannot be rewritten.
    }
  }, []);

  return (
    <TooltipProvider>
      <div className="h-full overflow-y-auto bg-background text-primary" data-sink-mode={dataMode}>
        <Toolbar
          appearance={appearance}
          dataMode={dataMode}
          onAppearance={(patch) => setAppearance((current) => ({ ...current, ...patch }))}
          onDataMode={updateDataMode}
        />
        <main className="mx-auto flex max-w-6xl flex-col gap-10 px-6 py-8">
          <SinkSection title="Buttons">
            <ButtonCases />
          </SinkSection>
          <SinkSection title="Text">
            <TypeCases worst={worst} />
          </SinkSection>
          <SinkSection title="Inputs">
            <InputCases worst={worst} />
          </SinkSection>
          <SinkSection title="Choices">
            <ChoiceCases worst={worst} />
          </SinkSection>
          <SinkSection title="Status">
            <StatusCases worst={worst} />
          </SinkSection>
          <SinkSection title="Overlays">
            <OverlayCases />
          </SinkSection>
          <SinkSection title="Lists">
            <ListCases worst={worst} />
          </SinkSection>
          <section aria-labelledby="sink-Settings" className="flex flex-col gap-4">
            <Text as="h2" id="sink-Settings" variant="heading2">
              Settings
            </Text>
            <SettingsCases worst={worst} />
          </section>
        </main>
      </div>
      <Toaster />
    </TooltipProvider>
  );
}
