// Settings → Image Generation: dedicated provider keys, the default image
// model, and the per-model inventory. Keys only go in; the state that comes
// back never holds them. Every action replaces local state with the state the
// main process returns. Actions run independently: each one locks only its own
// controls (one provider's key or fetch, one model row), never the whole page.

import * as React from "react";
import { Check, ChevronDown, KeyRound, Loader2, Plus, RefreshCw, Trash2 } from "lucide-react";
import {
  AlertDialog,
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
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Separator,
  Switch,
  Text,
  toast,
} from "../ui";
import { ListSearchField } from "../list-search-field";
import { BotPageSkeleton } from "../../main/bots/bot-page-shell";
import { imageGenerationApi } from "../../lib/ipc-images";
import { formatRelativeTime } from "../../lib/relative-time";
import { ImageModelLogo, ImageProviderLogo } from "../image-model-logo";
import { InfoHint } from "../ui-info-hint";
import { ProviderSetupRow } from "./provider-setup-row";
import {
  FAL_REFERENCE_FIELDS,
  IMAGE_GENERATION_LIMITS,
  IMAGE_GENERATION_PROVIDER_IDS,
  IMAGE_GENERATION_PROVIDER_NAMES,
  REPLICATE_REFERENCE_FIELDS,
  type ImageGenerationActionResult,
  type ImageGenerationAddCustomModelRequest,
  type ImageGenerationModelView,
  type ImageGenerationProviderId,
  type ImageGenerationProviderView,
  type ImageGenerationSetModelEnabledRequest,
  type ImageGenerationState,
  type ImageModelRef,
} from "../../shared/image-generation/types";

import { useAppCapabilities } from "../../lib/app-capabilities";
import { localComputerNoun } from "../../shared/computer-noun";
import { isEscapeKey } from "../../lib/dismiss-key";

/** Rows rendered before "Show more"; fetched catalogs can hold hundreds. */
const MODEL_ROW_PAGE = 200;
const AUTOMATIC = "__automatic__";
const NO_REFERENCE_FIELD = "__none__";

type Notice = { tone: "info" | "error"; message: string };

const modelKey = (model: ImageModelRef) => `${model.provider}::${model.id}`;

function parseModelKey(value: string): ImageModelRef | null {
  const separator = value.indexOf("::");
  if (separator < 0) return null;
  const provider = value.slice(0, separator);
  const id = value.slice(separator + 2);
  return (IMAGE_GENERATION_PROVIDER_IDS as readonly string[]).includes(provider) && id
    ? { provider: provider as ImageGenerationProviderId, id }
    : null;
}

function reportFailure(result: ImageGenerationActionResult | null) {
  if (result && !result.ok) toast.error(result.message);
}

function keyStatus(provider: ImageGenerationProviderView): {
  label: string;
  color: "green" | "gray";
} {
  if (!provider.key.connected) return { label: "Not connected", color: "gray" };
  return provider.key.source === "env"
    ? { label: "Connected via environment", color: "green" }
    : { label: "Connected", color: "green" };
}

export function ImageGenerationSettings() {
  const { platform } = useAppCapabilities();
  const [state, setState] = React.useState<ImageGenerationState | null>(null);
  const [loadError, setLoadError] = React.useState(false);
  // Keys of the actions in flight, e.g. `fetch:fal`, `key:replicate`, `model:fal::id`.
  const [pending, setPending] = React.useState<ReadonlySet<string>>(() => new Set());
  const pendingRef = React.useRef(new Set<string>());
  const overlappedRef = React.useRef(false);
  // Inline notices keyed like the actions: `key:<provider>` and `fetch:<provider>`.
  const [notices, setNotices] = React.useState<Readonly<Record<string, Notice>>>({});
  const [setupProvider, setSetupProvider] = React.useState<ImageGenerationProviderId | null>(null);
  const setupTriggers = React.useRef<
    Partial<Record<ImageGenerationProviderId, HTMLButtonElement | null>>
  >({});
  const [addingModel, setAddingModel] = React.useState(false);
  const addModelTrigger = React.useRef<HTMLButtonElement>(null);
  const [confirmRemove, setConfirmRemove] = React.useState<ImageGenerationProviderId | null>(null);

  const load = React.useCallback(async () => {
    try {
      setState(await imageGenerationApi.state());
      setLoadError(false);
    } catch {
      setLoadError(true);
    }
  }, []);

  React.useEffect(() => {
    void load();
  }, [load]);

  /**
   * Runs an action unless the same action is already in flight, and adopts the
   * returned state as the source of truth. Other actions keep running.
   */
  const run = React.useCallback(
    async (
      key: string,
      action: () => Promise<ImageGenerationActionResult>,
    ): Promise<ImageGenerationActionResult | null> => {
      if (pendingRef.current.has(key)) return null;
      if (pendingRef.current.size > 0) overlappedRef.current = true;
      pendingRef.current.add(key);
      setPending(new Set(pendingRef.current));
      try {
        const result = await action();
        if (result.ok) setState(result.state);
        return result;
      } catch (error) {
        void load();
        return {
          ok: false,
          code: "storage_error",
          message: error instanceof Error ? error.message : "Aiden couldn’t save that change.",
        };
      } finally {
        pendingRef.current.delete(key);
        setPending(new Set(pendingRef.current));
        // Overlapping actions can resolve out of order, so the last state to
        // arrive may be older than another; settle on a fresh read once idle.
        if (pendingRef.current.size === 0 && overlappedRef.current) {
          overlappedRef.current = false;
          void load();
        }
      }
    },
    [load],
  );

  const setNotice = React.useCallback(
    (key: string, notice: Notice | null) =>
      setNotices((current) => {
        const next = { ...current };
        if (notice) next[key] = notice;
        else delete next[key];
        return next;
      }),
    [],
  );

  const saveKey = async (provider: ImageGenerationProviderId, key: string): Promise<boolean> => {
    setNotice(`key:${provider}`, null);
    const result = await run(`key:${provider}`, () => imageGenerationApi.setKey(provider, key));
    if (!result) return false;
    if (!result.ok) {
      setNotice(`key:${provider}`, { tone: "error", message: result.message });
      return false;
    }
    toast.success(`${IMAGE_GENERATION_PROVIDER_NAMES[provider]} image key saved.`);
    return true;
  };

  const removeKey = async (provider: ImageGenerationProviderId) => {
    setNotice(`key:${provider}`, null);
    const result = await run(`key:${provider}`, () => imageGenerationApi.removeKey(provider));
    if (result && !result.ok)
      setNotice(`key:${provider}`, { tone: "error", message: result.message });
    else if (result?.ok)
      toast.success(`${IMAGE_GENERATION_PROVIDER_NAMES[provider]} image key removed.`);
  };

  const fetchModels = async (provider: ImageGenerationProviderId) => {
    setNotice(`fetch:${provider}`, null);
    const result = await run(`fetch:${provider}`, () => imageGenerationApi.fetchModels(provider));
    if (!result) return;
    if (!result.ok) {
      setNotice(`fetch:${provider}`, { tone: "error", message: result.message });
      return;
    }
    const count = result.state.providers.find((entry) => entry.id === provider)?.fetchedCount ?? 0;
    setNotice(`fetch:${provider}`, {
      tone: "info",
      message: `Fetched ${count} ${count === 1 ? "model" : "models"}. New ones start off.`,
    });
  };

  const toggleModel = React.useCallback(
    (model: ImageGenerationModelView, enabled: boolean) =>
      void run(`model:${modelKey(model)}`, () =>
        imageGenerationApi.setModelEnabled(model.provider, model.id, enabled),
      ).then(reportFailure),
    [run],
  );

  const setModelsEnabled = React.useCallback(
    (changes: ImageGenerationSetModelEnabledRequest[]) =>
      run("bulk", () => imageGenerationApi.setModelsEnabled(changes)),
    [run],
  );

  const removeModel = React.useCallback(
    (model: ImageGenerationModelView) =>
      void run(`remove:${modelKey(model)}`, () =>
        imageGenerationApi.removeCustomModel({ provider: model.provider, id: model.id }),
      ).then(reportFailure),
    [run],
  );

  if (!state) {
    if (!loadError) {
      return <BotPageSkeleton label="Loading Image Generation settings" groups={[3, 2]} />;
    }
    return (
      <Callout
        color="red"
        role="alert"
        className="mb-7 flex-row items-center justify-between gap-3"
      >
        <Text variant="small" color="status-red">
          Image Generation settings could not be loaded.
        </Text>
        <Button size="small" variant="muted" onClick={() => void load()}>
          Try again
        </Button>
      </Callout>
    );
  }

  const removing = confirmRemove ? IMAGE_GENERATION_PROVIDER_NAMES[confirmRemove] : "";
  const settingUp = setupProvider
    ? state.providers.find((provider) => provider.id === setupProvider)
    : undefined;

  return (
    <div>
      <FieldSet
        title="Providers"
        hint={
          <InfoHint topic="separate image keys">
            Images use their own keys, stored encrypted on this device. Chat keys never make images,
            and image keys never run chats.
          </InfoHint>
        }
      >
        {state.providers.map((provider, index) => {
          const action = provider.key.connected ? "Manage" : "Set up";
          return (
            <React.Fragment key={provider.id}>
              {index > 0 ? <Separator className="mx-4 w-auto" /> : null}
              <ProviderSetupRow
                icon={<ImageProviderLogo providerId={provider.id} className="size-4.5" />}
                name={provider.name}
                badge={<KeyStatusBadge provider={provider} />}
                subtitle={providerSubtitle(state, provider)}
                actionLabel={action}
                actionAriaLabel={`${action} ${provider.name}`}
                actionRef={(element) => {
                  setupTriggers.current[provider.id] = element;
                }}
                onAction={() => setSetupProvider(provider.id)}
              />
            </React.Fragment>
          );
        })}
      </FieldSet>

      {settingUp ? (
        <ProviderSetupDialog
          key={settingUp.id}
          provider={settingUp}
          fetching={pending.has(`fetch:${settingUp.id}`)}
          savingKey={pending.has(`key:${settingUp.id}`)}
          keyNotice={notices[`key:${settingUp.id}`]}
          fetchNotice={notices[`fetch:${settingUp.id}`]}
          onOpenChange={(open) => {
            if (!open) setSetupProvider(null);
          }}
          onSaveKey={(key) => saveKey(settingUp.id, key)}
          onRequestRemove={() => setConfirmRemove(settingUp.id)}
          onFetch={() => void fetchModels(settingUp.id)}
          returnFocus={() => setupTriggers.current[settingUp.id] ?? null}
        />
      ) : null}

      <DefaultModelGroup
        state={state}
        busy={pending.has("default")}
        onChange={(model) =>
          void run("default", () => imageGenerationApi.setDefaultModel(model)).then(reportFailure)
        }
      />

      <ModelsGroup
        state={state}
        pending={pending}
        onToggle={toggleModel}
        onSetMany={setModelsEnabled}
        onRemove={removeModel}
        addModelButton={
          <Button
            ref={addModelTrigger}
            variant="muted"
            size="small"
            onClick={() => setAddingModel(true)}
          >
            <Plus aria-hidden="true" />
            Add model by ID…
          </Button>
        }
      />

      {addingModel ? (
        <AddModelDialog
          busy={pending.has("add")}
          onAdd={(request) => run("add", () => imageGenerationApi.addCustomModel(request))}
          onClose={() => setAddingModel(false)}
          returnFocus={() => addModelTrigger.current}
        />
      ) : null}

      <AlertDialog
        open={confirmRemove !== null}
        onOpenChange={(open) => {
          if (!open) setConfirmRemove(null);
        }}
        title={`Remove the ${removing} image key?`}
        description={`Aiden deletes the encrypted key from this ${localComputerNoun(platform)}. Image generation through ${removing} stops until you add a key again. Your chat providers aren’t affected.`}
        confirmLabel="Remove key"
        confirmVariant="destructive"
        busy={confirmRemove !== null && pending.has(`key:${confirmRemove}`)}
        onConfirm={() => {
          const provider = confirmRemove;
          setConfirmRemove(null);
          if (provider) void removeKey(provider);
        }}
      />
    </div>
  );
}

function providerSubtitle(
  state: ImageGenerationState,
  provider: ImageGenerationProviderView,
): string {
  const models = state.models.filter((model) => model.provider === provider.id);
  const on = models.filter((model) => model.enabled).length;
  const counts = `${models.length} ${models.length === 1 ? "model" : "models"} · ${on} on`;
  return provider.fetchedAt
    ? `${counts} · fetched ${formatRelativeTime(provider.fetchedAt)}`
    : counts;
}

function KeyStatusBadge({ provider }: { provider: ImageGenerationProviderView }) {
  const status = keyStatus(provider);
  return (
    <Badge color={status.color} icon={provider.key.connected ? <Check /> : undefined}>
      {status.label}
    </Badge>
  );
}

function NoticeLine({ id, notice }: { id?: string; notice: Notice | undefined }) {
  if (!notice) return null;
  return (
    <Text
      as="p"
      id={id}
      variant="small"
      color={notice.tone === "error" ? "status-red" : "secondary"}
      role={notice.tone === "error" ? "alert" : "status"}
    >
      {notice.message}
    </Text>
  );
}

/** Set up / Manage for one image provider: its key and its model list. */
function ProviderSetupDialog({
  provider,
  fetching,
  savingKey,
  keyNotice,
  fetchNotice,
  onOpenChange,
  onSaveKey,
  onRequestRemove,
  onFetch,
  returnFocus,
}: {
  provider: ImageGenerationProviderView;
  /** This provider's Fetch latest is running; it never locks the key controls. */
  fetching: boolean;
  /** This provider's key is being saved or removed. */
  savingKey: boolean;
  keyNotice: Notice | undefined;
  fetchNotice: Notice | undefined;
  onOpenChange: (open: boolean) => void;
  onSaveKey: (key: string) => Promise<boolean>;
  onRequestRemove: () => void;
  onFetch: () => void;
  returnFocus: () => HTMLElement | null;
}) {
  const { platform } = useAppCapabilities();
  const [replacing, setReplacing] = React.useState(false);
  const [draft, setDraft] = React.useState("");
  const keyHeadingId = React.useId();
  const keyNoticeId = React.useId();
  const listHeadingId = React.useId();
  const fetchHintId = React.useId();
  const stored = provider.key.source === "stored";
  const showForm = !stored || replacing;
  const fetchBlocked = provider.fetchRequiresKey && !provider.key.connected;

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    const key = draft.trim();
    if (!key || savingKey) return;
    if (await onSaveKey(key)) {
      setDraft("");
      setReplacing(false);
    }
  };

  const fetchedLine = provider.fetchedAt
    ? `Last fetched ${formatRelativeTime(provider.fetchedAt)} · ${provider.fetchedCount} ${provider.fetchedCount === 1 ? "model" : "models"}`
    : "Using the built-in list. Fetch latest to see newer models.";

  return (
    <Dialog
      open
      onOpenChange={onOpenChange}
      returnFocus={returnFocus}
      title={
        <span className="flex min-w-0 items-center gap-2.5">
          <span className="flex size-8 shrink-0 items-center justify-center rounded-control bg-well text-secondary">
            <ImageProviderLogo providerId={provider.id} className="size-4.5" />
          </span>
          <span className="truncate">{provider.name}</span>
        </span>
      }
      description={`Image keys are encrypted on this ${localComputerNoun(platform)} and used only for image generation, never for chat.`}
      confirmHidden
    >
      <div className="grid gap-5">
        <section aria-labelledby={keyHeadingId} className="grid gap-2">
          <Text id={keyHeadingId} as="h3" variant="small-strong">
            API key
          </Text>
          {showForm ? (
            <>
              {provider.key.source === "env" ? (
                <Text as="p" variant="small" color="secondary">
                  Using a key from your environment. A key you save here is used instead.
                </Text>
              ) : null}
              <form className="flex flex-wrap gap-2" onSubmit={(event) => void submit(event)}>
                <Input
                  className="min-w-0 flex-1 basis-48"
                  type="password"
                  value={draft}
                  onChange={(event) => setDraft(event.target.value)}
                  autoComplete="off"
                  spellCheck={false}
                  maxLength={IMAGE_GENERATION_LIMITS.maxKeyLength}
                  placeholder={`Paste a ${provider.name} API key`}
                  aria-label={`${provider.name} image API key`}
                  aria-invalid={keyNotice?.tone === "error" ? true : undefined}
                  aria-describedby={keyNotice ? keyNoticeId : undefined}
                  disabled={savingKey}
                />
                <Button type="submit" size="medium" disabled={savingKey || !draft.trim()}>
                  {savingKey ? (
                    <Loader2
                      aria-hidden="true"
                      className="animate-spin motion-reduce:animate-none"
                    />
                  ) : null}
                  Save key
                </Button>
                {replacing ? (
                  <Button
                    size="medium"
                    variant="transparent"
                    disabled={savingKey}
                    onClick={() => {
                      setDraft("");
                      setReplacing(false);
                    }}
                  >
                    Cancel
                  </Button>
                ) : null}
              </form>
            </>
          ) : (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <Badge color="green" icon={<Check />}>
                Key saved
              </Badge>
              <div className="flex items-center gap-1">
                <Button
                  size="small"
                  variant="muted"
                  disabled={savingKey}
                  onClick={() => setReplacing(true)}
                  aria-label={`Replace ${provider.name} key`}
                >
                  <KeyRound aria-hidden="true" />
                  Replace
                </Button>
                <Button
                  size="small"
                  variant="transparent"
                  disabled={savingKey}
                  onClick={onRequestRemove}
                  aria-label={`Remove ${provider.name} key`}
                >
                  Remove
                </Button>
              </div>
            </div>
          )}
          <NoticeLine id={keyNoticeId} notice={keyNotice} />
        </section>

        <section aria-labelledby={listHeadingId} className="grid gap-2">
          <Text id={listHeadingId} as="h3" variant="small-strong">
            Model list
          </Text>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Text as="p" variant="small" color="tertiary" className="min-w-0">
              {fetchedLine}
            </Text>
            <Button
              size="small"
              variant="filled"
              disabled={fetching || fetchBlocked}
              onClick={onFetch}
              aria-describedby={fetchBlocked ? fetchHintId : undefined}
              aria-label={`Fetch latest ${provider.name} models`}
            >
              {fetching ? (
                <Loader2 aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
              ) : (
                <RefreshCw aria-hidden="true" />
              )}
              {fetching ? "Fetching…" : "Fetch latest models"}
            </Button>
          </div>
          {fetchBlocked ? (
            <Text id={fetchHintId} as="p" variant="small" color="secondary">
              Add a {provider.name} key to fetch its model list. {provider.name} requires one for
              its catalog.
            </Text>
          ) : null}
          <NoticeLine notice={fetchNotice} />
        </section>
      </div>
    </Dialog>
  );
}

function isAvailable(state: ImageGenerationState, model: ImageGenerationModelView): boolean {
  return (
    model.enabled &&
    state.providers.some((provider) => provider.id === model.provider && provider.key.connected)
  );
}

function ModelOptionLabel({ model }: { model: ImageGenerationModelView }) {
  return (
    <span className="flex min-w-0 items-center gap-2">
      <ImageModelLogo
        maker={model.maker}
        providerId={model.provider}
        modelId={model.id}
        label={model.name}
        className="size-3.5 text-secondary"
      />
      <span className="truncate">{model.name}</span>
      <span className="shrink-0 text-tertiary">
        {IMAGE_GENERATION_PROVIDER_NAMES[model.provider]}
      </span>
    </span>
  );
}

function DefaultModelGroup({
  state,
  busy,
  onChange,
}: {
  state: ImageGenerationState;
  busy: boolean;
  onChange: (model: ImageModelRef | null) => void;
}) {
  const options = state.models.filter((model) => isAvailable(state, model));
  const current = state.defaultModel;
  const currentModel = current
    ? state.models.find((model) => model.provider === current.provider && model.id === current.id)
    : undefined;
  const currentAvailable = currentModel ? isAvailable(state, currentModel) : false;
  return (
    <FieldSet title="Default model">
      <Field
        label="Default image model"
        description={
          current && !currentAvailable
            ? "This model is off or its provider has no key, so Aiden picks automatically for now."
            : "Chats use it unless you ask for another model, and new Generate Image steps in Create Images start with it. Automatic picks the first available one."
        }
      >
        <Select
          value={current ? modelKey(current) : AUTOMATIC}
          disabled={busy}
          onValueChange={(value) => onChange(value === AUTOMATIC ? null : parseModelKey(value))}
        >
          <SelectTrigger size="small" className="w-full" aria-label="Default image model">
            <SelectValue>
              {currentModel ? (
                <ModelOptionLabel model={currentModel} />
              ) : current ? (
                `${current.id} (unavailable)`
              ) : (
                "Automatic"
              )}
            </SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={AUTOMATIC}>Automatic</SelectItem>
            {current && !currentAvailable ? (
              <SelectItem value={modelKey(current)} disabled>
                {currentModel?.name ?? current.id} (unavailable)
              </SelectItem>
            ) : null}
            {options.map((model) => (
              <SelectItem key={modelKey(model)} value={modelKey(model)}>
                <ModelOptionLabel model={model} />
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
    </FieldSet>
  );
}

type ProviderFilter = ImageGenerationProviderId | "all";

function matchesQuery(model: ImageGenerationModelView, terms: readonly string[]): boolean {
  if (terms.length === 0) return true;
  const haystack =
    `${model.name} ${model.id} ${model.maker ?? ""} ${IMAGE_GENERATION_PROVIDER_NAMES[model.provider]}`.toLocaleLowerCase();
  return terms.every((term) => haystack.includes(term));
}

type BulkAction = "on" | "off" | "keyed";

const BULK_ACTIONS: readonly { action: BulkAction; label: string }[] = [
  { action: "on", label: "Turn on all listed" },
  { action: "off", label: "Turn off all listed" },
  { action: "keyed", label: "Only providers with a key" },
];

/** The enable choices a bulk action would change among `models`; unchanged models are left out. */
function bulkChanges(
  action: BulkAction,
  models: readonly ImageGenerationModelView[],
  connected: ReadonlySet<ImageGenerationProviderId>,
): ImageGenerationSetModelEnabledRequest[] {
  return models.flatMap((model) => {
    const enabled =
      action === "on" ? true : action === "off" ? false : connected.has(model.provider);
    return model.enabled === enabled ? [] : [{ provider: model.provider, id: model.id, enabled }];
  });
}

function bulkResult(changes: readonly ImageGenerationSetModelEnabledRequest[]): string {
  const on = changes.filter((change) => change.enabled).length;
  const off = changes.length - on;
  const models = (count: number) => `${count} ${count === 1 ? "model" : "models"}`;
  if (on && off) return `Turned on ${models(on)} and turned off ${models(off)}.`;
  return on ? `Turned on ${models(on)}.` : `Turned off ${models(off)}.`;
}

function ModelsGroup({
  state,
  pending,
  onToggle,
  onSetMany,
  onRemove,
  addModelButton,
}: {
  state: ImageGenerationState;
  pending: ReadonlySet<string>;
  onToggle: (model: ImageGenerationModelView, enabled: boolean) => void;
  onSetMany: (
    changes: ImageGenerationSetModelEnabledRequest[],
  ) => Promise<ImageGenerationActionResult | null>;
  onRemove: (model: ImageGenerationModelView) => void;
  addModelButton: React.ReactNode;
}) {
  const [bulkMessage, setBulkMessage] = React.useState<string | null>(null);
  const [query, setQuery] = React.useState("");
  const [filter, setFilter] = React.useState<ProviderFilter>("all");
  const [showOff, setShowOff] = React.useState(false);
  const [limit, setLimit] = React.useState(MODEL_ROW_PAGE);
  const terms = React.useMemo(
    () => query.toLocaleLowerCase().split(/\s+/u).filter(Boolean),
    [query],
  );

  React.useEffect(() => {
    setLimit(MODEL_ROW_PAGE);
    setBulkMessage(null);
  }, [terms, filter, showOff]);

  const inFilter = state.models.filter((model) => filter === "all" || model.provider === filter);
  // Fetched models start off; keep them out of the way until searched for.
  const hiddenOff = (model: ImageGenerationModelView) =>
    model.origin === "fetched" && !model.enabled;
  const revealOff = showOff || terms.length > 0;
  const matching = inFilter.filter(
    (model) => (revealOff || !hiddenOff(model)) && matchesQuery(model, terms),
  );
  const hiddenCount = revealOff ? 0 : inFilter.filter(hiddenOff).length;
  const rows = matching.slice(0, limit);
  const connected = new Set(
    state.providers.filter((provider) => provider.key.connected).map((provider) => provider.id),
  );
  const bulkBusy = pending.has("bulk");

  // Bulk actions cover every listed row, including ones past the current page.
  const runBulk = async (action: BulkAction) => {
    const changes = bulkChanges(action, matching, connected);
    if (changes.length === 0) return;
    setBulkMessage(null);
    const result = await onSetMany(changes);
    if (!result) return;
    if (result.ok) setBulkMessage(bulkResult(changes));
    else toast.error(result.message);
  };

  return (
    <FieldSet title="Models" action={addModelButton}>
      <div className="flex flex-col gap-3 p-4">
        <div
          onKeyDownCapture={(event) => {
            if (!isEscapeKey(event) || !query) return;
            event.preventDefault();
            setQuery("");
          }}
        >
          <ListSearchField
            noun="image models"
            value={query}
            onChange={setQuery}
            placeholder="Search image models"
            fullWidth
            clearable
          />
        </div>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div
            className="flex flex-wrap gap-1.5"
            role="group"
            aria-label="Filter models by provider"
          >
            {(["all", ...IMAGE_GENERATION_PROVIDER_IDS] as const).map((option) => (
              <Button
                key={option}
                size="small"
                variant={filter === option ? "muted" : "transparent"}
                aria-pressed={filter === option}
                className={filter === option ? "bg-list-selection text-primary" : "text-secondary"}
                onClick={() => setFilter(option)}
              >
                {option === "all" ? "All" : IMAGE_GENERATION_PROVIDER_NAMES[option]}
              </Button>
            ))}
          </div>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                variant="filled"
                size="small"
                disabled={bulkBusy || matching.length === 0}
                aria-label="Bulk actions for listed models"
              >
                {bulkBusy ? (
                  <Loader2 aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
                ) : null}
                Bulk
                <ChevronDown aria-hidden="true" className="size-3.5" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-64">
              {BULK_ACTIONS.map(({ action, label }) => {
                const count = bulkChanges(action, matching, connected).length;
                return (
                  <DropdownMenuItem
                    key={action}
                    disabled={count === 0}
                    onSelect={() => void runBulk(action)}
                  >
                    <span className="min-w-0 flex-1 truncate">{label}</span>
                    <span className="shrink-0 tabular-nums opacity-70">{count}</span>
                  </DropdownMenuItem>
                );
              })}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
        {bulkMessage ? (
          <Text as="p" variant="small" color="secondary" role="status">
            {bulkMessage}
          </Text>
        ) : null}
      </div>

      <div role="list" aria-label="Image models">
        {rows.map((model) => (
          <div role="listitem" key={modelKey(model)}>
            <ModelRow
              model={model}
              busy={
                pending.has(`model:${modelKey(model)}`) || pending.has(`remove:${modelKey(model)}`)
              }
              onToggle={onToggle}
              onRemove={onRemove}
            />
          </div>
        ))}
      </div>

      {rows.length === 0 ? (
        <Text as="p" variant="small" color="secondary" className="px-4 pb-4" role="status">
          {terms.length > 0
            ? `No image models match “${query.trim()}”.`
            : "No image models here yet."}
        </Text>
      ) : null}

      {matching.length > rows.length || hiddenCount > 0 ? (
        <div className="flex flex-wrap items-center justify-between gap-2 px-4 pb-4">
          <Text variant="small" color="secondary">
            {matching.length > rows.length
              ? `Showing ${rows.length} of ${matching.length}.`
              : `${hiddenCount} more from Fetch latest ${hiddenCount === 1 ? "is" : "are"} off. Search to find them.`}
          </Text>
          {matching.length > rows.length ? (
            <Button
              size="small"
              variant="muted"
              onClick={() => setLimit((value) => value + MODEL_ROW_PAGE)}
            >
              Show more
            </Button>
          ) : (
            <Button size="small" variant="muted" onClick={() => setShowOff(true)}>
              Show all
            </Button>
          )}
        </div>
      ) : null}
    </FieldSet>
  );
}

/** One model's row. Memoized: typing a search or another row's pending state leaves it alone. */
const ModelRow = React.memo(function ModelRow({
  model,
  busy,
  onToggle,
  onRemove,
}: {
  model: ImageGenerationModelView;
  /** This row's own switch or removal is in flight. */
  busy: boolean;
  onToggle: (model: ImageGenerationModelView, enabled: boolean) => void;
  onRemove: (model: ImageGenerationModelView) => void;
}) {
  const origin =
    model.origin === "fetched"
      ? "From Fetch latest"
      : model.origin === "custom"
        ? "Added by you"
        : null;
  return (
    <Field
      label={
        <span className="flex min-w-0 items-center gap-2">
          <span className="flex size-7 shrink-0 items-center justify-center rounded-control bg-control text-secondary">
            <ImageModelLogo
              maker={model.maker}
              providerId={model.provider}
              modelId={model.id}
              label={model.name}
              className="size-4"
            />
          </span>
          <span className="truncate">{model.name}</span>
        </span>
      }
      description={
        <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
          <span className="min-w-0 break-all font-mono">{model.id}</span>
          <span>· {IMAGE_GENERATION_PROVIDER_NAMES[model.provider]}</span>
          {origin ? <span>· {origin}</span> : null}
          {model.acceptsReferenceImages ? <Badge>Reference images</Badge> : null}
        </span>
      }
    >
      <div className="flex items-center justify-end gap-1">
        {model.origin === "custom" ? (
          <Button
            size="small"
            variant="transparent"
            iconOnly
            disabled={busy}
            aria-label={`Remove ${model.name}`}
            onClick={() => onRemove(model)}
          >
            <Trash2 aria-hidden="true" />
          </Button>
        ) : null}
        <Switch
          checked={model.enabled}
          disabled={busy}
          aria-label={`Use ${model.name}`}
          onCheckedChange={(checked) => onToggle(model, checked)}
        />
      </div>
    </Field>
  );
});

const ID_PLACEHOLDERS: Record<ImageGenerationProviderId, string> = {
  openrouter: "vendor/model",
  replicate: "owner/model",
  fal: "fal-ai/endpoint",
};

function AddModelDialog({
  busy,
  onAdd,
  onClose,
  returnFocus,
}: {
  busy: boolean;
  onAdd: (
    request: ImageGenerationAddCustomModelRequest,
  ) => Promise<ImageGenerationActionResult | null>;
  onClose: () => void;
  returnFocus: () => HTMLElement | null;
}) {
  const [provider, setProvider] = React.useState<ImageGenerationProviderId>("openrouter");
  const [id, setId] = React.useState("");
  const [name, setName] = React.useState("");
  const [references, setReferences] = React.useState(false);
  const [referenceField, setReferenceField] = React.useState(NO_REFERENCE_FIELD);
  const [editEndpoint, setEditEndpoint] = React.useState("");
  const [error, setError] = React.useState<string | null>(null);
  const idInputRef = React.useRef<HTMLInputElement | null>(null);

  const changeProvider = (next: ImageGenerationProviderId) => {
    setProvider(next);
    setReferences(false);
    setReferenceField(NO_REFERENCE_FIELD);
    setEditEndpoint("");
    setError(null);
  };

  // The fields are disabled while adding, which drops focus; a failed add brings it back.
  React.useEffect(() => {
    if (error && !busy) idInputRef.current?.focus();
  }, [error, busy]);

  const submit = async () => {
    if (busy || !id.trim()) return;
    setError(null);
    const request: ImageGenerationAddCustomModelRequest = { provider, id: id.trim() };
    if (name.trim()) request.name = name.trim();
    if (provider === "openrouter" && references) request.acceptsReferenceImages = true;
    if (provider === "fal" && editEndpoint.trim()) request.editEndpoint = editEndpoint.trim();
    const fieldApplies = provider === "replicate" || (provider === "fal" && editEndpoint.trim());
    if (fieldApplies && referenceField !== NO_REFERENCE_FIELD)
      request.referenceField = referenceField;
    const result = await onAdd(request);
    if (!result) return;
    if (!result.ok) {
      setError(result.message);
      return;
    }
    toast.success(`Added ${request.name ?? request.id}.`);
    onClose();
  };

  const errorId = React.useId();
  const referenceOptions: readonly string[] =
    provider === "replicate" ? Object.keys(REPLICATE_REFERENCE_FIELDS) : FAL_REFERENCE_FIELDS;

  const dirty =
    provider !== "openrouter" ||
    id !== "" ||
    name !== "" ||
    references ||
    referenceField !== NO_REFERENCE_FIELD ||
    editEndpoint !== "";

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      dirty={dirty}
      title="Add model by ID"
      description="Add a model not in the lists yet. Aiden checks the ID format here; the provider validates the rest."
      confirmLabel="Add model"
      confirmDisabled={!id.trim()}
      confirmDisabledReason={!id.trim() ? "Enter a model ID to add this model." : undefined}
      busy={busy}
      submitOnEnter
      returnFocus={returnFocus}
      onConfirm={submit}
    >
      <div className="flex flex-col gap-3 pb-0.5">
        <label className="flex min-w-0 flex-col gap-1.5">
          <Text variant="small" color="secondary">
            Provider
          </Text>
          <Select
            value={provider}
            disabled={busy}
            onValueChange={(value) => changeProvider(value as ImageGenerationProviderId)}
          >
            <SelectTrigger aria-label="Provider for the new model">
              <SelectValue>{IMAGE_GENERATION_PROVIDER_NAMES[provider]}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {IMAGE_GENERATION_PROVIDER_IDS.map((option) => (
                <SelectItem key={option} value={option}>
                  {IMAGE_GENERATION_PROVIDER_NAMES[option]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </label>
        <label className="flex min-w-0 flex-col gap-1.5">
          <Text variant="small" color="secondary">
            Model ID
          </Text>
          <Input
            ref={idInputRef}
            value={id}
            onChange={(event) => {
              setId(event.target.value);
              setError(null);
            }}
            placeholder={ID_PLACEHOLDERS[provider]}
            maxLength={IMAGE_GENERATION_LIMITS.maxModelIdLength}
            autoComplete="off"
            spellCheck={false}
            aria-invalid={error ? true : undefined}
            aria-describedby={error ? errorId : undefined}
            disabled={busy}
          />
        </label>
        <label className="flex min-w-0 flex-col gap-1.5">
          <Text variant="small" color="secondary">
            Name (optional)
          </Text>
          <Input
            value={name}
            onChange={(event) => setName(event.target.value)}
            maxLength={IMAGE_GENERATION_LIMITS.maxModelNameLength}
            autoComplete="off"
            disabled={busy}
          />
        </label>
        {provider === "fal" ? (
          <label className="flex min-w-0 flex-col gap-1.5">
            <Text variant="small" color="secondary">
              Edit endpoint (optional)
            </Text>
            <Input
              value={editEndpoint}
              onChange={(event) => setEditEndpoint(event.target.value)}
              placeholder="fal-ai/endpoint/edit"
              maxLength={IMAGE_GENERATION_LIMITS.maxModelIdLength}
              autoComplete="off"
              spellCheck={false}
              disabled={busy}
            />
          </label>
        ) : null}
        {provider === "replicate" || (provider === "fal" && editEndpoint.trim()) ? (
          <label className="flex min-w-0 flex-col gap-1.5">
            <Text variant="small" color="secondary">
              Reference image input (optional)
            </Text>
            <Select value={referenceField} disabled={busy} onValueChange={setReferenceField}>
              <SelectTrigger aria-label="Reference image input">
                <SelectValue>
                  {referenceField === NO_REFERENCE_FIELD
                    ? provider === "fal"
                      ? "Default (image_urls)"
                      : "None"
                    : referenceField}
                </SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NO_REFERENCE_FIELD}>
                  {provider === "fal" ? "Default (image_urls)" : "None"}
                </SelectItem>
                {referenceOptions.map((field) => (
                  <SelectItem key={field} value={field}>
                    {field}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </label>
        ) : null}
        {provider === "openrouter" ? (
          <div className="flex min-w-0 items-center justify-between gap-3">
            <Text variant="small" color="secondary">
              Takes reference images
            </Text>
            <Switch
              checked={references}
              disabled={busy}
              aria-label="Takes reference images"
              onCheckedChange={setReferences}
            />
          </div>
        ) : null}
        {error ? (
          <Text as="p" id={errorId} variant="small" color="status-red" role="alert">
            {error}
          </Text>
        ) : null}
      </div>
    </Dialog>
  );
}
