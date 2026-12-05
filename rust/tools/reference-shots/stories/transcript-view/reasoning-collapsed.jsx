// Reference story: a saved reply's reasoning, closed (golden `reasoning-collapsed`).
import * as React from "react";
import { REASONING, Transcript } from "./fixtures.jsx";

export default function Story() {
  return <Transcript messages={REASONING} />;
}
