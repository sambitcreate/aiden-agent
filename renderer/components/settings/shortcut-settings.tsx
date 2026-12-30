import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Keyboard, RotateCcw, X } from "lucide-react";
import { Badge, Button, Callout, FieldSet, Switch, Text, toast } from "../ui";
import { ListSearchField } from "../list-search-field";
import { BotPageSkeleton } from "../../main/bots/bot-page-shell";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { shortcutApi } from "../../lib/ipc";
import { queryKeys, useShortcuts } from "../../lib/queries";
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
  if (!command.global) return <Badge>In app</Badge>;
  const status = snapshot.global.find((entry) => entry.commandId === command.id);
  if (status?.state === "active") return <Badge color="green">Global · Active</Badge>;
  if (status?.state === "unavailable") return <Badge color="red">Global · Unavailable</Badge>;
  return <Badge>Global · Off</Badge>;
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
  const source =
    binding === null
      ? "Disabled"
      : !overridden || binding === command.defaultBinding
        ? "Default"
        : "Custom";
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
            <Badge>{source}</Badge>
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
  const [savingId, setSavingId] = React.useState<CommandId | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [pendingReplacement, setPendingReplacement] = React.useState<{
    commandId: CommandId;
    binding: string;
  } | null>(null);

  // One shortcut change saves at a time. A change made while one is saving is ignored, not queued: the rows only
  // move to what main confirms, so an ignored press leaves them as they were. The controls never disable for a
  // save, because disabling the focused recorder or switch would drop keyboard focus.
  const savingRef = React.useRef(false);
  const apply = async (mutation: KeybindingMutation) => {
    if (savingRef.current) return;
    savingRef.current = true;
    setSavingId(mutation.commandId);
    setError(null);
    setPendingReplacement(null);
    try {
      if (recordingId) {
        setRecordingId(null);
        const restored = await shortcutApi.setRecording(false);
        queryClient.setQueryData(queryKeys.shortcuts, restored);
      }
      const snapshot = await shortcutApi.set(mutation);
      queryClient.setQueryData(queryKeys.shortcuts, snapshot);
      await queryClient.invalidateQueries({ queryKey: queryKeys.settings });
      setRecordingId(null);
      toast.success(
        "binding" in mutation
          ? `${COMMANDS.find((item) => item.id === mutation.commandId)?.title} set to ${prettyAccelerator(mutation.binding)}`
          : "Shortcut updated",
      );
    } catch (reason) {
      const message =
        reason instanceof Error ? reason.message : "The shortcut could not be updated.";
      setError(message);
      if ("binding" in mutation && message.includes("already used by")) {
        setPendingReplacement({
          commandId: mutation.commandId,
          binding: mutation.binding,
        });
      }
    } finally {
      savingRef.current = false;
      setSavingId(null);
    }
  };

  const beginRecording = async (commandId: CommandId) => {
    if (savingRef.current || recordingId) return;
    setError(null);
    try {
      await shortcutApi.setRecording(true);
      setRecordingId(commandId);
    } catch (reason) {
      const message =
        reason instanceof Error
          ? reason.message
          : "Global shortcuts could not be released for recording.";
      setError(message);
    }
  };

  const cancelRecording = async () => {
    if (!recordingId) return;
    setRecordingId(null);
    try {
      const snapshot = await shortcutApi.setRecording(false);
      queryClient.setQueryData(queryKeys.shortcuts, snapshot);
    } catch (reason) {
      const message =
        reason instanceof Error ? reason.message : "Global shortcuts could not be restored.";
      setError(message);
    }
  };

  React.useEffect(
    () => () => {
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
  const groups = [
    { title: "Global shortcuts", commands: visible.filter((command) => command.global) },
    { title: "Composer", commands: visible.filter((command) => command.scope === "composer") },
    {
      title: "In-app shortcuts",
      commands: visible.filter((command) => !command.global && command.scope !== "composer"),
    },
  ];

  return (
    <div>
      <ListSearchField
        noun="keyboard shortcuts"
        value={query}
        onChange={setQuery}
        placeholder="Search shortcuts…"
        fullWidth
        clearable
        className="mb-7"
      />

      {error ? (
        <Callout
          role="alert"
          color="red"
          className="mb-7 flex-row items-start justify-between gap-3"
        >
          <div className="min-w-0 flex-1">
            <Text variant="small-strong" color="status-red">
              Shortcut not changed
            </Text>
            <Text as="p" variant="small" color="secondary">
              {error}
            </Text>
            {pendingReplacement ? (
              <Button
                size="small"
                variant="filled"
                disabled={savingId !== null}
                onClick={() =>
                  void apply({
                    ...pendingReplacement,
                    replace: true,
                  })
                }
                className="mt-2"
              >
                Replace existing shortcut
              </Button>
            ) : null}
          </div>
          <Button
            size="small"
            variant="transparent"
            iconOnly
            aria-label="Dismiss error"
            onClick={() => {
              setError(null);
              setPendingReplacement(null);
            }}
          >
            <X className="size-4" />
          </Button>
        </Callout>
      ) : null}
      <div className="sr-only" aria-live="polite">
        {recordingId ? `Recording ${COMMANDS.find((item) => item.id === recordingId)?.title}` : ""}
      </div>

      {groups.map((group) =>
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

      {builtIn.length > 0 ? (
        <FieldSet title="Built-in keys">
          <Text as="p" variant="small" color="secondary" className="px-4 pb-1 pt-3.5">
            These can’t be changed.
            {sheetBinding ? ` ${prettyAccelerator(sheetBinding)} lists every key at once.` : null}
          </Text>
          {builtIn.map((entry) => (
            <BuiltInKeyRow key={entry.id} entry={entry} />
          ))}
        </FieldSet>
      ) : null}

      {visible.length === 0 && builtIn.length === 0 ? (
        <Text role="status" color="secondary" className="py-8 text-center">
          No shortcuts match “{query.trim()}”.
        </Text>
      ) : null}
    </div>
  );
}
