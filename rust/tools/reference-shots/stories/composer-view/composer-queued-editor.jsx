// Reference story: queued messages editor dialog open on the first queued message (rust/features/composer/tests/parity `composer.rs`).
import * as React from "react";
import { ChatMessageQueue } from "../../../../../renderer/lib/chat-message-queue";
import { QueuedMessages } from "../../../../../renderer/components/queued-messages";
import { ComposerCase } from "./fixtures.jsx";

function makeQueue() {
  const q = new ChatMessageQueue();
  q.add({ id: "q1", text: "Then run the tests", attachments: [] });
  q.add({ id: "q2", text: "And open a draft PR", attachments: [] });
  return q;
}

export default function Story() {
  const queue = React.useMemo(makeQueue, []);
  return (
    <ComposerCase
        isGenerating
        canStopGeneration
        hasQueuedMessages
        onQueue={async () => undefined}
        onSteer={async () => undefined}
        queuedMessages={
          <QueuedMessages queue={queue} canSteer onSteer={async () => undefined} returnFocus={() => null} />
        }
    />
  );
}
