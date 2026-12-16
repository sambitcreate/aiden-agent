// Recognizer vocabulary ("Custom words"): names and terms dictation should
// expect. They bias recognition itself on transcribe.cpp models and cloud
// voice; the dictionary's Replacements row below still fixes spellings after
// the fact. Both rows share the Vocabulary group in voice-settings.tsx.

import * as React from "react";
import { Plus, X } from "lucide-react";
import { Button, Field, Input, Text } from "../ui";
import { InfoHint } from "../ui-info-hint";
import { useSettings } from "../../lib/queries";
import { useSettingsSave } from "../../lib/use-settings-save";
import { SettingsSaveBanner } from "./settings-save-banner";
import {
  addDictationVocabularyTerm,
  DICTATION_VOCABULARY_MAX_TERM_LENGTH,
  parseDictationVocabulary,
} from "../../shared/dictation-vocabulary";

// One vocabulary editor exists per Settings page, so a fixed id is unique.
const errorId = "dictation-vocabulary-error";

export interface DictationVocabularyViewProps {
  terms: readonly string[];
  draft: string;
  error: string | null;
  saving: boolean;
  onDraftChange: (value: string) => void;
  onAdd: () => void;
  onRemove: (index: number) => void;
}

export function DictationVocabularyView({
  terms,
  draft,
  error,
  saving,
  onDraftChange,
  onAdd,
  onRemove,
}: DictationVocabularyViewProps) {
  return (
    <Field
      label="Custom words"
      hint={
        <InfoHint topic="custom words">
          OpenAI, Gemini and the Parakeet v3 Metal, Parakeet Unified and Nemotron on-device models
          listen for these words. Other on-device models ignore them, but replacements still apply.
        </InfoHint>
      }
      description="Names and terms dictation should listen for. Replacement spellings are added automatically."
      orientation="vertical"
    >
      <form
        className="grid grid-cols-1 gap-2 @[540px]:grid-cols-[minmax(0,1fr)_auto]"
        onSubmit={(event) => {
          event.preventDefault();
          onAdd();
        }}
      >
        <Input
          aria-label="Custom word"
          placeholder="e.g. Kubernetes"
          value={draft}
          maxLength={DICTATION_VOCABULARY_MAX_TERM_LENGTH}
          disabled={saving}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? errorId : undefined}
          onChange={(event) => onDraftChange(event.currentTarget.value)}
        />
        <Button type="submit" variant="filled" disabled={saving || !draft.trim()}>
          <Plus className="size-4" />
          Add
        </Button>
      </form>
      {error ? (
        <Text id={errorId} as="p" variant="small" color="red" role="alert" className="mt-2">
          {error}
        </Text>
      ) : null}
      {terms.length === 0 ? (
        <Text as="p" variant="small" color="secondary" className="mt-3">
          No custom words yet.
        </Text>
      ) : (
        <ul className="mt-3 flex flex-wrap gap-1.5" aria-label="Custom words">
          {terms.map((term, index) => (
            <li
              key={term.toLowerCase()}
              className="flex min-w-0 max-w-full items-center gap-1 rounded-control bg-list-hover py-0.5 pl-2.5 pr-0.5"
            >
              <Text variant="small" className="min-w-0 truncate">
                {term}
              </Text>
              <Button
                className="shrink-0"
                variant="transparent"
                size="small"
                iconOnly
                disabled={saving}
                aria-label={`Remove ${term}`}
                onClick={() => onRemove(index)}
              >
                <X className="size-3.5" />
              </Button>
            </li>
          ))}
        </ul>
      )}
    </Field>
  );
}

export function DictationVocabularySettings() {
  const settings = useSettings();
  const settingsSave = useSettingsSave();
  const terms = React.useMemo(
    () => parseDictationVocabulary(settings.data?.dictationVocabulary),
    [settings.data?.dictationVocabulary],
  );
  const [draft, setDraft] = React.useState("");
  const [error, setError] = React.useState<string | null>(null);

  const save = (next: string[]): Promise<boolean> =>
    settingsSave.save({ dictationVocabulary: next }, "Aiden couldn’t save the custom words.", {
      errorText: false,
    });

  const add = async () => {
    const edit = addDictationVocabularyTerm(terms, draft);
    if (!edit.ok) {
      setError(edit.error);
      return;
    }
    setError(null);
    if (await save(edit.terms)) setDraft("");
  };

  return (
    <>
      {settingsSave.error ? (
        <div className="px-4 pt-3">
          <SettingsSaveBanner
            error={settingsSave.error}
            onRetry={settingsSave.canRetry ? settingsSave.retry : undefined}
            onDismiss={settingsSave.dismiss}
            retrying={settingsSave.saving}
            className="mb-0"
          />
        </div>
      ) : null}
      <DictationVocabularyView
        terms={terms}
        draft={draft}
        error={error}
        saving={settingsSave.saving}
        onDraftChange={(value) => {
          setDraft(value);
          setError(null);
        }}
        onAdd={() => void add()}
        onRemove={(index) => void save(terms.filter((_, position) => position !== index))}
      />
    </>
  );
}
