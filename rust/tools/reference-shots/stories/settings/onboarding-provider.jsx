// Reference story: Onboarding (onboarding-provider) (rust/features/onboarding/tests/golden `onboarding-provider`),
// answered from rust/parity/fixtures/settings/stories/onboarding-provider.json.
import * as React from "react";
import { OnboardingFlow } from "../../../../../renderer/components/onboarding-flow";

export default function Story() {
  return (
    <div data-reference-story className="h-screen w-full overflow-hidden bg-background" style={{ width: "100vw", height: "100vh" }}>
      <OnboardingFlow />
    </div>
  );
}
