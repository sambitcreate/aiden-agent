import * as React from "react";
import {
  Bell,
  Bot,
  ChevronLeft,
  Globe,
  Info,
  Link2,
  ListFilter,
  Mic,
  MonitorSmartphone,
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
import { MemoryCardIcon } from "../memory-card-icon";
import { isEscapeKey } from "../../lib/dismiss-key";
import { useRovingRows } from "../../lib/roving-rows";
import {
  SETTINGS_GROUPS,
  type SettingsPageEntry,
  type SettingsPageId,
  type SettingsSection,
} from "../../lib/settings-section";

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
  storageAbout: <Info />,
};

export function SettingsSidebar({
  search,
  onSearchChange,
  rows,
  activePageId,
  onSelect,
  onCompactSelect,
  backLabel = "Back to app",
  backTitle,
  onBack,
  actions,
}: {
  search: string;
  onSearchChange: (value: string) => void;
  rows: ReadonlyArray<{ page: SettingsPageEntry; target: SettingsSection }>;
  activePageId: SettingsPageId;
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
              onSearchChange("");
              if (event.target instanceof HTMLElement) event.target.blur();
            }
          }}
        >
          <ListSearchField
            noun="settings"
            value={search}
            onChange={onSearchChange}
            placeholder="Search settings…"
            fullWidth
            clearable
          />
        </div>

        <nav ref={navRef} aria-label="Settings">
          <SidebarList className="px-0 pb-0">
            {SETTINGS_GROUPS.map((group) => {
              const items = rows.filter((row) => row.page.group === group);
              if (items.length === 0) return null;

              return (
                <SidebarListGroup key={group} title={group} className="mt-3.5 first:mt-0">
                  {items.map(({ page, target }) => (
                    <SidebarListItem
                      key={page.id}
                      data-roving-item
                      icon={NAV_ICONS[page.id]}
                      title={page.title}
                      selected={activePageId === page.id}
                      onClick={() => handleSelect(target)}
                    />
                  ))}
                </SidebarListGroup>
              );
            })}

            {rows.length === 0 ? (
              <p role="status" className="px-2.5 py-2 text-small leading-relaxed text-tertiary">
                No settings match “{search.trim()}”.
              </p>
            ) : null}
          </SidebarList>
        </nav>
      </div>
    </Sidebar>
  );
}
