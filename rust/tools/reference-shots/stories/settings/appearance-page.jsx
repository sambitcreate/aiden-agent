// Reference story: Settings → Appearance (rust/features/settings/tests/golden `appearance-page`),
// the page alone at the default appearance (mode System) on a computer whose own look matches
// the variant.
import * as React from "react";
import { AppearanceSettings } from "../../../../../renderer/components/settings/appearance-settings";
// `settings-view.tsx`'s tree loads this sheet; the page alone does not.
import "../../../../../renderer/main/settings/settings.css";
import { SettingsPage } from "../../../../../renderer/components/settings/settings-page";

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
