// Reference story: a reply mid-stream, its unfinished sentence still held (golden `streaming-mid-reveal`).
import * as React from "react";
import { Transcript, prompt } from "./fixtures.jsx";

const text =
  "The transcript follows the newest line while a reply streams.\n\nScrolling up stops following until you come back near the end, and the jump";

export default function Story() {
  return <Transcript messages={[prompt("Explain the follow behaviour.")]} streamingText={text} />;
}
