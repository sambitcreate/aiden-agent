// Reference story: Settings -> Providers Advanced with Update model catalogs clicked (rust/features/providers/tests/parity `providers_settings.rs`).
import * as React from "react";
import { ProvidersSettings } from "../../../../../renderer/components/settings/providers-settings";
import { SettingsPage } from "../../../../../renderer/components/settings/settings-page";

export default function Story() {
  return (
    <div data-reference-story className="settings-responsive bg-background" style={{ width: 900, height: 720, padding: 32, overflow: "hidden" }}>
      <SettingsPage heading={false} title="Providers" description="">
        <ProvidersSettings />
      </SettingsPage>
    </div>
  );
}
