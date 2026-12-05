import assert from "node:assert/strict";
import test from "node:test";
import {
  hasLinuxFileManagerDbusService,
  revealItemInFolder,
  type ProbeCommand,
} from "./reveal-in-folder.js";

test("non-Linux platforms call showItemInFolder directly without probing D-Bus", async () => {
  const shown: string[] = [];
  const opened: string[] = [];
  let probed = false;

  await revealItemInFolder("/Users/aiden/report.pdf", {
    platform: "darwin",
    showItemInFolder: (target) => shown.push(target),
    openPath: async (target) => {
      opened.push(target);
      return "";
    },
    hasLinuxFileManagerService: async () => {
      probed = true;
      return false;
    },
  });

  assert.deepEqual(shown, ["/Users/aiden/report.pdf"]);
  assert.deepEqual(opened, []);
  assert.equal(probed, false);
});

test("Linux calls showItemInFolder when org.freedesktop.FileManager1 is available", async () => {
  const shown: string[] = [];
  const opened: string[] = [];

  await revealItemInFolder("/home/aiden/Downloads/photo.png", {
    platform: "linux",
    showItemInFolder: (target) => shown.push(target),
    openPath: async (target) => {
      opened.push(target);
      return "";
    },
    hasLinuxFileManagerService: async () => true,
  });

  assert.deepEqual(shown, ["/home/aiden/Downloads/photo.png"]);
  assert.deepEqual(opened, []);
});

test("Linux falls back to openPath on parent folder when FileManager1 is unavailable or showItemInFolder throws", async () => {
  const shown: string[] = [];
  const opened: string[] = [];

  await revealItemInFolder("/home/aiden/Downloads/photo.png", {
    platform: "linux",
    showItemInFolder: (target) => shown.push(target),
    openPath: async (target) => {
      opened.push(target);
      return "";
    },
    hasLinuxFileManagerService: async () => false,
  });

  assert.deepEqual(shown, []);
  assert.deepEqual(opened, ["/home/aiden/Downloads"]);

  opened.length = 0;
  await revealItemInFolder("/home/aiden/Work/notes.md", {
    platform: "linux",
    showItemInFolder: () => {
      throw new Error("D-Bus failure");
    },
    openPath: async (target) => {
      opened.push(target);
      return "";
    },
    hasLinuxFileManagerService: async () => true,
  });

  assert.deepEqual(opened, ["/home/aiden/Work"]);
});

test("Linux reports a failure when the parent folder cannot be opened either", async () => {
  await assert.rejects(
    revealItemInFolder("/home/aiden/Gone/photo.png", {
      platform: "linux",
      showItemInFolder: () => assert.fail("FileManager1 is unavailable"),
      openPath: async () => "Failed to open path",
      hasLinuxFileManagerService: async () => false,
    }),
    (error: unknown) =>
      error instanceof Error &&
      error.message === "The folder could not be opened." &&
      !error.message.includes("/home/aiden"),
  );
});

test("D-Bus FileManager1 probe detects owned, activatable, and missing services across gdbus and dbus-send", async () => {
  const ownedGdbus: ProbeCommand = async (file, args) => {
    assert.equal(file, "gdbus");
    assert.ok(args.includes("org.freedesktop.DBus.NameHasOwner"));
    return "(true,)\n";
  };
  assert.equal(await hasLinuxFileManagerDbusService(ownedGdbus), true);

  const activatableGdbus: ProbeCommand = async (_file, args) => {
    if (args.includes("org.freedesktop.DBus.NameHasOwner")) return "(false,)\n";
    return "(['org.freedesktop.portal.Desktop', 'org.freedesktop.FileManager1'],)\n";
  };
  assert.equal(await hasLinuxFileManagerDbusService(activatableGdbus), true);

  const missingGdbus: ProbeCommand = async (_file, args) => {
    if (args.includes("org.freedesktop.DBus.NameHasOwner")) return "(false,)\n";
    return "(['org.freedesktop.portal.Desktop'],)\n";
  };
  assert.equal(await hasLinuxFileManagerDbusService(missingGdbus), false);

  const dbusSendFallback: ProbeCommand = async (file, args) => {
    if (file === "gdbus") throw Object.assign(new Error("spawn gdbus ENOENT"), { code: "ENOENT" });
    assert.equal(file, "dbus-send");
    if (args.includes("org.freedesktop.DBus.NameHasOwner")) return "   boolean false\n";
    return '   array [\n      string "org.freedesktop.FileManager1"\n   ]\n';
  };
  assert.equal(await hasLinuxFileManagerDbusService(dbusSendFallback), true);

  const noBus: ProbeCommand = async () => {
    throw new Error("Cannot autolaunch D-Bus without X11 $DISPLAY");
  };
  assert.equal(await hasLinuxFileManagerDbusService(noBus), false);
});
