import { BrowserWindow, createTrustedIpc } from "../platform.js";
import { profileService } from "../services/profile.js";
import { shareProfilePng } from "../services/profile-share.js";
import { singleArg } from "../trusted-ipc-core.js";
import { PROFILE_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

function parseProfileName(value: unknown): string {
  if (typeof value !== "string") throw new Error("Profile name must be text.");
  return value;
}

export function registerProfileHandlers(): void {
  bindTrustedIpcGroup(PROFILE_IPC_GROUP, createTrustedIpc(), {
    "profile:get": {
      handle: async () => profileService.get(),
    },
    "profile:setName": {
      decode: singleArg(parseProfileName),
      handle: async (_event, name) => profileService.setName(name),
    },
    "profile:shareImage": {
      decode: singleArg((dataUrl) => dataUrl),
      handle: async (event, dataUrl) =>
        shareProfilePng(dataUrl, BrowserWindow.fromWebContents(event.sender)),
    },
  });
}
