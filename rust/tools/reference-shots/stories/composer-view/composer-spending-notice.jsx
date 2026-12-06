// Reference story: composer with a reached spending limit notice above it (rust/features/composer/tests/golden `composer-spending-notice`).
import * as React from "react";
import { SpendingLimitNotice } from "../../../../../renderer/components/spending/spending-limit-notice";
import { ComposerCase } from "./fixtures.jsx";

// A Bot's limit, as the Rust golden's `SpendingStatus { bot: true, bot_name: Some("Ada"), .. }`.
const status = {
  ownerKind: "bot",
  period: "month",
  limitUsd: 20,
  extraUsd: 0,
  spentUsd: 20.4,
  state: "reached",
};

export default function Story() {
  return (
    <ComposerCase
      above={
        // The chat pane's dock block (chat-pane.tsx): inside the composer column, `pb-2`.
        <SpendingLimitNotice
          status={status}
          name="Ada"
          onAllowMore={() => undefined}
          className="aiden-dock-inset chat-content-column pb-2"
        />
      }
    />
  );
}
