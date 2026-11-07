import { execFile } from "node:child_process";
import * as os from "node:os";
import { promisify } from "node:util";
import { configStore } from "./config-store.js";
import {
  MAX_PROFILE_NAME_LENGTH,
  normalizeProfileName,
  createProfileService,
} from "./profile-core.js";

const execFileAsync = promisify(execFile);

function titleCaseUsername(username: string): string {
  const words = username
    .replace(/([a-z])([A-Z])/gu, "$1 $2")
    .split(/[._\-\s]+/gu)
    .filter(Boolean);
  return (
    words.map((word) => `${word.slice(0, 1).toLocaleUpperCase()}${word.slice(1)}`).join(" ") ||
    "Aiden User"
  );
}

async function systemDisplayName(): Promise<string> {
  if (process.platform === "darwin") {
    try {
      const { stdout } = await execFileAsync("/usr/bin/id", ["-F"], {
        encoding: "utf8",
        timeout: 1_000,
      });
      const fullName = normalizeProfileName(stdout);
      if (fullName) return [...fullName].slice(0, MAX_PROFILE_NAME_LENGTH).join("");
    } catch {
      // Fall back to the local account name below.
    }
  }
  return titleCaseUsername(os.userInfo().username);
}

export const profileService = createProfileService({
  getSettings: () => configStore.getSettings(),
  setSettings: (patch, isCurrent) => configStore.setSettings(patch, isCurrent),
  systemDisplayName,
});
