import * as React from "react";
import {
  Bell,
  Bot,
  ChevronLeft,
  FlaskConical,
  Globe,
  Hash,
  Info,
  Link2,
  ListFilter,
  Mic,
  MonitorSmartphone,
  PanelTop,
  Puzzle,
  Settings,
  Users,
  Zap,
} from "lucide-react";
import {
  Button,
  Sidebar,
  SidebarList,
  SidebarListGroup,
  SidebarListItem,
  useSplitViewSidebar,
} from "../ui";
import { ListSearchField } from "../list-search-field";
import { MatchText } from "../match-text";
import { MemoryCardIcon } from "../memory-card-icon";
import { isEscapeKey } from "../../lib/dismiss-key";
import { useRovingRows } from "../../lib/roving-rows";
import {
  isSettingsAnchor,
  SETTINGS_DESTINATIONS,
  SETTINGS_GROUPS,
  settingsTabLabel,
  type SettingsPageEntry,
  type SettingsPageId,
  type SettingsSection,
} from "../../lib/settings-section";
import { titleRanges } from "../../lib/text-match";

const NAV_ICONS: Record<SettingsPageId, React.ReactNode> = {
  models: <Bot />,
  subagents: <Users />,
  memory: <MemoryCardIcon />,
  skillsConnectors: <Puzzle />,
  webMedia: <Globe />,
  voiceSpeech: <Mic />,
  approvals: <Zap />,
  devicesBots: <MonitorSmartphone />,
  connections: <Link2 />,
  preferences: <Settings />,
  notifications: <Bell />,
  experiments: <FlaskConical />,
  storageAbout: <Info />,
};

/** Quiet context cues shown in search mode so similar page titles read clearly at a glance. */
const SEARCH_SUBTITLES: Partial<Record<SettingsPageId, string>> = {
  skillsConnectors: "Skills, MCP connectors & hooks",
  connections: "Paired devices & local apps",
};

const DESTINATION_TITLES = new Map(
  SETTINGS_DESTINATIONS.map((destination) => [destination.id, destination.title]),
);

function searchTargetLabel(page: SettingsPageEntry, target: SettingsSection): string {
  if (page.tabs.length > 1 || isSettingsAnchor(target)) return settingsTabLabel(target);
  return DESTINATION_TITLES.get(target) ?? settingsTabLabel(target);
}

export interface SettingsSidebarRow {
  page: SettingsPageEntry;
  target: SettingsSection;
  targets?: readonly SettingsSection[];
}

interface SettingsSearchRow {
  page: SettingsPageEntry;
  targets: readonly SettingsSection[];
  showSubTargets: boolean;
}

interface SettingsSearchOption {
  id: string;
  pageId: SettingsPageId;
  target: SettingsSection;
}

export function SettingsSidebar({
  search,
  onSearchChange,
  rows,
  activePageId,
  activeSection,
  onSelect,
  onCompactSelect,
  backLabel = "Back to app",
  backTitle,
  onBack,
  actions,
}: {
  search: string;
  onSearchChange: (value: string) => void;
  rows: ReadonlyArray<SettingsSidebarRow>;
  activePageId: SettingsPageId;
  activeSection?: SettingsSection;
  onSelect: (next: SettingsSection) => void;
  onCompactSelect: () => void;
  backLabel?: string;
  backTitle?: string;
  onBack: () => void;
  actions?: React.ReactNode;
}) {
  const splitSidebar = useSplitViewSidebar();
  const navRef = React.useRef<HTMLElement>(null);
  useRovingRows(navRef);

  const [activeOptionIndex, setActiveOptionIndex] = React.useState(0);
  const listboxId = React.useId();

  const query = search.trim().toLocaleLowerCase();
  const isSearching = query.length > 0;

  const searchRows: SettingsSearchRow[] = rows.map((row) => {
    const targets = row.targets && row.targets.length > 0 ? row.targets : [row.target];
    const showSubTargets =
      isSearching &&
      targets.some(
        (target) =>
          isSettingsAnchor(target) || searchTargetLabel(row.page, target) !== row.page.title,
      );
    return { page: row.page, targets, showSubTargets };
  });

  const groupedRows = SETTINGS_GROUPS.map((group) => ({
    group,
    items: searchRows.filter((row) => row.page.group === group),
  })).filter((entry) => entry.items.length > 0);

  const searchOptions: SettingsSearchOption[] = isSearching
    ? groupedRows.flatMap(({ items }) =>
        items.flatMap(({ page, targets, showSubTargets }) =>
          showSubTargets
            ? targets.map((target) => ({
                id: `${listboxId}-option-${page.id}-${target}`,
                pageId: page.id,
                target,
              }))
            : [
                {
                  id: `${listboxId}-option-${page.id}-${targets[0]!}`,
                  pageId: page.id,
                  target: targets[0]!,
                },
              ],
        ),
      )
    : [];

  const optionIndexByKey = new Map<string, number>();
  searchOptions.forEach((option, index) => {
    optionIndexByKey.set(`${option.pageId}:${option.target}`, index);
  });

  const clampedActiveIndex =
    isSearching && searchOptions.length > 0
      ? Math.min(activeOptionIndex, searchOptions.length - 1)
      : -1;
  const activeOption = clampedActiveIndex >= 0 ? searchOptions[clampedActiveIndex] : undefined;

  const handleSearchChange = (next: string) => {
    setActiveOptionIndex(0);
    onSearchChange(next);
  };

  React.useEffect(() => {
    if (!activeOption) return;
    document.getElementById(activeOption.id)?.scrollIntoView?.({ block: "nearest" });
  }, [activeOption]);

  const liveAnnouncement = !isSearching
    ? ""
    : searchOptions.length === 0
      ? "0 matching settings"
      : searchOptions.length === 1
        ? "1 matching setting"
        : `${searchOptions.length} matching settings`;

  const handleSelect = (target: SettingsSection) => {
    onSelect(target);
    if (splitSidebar?.overlaid) {
      splitSidebar.setCollapsed(true);
      onCompactSelect();
    }
  };

  return (
    <Sidebar actions={actions}>
      <div className="flex min-h-full flex-col px-2.5 pb-3">
        <Button
          variant="transparent"
          className="mb-1 min-h-8 max-w-full justify-start gap-2.5 px-2 text-regular font-normal text-secondary"
          title={backTitle}
          onClick={onBack}
        >
          <ChevronLeft className="size-4.5 shrink-0" />
          <span className="min-w-0 truncate">{backLabel}</span>
        </Button>

        <div className="mb-2.5 flex min-h-8 items-center gap-2.5 px-2 text-primary">
          <ListFilter className="size-4.5 shrink-0" />
          <span className="text-large-strong font-medium">All settings</span>
        </div>

        <div
          className="mb-3.5"
          onKeyDownCapture={(event) => {
            if (isEscapeKey(event)) {
              event.preventDefault();
              event.stopPropagation();
              handleSearchChange("");
              if (event.target instanceof HTMLElement) event.target.blur();
              return;
            }
            if (!isSearching || searchOptions.length === 0) return;
            if (event.key === "ArrowDown") {
              event.preventDefault();
              setActiveOptionIndex((current) => (current + 1) % searchOptions.length);
            } else if (event.key === "ArrowUp") {
              event.preventDefault();
              setActiveOptionIndex(
                (current) => (current - 1 + searchOptions.length) % searchOptions.length,
              );
            } else if (event.key === "Home") {
              event.preventDefault();
              setActiveOptionIndex(0);
            } else if (event.key === "End") {
              event.preventDefault();
              setActiveOptionIndex(searchOptions.length - 1);
            } else if (event.key === "Enter" && activeOption) {
              event.preventDefault();
              handleSelect(activeOption.target);
            }
          }}
        >
          <ListSearchField
            noun="settings"
            value={search}
            onChange={handleSearchChange}
            placeholder="Search settings…"
            fullWidth
            clearable
            ariaAutocomplete={isSearching ? "list" : undefined}
            ariaControls={isSearching ? listboxId : undefined}
            ariaActiveDescendant={activeOption?.id}
          />
        </div>

        <div role="status" aria-live="polite" aria-atomic="true" className="sr-only">
          {liveAnnouncement}
        </div>

        <nav ref={navRef} aria-label="Settings">
          {isSearching ? (
            <div
              id={listboxId}
              role="listbox"
              aria-label="Settings search results"
              className="space-y-3.5"
            >
              {groupedRows.map(({ group, items }) => (
                <div key={group} role="group" aria-label={group}>
                  <div className="mb-1.5 px-2.5 text-small-strong font-medium text-tertiary">
                    {group}
                  </div>
                  <div className="flex flex-col gap-0.5">
                    {items.map(({ page, targets, showSubTargets }) => {
                      const subtitle = SEARCH_SUBTITLES[page.id];
                      const titleMatchRanges = titleRanges(page.title, query);
                      const subtitleId = subtitle
                        ? `${listboxId}-page-subtitle-${page.id}`
                        : undefined;

                      if (!showSubTargets) {
                        const target = targets[0]!;
                        const optionIndex = optionIndexByKey.get(`${page.id}:${target}`) ?? -1;
                        const optionId = searchOptions[optionIndex]?.id;
                        const isKeyboardActive = optionIndex === clampedActiveIndex;
                        const selected = activePageId === page.id;

                        return (
                          <button
                            key={page.id}
                            id={optionId}
                            type="button"
                            role="option"
                            aria-label={page.title}
                            aria-describedby={subtitleId}
                            aria-selected={isKeyboardActive}
                            aria-current={selected ? "page" : undefined}
                            onMouseEnter={() => {
                              if (optionIndex >= 0) setActiveOptionIndex(optionIndex);
                            }}
                            onClick={() => handleSelect(target)}
                            className={`flex min-h-9 w-full cursor-default items-center gap-2.5 rounded-control px-2.5 py-1.5 text-left text-regular outline-none transition-[background-color] duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection focus-visible:bg-list-selection ${
                              isKeyboardActive
                                ? "bg-list-selection text-primary hover:bg-list-selection"
                                : "text-primary"
                            }`}
                          >
                            <span className="flex shrink-0 text-secondary [&_svg:not([class*='size-'])]:size-4.5">
                              {NAV_ICONS[page.id]}
                            </span>
                            <span className="flex min-w-0 flex-1 flex-col">
                              <span className="min-w-0 truncate" title={page.title}>
                                <MatchText text={page.title} ranges={titleMatchRanges} />
                              </span>
                              {subtitle ? (
                                <span
                                  id={subtitleId}
                                  className="min-w-0 truncate text-small text-secondary"
                                  title={subtitle}
                                >
                                  {subtitle}
                                </span>
                              ) : null}
                            </span>
                          </button>
                        );
                      }

                      return (
                        <div key={page.id} className="flex flex-col gap-0.5">
                          <button
                            type="button"
                            tabIndex={-1}
                            aria-label={page.title}
                            aria-describedby={subtitleId}
                            onClick={() => handleSelect(targets[0]!)}
                            className="flex min-h-9 w-full cursor-default items-center gap-2.5 rounded-control px-2.5 py-1.5 text-left text-regular text-primary outline-none transition-[background-color] duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection"
                          >
                            <span className="flex shrink-0 text-secondary [&_svg:not([class*='size-'])]:size-4.5">
                              {NAV_ICONS[page.id]}
                            </span>
                            <span className="flex min-w-0 flex-1 flex-col">
                              <span className="min-w-0 truncate" title={page.title}>
                                <MatchText text={page.title} ranges={titleMatchRanges} />
                              </span>
                              {subtitle ? (
                                <span
                                  id={subtitleId}
                                  className="min-w-0 truncate text-small text-secondary"
                                  title={subtitle}
                                >
                                  {subtitle}
                                </span>
                              ) : null}
                            </span>
                          </button>
                          <div className="flex flex-col gap-0.5 pl-5">
                            {targets.map((target) => {
                              const optionIndex =
                                optionIndexByKey.get(`${page.id}:${target}`) ?? -1;
                              const optionId = searchOptions[optionIndex]?.id;
                              const isKeyboardActive = optionIndex === clampedActiveIndex;
                              const isCurrent = activeSection === target;
                              const label = searchTargetLabel(page, target);
                              const isAnchor = isSettingsAnchor(target);
                              const isTab = !isAnchor && page.tabs.length > 1;

                              return (
                                <button
                                  key={target}
                                  id={optionId}
                                  type="button"
                                  role="option"
                                  aria-label={`${label} ${isTab ? "Tab" : "Section"}`}
                                  aria-selected={isKeyboardActive}
                                  aria-current={isCurrent ? "page" : undefined}
                                  onMouseEnter={() => {
                                    if (optionIndex >= 0) setActiveOptionIndex(optionIndex);
                                  }}
                                  onClick={() => handleSelect(target)}
                                  className={`flex min-h-8 w-full cursor-default items-center justify-between gap-2 rounded-control px-2.5 py-1.5 text-left text-regular outline-none transition-[background-color] duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection focus-visible:bg-list-selection ${
                                    isKeyboardActive
                                      ? "bg-list-selection text-primary hover:bg-list-selection"
                                      : "text-primary"
                                  }`}
                                >
                                  <span className="flex min-w-0 flex-1 items-center gap-2">
                                    {isTab ? (
                                      <PanelTop
                                        aria-hidden="true"
                                        className={`size-3.5 shrink-0 ${
                                          isKeyboardActive ? "text-accent-text" : "text-tertiary"
                                        }`}
                                      />
                                    ) : (
                                      <Hash
                                        aria-hidden="true"
                                        className={`size-3.5 shrink-0 ${
                                          isKeyboardActive ? "text-accent-text" : "text-tertiary"
                                        }`}
                                      />
                                    )}
                                    <span className="min-w-0 truncate" title={label}>
                                      <MatchText text={label} ranges={titleRanges(label, query)} />
                                    </span>
                                  </span>
                                  <span className="shrink-0 whitespace-nowrap text-mini text-tertiary">
                                    {isTab ? "Tab" : "Section"}
                                  </span>
                                </button>
                              );
                            })}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              ))}
            </div>
          ) : (
            <SidebarList className="px-0 pb-0">
              {groupedRows.map(({ group, items }) => (
                <SidebarListGroup key={group} title={group} className="mt-3.5 first:mt-0">
                  {items.map(({ page, targets }) => (
                    <SidebarListItem
                      key={page.id}
                      data-roving-item
                      icon={NAV_ICONS[page.id]}
                      title={page.title}
                      selected={activePageId === page.id}
                      onClick={() => handleSelect(targets[0]!)}
                    />
                  ))}
                </SidebarListGroup>
              ))}
            </SidebarList>
          )}

          {rows.length === 0 ? (
            <p className="px-2.5 py-2 text-small leading-relaxed text-tertiary">
              No settings match “{search.trim()}”.
            </p>
          ) : null}
        </nav>
      </div>
    </Sidebar>
  );
}
