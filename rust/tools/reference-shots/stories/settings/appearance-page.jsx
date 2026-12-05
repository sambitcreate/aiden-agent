// Reference story: Settings → Appearance (rust/features/settings/tests/golden `appearance-page`),
// the page alone at the default appearance (mode System) on a computer whose own look matches
// the variant. Captured by rust/tools/ts-fixtures/settings/capture-appearance.mjs.
import * as React from "react";
import { AppearanceSettings } from "../../../../../renderer/components/settings/appearance-settings";
import { SettingsPage } from "../../../../../renderer/components/settings/settings-page";
import { createDefaultAppearanceConfig } from "../../../../../renderer/shared/appearance";

// The shared stub answers channels from the fixture; the page's hydration also reads the native
// theme and the stored appearance, which only exist as code here.
const api = window.aidenAPI;
const dark = api.nativeTheme.shouldUseDarkColors;
api.nativeTheme.getInfo = () => Promise.resolve({ themeSource: "system", shouldUseDarkColors: dark });
api.nativeTheme.onChanged = () => () => undefined;
// The renderer subscribes through `ipc.onNotification`; the shared stub only has the top-level one.
api.ipc.onNotification ??= () => () => undefined;
const invoke = api.ipc.invoke;
api.ipc.invoke = (channel, ...args) =>
  channel === "settings:getAppearanceState"
    ? Promise.resolve({ appearance: createDefaultAppearanceConfig(), pending: false })
    : invoke(channel, ...args);

// The page sits where `settings-view.tsx` puts it: in `.settings-responsive px-5 py-6`, inside
// `SettingsPage` (`.settings-page`, whose card fill and elevation the groups take), with no
// shared heading (Appearance draws its own). Layout values the renderer's sources never spell
// are inline styles: Tailwind does not scan this file, so an arbitrary class here such as
// `w-[760px]` would never be generated.
export default function Story() {
  return (
    <div data-reference-story className="settings-responsive bg-background" style={{ width: 760, padding: "24px 20px" }}>
      <SettingsPage heading={false} title="Appearance" description="">
        <AppearanceSettings />
      </SettingsPage>
    </div>
  );
}
