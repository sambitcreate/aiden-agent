// The dictation and Aiden Live pill (`renderer/pill/main.tsx`) for the picture walk.
import * as React from "react";
import "../../../../../renderer/pill/pill.css";
import { PillApp } from "../../../../../renderer/pill/pill-app";

export default function Story() {
  React.useEffect(() => document.documentElement.classList.add("aiden-pill-window"), []);
  return <PillApp />;
}
