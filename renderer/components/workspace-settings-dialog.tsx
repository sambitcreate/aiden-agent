// Workspace settings (⌘⇧, or a workspace's ⋯ menu): rename the workspace and
// choose which skills and connectors its chats can use. Everything that is on
// in Settings starts on here; switching something off applies from the next
// message and never stops a reply that is already running.

import * as React from "react";
import "../main/settings/settings.css";
import { LiveGuard } from "./live-guard";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Folder, MoreHorizontal, Plug, SlidersHorizontal, Wand2 } from "lucide-react";
import {
  Badge,
  Button,
  Callout,
  Dialog,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  Field,
  FieldSet,
  Input,
  RadioChoiceCard,
  RadioGroup,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Separator,
  Switch,
  Text,
  toast,
} from "./ui";
import { LIST_SEARCH_THRESHOLD, ListSearchField } from "./list-search-field";
import { McpPresetIcon } from "./settings/mcp-preset-icons";
import { MemoryCardIcon } from "./memory-card-icon";
import { cn } from "../lib/ui-utils";
import { workspacesApi } from "../lib/ipc";
import { useSettingsSaveQueue } from "../lib/use-settings-save";
import { SettingsSaveBanner } from "./settings/settings-save-banner";
import { queryKeys, useProviders, useSettings, useWorkspaces } from "../lib/queries";
import { useWorkspaceSkillChoices } from "../lib/queries-settings";
import { useMcpLiveStatus, useMcpServers } from "../lib/queries-settings";
import { useCommandHandler } from "../lib/command-system";
import { useActiveWorkspace } from "../lib/workspace-context";
import { mcpLiveStatusView } from "../lib/mcp-preset-state";
import {
  connectorRowView,
  groupWorkspaceSkills,
  onCountLabel,
  skillRowNote,
  withOffListEntry,
  workspaceHasOwnSettings,
  type WorkspaceSettingsTab,
} from "../lib/workspace-settings-view";
import type { Workspace, WorkspacePermission } from "../lib/types";
import { isUsable } from "../lib/model-picker-data";
import { useAppCapabilities } from "../lib/app-capabilities";
import { localComputerNoun } from "../shared/computer-noun";
import {
  APPROVAL_MODE_LABELS,
  APPROVAL_MODES,
  approvalModeHelp,
  MAC_GRANT_CLASSES,
  MAC_GRANT_LABELS,
  applyWorkspaceApprovalChange,
  effectiveApprovalMode,
  parseApprovalMode,
  workspaceApprovalPolicy,
  type ApprovalMode,
} from "../shared/approval-mode";
import { isEscapeKey } from "../lib/dismiss-key";
import {
  openWorkspaceSettings,
  setWorkspaceSettingsReturnContext,
  subscribeWorkspaceSettingsOpen,
  type OpenWorkspaceSettingsRequest,
} from "../lib/workspace-settings-dialog-state";
import { settingsPathLabel } from "../lib/settings-section";

export { openWorkspaceSettings };

const IS_MAC = typeof navigator !== "undefined" && /Mac/u.test(navigator.userAgent);

const TABS: ReadonlyArray<{
  id: WorkspaceSettingsTab;
  title: string;
  icon: React.ReactNode;
}> = [
  {
    id: "general",
    title: "General",
    icon: <SlidersHorizontal className="size-4" />,
  },
  { id: "skills", title: "Skills", icon: <Wand2 className="size-4" /> },
  { id: "connectors", title: "Connectors", icon: <Plug className="size-4" /> },
];

// Access is separate from approvals (plan §3.1): a workspace either lets its
// chats work in the folder, under the approval mode, or is Chat only.
const ACCESS_OPTIONS: ReadonlyArray<{
  value: "work" | "none";
  label: string;
  description: string;
}> = [
  {
    value: "work",
    label: "Work in this folder",
    description: "Chats can read, change files and run commands here, as Approvals allow.",
  },
  {
    value: "none",
    label: "Chat only",
    description: "Chats can't read or change this folder.",
  },
];

/** The approvals control's value: this workspace's own mode, or the global one. */
type WorkspaceModeChoice = ApprovalMode | "global";

type WorkspacePatch = Parameters<typeof workspacesApi.update>[1];

/** The workspace as it will be saved, for the change shown before the save returns. */
function patchedWorkspace(workspace: Workspace, patch: WorkspacePatch): Workspace {
  const { approvalMode, revokeMacGrant, ...rest } = patch;
  const next: Workspace = { ...workspace, ...rest };
  if (approvalMode === undefined && revokeMacGrant === undefined) return next;
  return applyWorkspaceApprovalChange(next, {
    ...(approvalMode !== undefined ? { mode: approvalMode } : {}),
    ...(revokeMacGrant ? { revokeMac: revokeMacGrant } : {}),
  });
}

function isPermissionPatch(patch: WorkspacePatch): boolean {
  return "permission" in patch || "approvalMode" in patch || "revokeMacGrant" in patch;
}

type WorkspacePatchFn = (patch: WorkspacePatch, failure: string) => Promise<void>;

/** Saves workspace changes in FIFO order, rolling back optimistic fields on failure. */
function useWorkspacePatch(workspaceId: string | undefined) {
  const qc = useQueryClient();
  const saveQueue = useSettingsSaveQueue();
  const confirmedFieldsRef = React.useRef<Map<string, unknown>>(new Map());

  React.useEffect(() => {
    confirmedFieldsRef.current.clear();
  }, [workspaceId]);

  const patch: WorkspacePatchFn = React.useCallback(
    async (nextPatch: WorkspacePatch, failure: string) => {
      if (!workspaceId) return;
      const patchKeys = Object.keys(nextPatch) as Array<keyof WorkspacePatch>;
      const key = patchKeys.slice().sort().join(",");
      const optimisticPatch = !isPermissionPatch(nextPatch);

      const enqueueOptions: Parameters<typeof saveQueue.enqueue>[0] = {
        key,
        failure,
        write: async () => {
          const updated = await workspacesApi.update(workspaceId, nextPatch);
          qc.setQueryData<Workspace[]>(queryKeys.workspaces, (list) =>
            list?.map((workspace) =>
              workspace.id === workspaceId
                ? (updated ?? patchedWorkspace(workspace, nextPatch))
                : workspace,
            ),
          );
          for (const field of patchKeys) {
            confirmedFieldsRef.current.delete(field);
          }
          void qc.invalidateQueries({ queryKey: queryKeys.workspaces });
          if ("disabledSkills" in nextPatch || "permission" in nextPatch) {
            void qc.invalidateQueries({
              queryKey: queryKeys.workspaceSkillChoices(workspaceId),
            });
            void qc.invalidateQueries({
              queryKey: queryKeys.skillCatalog(workspaceId),
            });
          }
        },
      };

      if (optimisticPatch) {
        enqueueOptions.optimistic = () => {
          const current = qc
            .getQueryData<Workspace[]>(queryKeys.workspaces)
            ?.find((workspace) => workspace.id === workspaceId);
          if (current) {
            for (const field of patchKeys) {
              if (!confirmedFieldsRef.current.has(field)) {
                confirmedFieldsRef.current.set(field, current[field as keyof Workspace]);
              }
            }
          }
          qc.setQueryData<Workspace[]>(queryKeys.workspaces, (list) =>
            list?.map((workspace) =>
              workspace.id === workspaceId ? patchedWorkspace(workspace, nextPatch) : workspace,
            ),
          );
        };
        enqueueOptions.onRollback = () => {
          const restore: Record<string, unknown> = {};
          let hasRestore = false;
          for (const field of patchKeys) {
            if (confirmedFieldsRef.current.has(field)) {
              restore[field] = confirmedFieldsRef.current.get(field);
              confirmedFieldsRef.current.delete(field);
              hasRestore = true;
            }
          }
          if (hasRestore) {
            qc.setQueryData<Workspace[]>(queryKeys.workspaces, (list) =>
              list?.map((workspace) =>
                workspace.id === workspaceId ? { ...workspace, ...restore } : workspace,
              ),
            );
          }
          void qc.invalidateQueries({ queryKey: queryKeys.workspaces });
          if ("disabledSkills" in nextPatch) {
            void qc.invalidateQueries({
              queryKey: queryKeys.workspaceSkillChoices(workspaceId),
            });
            void qc.invalidateQueries({
              queryKey: queryKeys.skillCatalog(workspaceId),
            });
          }
        };
      }

      await saveQueue.enqueue(enqueueOptions);
    },
    [qc, saveQueue, workspaceId],
  );

  return { patch, saveQueue };
}

export function WorkspaceSettingsDialog({
  initialRequest = null,
}: {
  initialRequest?: OpenWorkspaceSettingsRequest | null;
} = {}) {
  const [request, setRequest] = React.useState<OpenWorkspaceSettingsRequest | null>(initialRequest);
  const [open, setOpen] = React.useState(Boolean(initialRequest));
  const [tab, setTab] = React.useState<WorkspaceSettingsTab>(initialRequest?.tab ?? "general");
  const returnTo = React.useRef<HTMLElement | null>(initialRequest?.returnFocus ?? null);
  const { active } = useActiveWorkspace();
  const workspaces = useWorkspaces();
  const found = workspaces.data?.find((candidate) => candidate.id === request?.workspaceId);
  // No workspace chats use the global settings, so they never get this pop-up.
  const workspace = workspaceHasOwnSettings(found) ? found : undefined;

  const show = React.useCallback((next: OpenWorkspaceSettingsRequest) => {
    returnTo.current =
      next.returnFocus ??
      (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    setRequest(next);
    setTab(next.tab);
    setOpen(true);
  }, []);

  React.useEffect(() => subscribeWorkspaceSettingsOpen(show), [show]);

  const activeHasSettings = workspaceHasOwnSettings(active);
  useCommandHandler(
    "workspace.settings",
    () => {
      if (active && activeHasSettings) show({ workspaceId: active.id, tab: "general" });
    },
    activeHasSettings,
  );

  // The workspace was removed while its settings were open, or never had its own.
  React.useEffect(() => {
    if (open && workspaces.isSuccess && !workspace) setOpen(false);
  }, [open, workspace, workspaces.isSuccess]);

  // Folder access, memory, skills and connectors are the user's to change.
  return (
    <LiveGuard guard="you" wrap={false}>
      <Dialog
        open={open && Boolean(workspace)}
        onOpenChange={setOpen}
        size="wide"
        title="Workspace settings"
        description={
          workspace ? (
            <span className="flex min-w-0 items-center gap-1.5">
              <span className="truncate text-primary">{workspace.name}</span>
              {workspace.folderPath ? (
                <span className="min-w-0 truncate text-tertiary" title={workspace.folderPath}>
                  · {workspace.folderPath}
                </span>
              ) : null}
            </span>
          ) : null
        }
        confirmHidden
        cancelLabel="Done"
        returnFocus={() => returnTo.current}
        onEscapeKeyDown={(event) => {
          // Escape in an edited name field undoes the edit instead of closing.
          if (
            event.target instanceof HTMLElement &&
            event.target.dataset.escapeReverts === "true"
          ) {
            event.preventDefault();
          }
        }}
      >
        {workspace ? (
          <WorkspaceSettingsBody
            workspace={workspace}
            tab={tab}
            onTabChange={setTab}
            onClose={() => setOpen(false)}
          />
        ) : null}
      </Dialog>
    </LiveGuard>
  );
}

function WorkspaceSettingsBody({
  workspace,
  tab,
  onTabChange,
  onClose,
}: {
  workspace: Workspace;
  tab: WorkspaceSettingsTab;
  onTabChange: (tab: WorkspaceSettingsTab) => void;
  onClose: () => void;
}) {
  const tabIds = React.useId();
  const tabRefs = React.useRef(new Map<WorkspaceSettingsTab, HTMLButtonElement>());
  const { patch, saveQueue } = useWorkspacePatch(workspace.id);
  const moveTab = (event: React.KeyboardEvent, current: WorkspaceSettingsTab) => {
    const forward = event.key === "ArrowDown" || event.key === "ArrowRight";
    const backward = event.key === "ArrowUp" || event.key === "ArrowLeft";
    if (!forward && !backward && event.key !== "Home" && event.key !== "End") return;
    event.preventDefault();
    const index = TABS.findIndex((candidate) => candidate.id === current);
    const nextIndex =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? TABS.length - 1
          : (index + (forward ? 1 : -1) + TABS.length) % TABS.length;
    const next = TABS[nextIndex]!.id;
    onTabChange(next);
    tabRefs.current.get(next)?.focus();
  };

  return (
    <div className="workspace-settings flex h-[min(60vh,560px)] min-h-0 gap-5 max-[640px]:h-[min(70vh,560px)] max-[640px]:flex-col max-[640px]:gap-3">
      <div
        role="tablist"
        aria-orientation="vertical"
        aria-label="Workspace settings sections"
        className="flex w-44 shrink-0 flex-col gap-0.5 max-[640px]:w-auto max-[640px]:flex-row"
      >
        {TABS.map((item) => {
          const selected = item.id === tab;
          return (
            <button
              key={item.id}
              ref={(node) => {
                if (node) tabRefs.current.set(item.id, node);
                else tabRefs.current.delete(item.id);
              }}
              type="button"
              role="tab"
              id={`${tabIds}-${item.id}-tab`}
              aria-selected={selected}
              aria-controls={`${tabIds}-${item.id}-panel`}
              tabIndex={selected ? 0 : -1}
              onClick={() => onTabChange(item.id)}
              onKeyDown={(event) => moveTab(event, item.id)}
              className={cn(
                "flex min-h-9 items-center gap-2.5 rounded-control px-3 py-1.5 text-left text-regular text-primary outline-none transition-[background-color,box-shadow] duration-(--motion-duration) ease-standard hover:bg-list-hover max-[640px]:flex-1 max-[640px]:justify-center",
                selected && "bg-list-selection hover:bg-list-selection",
              )}
            >
              <span aria-hidden="true" className="shrink-0 text-secondary">
                {item.icon}
              </span>
              <span className="min-w-0 truncate">{item.title}</span>
            </button>
          );
        })}
      </div>
      <div
        role="tabpanel"
        id={`${tabIds}-${tab}-panel`}
        aria-labelledby={`${tabIds}-${tab}-tab`}
        aria-busy={saveQueue.saving || undefined}
        className="settings-responsive min-h-0 min-w-0 flex-1 overflow-y-auto pr-1"
      >
        <SettingsSaveBanner save={saveQueue} className="mb-4" />
        {tab === "general" ? (
          <GeneralTab workspace={workspace} onPatch={patch} onClose={onClose} />
        ) : null}
        {tab === "skills" ? (
          <SkillsTab workspace={workspace} onPatch={patch} onClose={onClose} />
        ) : null}
        {tab === "connectors" ? (
          <ConnectorsTab workspace={workspace} onPatch={patch} onClose={onClose} />
        ) : null}
      </div>
    </div>
  );
}

/**
 * Customize (plan §3.1): follow Settings → Approvals, or keep a mode of this
 * workspace's own. Mac grants a card allowed here are listed with Remove.
 */
export function WorkspaceApprovalFields({
  workspace,
  onPatch,
}: {
  workspace: Workspace;
  onPatch: (patch: WorkspacePatch, failure: string) => void | Promise<void>;
}) {
  const settings = useSettings();
  const providers = useProviders();
  const usableModel = (providers.data ?? []).some(isUsable);
  const globalMode = effectiveApprovalMode(settings.data, usableModel);
  const policy = workspaceApprovalPolicy(workspace, globalMode);
  const choice: WorkspaceModeChoice = policy.customized ? policy.mode : "global";
  const modes = APPROVAL_MODES.filter(
    (mode) => mode !== "auto" || usableModel || policy.mode === "auto",
  );
  const grants = MAC_GRANT_CLASSES.filter((kind) => policy.macGrants.has(kind));
  const computer = localComputerNoun(useAppCapabilities().platform);
  return (
    <>
      <Field orientation="vertical" label="Approvals">
        <RadioGroup
          orientation="vertical"
          aria-label="Approvals in this workspace"
          value={choice}
          onValueChange={(value) => {
            if (value === choice) return;
            if (value === "global") {
              void onPatch({ approvalMode: null }, "Couldn't change approvals for this workspace.");
              return;
            }
            const mode = parseApprovalMode(value);
            if (!mode) return;
            void onPatch({ approvalMode: mode }, "Couldn't change approvals for this workspace.");
          }}
          className="w-full gap-1"
        >
          <RadioChoiceCard
            value="global"
            title={`Use Settings (${APPROVAL_MODE_LABELS[globalMode]})`}
            description={`Follows ${settingsPathLabel("approvals")}. ${approvalModeHelp(globalMode, computer)}`}
            radioProps={{
              "aria-label": `Use Settings (${APPROVAL_MODE_LABELS[globalMode]})`,
            }}
          />
          {modes.map((mode) => (
            <RadioChoiceCard
              key={mode}
              value={mode}
              title={APPROVAL_MODE_LABELS[mode]}
              description={approvalModeHelp(mode, computer)}
              radioProps={{ "aria-label": APPROVAL_MODE_LABELS[mode] }}
            />
          ))}
        </RadioGroup>
      </Field>
      {grants.map((kind) => (
        <Field
          key={kind}
          label={MAC_GRANT_LABELS[kind]}
          description="Allowed in this workspace without asking."
        >
          <Button
            variant="transparent"
            size="small"
            aria-label={`Remove: ${MAC_GRANT_LABELS[kind]}`}
            onClick={() =>
              void onPatch({ revokeMacGrant: kind }, "Couldn't remove that permission.")
            }
          >
            Remove
          </Button>
        </Field>
      ))}
    </>
  );
}

function GeneralTab({
  workspace,
  onPatch: patch,
  onClose,
}: {
  workspace: Workspace;
  onPatch: WorkspacePatchFn;
  onClose: () => void;
}) {
  const navigate = useNavigate();
  const settings = useSettings();
  // As in Settings → Memory: with memory off for every chat, this workspace's choice is kept but can't change.
  const memoryGloballyOff = settings.data?.memoryEnabled === false;
  const openMemorySettings = () => {
    setWorkspaceSettingsReturnContext({
      workspaceId: workspace.id,
      workspaceName: workspace.name,
      tab: "general",
    });
    onClose();
    void navigate({ to: "/settings", search: { section: "memory" } });
  };
  const access = workspace.permission === "none" ? "none" : "work";
  const [name, setName] = React.useState(workspace.name);
  React.useEffect(() => setName(workspace.name), [workspace.name]);
  const commitName = () => {
    const trimmed = name.trim();
    if (!trimmed) {
      setName(workspace.name);
      return;
    }
    if (trimmed !== workspace.name)
      void patch({ name: trimmed }, "Couldn't rename this workspace.");
  };

  return (
    <>
      <FieldSet title="Workspace" className="mb-5">
        <Field label="Name">
          <Input
            aria-label="Workspace name"
            data-escape-reverts={name !== workspace.name ? "true" : undefined}
            value={name}
            maxLength={120}
            onChange={(event) => setName(event.target.value)}
            onBlur={commitName}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                commitName();
              } else if (isEscapeKey(event) && name !== workspace.name) {
                // The dialog stays open for this Escape (see onEscapeKeyDown); the next one closes it.
                setName(workspace.name);
              }
            }}
          />
        </Field>
        {workspace.folderPath ? (
          <Field
            label="Folder"
            description={
              <span className="block truncate" title={workspace.folderPath}>
                {workspace.folderPath}
              </span>
            }
          >
            <div className="flex justify-end">
              <Button
                variant="filled"
                size="small"
                onClick={() => {
                  void workspacesApi.openFolder(workspace.id).catch((error: unknown) => {
                    toast.error(
                      error instanceof Error ? error.message : "Couldn't open this folder.",
                    );
                  });
                }}
              >
                <Folder aria-hidden="true" className="size-4" />
                {IS_MAC ? "Show in Finder" : "Open folder"}
              </Button>
            </div>
          </Field>
        ) : null}
      </FieldSet>
      <FieldSet title="Permissions" className="mb-5">
        <Field
          label="Access"
          description={ACCESS_OPTIONS.find((option) => option.value === access)?.description}
        >
          <Select
            value={access}
            onValueChange={(value) => {
              if (value === access) return;
              const permission: WorkspacePermission = value === "none" ? "none" : "ask";
              void patch({ permission }, "Couldn't change access.");
            }}
          >
            <SelectTrigger aria-label="Folder access">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {ACCESS_OPTIONS.map((option) => (
                <SelectItem key={option.value} value={option.value}>
                  {option.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        {access === "work" ? (
          <WorkspaceApprovalFields workspace={workspace} onPatch={patch} />
        ) : null}
      </FieldSet>
      <FieldSet title="Memory" className="mb-0">
        <Field
          label={
            <span className="inline-flex items-center gap-1.5">
              <MemoryCardIcon aria-hidden="true" className="size-4 text-secondary" />
              Use memory in this workspace
            </span>
          }
          description={
            memoryGloballyOff ? (
              <>
                Memory is off in Settings. This choice applies when it's back on.
                <span className="mt-2 block">
                  <Button variant="filled" size="small" onClick={openMemorySettings}>
                    Open Memory settings
                  </Button>
                </span>
              </>
            ) : (
              "Remember useful facts from this workspace's chats."
            )
          }
        >
          <Switch
            aria-label="Use memory in this workspace"
            disabled={memoryGloballyOff}
            checked={workspace.memoryEnabled !== false}
            onCheckedChange={(enabled) =>
              void patch({ memoryEnabled: enabled }, "Couldn't change memory for this workspace.")
            }
          />
        </Field>
      </FieldSet>
    </>
  );
}

function ListHeader({
  title,
  count,
  query,
  onQuery,
  showSearch,
  onAll,
  allDisabled,
  noun,
}: {
  title: string;
  count: string;
  query: string;
  onQuery: (value: string) => void;
  showSearch: boolean;
  onAll: (off: boolean) => void;
  allDisabled: boolean;
  noun: string;
}) {
  return (
    <div className="mb-3 flex min-w-0 flex-wrap items-center gap-2 px-1">
      <div className="min-w-0 flex-1">
        <h3 className="text-large-strong text-primary">
          {title} <span className="font-normal text-secondary">· {count}</span>
        </h3>
      </div>
      {showSearch ? <ListSearchField noun={noun} value={query} onChange={onQuery} /> : null}
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            variant="transparent"
            size="small"
            iconOnly
            aria-label={`More ${noun} actions`}
            disabled={allDisabled}
          >
            <MoreHorizontal className="size-4" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-56">
          <DropdownMenuItem onSelect={() => onAll(true)}>Turn all off here</DropdownMenuItem>
          <DropdownMenuItem onSelect={() => onAll(false)}>Turn all on here</DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

function NextMessageNote() {
  return (
    <Text variant="small" color="tertiary" className="mt-3 block px-1">
      Changes apply from the next message. A reply that's already running keeps going.
    </Text>
  );
}

function SkillsTab({
  workspace,
  onPatch: patch,
  onClose,
}: {
  workspace: Workspace;
  onPatch: WorkspacePatchFn;
  onClose: () => void;
}) {
  const navigate = useNavigate();
  const settings = useSettings();
  const choices = useWorkspaceSkillChoices(workspace.id);
  const [query, setQuery] = React.useState("");
  const globallyOff = settings.data?.skillsEnabled === false;
  const off = React.useMemo(
    () => new Set(workspace.disabledSkills ?? []),
    [workspace.disabledSkills],
  );
  const all = choices.data ?? [];
  const switchable = all.filter((skill) => skill.available && !skill.userOnly);
  const onCount = switchable.filter((skill) => !off.has(skill.key)).length;
  const groups = groupWorkspaceSkills(all, query);

  const setOff = (keys: readonly string[], turnOff: boolean) => {
    let next = workspace.disabledSkills ?? [];
    for (const key of keys) next = withOffListEntry(next, key, turnOff);
    void patch({ disabledSkills: next }, "Couldn't save this skill choice.");
  };

  const openSkillsSettings = () => {
    setWorkspaceSettingsReturnContext({
      workspaceId: workspace.id,
      workspaceName: workspace.name,
      tab: "skills",
    });
    onClose();
    void navigate({ to: "/settings", search: { section: "skills" } });
  };

  if (globallyOff) {
    return (
      <Callout>
        <Text variant="strong">Skills are off in Settings.</Text>
        <Text variant="small" color="secondary">
          Choices here are kept for when they're back on.
        </Text>
        <div>
          <Button variant="filled" size="small" className="mt-2" onClick={openSkillsSettings}>
            Open Skills settings
          </Button>
        </div>
      </Callout>
    );
  }

  return (
    <div>
      <ListHeader
        title="Skills"
        count={onCountLabel(onCount, switchable.length)}
        query={query}
        onQuery={setQuery}
        showSearch={all.length > LIST_SEARCH_THRESHOLD}
        onAll={(turnOff) =>
          setOff(
            switchable.map((skill) => skill.key),
            turnOff,
          )
        }
        allDisabled={switchable.length === 0}
        noun="skills"
      />
      <Text variant="small" color="secondary" className="mb-4 block px-1">
        Chats here can use only the skills that are on. You can still run any skill by typing{" "}
        <span className="font-mono">$</span> and its name.
      </Text>
      {choices.isError ? (
        <Callout color="red">
          <Text variant="small">Couldn't load skills.</Text>
          <div>
            <Button variant="filled" size="small" onClick={() => void choices.refetch()}>
              Retry
            </Button>
          </div>
        </Callout>
      ) : choices.isLoading ? (
        <Text variant="small" color="tertiary" className="block px-1">
          Loading skills…
        </Text>
      ) : all.length === 0 ? (
        <Callout>
          <Text variant="small">No skills yet.</Text>
          <div>
            <Button variant="filled" size="small" onClick={openSkillsSettings}>
              Open Skills settings
            </Button>
          </div>
        </Callout>
      ) : groups.length === 0 ? (
        <Text variant="small" color="tertiary" className="block px-1">
          No skills match “{query.trim()}”.
        </Text>
      ) : (
        groups.map((group) => (
          <FieldSet key={group.id} title={group.title} className="mb-5">
            {group.skills.map((skill, index) => {
              const offHere = skill.available && !skill.userOnly && off.has(skill.key);
              const locked = !skill.available || skill.userOnly;
              return (
                <React.Fragment key={skill.key}>
                  {index > 0 ? <Separator className="mx-4 w-auto" /> : null}
                  <div
                    className="flex items-center gap-3 px-4 py-3"
                    data-workspace-skill={skill.key}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex min-w-0 items-center gap-2">
                        <Text variant="strong" truncate className="block">
                          {skill.name}
                        </Text>
                        {offHere ? <Badge>Off here</Badge> : null}
                      </div>
                      <Text variant="small" color="tertiary" className="mt-0.5 line-clamp-2">
                        {skillRowNote({ ...skill, offHere })}
                      </Text>
                    </div>
                    <Switch
                      aria-label={`Use ${skill.name} in this workspace`}
                      checked={skill.available && !skill.userOnly && !offHere}
                      disabled={locked}
                      onCheckedChange={(on) => setOff([skill.key], !on)}
                    />
                  </div>
                </React.Fragment>
              );
            })}
          </FieldSet>
        ))
      )}
      <div className="flex flex-wrap items-center gap-2 px-1">
        <Button variant="transparent" size="small" onClick={openSkillsSettings}>
          New skill…
        </Button>
      </div>
      <NextMessageNote />
    </div>
  );
}

function ConnectorsTab({
  workspace,
  onPatch: patch,
  onClose,
}: {
  workspace: Workspace;
  onPatch: WorkspacePatchFn;
  onClose: () => void;
}) {
  const navigate = useNavigate();
  const servers = useMcpServers();
  const live = useMcpLiveStatus();
  const [query, setQuery] = React.useState("");
  const off = React.useMemo(
    () => new Set(workspace.disabledMcpServerIds ?? []),
    [workspace.disabledMcpServerIds],
  );
  const all = servers.data ?? [];
  const rows = all.map((server) => ({
    server,
    view: connectorRowView(server, off.has(server.id)),
  }));
  const switchable = rows.filter(({ view }) => !view.lockedBySettings);
  const onCount = switchable.filter(({ view }) => view.on).length;
  const needle = query.trim().toLocaleLowerCase();
  const shown = needle
    ? rows.filter(({ server }) => (server.name || "").toLocaleLowerCase().includes(needle))
    : rows;

  const setOff = (ids: readonly string[], turnOff: boolean) => {
    let next = workspace.disabledMcpServerIds ?? [];
    for (const id of ids) next = withOffListEntry(next, id, turnOff);
    void patch({ disabledMcpServerIds: next }, "Couldn't save this connector choice.");
  };

  const openConnectorSettings = () => {
    setWorkspaceSettingsReturnContext({
      workspaceId: workspace.id,
      workspaceName: workspace.name,
      tab: "connectors",
    });
    onClose();
    void navigate({ to: "/settings", search: { section: "mcp" } });
  };

  return (
    <div>
      <ListHeader
        title="Connectors"
        count={onCountLabel(onCount, switchable.length)}
        query={query}
        onQuery={setQuery}
        showSearch={all.length > LIST_SEARCH_THRESHOLD}
        onAll={(turnOff) =>
          setOff(
            switchable.map(({ server }) => server.id),
            turnOff,
          )
        }
        allDisabled={switchable.length === 0}
        noun="connectors"
      />
      <Text variant="small" color="secondary" className="mb-4 block px-1">
        Chats here can use only the connectors that are on. Bots and scheduled tasks keep their own
        choices.
      </Text>
      {servers.isError ? (
        <Callout color="red">
          <Text variant="small">Couldn't load connectors.</Text>
          <div>
            <Button variant="filled" size="small" onClick={() => void servers.refetch()}>
              Retry
            </Button>
          </div>
        </Callout>
      ) : servers.isLoading ? (
        <Text variant="small" color="tertiary" className="block px-1">
          Loading connectors…
        </Text>
      ) : all.length === 0 ? (
        <Callout>
          <Text variant="small">No connectors yet. Add one in {settingsPathLabel("mcp")}.</Text>
          <div>
            <Button variant="filled" size="small" onClick={openConnectorSettings}>
              Open Connectors
            </Button>
          </div>
        </Callout>
      ) : shown.length === 0 ? (
        <Text variant="small" color="tertiary" className="block px-1">
          No connectors match “{query.trim()}”.
        </Text>
      ) : (
        <FieldSet className="mb-5">
          {shown.map(({ server, view }, index) => {
            const status =
              server.enabled && view.on ? mcpLiveStatusView(live.get(server.id), true) : null;
            const failing = status?.tone === "red";
            const name = server.name || "Untitled connector";
            return (
              <React.Fragment key={server.id}>
                {index > 0 ? <Separator className="mx-4 w-auto" /> : null}
                <div
                  className="flex items-center gap-3 px-4 py-3"
                  data-workspace-connector={server.id}
                >
                  <div
                    aria-hidden
                    className="flex size-8 shrink-0 items-center justify-center rounded-control bg-control text-primary"
                  >
                    {server.presetId ? (
                      <McpPresetIcon presetId={server.presetId} name={name} className="size-4" />
                    ) : (
                      <Plug className="size-4" />
                    )}
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="flex min-w-0 items-center gap-2">
                      <Text variant="strong" truncate className="block">
                        {name}
                      </Text>
                      {view.lockedBySettings ? null : !view.on ? (
                        <Badge>Off here</Badge>
                      ) : failing ? (
                        <Badge color="red">{status.label}</Badge>
                      ) : null}
                    </div>
                    <Text variant="small" color="tertiary" className="mt-0.5 block">
                      {view.lockedBySettings ? (
                        <>
                          {view.note} ·{" "}
                          <button
                            type="button"
                            className="rounded-menu text-secondary underline-offset-2 outline-none hover:underline"
                            aria-label={`Change ${name} in Settings`}
                            onClick={openConnectorSettings}
                          >
                            Change in Settings
                          </button>
                        </>
                      ) : failing ? (
                        <>
                          {status.error ?? "Couldn't connect"} ·{" "}
                          <button
                            type="button"
                            className="rounded-menu text-secondary underline-offset-2 outline-none hover:underline"
                            aria-label={`Fix ${name} in Settings`}
                            onClick={openConnectorSettings}
                          >
                            Fix in Settings
                          </button>
                        </>
                      ) : view.on ? (
                        (status?.label ?? "On")
                      ) : (
                        "Chats here can't use it"
                      )}
                    </Text>
                  </div>
                  <Switch
                    aria-label={`Use ${name} in this workspace`}
                    checked={view.on}
                    disabled={view.lockedBySettings}
                    onCheckedChange={(on) => setOff([server.id], !on)}
                  />
                </div>
              </React.Fragment>
            );
          })}
        </FieldSet>
      )}
      <div className="flex flex-wrap items-center gap-2 px-1">
        <Button variant="transparent" size="small" onClick={openConnectorSettings}>
          Add a connector…
        </Button>
      </div>
      <NextMessageNote />
    </div>
  );
}
