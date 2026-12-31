import * as React from "react";
import { Plus, RotateCw, Trash2 } from "lucide-react";
import type {
  BrowserCommand,
  BrowserCommandResult,
  BrowserDefaults,
  BrowserImportSource,
  BrowserLinkOpening,
  BrowserState,
} from "../shared/browser";
import { BROWSER_DEVICE_PRESETS, validBrowserViewport } from "../lib/browser-ui-state";
import { browserApi } from "../lib/ipc";
import {
  AlertDialog,
  Button,
  Callout,
  Dialog,
  Field,
  FieldSet,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  SettingsDisclosure,
  Switch,
  Text,
  toast,
} from "./ui";
import { LiveGuard } from "./live-guard";
import { settingsPathLabel } from "../lib/settings-section";

import { useAppCapabilities } from "../lib/app-capabilities";

const APPEARANCE_LABELS: Record<BrowserDefaults["appearance"], string> = {
  system: "System",
  light: "Light",
  dark: "Dark",
};

const LINK_OPENING_LABELS: Record<BrowserLinkOpening, string> = {
  ask: "Ask each time",
  browser: "Aiden browser",
  external: "System browser",
};

export function BrowserSettings({
  state,
  open,
  onOpenChange,
  run,
  error = null,
}: {
  state: BrowserState;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  run: (command: BrowserCommand) => Promise<BrowserCommandResult | null>;
  /** The latest browser action error, shown here because the modal hides the panel's error strip. */
  error?: string | null;
}) {
  const { platform } = useAppCapabilities();
  const dimensionsErrorId = React.useId();
  const [profileId, setProfileId] = React.useState(state.defaults.profileId);
  const [name, setName] = React.useState("");
  const [newName, setNewName] = React.useState("");
  const [sources, setSources] = React.useState<BrowserImportSource[] | null>(null);
  const [sourceId, setSourceId] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [deleteOpen, setDeleteOpen] = React.useState(false);
  const [importMessage, setImportMessage] = React.useState("");
  const [defaultWidth, setDefaultWidth] = React.useState(String(state.defaults.viewport.width));
  const [defaultHeight, setDefaultHeight] = React.useState(String(state.defaults.viewport.height));
  const profile =
    state.profiles.find((candidate) => candidate.id === profileId) ?? state.profiles[0];
  React.useEffect(() => {
    setName(profile?.name ?? "");
  }, [profile?.id, profile?.name]);
  React.useEffect(() => {
    setDefaultWidth(String(state.defaults.viewport.width));
    setDefaultHeight(String(state.defaults.viewport.height));
  }, [state.defaults.viewport.width, state.defaults.viewport.height]);
  const updateDefaults = (defaults: Partial<BrowserDefaults>) =>
    void run({ action: "defaults", defaults });
  const defaultSizeValid = validBrowserViewport(Number(defaultWidth), Number(defaultHeight));
  const saveDefaultSize = () => {
    if (defaultSizeValid)
      updateDefaults({
        viewport: {
          mode: "responsive",
          width: Number(defaultWidth),
          height: Number(defaultHeight),
        },
      });
  };
  const operate = async (command: BrowserCommand) => {
    setBusy(true);
    try {
      return await run(command);
    } finally {
      setBusy(false);
    }
  };
  const secondarySummary = [
    APPEARANCE_LABELS[state.defaults.appearance],
    `${Math.round(state.defaults.zoom * 100)}%`,
    `${state.defaults.recordingFps} fps`,
    LINK_OPENING_LABELS[state.defaults.linkOpening],
  ].join(" · ");

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      size="large"
      title="Browser settings"
      description="Browser preferences apply to new tabs opened by you or Aiden."
      confirmHidden
      cancelLabel="Done"
    >
      <div className="browser-settings">
        {error ? (
          <Callout color="red" role="alert" className="text-small">
            {error}
          </Callout>
        ) : null}
        <FieldSet title="New tabs" className="mb-0">
          <Field label="Profile">
            <Select
              value={state.defaults.profileId}
              onValueChange={(value) => updateDefaults({ profileId: value })}
            >
              <SelectTrigger aria-label="Profile" className="w-48">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {state.profiles
                  .filter((item) => item.kind !== "incognito")
                  .map((item) => (
                    <SelectItem key={item.id} value={item.id}>
                      {item.name}
                    </SelectItem>
                  ))}
              </SelectContent>
            </Select>
          </Field>
          <Field label="Viewport">
            <Select
              value={
                state.defaults.viewport.mode === "fill"
                  ? "fill"
                  : (state.defaults.viewport.deviceName ?? "responsive")
              }
              onValueChange={(value) => {
                const preset = BROWSER_DEVICE_PRESETS.find(([label]) => label === value);
                updateDefaults({
                  viewport: preset
                    ? {
                        mode: "responsive",
                        deviceName: preset[0],
                        width: preset[1],
                        height: preset[2],
                      }
                    : { mode: value === "fill" ? "fill" : "responsive", width: 1280, height: 720 },
                });
              }}
            >
              <SelectTrigger aria-label="Viewport" className="w-48">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="fill">Fit panel</SelectItem>
                <SelectItem value="responsive">Responsive</SelectItem>
                {BROWSER_DEVICE_PRESETS.map(([label]) => (
                  <SelectItem key={label} value={label}>
                    {label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          {state.defaults.viewport.mode === "responsive" ? (
            <Field label="Dimensions">
              <form
                onSubmit={(event) => {
                  event.preventDefault();
                  saveDefaultSize();
                }}
              >
                <div className="browser-default-dimensions">
                  <Input
                    type="number"
                    min={240}
                    max={3840}
                    aria-label="Default viewport width"
                    aria-invalid={!defaultSizeValid}
                    aria-describedby={!defaultSizeValid ? dimensionsErrorId : undefined}
                    value={defaultWidth}
                    onChange={(event) => setDefaultWidth(event.target.value)}
                    onBlur={saveDefaultSize}
                  />
                  <span aria-hidden="true" className="text-secondary">
                    ×
                  </span>
                  <Input
                    type="number"
                    min={240}
                    max={3840}
                    aria-label="Default viewport height"
                    aria-invalid={!defaultSizeValid}
                    aria-describedby={!defaultSizeValid ? dimensionsErrorId : undefined}
                    value={defaultHeight}
                    onChange={(event) => setDefaultHeight(event.target.value)}
                    onBlur={saveDefaultSize}
                  />
                  <Button
                    size="small"
                    variant="transparent"
                    iconOnly
                    aria-label="Rotate default viewport"
                    onClick={() =>
                      updateDefaults({
                        viewport: {
                          ...state.defaults.viewport,
                          width: state.defaults.viewport.height,
                          height: state.defaults.viewport.width,
                        },
                      })
                    }
                  >
                    <RotateCw />
                  </Button>
                </div>
                {!defaultSizeValid ? (
                  <Text
                    id={dimensionsErrorId}
                    as="p"
                    variant="small"
                    color="status-red"
                    role="alert"
                    className="mt-1.5"
                  >
                    Enter width and height between 240 and 3840 px.
                  </Text>
                ) : null}
              </form>
            </Field>
          ) : null}
          <SettingsDisclosure variant="inset" title="Display & links" summary={secondarySummary}>
            <Field label="Appearance">
              <Select
                value={state.defaults.appearance}
                onValueChange={(value) =>
                  updateDefaults({ appearance: value as BrowserDefaults["appearance"] })
                }
              >
                <SelectTrigger aria-label="Appearance" className="w-48">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="system">System</SelectItem>
                  <SelectItem value="light">Light</SelectItem>
                  <SelectItem value="dark">Dark</SelectItem>
                </SelectContent>
              </Select>
            </Field>
            <Field label="Zoom">
              <Select
                value={String(state.defaults.zoom)}
                onValueChange={(value) => updateDefaults({ zoom: Number(value) })}
              >
                <SelectTrigger aria-label="Zoom" className="w-48">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {[
                    0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3, 4, 5,
                  ].map((zoom) => (
                    <SelectItem key={zoom} value={String(zoom)}>
                      {Math.round(zoom * 100)}%
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
            <Field label="Recording frame rate">
              <Select
                value={String(state.defaults.recordingFps)}
                onValueChange={(value) => updateDefaults({ recordingFps: Number(value) })}
              >
                <SelectTrigger aria-label="Recording frame rate" className="w-48">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {[30, 60].map((fps) => (
                    <SelectItem key={fps} value={String(fps)}>
                      {fps} fps
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
            <Field
              label="Open links in"
              description={`Applies globally and shares the ${settingsPathLabel("links")} setting.`}
            >
              <Select
                value={state.defaults.linkOpening}
                onValueChange={(value) =>
                  void browserApi
                    .setLinkPreference(value as BrowserLinkOpening)
                    .catch((error: unknown) =>
                      toast.error(
                        error instanceof Error ? error.message : "Couldn't save this setting.",
                      ),
                    )
                }
              >
                <SelectTrigger aria-label="Open links in" className="w-48">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="ask">Ask each time</SelectItem>
                  <SelectItem value="browser">Aiden browser</SelectItem>
                  <SelectItem value="external">System browser</SelectItem>
                </SelectContent>
              </Select>
            </Field>
          </SettingsDisclosure>
        </FieldSet>

        <FieldSet title="Aiden access" className="mb-0">
          {/* Browser access is the user's call: Live may not grant it, here or in the portaled options. */}
          <LiveGuard guard="you">
            <Field label="Allow Aiden to use browsers by default">
              <Switch
                checked={state.defaults.agentAccess === "allow"}
                onCheckedChange={(checked) =>
                  updateDefaults({ agentAccess: checked ? "allow" : "off" })
                }
              />
            </Field>
            <Field
              label="Access in this workspace"
              description={`Aiden browser access is ${state.agentAccessAllowed ? "allowed" : "off"} in this workspace.`}
              className="last:after:block"
            >
              <Select
                value={state.agentAccessOverride}
                onValueChange={(value) =>
                  void run({
                    action: "agent_access",
                    access: value as BrowserState["agentAccessOverride"],
                  })
                }
              >
                <SelectTrigger aria-label="Access in this workspace" className="w-48">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="inherit">Use global default</SelectItem>
                  <SelectItem value="allow">Allow</SelectItem>
                  <SelectItem value="off">Off</SelectItem>
                </SelectContent>
              </Select>
            </Field>
          </LiveGuard>
          <Field label="Show the browser when Aiden uses it">
            <Switch
              checked={state.defaults.autoShow}
              onCheckedChange={(checked) => updateDefaults({ autoShow: checked })}
            />
          </Field>
        </FieldSet>

        <FieldSet title="Profiles" className="mb-0">
          <Field
            label="Manage profile"
            description="Each profile keeps its own cookies and website data. Incognito data is discarded when its tabs close."
          >
            <Select
              value={profile?.id ?? ""}
              onValueChange={(value) => {
                setProfileId(value);
                setSources(null);
                setImportMessage("");
              }}
            >
              <SelectTrigger aria-label="Manage profile" className="w-48">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {state.profiles.map((item) => (
                  <SelectItem key={item.id} value={item.id}>
                    {item.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          {profile && !["default", "incognito"].includes(profile.id) ? (
            <Field label="Selected profile">
              <form
                className="browser-profile-edit"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (name.trim())
                    void operate({
                      action: "profile_rename",
                      profileId: profile.id,
                      name: name.trim(),
                    });
                }}
              >
                <Input
                  aria-label="Profile name"
                  value={name}
                  maxLength={48}
                  onChange={(event) => setName(event.target.value)}
                />
                <Button
                  size="small"
                  type="submit"
                  disabled={busy || !name.trim() || name.trim() === profile.name}
                >
                  Rename
                </Button>
                <Button
                  size="small"
                  iconOnly
                  aria-label={`Delete ${profile.name} profile`}
                  disabled={busy}
                  onClick={() => setDeleteOpen(true)}
                >
                  <Trash2 />
                </Button>
              </form>
            </Field>
          ) : null}
          <Field label="Add profile">
            <form
              className="browser-profile-edit"
              onSubmit={(event) => {
                event.preventDefault();
                if (newName.trim())
                  void operate({ action: "profile_create", name: newName.trim() }).then(
                    (result) => {
                      if (result) setNewName("");
                    },
                  );
              }}
            >
              <Input
                aria-label="New profile name"
                placeholder="New profile name"
                value={newName}
                maxLength={48}
                onChange={(event) => setNewName(event.target.value)}
              />
              <Button size="small" type="submit" disabled={busy || !newName.trim()}>
                <Plus />
                Add profile
              </Button>
            </form>
          </Field>
          {profile?.kind === "persistent" ? (
            <SettingsDisclosure
              variant="inset"
              title="Import browser cookies"
              summary={importMessage || `Copy cookies from another browser into ${profile.name}`}
            >
              <div className="browser-import px-4 py-3">
                <Button
                  size="small"
                  disabled={busy}
                  onClick={() =>
                    void operate({ action: "import_sources" }).then((result) => {
                      if (result) {
                        setSources(result.importSources ?? []);
                        setSourceId(result.importSources?.[0]?.id ?? "");
                      }
                    })
                  }
                >
                  Import browser cookies…
                </Button>
                {sources ? (
                  sources.length ? (
                    <>
                      <Field label="Import from" className="w-full px-0 py-2 after:hidden">
                        <Select value={sourceId} onValueChange={setSourceId}>
                          <SelectTrigger aria-label="Source browser profile" className="w-56">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            {sources.map((source) => (
                              <SelectItem key={source.id} value={source.id}>
                                {source.browser} — {source.profile}
                                {source.running ? " (quit browser first)" : ""}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      </Field>
                      <Text variant="small" color="secondary">
                        Copy cookies into {profile.name}. Your source browser stays unchanged.
                        {platform === "darwin" ? " macOS may ask for Keychain access." : ""}
                      </Text>
                      {sources.find((source) => source.id === sourceId)?.running ? (
                        <Text variant="small" color="secondary">
                          Quit the source browser, then click Import browser cookies again to
                          refresh its status.
                        </Text>
                      ) : null}
                      <Button
                        size="small"
                        disabled={
                          busy ||
                          !sourceId ||
                          sources.find((source) => source.id === sourceId)?.running
                        }
                        onClick={() =>
                          void operate({
                            action: "import_cookies",
                            sourceId,
                            profileId: profile.id,
                          }).then((result) => {
                            if (result?.importResult)
                              setImportMessage(
                                `Imported ${result.importResult.imported} cookies. ${result.importResult.skipped} skipped.${result.importResult.warnings.length ? ` ${result.importResult.warnings.join(" ")}` : ""}`,
                              );
                          })
                        }
                      >
                        {busy ? "Importing…" : `Import into ${profile.name}`}
                      </Button>
                    </>
                  ) : (
                    <Text variant="small" color="secondary">
                      No supported browser profiles found.
                    </Text>
                  )
                ) : null}
                {importMessage ? (
                  <p role="status" className="text-small text-secondary">
                    {importMessage}
                  </p>
                ) : null}
              </div>
            </SettingsDisclosure>
          ) : null}
        </FieldSet>
      </div>
      {profile ? (
        <AlertDialog
          open={deleteOpen}
          onOpenChange={setDeleteOpen}
          title={`Delete the ${profile.name} profile?`}
          description="Its cookies, sign-ins, cache and website data are erased, and any tabs using it close. This can’t be undone."
          confirmLabel={busy ? "Deleting…" : "Delete profile"}
          confirmVariant="destructive"
          busy={busy}
          keepOpenOnConfirm
          onConfirm={() =>
            void operate({ action: "profile_delete", profileId: profile.id }).then((result) => {
              setDeleteOpen(false);
              if (result) setProfileId("default");
            })
          }
        />
      ) : null}
    </Dialog>
  );
}
