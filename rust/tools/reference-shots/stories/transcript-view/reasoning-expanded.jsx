// Reference story: the same reasoning opened (golden `reasoning-expanded`); the capture presses
// the reasoning header before it shoots.
import * as React from "react";
import { REASONING, Transcript } from "./fixtures.jsx";

export default function Story() {
  return <Transcript messages={REASONING} />;
}
