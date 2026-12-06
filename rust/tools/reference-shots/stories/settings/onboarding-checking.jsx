// Reference story: Onboarding (onboarding-checking) (rust/features/onboarding/tests/golden `onboarding-checking`),
// answered from rust/parity/fixtures/settings/stories/onboarding-checking.json.
import * as React from "react";
import { OnboardingFlow } from "../../../../../renderer/components/onboarding-flow";

export default function Story() {
  return (
    <div data-reference-story className="h-screen w-full overflow-hidden bg-background" style={{ width: "100vw", height: "100vh" }}>
      <OnboardingFlow />
    </div>
  );
}
