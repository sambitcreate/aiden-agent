// Reference story: Onboarding (onboarding-tour) (rust/features/onboarding/tests/golden `onboarding-tour`),
// answered from rust/parity/fixtures/settings/stories/onboarding-tour.json.
import * as React from "react";
import { OnboardingFlow } from "../../../../../renderer/components/onboarding-flow";

export default function Story() {
  return (
    <div data-reference-story className="h-screen w-full overflow-hidden bg-background" style={{ width: "100vw", height: "100vh" }}>
      <OnboardingFlow />
    </div>
  );
}
