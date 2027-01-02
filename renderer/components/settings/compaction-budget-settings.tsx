import * as React from "react";
import { Button, Field, Input, SettingsDisclosure, Text } from "../ui";
import { useSettingsDirtyState } from "./settings-page";
import {
  DEFAULT_COMPACTION_KEEP_RECENT_TOKENS,
  DEFAULT_COMPACTION_RESERVE_TOKENS,
  parseCompactionModelOverrides,
  type CompactionModelOverrides,
} from "../../shared/compaction";

export function CompactionBudgetSettings({
  overrides,
  modelKeys,
  disabled,
  onSave,
}: {
  overrides: CompactionModelOverrides;
  modelKeys: readonly string[];
  disabled: boolean;
  onSave: (modelKey: string, budget: CompactionModelOverrides[string] | undefined) => Promise<void>;
}) {
  const listId = React.useId();
  const [modelKey, setModelKey] = React.useState("");
  const [reserve, setReserve] = React.useState("");
  const [recent, setRecent] = React.useState("");
  const [cleanBaseline, setCleanBaseline] = React.useState({ key: "", reserve: "", recent: "" });
  const [error, setError] = React.useState<string>();
  const [saving, setSaving] = React.useState(false);
  const savingRef = React.useRef(false);
  const suggestions = React.useMemo(
    () => [...new Set([...Object.keys(overrides), ...modelKeys])],
    [overrides, modelKeys],
  );
  /** The model whose saved numbers the fields were filled from, if any. */
  const loadedKeyRef = React.useRef<string | null>(null);
  const choose = (key: string) => {
    setModelKey(key);
    if (Object.prototype.hasOwnProperty.call(overrides, key)) {
      const nextReserve = overrides[key]?.reserveTokens?.toString() ?? "";
      const nextRecent = overrides[key]?.keepRecentTokens?.toString() ?? "";
      setReserve(nextReserve);
      setRecent(nextRecent);
      loadedKeyRef.current = key;
      setCleanBaseline({ key: key.trim(), reserve: nextReserve, recent: nextRecent });
    } else if (loadedKeyRef.current !== null) {
      // Another model's saved numbers must not carry over to a model with no
      // override; numbers the user typed for this entry are kept.
      setReserve("");
      setRecent("");
      loadedKeyRef.current = null;
      if (key.trim() === "") {
        setCleanBaseline({ key: "", reserve: "", recent: "" });
      }
    }
    setError(undefined);
  };
  const save = async (reset: boolean) => {
    if (savingRef.current) return;
    savingRef.current = true;
    setSaving(true);
    try {
      const key = modelKey.trim();
      const budget = {
        ...(reserve.trim() ? { reserveTokens: Number(reserve) } : {}),
        ...(recent.trim() ? { keepRecentTokens: Number(recent) } : {}),
      };
      parseCompactionModelOverrides({ [key]: reset ? {} : budget });
      await onSave(key, reset || Object.keys(budget).length === 0 ? undefined : budget);
      if (reset) {
        setReserve("");
        setRecent("");
        loadedKeyRef.current = null;
        setCleanBaseline({ key, reserve: "", recent: "" });
      } else {
        // The fields now show this model's saved budget, so another model must not inherit them.
        loadedKeyRef.current = Object.keys(budget).length === 0 ? null : key;
        setCleanBaseline({ key, reserve: reserve.trim(), recent: recent.trim() });
      }
      setError(undefined);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Couldn't save model budgets.");
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  };
  const trimmedKey = modelKey.trim();
  const hasSavedOverride = Object.prototype.hasOwnProperty.call(overrides, trimmedKey);
  const savedReserve = hasSavedOverride
    ? (overrides[trimmedKey]?.reserveTokens?.toString() ?? "")
    : "";
  const savedRecent = hasSavedOverride
    ? (overrides[trimmedKey]?.keepRecentTokens?.toString() ?? "")
    : "";
  const matchesCleanBaseline =
    trimmedKey === cleanBaseline.key &&
    reserve.trim() === cleanBaseline.reserve &&
    recent.trim() === cleanBaseline.recent;
  const matchesSavedOverride =
    hasSavedOverride && reserve.trim() === savedReserve && recent.trim() === savedRecent;
  useSettingsDirtyState(!matchesCleanBaseline && !matchesSavedOverride);
  const savedKeys = Object.keys(overrides);
  const summary =
    savedKeys.length === 0
      ? "No overrides · models use automatic defaults"
      : `${savedKeys.length} ${savedKeys.length === 1 ? "model has" : "models have"} a saved budget`;
  return (
    <SettingsDisclosure
      title="Model compaction budgets"
      summary={summary}
      defaultOpen={savedKeys.length > 0}
    >
      <Field
        label="Model"
        description="Choose or enter an exact provider/model. Models with no override keep automatic defaults."
      >
        <Input
          aria-label="Model for compaction budget"
          list={listId}
          value={modelKey}
          onChange={(event) => choose(event.target.value)}
          placeholder="openai/gpt-6-sol"
          disabled={disabled || saving}
        />
        <datalist id={listId}>
          {suggestions.map((key) => (
            <option key={key} value={key} />
          ))}
        </datalist>
      </Field>
      <Field
        label="Reserved tokens"
        description={`Space for the compaction summary. Leave blank for ${DEFAULT_COMPACTION_RESERVE_TOKENS.toLocaleString("en-US")} tokens.`}
      >
        <Input
          aria-label="Compaction reserved tokens"
          type="number"
          min={2}
          max={10000000}
          step={1}
          placeholder={String(DEFAULT_COMPACTION_RESERVE_TOKENS)}
          value={reserve}
          onChange={(event) => setReserve(event.target.value)}
          disabled={disabled || saving}
        />
      </Field>
      <Field
        label="Recent tokens"
        description={`Recent conversation to retain. Leave blank for ${DEFAULT_COMPACTION_KEEP_RECENT_TOKENS.toLocaleString("en-US")} tokens; zero allows summarizing all older context.`}
      >
        <Input
          aria-label="Compaction recent tokens"
          type="number"
          min={0}
          max={10000000}
          step={1}
          placeholder={String(DEFAULT_COMPACTION_KEEP_RECENT_TOKENS)}
          value={recent}
          onChange={(event) => setRecent(event.target.value)}
          disabled={disabled || saving}
        />
      </Field>
      <div className="flex flex-col gap-3 px-4 pb-4">
        <Text as="p" variant="small" color="secondary">
          Applies to new runs and manual compaction, including subagents using this model. Budgets
          are reduced to fit small model windows. Request safety reserves still apply.
        </Text>
        {error ? (
          <Text as="p" variant="small" color="status-red" role="alert">
            {error}
          </Text>
        ) : null}
        <div className="flex justify-end gap-2">
          <Button
            size="small"
            variant="muted"
            disabled={disabled || saving || !modelKey.trim()}
            onClick={() => void save(true)}
          >
            Reset model
          </Button>
          <Button
            size="small"
            disabled={disabled || saving || !modelKey.trim()}
            onClick={() => void save(false)}
          >
            {saving ? "Saving…" : "Save budget"}
          </Button>
        </div>
        {savedKeys.length ? (
          <div className="flex flex-wrap gap-2" aria-label="Saved model budgets">
            {savedKeys.map((key) => (
              <Button
                key={key}
                size="small"
                variant="muted"
                className="max-w-full"
                disabled={disabled || saving}
                onClick={() => choose(key)}
              >
                <span className="truncate">{key}</span>
              </Button>
            ))}
          </div>
        ) : null}
      </div>
    </SettingsDisclosure>
  );
}
