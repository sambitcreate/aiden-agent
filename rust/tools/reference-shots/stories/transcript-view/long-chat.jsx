// Reference story: 200 short messages, scrolled to the end (golden `long-chat`).
import * as React from "react";
import { Transcript } from "./fixtures.jsx";

const messages = Array.from({ length: 200 }, (_, i) =>
  i % 2 === 0
    ? { id: `user-${i}`, role: "user", content: `Question ${i}`, createdAt: i }
    : { id: `assistant-${i}`, role: "assistant", content: `Answer ${i}.`, createdAt: i },
);

export default function Story() {
  return <Transcript messages={messages} />;
}
