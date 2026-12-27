// Production wiring of per-Bot persistent async continuation waits.

import { app } from "../../platform.js";
import { createBotWaitStore } from "./store.js";

export const botWaits = createBotWaitStore({
  profileDir: () => app.getPath("userData"),
});
