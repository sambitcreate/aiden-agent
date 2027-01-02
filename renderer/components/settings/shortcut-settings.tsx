import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Keyboard, RotateCcw } from "lucide-react";
import { Badge, Button, Callout, FieldSet, SettingsDisclosure, Switch, Text } from "../ui";
import { ListSearchField } from "../list-search-field";
import { SettingsSaveBanner } from "./settings-save-banner";
import { BotPageSkeleton } from "../../main/bots/bot-page-shell";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { shortcutApi } from "../../lib/ipc";
import { stripIpcErrorPrefix } from "../../lib/ipc-error";
import { queryKeys, useShortcuts } from "../../lib/queries";
import { useSettingsSaveQueue } from "../../lib/use-settings-save";
import {
  COMMANDS,
  acceleratorFromKeyboardEvent,
  ariaKeyShortcut,
  prettyAccelerator,
  type CommandDefinition,
  type CommandId,
  type KeybindingMutation,
  type KeybindingSnapshot,
} from "../../shared/keybindings";
import { BUILT_IN_KEYS, type BuiltInKey } from "../../shared/built-in-keys";
import { KeyCombo } from "../keyboard-shortcuts-dialog";
import { isEscapeKey } from "../../lib/dismiss-key";

function RuntimeBadge({
  command,
  snapshot,
}: {
  command: CommandDefinition;
  snapshot: KeybindingSnapshot;
}) {
  if (!command.global) return null;
  const status = snapshot.global.find((entry) => entry.commandId === command.id);
  if (status?.state === "active") return <Badge color="green">Global · Active</Badge>;
  if (status?.state === "unavailable") return <Badge color="red">Global · Unavailable</Badge>;
  return <Badge>Global · Off</Badge>;
}

function isCommandCustomized(command: CommandDefinition, snapshot: KeybindingSnapshot): boolean {
  if (!(command.id in snapshot.overrides.commands)) return false;
  const defaultEffectiveBinding = command.defaultEnabled === false ? null : command.defaultBinding;
  return snapshot.effective[command.id] !== defaultEffectiveBinding;
}

function ShortcutRow({
  command,
  snapshot,
  recording,
  onRecord,
  onCancelRecord,
  onApply,
}: {
  command: CommandDefinition;
  snapshot: KeybindingSnapshot;
  recording: boolean;
  onRecord: () => void;
  onCancelRecord: () => void;
  onApply: (mutation: KeybindingMutation) => Promise<void>;
}) {
  const binding = snapshot.effective[command.id];
  const retainedBinding = snapshot.overrides.commands[command.id]?.binding;
  const canEnable =
    binding !== null ||
    (retainedBinding !== null && retainedBinding !== undefined) ||
    command.defaultBinding !== null;
  const overridden = command.id in snapshot.overrides.commands;
  const status = snapshot.global.find((entry) => entry.commandId === command.id);
  const customized = isCommandCustomized(command, snapshot);
  const recorderRef = React.useRef<HTMLButtonElement>(null);

  React.useEffect(() => {
    if (recording) requestAnimationFrame(() => recorderRef.current?.focus());
  }, [recording]);

  const onKeyDown = (event: React.KeyboardEvent<HTMLButtonElement>) => {
    if (!recording) return;
    if (isEscapeKey(event)) {
      event.preventDefault();
      onCancelRecord();
      return;
    }
    if (event.key === "Tab") {
      onCancelRecord();
      return;
    }
    event.preventDefault();
    const next = acceleratorFromKeyboardEvent(event, undefined, {
      allowBareReturn: command.scope === "composer",
    });
    if (next) void onApply({ commandId: command.id, binding: next });
  };

  return (
    <div className="px-4 py-3.5 after:mt-3.5 after:block after:h-px after:bg-separator last:after:hidden">
      <div className="flex flex-wrap items-center gap-3">
        <div className="min-w-48 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <Text variant="strong">{command.title}</Text>
            <RuntimeBadge command={command} snapshot={snapshot} />
            {customized ? (
              binding === null ? (
                <Badge>Disabled</Badge>
              ) : (
                <Badge color="blue">Custom</Badge>
              )
            ) : null}
          </div>
          <Text as="p" variant="small" color="secondary" className="mt-0.5 max-w-[38rem]">
            {command.description}
          </Text>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {overridden ? (
            <Button
              size="small"
              variant="transparent"
              aria-label={`Reset shortcut for ${command.title}`}
              onClick={() => void onApply({ commandId: command.id, reset: true })}
            >
              <RotateCcw className="size-3.5" />
              Reset
            </Button>
          ) : null}
          <Button
            ref={recorderRef}
            size="small"
            data-shortcut-recorder={recording ? "true" : undefined}
            aria-label={
              recording
                ? `Recording shortcut for ${command.title}`
                : `Change shortcut for ${command.title}`
            }
            variant={recording ? "accent" : "filled"}
            onClick={() => (recording ? onCancelRecord() : onRecord())}
            onBlur={() => {
              if (recording) onCancelRecord();
            }}
            onKeyDown={onKeyDown}
            className="min-w-28 font-normal"
          >
            <Keyboard className="size-4" />
            {recording ? "Press keys…" : prettyAccelerator(binding)}
          </Button>
          <Switch
            checked={binding !== null}
            disabled={!canEnable}
            onCheckedChange={(enabled) =>
              void onApply({ commandId: command.id, disabled: !enabled })
            }
            aria-label={`${binding ? "Disable" : "Enable"} ${command.title}`}
          />
        </div>
      </div>
      {recording ? (
        <Text as="p" role="status" variant="small" color="secondary" className="mt-2">
          {command.scope === "composer"
            ? "Press Return or a modifier and key. Escape cancels; Tab moves on."
            : "Press a modifier and key. Escape cancels; Tab moves on."}
        </Text>
      ) : null}
      {status?.state === "unavailable" && status.message ? (
        <div className="mt-2 flex items-start gap-1.5 text-small text-status-red" role="alert">
          <AlertTriangle className="mt-0.5 size-3.5 shrink-0" />
          <span>{status.message}</span>
        </div>
      ) : null}
    </div>
  );
}

function BuiltInKeyRow({ entry }: { entry: BuiltInKey }) {
  return (
    <div className="px-4 py-3.5 after:mt-3.5 after:block after:h-px after:bg-separator last:after:hidden">
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <Text variant="strong">{entry.title}</Text>
          <Text as="p" variant="small" color="secondary" className="mt-0.5 max-w-[38rem]">
            {entry.description}
          </Text>
        </div>
        <KeyCombo keys={entry.keys} alsoKeys={entry.alsoKeys} />
      </div>
    </div>
  );
}

export function ShortcutSettings() {
  const queryClient = useQueryClient();
  const capabilities = useAppCapabilities();
  const shortcuts = useShortcuts();
  const [query, setQuery] = React.useState("");
  const [recordingId, setRecordingId] = React.useState<CommandId | null>(null);
  const recordingRef = React.useRef<CommandId | null>(null);
  const [recordingError, setRecordingError] = React.useState<string | null>(null);
  const [pendingReplacement, setPendingReplacement] = React.useState<{
    commandId: CommandId;
    binding: string;
  } | null>(null);
  const [manualOpen, setManualOpen] = React.useState({ inApp: false, builtIn: false });
  const [searchClosed, setSearchClosed] = React.useState({
    query: "",
    inApp: false,
    builtIn: false,
  });

  const saveQueue = useSettingsSaveQueue({
    formatError: (reason, fallback) => {
      const detail =
        reason instanceof Error
          ? stripIpcErrorPrefix(reason.message).trim()
          : typeof reason === "string"
            ? stripIpcErrorPrefix(reason).trim()
            : "";
      return detail || fallback;
    },
  });

  // Non-optimistic FIFO queue: rapid toggles and recorder edits serialize in order without
  // disabling focused controls, while rows update only once main confirms each binding.
  const apply = async (mutation: KeybindingMutation) => {
    setRecordingError(null);
    setPendingReplacement((current) =>
      current?.commandId === mutation.commandId ? null : current,
    );
    await saveQueue.enqueue({
      key: mutation.commandId,
      failure: "The shortcut could not be updated.",
      write: async () => {
        if (recordingRef.current) {
          recordingRef.current = null;
          setRecordingId(null);
          const restored = await shortcutApi.setRecording(false);
          queryClient.setQueryData(queryKeys.shortcuts, restored);
        }
        return shortcutApi.set(mutation);
      },
      onSuccess: async (snapshot) => {
        queryClient.setQueryData(queryKeys.shortcuts, snapshot);
        await queryClient.invalidateQueries({ queryKey: queryKeys.settings });
        recordingRef.current = null;
        setRecordingId(null);
        setPendingReplacement((current) =>
          current?.commandId === mutation.commandId ? null : current,
        );
      },
      onError: (_reason, message) => {
        if ("binding" in mutation && message.includes("already used by")) {
          setPendingReplacement({
            commandId: mutation.commandId,
            binding: mutation.binding,
          });
        } else {
          setPendingReplacement((current) =>
            current?.commandId === mutation.commandId ? null : current,
          );
        }
      },
    });
  };

  const beginRecording = async (commandId: CommandId) => {
    if (recordingRef.current) return;
    setRecordingError(null);
    try {
      await shortcutApi.setRecording(true);
      recordingRef.current = commandId;
      setRecordingId(commandId);
    } catch (reason) {
      const message =
        reason instanceof Error
          ? stripIpcErrorPrefix(reason.message).trim() ||
            "Global shortcuts could not be released for recording."
          : "Global shortcuts could not be released for recording.";
      setRecordingError(message);
    }
  };

  const cancelRecording = async () => {
    if (!recordingRef.current) return;
    recordingRef.current = null;
    setRecordingId(null);
    try {
      const snapshot = await shortcutApi.setRecording(false);
      queryClient.setQueryData(queryKeys.shortcuts, snapshot);
    } catch (reason) {
      const message =
        reason instanceof Error
          ? stripIpcErrorPrefix(reason.message).trim() || "Global shortcuts could not be restored."
          : "Global shortcuts could not be restored.";
      setRecordingError(message);
    }
  };

  React.useEffect(
    () => () => {
      recordingRef.current = null;
      void shortcutApi.setRecording(false).catch(() => undefined);
    },
    [],
  );

  if (shortcuts.isError) {
    return (
      <Callout role="alert" color="red" className="flex-row items-center justify-between gap-4">
        <div>
          <Text variant="strong">Keyboard shortcuts are unavailable</Text>
          <Text as="p" variant="small" color="secondary">
            Retry before recording a shortcut.
          </Text>
        </div>
        <Button size="small" onClick={() => void shortcuts.refetch()}>
          Retry
        </Button>
      </Callout>
    );
  }

  if (shortcuts.isLoading || !shortcuts.data) {
    return <BotPageSkeleton label="Loading shortcuts" groups={[3, 4]} />;
  }

  const normalizedQuery = query.trim().toLocaleLowerCase();
  const visible = COMMANDS.filter((command) => {
    const binding = shortcuts.data.effective[command.id];
    const searchText = [
      command.title,
      command.description,
      command.category,
      ...command.keywords,
      binding,
      prettyAccelerator(binding),
      ariaKeyShortcut(binding),
    ]
      .filter(Boolean)
      .join(" ")
      .toLocaleLowerCase();
    return (
      command.showInSettings &&
      (!command.requiresCapability || capabilities[command.requiresCapability]) &&
      (!normalizedQuery || searchText.includes(normalizedQuery))
    );
  });
  const sheetBinding = shortcuts.data.effective["shortcuts.show"];
  const builtIn = BUILT_IN_KEYS.filter((entry) => {
    if (entry.requiresCapability && !capabilities[entry.requiresCapability]) return false;
    if (!normalizedQuery) return true;
    return [
      entry.title,
      entry.description,
      ...[...entry.keys, ...(entry.alsoKeys ?? [])].map((key) => prettyAccelerator(key)),
    ]
      .join(" ")
      .toLocaleLowerCase()
      .includes(normalizedQuery);
  });
  const primaryGroups = [
    { title: "Global shortcuts", commands: visible.filter((command) => command.global) },
    { title: "Composer", commands: visible.filter((command) => command.scope === "composer") },
  ];
  const inAppCommands = visible.filter(
    (command) => !command.global && command.scope !== "composer",
  );
  const inAppCustomCount = inAppCommands.filter((command) =>
    isCommandCustomized(command, shortcuts.data),
  ).length;
  const inAppSummary = `${inAppCommands.length} ${inAppCommands.length === 1 ? "shortcut" : "shortcuts"} · ${inAppCustomCount} custom`;
  const builtInSummary = `${builtIn.length} ${builtIn.length === 1 ? "reference key" : "reference keys"}${
    sheetBinding ? ` · View all with ${prettyAccelerator(sheetBinding)}` : ""
  }`;
  const hasQuery = normalizedQuery.length > 0;
  const inAppDisclosureOpen = hasQuery
    ? !(searchClosed.query === normalizedQuery && searchClosed.inApp)
    : manualOpen.inApp;
  const builtInDisclosureOpen = hasQuery
    ? !(searchClosed.query === normalizedQuery && searchClosed.builtIn)
    : manualOpen.builtIn;

  return (
    <div>
      <SettingsSaveBanner
        save={saveQueue}
        error={recordingError ?? saveQueue.error}
        title={saveQueue.errorTitle ?? "Shortcut not changed"}
        dismissLabel="Dismiss error"
        onDismiss={() => {
          saveQueue.dismiss();
          setRecordingError(null);
          setPendingReplacement(null);
        }}
        action={
          pendingReplacement ? (
            <Button
              size="small"
              variant="filled"
              disabled={saveQueue.saving}
              onClick={() =>
                void apply({
                  ...pendingReplacement,
                  replace: true,
                })
              }
            >
              Replace existing shortcut
            </Button>
          ) : undefined
        }
      />

      <ListSearchField
        noun="keyboard shortcuts"
        value={query}
        onChange={setQuery}
        placeholder="Search shortcuts…"
        fullWidth
        clearable
        className="mb-7"
      />

      <div className="sr-only" aria-live="polite">
        {recordingId ? `Recording ${COMMANDS.find((item) => item.id === recordingId)?.title}` : ""}
      </div>

      {primaryGroups.map((group) =>
        group.commands.length > 0 ? (
          <FieldSet key={group.title} title={group.title}>
            {group.commands.map((command) => (
              <ShortcutRow
                key={command.id}
                command={command}
                snapshot={shortcuts.data}
                recording={recordingId === command.id}
                onRecord={() => void beginRecording(command.id)}
                onCancelRecord={() => void cancelRecording()}
                onApply={apply}
              />
            ))}
          </FieldSet>
        ) : null,
      )}

      {inAppCommands.length > 0 ? (
        <SettingsDisclosure
          title="In-app shortcuts"
          summary={inAppSummary}
          open={inAppDisclosureOpen}
          onOpenChange={(nextOpen) => {
            if (hasQuery) {
              setSearchClosed((prev) => ({
                query: normalizedQuery,
                inApp: !nextOpen,
                builtIn: prev.query === normalizedQuery ? prev.builtIn : false,
              }));
            } else {
              setManualOpen((prev) => ({ ...prev, inApp: nextOpen }));
            }
          }}
        >
          {inAppCommands.map((command) => (
            <ShortcutRow
              key={command.id}
              command={command}
              snapshot={shortcuts.data}
              recording={recordingId === command.id}
              onRecord={() => void beginRecording(command.id)}
              onCancelRecord={() => void cancelRecording()}
              onApply={apply}
            />
          ))}
        </SettingsDisclosure>
      ) : null}

      {builtIn.length > 0 ? (
        <SettingsDisclosure
          title="Built-in keys"
          summary={builtInSummary}
          description={
            <>
              These can’t be changed.
              {sheetBinding ? ` ${prettyAccelerator(sheetBinding)} lists every key at once.` : null}
            </>
          }
          open={builtInDisclosureOpen}
          onOpenChange={(nextOpen) => {
            if (hasQuery) {
              setSearchClosed((prev) => ({
                query: normalizedQuery,
                inApp: prev.query === normalizedQuery ? prev.inApp : false,
                builtIn: !nextOpen,
              }));
            } else {
              setManualOpen((prev) => ({ ...prev, builtIn: nextOpen }));
            }
          }}
        >
          {builtIn.map((entry) => (
            <BuiltInKeyRow key={entry.id} entry={entry} />
          ))}
        </SettingsDisclosure>
      ) : null}

      {visible.length === 0 && builtIn.length === 0 ? (
        <Text role="status" color="secondary" className="py-8 text-center">
          No shortcuts match “{query.trim()}”.
        </Text>
      ) : null}
    </div>
  );
}
