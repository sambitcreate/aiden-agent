import * as React from "react";
import { browserApi } from "../../lib/ipc";
import type { BrowserLinkOpening } from "../../shared/browser";
import { prefersReducedMotion } from "../../lib/appearance-runtime";
import { glideIntoView } from "../../lib/scroll-into-view";
import { isMacPlatform } from "../../lib/ghostty-terminal/host-platform";
import {
  useSettingsSaveQueue,
  type SettingsSaveQueueController,
} from "../../lib/use-settings-save";
import {
  Field,
  FieldSet,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "../ui";
import { SettingsAnchorContext } from "./settings-page";
import { SettingsSaveBanner } from "./settings-save-banner";

const LABELS: Record<BrowserLinkOpening, string> = {
  ask: "Ask each time",
  browser: "Aiden browser",
  external: "System browser",
};
const MOD = isMacPlatform() ? "⌘" : "Ctrl";

export function LinksSettings({
  embedded = false,
  saveQueue,
}: {
  embedded?: boolean;
  saveQueue?: SettingsSaveQueueController;
}) {
  const [value, setValue] = React.useState<BrowserLinkOpening | null>(null);
  const confirmedRef = React.useRef<BrowserLinkOpening | null>(null);
  const revision = React.useRef(0);
  const ownSaveQueue = useSettingsSaveQueue();
  const queue = saveQueue ?? ownSaveQueue;
  const anchor = React.useContext(SettingsAnchorContext);
  const scrollRequest = anchor?.section === "links" ? anchor.request : null;
  const row = React.useRef<HTMLDivElement>(null);

  React.useEffect(() => {
    if (scrollRequest === null || !row.current) return;
    return glideIntoView(row.current, { animate: !prefersReducedMotion() });
  }, [scrollRequest]);

  React.useEffect(() => {
    let live = true;
    const reading = revision.current;
    void browserApi
      .linkPreference()
      .then((next) => {
        if (!live || reading !== revision.current) return;
        confirmedRef.current = next;
        setValue(next);
      })
      .catch(() => {
        if (!live || reading !== revision.current) return;
        confirmedRef.current = "ask";
        setValue("ask");
      });
    const off = browserApi.onEvent((event) => {
      const next =
        event.type === "state"
          ? event.state.defaults?.linkOpening
          : event.type === "link-preference"
            ? event.linkOpening
            : undefined;
      if (next !== undefined) {
        revision.current += 1;
        confirmedRef.current = next;
        setValue(next);
      }
    });
    return () => {
      live = false;
      off();
    };
  }, []);

  const label = embedded ? "Open chat links in" : "Open links in";
  const change = (next: BrowserLinkOpening) => {
    void queue.enqueue({
      key: "linkPreference",
      failure: `Could not save ${label}.`,
      optimistic: () => {
        revision.current += 1;
        setValue(next);
      },
      write: async () => {
        await browserApi.setLinkPreference(next);
        confirmedRef.current = next;
        setValue(next);
      },
      onRollback: () => {
        setValue(confirmedRef.current);
      },
    });
  };

  const field = (
    <Field
      label={label}
      description={`Local dev servers always open in Aiden. ${MOD}-click a link to open it in the other browser.`}
    >
      <div ref={row} aria-busy={queue.saving || undefined}>
        <Select
          value={value ?? undefined}
          onValueChange={(next) => change(next as BrowserLinkOpening)}
          disabled={value === null}
        >
          <SelectTrigger size="small" aria-label={label}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {(Object.keys(LABELS) as BrowserLinkOpening[]).map((key) => (
              <SelectItem key={key} value={key}>
                {LABELS[key]}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
    </Field>
  );
  return embedded ? (
    field
  ) : (
    <>
      <SettingsSaveBanner save={queue} />
      <FieldSet>{field}</FieldSet>
    </>
  );
}
