import assert from "node:assert/strict";
import test from "node:test";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import {
  buildLinuxTerminalArguments,
  listExternalEditors,
  launchEditorExecutable,
  buildOpenApplicationArguments,
  launchApplicationBundle,
  openFolderInExternalEditor,
  linuxExecutableSearchPaths,
  resolveInstalledLinuxEditors,
  resolveInstalledEditorApplications,
  type OpenFolderInEditorDependencies,
  type ResolvedExternalEditor,
} from "./external-editors.js";

const cursor: ResolvedExternalEditor = {
  id: "cursor",
  label: "Cursor",
  appPath: "/Applications/Cursor.app",
  launch: { kind: "bundle", bundleId: "com.todesktop.230313mzl4w4u92" },
  iconDataUrl: "data:image/png;base64,icon",
};

function dependencies(
  overrides: Partial<OpenFolderInEditorDependencies> = {},
): OpenFolderInEditorDependencies {
  return {
    stat: async () => ({ isDirectory: () => true }),
    editors: async () => [cursor],
    openPath: async () => "",
    launchApplication: async () => {},
    ...overrides,
  };
}

test("filters unknown apps and coalesces duplicate Antigravity bundles", () => {
  const resolved = resolveInstalledEditorApplications([
    {
      appPath: "/Applications/Antigravity IDE.app",
      bundleId: "com.google.antigravity-ide",
    },
    {
      appPath: "/Applications/Antigravity.app",
      bundleId: "com.google.antigravity",
    },
    {
      appPath: "/Applications/Cursor.app",
      bundleId: "com.todesktop.230313mzl4w4u92",
    },
    { appPath: "/Applications/Devin.app", bundleId: "com.exafunction.windsurf" },
    { appPath: "/Applications/Unknown.app", bundleId: "example.unknown" },
  ]);

  assert.deepEqual(
    resolved.map(({ id, appPath }) => ({ id, appPath })),
    [
      { id: "cursor", appPath: "/Applications/Cursor.app" },
      { id: "antigravity", appPath: "/Applications/Antigravity.app" },
    ],
  );
});

test("rejects an unknown editor ID before touching the workspace path", async () => {
  let statCalled = false;
  await assert.rejects(
    openFolderInExternalEditor(
      "/tmp/workspace",
      "not-a-real-editor",
      dependencies({
        stat: async () => {
          statCalled = true;
          return { isDirectory: () => true };
        },
      }),
    ),
    /Unknown editor/,
  );
  assert.equal(statCalled, false);
});

test("rejects missing and non-directory workspace folders", async () => {
  await assert.rejects(
    openFolderInExternalEditor(
      "/missing/workspace",
      "cursor",
      dependencies({ stat: async () => Promise.reject(new Error("ENOENT")) }),
    ),
    /Workspace folder is no longer available/,
  );
  await assert.rejects(
    openFolderInExternalEditor(
      "/tmp/file.txt",
      "cursor",
      dependencies({ stat: async () => ({ isDirectory: () => false }) }),
    ),
    /Workspace path is not a folder/,
  );
});

test("launches with fixed open arguments and never interprets the folder as shell syntax", async () => {
  const folderPath = "/tmp/workspace; touch should-not-exist";
  assert.equal(cursor.launch.kind, "bundle");
  if (cursor.launch.kind !== "bundle") throw new Error("Expected a macOS bundle fixture.");
  assert.deepEqual(buildOpenApplicationArguments(cursor.launch.bundleId, folderPath), [
    "-b",
    cursor.launch.bundleId,
    folderPath,
  ]);

  let invocation: { file: string; args: readonly string[] } | undefined;
  await launchApplicationBundle(cursor.launch.bundleId, folderPath, async (file, args) => {
    invocation = { file, args };
  });
  assert.deepEqual(invocation, {
    file: "/usr/bin/open",
    args: ["-b", cursor.launch.bundleId, folderPath],
  });
});

test("refreshes availability before launching the selected editor", async () => {
  let forcedRefresh = false;
  let launched: { editorId: string; folderPath: string } | undefined;
  await openFolderInExternalEditor(
    "/tmp/workspace",
    "cursor",
    dependencies({
      editors: async (forceRefresh) => {
        forcedRefresh = forceRefresh;
        return [cursor];
      },
      launchApplication: async (editor, folderPath) => {
        launched = { editorId: editor.id, folderPath };
      },
    }),
  );
  assert.equal(forcedRefresh, true);
  assert.deepEqual(launched, {
    editorId: cursor.id,
    folderPath: "/tmp/workspace",
  });
});

test("Linux editor lookup includes distro, Snap, user, and Toolbox command locations", () => {
  assert.deepEqual(linuxExecutableSearchPaths("/custom/bin:/usr/bin", "/home/aiden"), [
    "/custom/bin",
    "/usr/bin",
    "/usr/local/bin",
    "/snap/bin",
    "/home/aiden/.local/bin",
    "/home/aiden/.local/share/JetBrains/Toolbox/scripts",
  ]);
});

test("Linux editor lookup recognizes common Flatpak application IDs", async () => {
  const definitions = [
    {
      id: "vscode",
      label: "VS Code",
      bundleIds: [],
      applicationNames: [],
      priority: 1,
    },
  ];
  const resolved = await resolveInstalledLinuxEditors(definitions, [], {
    executablePath: "/usr/bin/flatpak",
    applicationIds: new Set(["com.visualstudio.code"]),
  });
  assert.deepEqual(resolved, [
    {
      id: "vscode",
      label: "VS Code",
      appPath: "/usr/bin/flatpak",
      launch: {
        kind: "flatpak",
        executablePath: "/usr/bin/flatpak",
        applicationId: "com.visualstudio.code",
      },
    },
  ]);
});

test("rejects an editor that disappeared after discovery", async () => {
  await assert.rejects(
    openFolderInExternalEditor(
      "/tmp/workspace",
      "vscode",
      dependencies({ editors: async () => [] }),
    ),
    /VS Code is no longer installed/,
  );
});

/**
 * A fake editor launcher that records `payload` (a JS expression) as JSON in
 * `marker`. It writes a temp file and renames it into place, so the test's
 * "marker exists" poll never sees a created-but-still-empty file.
 */
function fakeLauncher(marker: string, payload: string): string {
  const partial = `${marker}.partial`;
  return `#!${process.execPath}\nconst fs = require('node:fs');\nfs.writeFileSync(${JSON.stringify(partial)}, JSON.stringify(${payload}));\nfs.renameSync(${JSON.stringify(partial)}, ${JSON.stringify(marker)});`;
}

async function withLinuxPath(run: (root: string) => Promise<void>): Promise<void> {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden editors "));
  const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
  const oldPath = process.env.PATH;
  Object.defineProperty(process, "platform", { value: "linux" });
  process.env.PATH = root;
  try {
    await run(root);
  } finally {
    Object.defineProperty(process, "platform", platform);
    if (oldPath === undefined) delete process.env.PATH;
    else process.env.PATH = oldPath;
    // Expire the platform-specific fixture cache before restoring normal discovery.
    await listExternalEditors(true);
    await fs.rm(root, { recursive: true, force: true });
  }
}

test("Linux discovers executable editor launchers and keeps the file manager last", async () => {
  await withLinuxPath(async (root) => {
    for (const name of ["cursor", "code", "code-insiders", "codium", "zed", "subl"]) {
      await fs.writeFile(path.join(root, name), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    }
    const editors = await listExternalEditors(true);
    assert.deepEqual(
      editors.map(({ id }) => id),
      ["vscode", "vscode-insiders", "vscodium", "zed", "sublime-text", "file-manager"],
    );
    assert.equal(editors[editors.length - 1]?.label, "Files");
    assert.ok(editors.every((editor) => !("appPath" in editor)));
  });
});

test("Linux omits unavailable launchers, non-executable files, directories and relative PATH entries", async () => {
  await withLinuxPath(async (root) => {
    await fs.writeFile(path.join(root, "cursor"), "not executable", { mode: 0o644 });
    await fs.mkdir(path.join(root, "code"));
    const relativeRoot = path.join(root, "relative");
    await fs.mkdir(relativeRoot);
    await fs.writeFile(path.join(relativeRoot, "zed"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    process.env.PATH = `:${path.relative(process.cwd(), relativeRoot)}:${root}`;
    assert.deepEqual(await listExternalEditors(true), [
      { id: "file-manager", label: "Files", iconDataUrl: "" },
    ]);
  });
});

test("Linux launches a discovered editor with a single absolute workspace argument", async () => {
  await withLinuxPath(async (root) => {
    const marker = path.join(root, "argv.json");
    const launcher = path.join(root, "code");
    await fs.writeFile(launcher, fakeLauncher(marker, "process.argv.slice(2)"), { mode: 0o755 });
    const workspace = path.join(root, "--workspace ; $() ' spaces");
    await fs.mkdir(workspace);
    assert.equal(
      (await listExternalEditors(true)).find(({ id }) => id === "file-manager")?.label,
      "Files",
    );
    await openFolderInExternalEditor(workspace, "vscode");
    for (let attempt = 0; attempt < 100; attempt++) {
      if (
        await fs.stat(marker).then(
          () => true,
          () => false,
        )
      )
        break;
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    assert.deepEqual(JSON.parse(await fs.readFile(marker, "utf8")), [workspace]);
    await fs.unlink(launcher);
    await assert.rejects(openFolderInExternalEditor(workspace, "vscode"), /no longer installed/);
  });
});

test("executable launch failures are reported and leading-option paths become absolute", async () => {
  await assert.rejects(
    launchEditorExecutable("/nonexistent/aiden-editor", "/tmp/workspace"),
    /ENOENT/,
  );
  let launchPath = "";
  const linuxEditor: ResolvedExternalEditor = {
    ...cursor,
    launch: { kind: "executable", executablePath: "/usr/bin/cursor" },
  };
  await assert.rejects(
    openFolderInExternalEditor(
      "--workspace with spaces",
      "cursor",
      dependencies({
        editors: async () => [linuxEditor],
        launchApplication: async (editor, folder) => {
          if (editor.launch.kind !== "executable")
            throw new Error("Expected an executable launch.");
          assert.equal(editor.launch.executablePath, "/usr/bin/cursor");
          launchPath = folder;
          throw new Error("EACCES");
        },
      }),
    ),
    /Could not open workspace in Cursor: EACCES/,
  );
  assert.equal(launchPath, path.resolve("--workspace with spaces"));
});

test("file manager preserves shell.openPath and uses its returned platform label in errors", async () => {
  for (const [id, label] of [
    ["finder", "Finder"],
    ["file-manager", "Files"],
  ] as const) {
    const fileManager: ResolvedExternalEditor = {
      ...cursor,
      id,
      label,
      launch: { kind: "file-manager" },
    };
    let opened = "";
    await openFolderInExternalEditor(
      "/tmp/workspace",
      id,
      dependencies({
        editors: async () => [fileManager],
        openPath: async (folder) => {
          opened = folder;
          return "";
        },
        launchApplication: async () => assert.fail("file manager uses Electron"),
      }),
    );
    assert.equal(opened, "/tmp/workspace");
    await assert.rejects(
      openFolderInExternalEditor(
        "/tmp/workspace",
        id,
        dependencies({
          editors: async () => [fileManager],
          openPath: async () => "no handler",
        }),
      ),
      new RegExp(`Could not open workspace in ${label}: no handler`),
    );
  }
});

test("Linux honors PATH precedence, follows launcher symlinks and skips unusable earlier entries", async () => {
  await withLinuxPath(async (root) => {
    const first = path.join(root, "first");
    const second = path.join(root, "second");
    await fs.mkdir(first);
    await fs.mkdir(second);
    const target = path.join(root, "editor executable");
    await fs.writeFile(target, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    await fs.writeFile(path.join(first, "code"), "no execution", { mode: 0o644 });
    await fs.symlink(target, path.join(second, "code"));
    process.env.PATH = `${first}:${second}`;
    assert.deepEqual(
      (await listExternalEditors(true)).map(({ id }) => id),
      ["vscode", "file-manager"],
    );
    // A denied/broken launcher must disappear on a forced refresh.
    await fs.chmod(target, 0o644);
    assert.deepEqual(
      (await listExternalEditors(true)).map(({ id }) => id),
      ["file-manager"],
    );
    delete process.env.PATH;
    assert.equal(
      (await listExternalEditors(true)).find(({ id }) => id === "file-manager")?.label,
      "Files",
    );
  });
});

test("Linux Zed aliases preserve PATH precedence, executable guards and literal workspace argv", async () => {
  await withLinuxPath(async (root) => {
    const first = path.join(root, "first");
    const second = path.join(root, "second");
    await fs.mkdir(first);
    await fs.mkdir(second);
    const workspace = path.join(root, "--project ; $() ' spaces");
    await fs.mkdir(workspace);
    const marker = path.join(root, "zed-argv.json");
    const writeLauncher = async (directory: string, name: string) => {
      const executable = path.join(directory, name);
      await fs.writeFile(
        executable,
        fakeLauncher(
          marker,
          `{ executable: ${JSON.stringify(executable)}, args: process.argv.slice(2) }`,
        ),
        { mode: 0o755 },
      );
      return executable;
    };
    const assertLaunch = async (expected: string) => {
      await fs.rm(marker, { force: true });
      assert.deepEqual(
        (await listExternalEditors(true)).map(({ id }) => id),
        ["zed", "file-manager"],
      );
      await openFolderInExternalEditor(workspace, "zed");
      for (let attempt = 0; attempt < 100; attempt++) {
        if (
          await fs.stat(marker).then(
            () => true,
            () => false,
          )
        )
          break;
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
      assert.deepEqual(JSON.parse(await fs.readFile(marker, "utf8")), {
        executable: expected,
        args: [workspace],
      });
    };
    process.env.PATH = `${first}:${second}`;
    const alias = await writeLauncher(first, "zeditor");
    await assertLaunch(alias); // A zeditor-only installation must be available.
    const laterZed = await writeLauncher(second, "zed");
    await assertLaunch(alias); // Earlier PATH entry beats a preferred name in a later entry.
    const preferred = await writeLauncher(first, "zed");
    await assertLaunch(preferred); // Deterministic tie-break in a single directory.
    await fs.chmod(preferred, 0o644);
    await assertLaunch(alias);
    await fs.chmod(alias, 0o644);
    await assertLaunch(laterZed);
    await fs.unlink(alias);
    await fs.mkdir(alias);
    await assertLaunch(laterZed); // An executable directory is not a launcher.
    await fs.unlink(laterZed);
    assert.deepEqual(
      (await listExternalEditors(true)).map(({ id }) => id),
      ["file-manager"],
    );
    await assert.rejects(openFolderInExternalEditor(workspace, "zed"), /no longer installed/);
  });
});

test("Linux excludes Cursor until its launcher has a reliable editor-surface contract", async () => {
  await withLinuxPath(async (root) => {
    await fs.writeFile(path.join(root, "cursor"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    assert.deepEqual(
      (await listExternalEditors(true)).map(({ id }) => id),
      ["file-manager"],
    );
    await assert.rejects(
      openFolderInExternalEditor(root, "cursor"),
      /Opening Cursor from Aiden is not supported on Linux/,
    );
  });
});

test("Linux discovers antigravity and t3-code executables while preserving order", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-omarchy-editors-"));
  try {
    for (const name of ["antigravity", "t3-code"]) {
      await fs.writeFile(path.join(root, name), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    }
    const resolved = await resolveInstalledLinuxEditors(undefined, [root]);
    assert.deepEqual(
      resolved.map(({ id, launch }) => ({ id, launch })),
      [
        {
          id: "antigravity",
          launch: { kind: "executable", executablePath: path.join(root, "antigravity") },
        },
        {
          id: "t3-code",
          launch: { kind: "executable", executablePath: path.join(root, "t3-code") },
        },
      ],
    );
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("Linux terminal argv builders avoid shell interpolation for every supported terminal", () => {
  const folder = "/tmp/ws ; $(touch pwn) 'quoted' --flag";
  assert.deepEqual(buildLinuxTerminalArguments("terminal", folder), [`--dir=${folder}`]);
  assert.deepEqual(buildLinuxTerminalArguments("foot", folder), ["--working-directory", folder]);
  assert.deepEqual(buildLinuxTerminalArguments("ghostty", folder), [
    `--working-directory=${folder}`,
  ]);
  assert.deepEqual(buildLinuxTerminalArguments("alacritty", folder), [
    "--working-directory",
    folder,
  ]);
  assert.deepEqual(buildLinuxTerminalArguments("kitty", folder), ["--directory", folder]);
  assert.deepEqual(buildLinuxTerminalArguments("wezterm", folder), ["start", "--cwd", folder]);

  const cmd = ["/usr/bin/nvim", folder];
  assert.deepEqual(buildLinuxTerminalArguments("terminal", folder, cmd), [
    `--dir=${folder}`,
    "--",
    "/usr/bin/nvim",
    folder,
  ]);
  assert.deepEqual(buildLinuxTerminalArguments("foot", folder, cmd), [
    "--working-directory",
    folder,
    "--",
    "/usr/bin/nvim",
    folder,
  ]);
  assert.deepEqual(buildLinuxTerminalArguments("ghostty", folder, cmd), [
    `--working-directory=${folder}`,
    "-e",
    "/usr/bin/nvim",
    folder,
  ]);
  assert.deepEqual(buildLinuxTerminalArguments("alacritty", folder, cmd), [
    "--working-directory",
    folder,
    "-e",
    "/usr/bin/nvim",
    folder,
  ]);
  assert.deepEqual(buildLinuxTerminalArguments("kitty", folder, cmd), [
    "--directory",
    folder,
    "--",
    "/usr/bin/nvim",
    folder,
  ]);
  assert.deepEqual(buildLinuxTerminalArguments("wezterm", folder, cmd), [
    "start",
    "--cwd",
    folder,
    "--",
    "/usr/bin/nvim",
    folder,
  ]);
});

test("Linux discovers terminals and terminal-backed TUIs, preferring xdg-terminal-exec", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-omarchy-tui-"));
  try {
    // Without a terminal, nvim and yazi are not offered.
    await fs.writeFile(path.join(root, "nvim"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    await fs.writeFile(path.join(root, "yazi"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    assert.deepEqual(await resolveInstalledLinuxEditors(undefined, [root]), []);

    // With ghostty and alacritty, ghostty wins (before alacritty) for terminal-tui.
    await fs.writeFile(path.join(root, "alacritty"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    await fs.writeFile(path.join(root, "ghostty"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    const withoutXdg = await resolveInstalledLinuxEditors(undefined, [root]);
    assert.deepEqual(
      withoutXdg.map(({ id }) => id),
      ["nvim", "yazi", "ghostty", "alacritty"],
    );
    assert.deepEqual(withoutXdg[0]?.launch, {
      kind: "terminal-tui",
      terminalId: "ghostty",
      terminalPath: path.join(root, "ghostty"),
      executablePath: path.join(root, "nvim"),
    });

    // Once xdg-terminal-exec is available, it takes precedence for terminal-tui.
    await fs.writeFile(path.join(root, "xdg-terminal-exec"), "#!/bin/sh\nexit 0\n", {
      mode: 0o755,
    });
    const withXdg = await resolveInstalledLinuxEditors(undefined, [root]);
    assert.deepEqual(
      withXdg.map(({ id }) => id),
      ["nvim", "yazi", "terminal", "ghostty", "alacritty"],
    );
    assert.deepEqual(withXdg[0]?.launch, {
      kind: "terminal-tui",
      terminalId: "terminal",
      terminalPath: path.join(root, "xdg-terminal-exec"),
      executablePath: path.join(root, "nvim"),
    });
    assert.deepEqual(withXdg[1]?.launch, {
      kind: "terminal-tui",
      terminalId: "terminal",
      terminalPath: path.join(root, "xdg-terminal-exec"),
      executablePath: path.join(root, "yazi"),
    });
    assert.deepEqual(withXdg[2]?.launch, {
      kind: "terminal",
      terminalId: "terminal",
      executablePath: path.join(root, "xdg-terminal-exec"),
    });
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("Linux launches terminal and terminal-tui targets with exact literal argv and cwd", async () => {
  await withLinuxPath(async (root) => {
    const marker = path.join(root, "terminal-launch.json");
    const workspace = path.join(root, "--ws ; $(echo no) 'quote'");
    await fs.mkdir(workspace);
    const xdgTerminal = path.join(root, "xdg-terminal-exec");
    const nvim = path.join(root, "nvim");
    await fs.writeFile(
      xdgTerminal,
      fakeLauncher(marker, "{ cwd: process.cwd(), args: process.argv.slice(2) }"),
      { mode: 0o755 },
    );
    await fs.writeFile(nvim, "#!/bin/sh\nexit 0\n", { mode: 0o755 });

    const waitForMarker = async () => {
      for (let attempt = 0; attempt < 100; attempt++) {
        if (
          await fs.stat(marker).then(
            () => true,
            () => false,
          )
        ) {
          return JSON.parse(await fs.readFile(marker, "utf8")) as { cwd: string; args: string[] };
        }
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
      throw new Error("Timed out waiting for fake launcher marker.");
    };

    const realWorkspace = await fs.realpath(workspace);
    await openFolderInExternalEditor(workspace, "terminal");
    const terminalRun = await waitForMarker();
    assert.equal(await fs.realpath(terminalRun.cwd), realWorkspace);
    assert.deepEqual(terminalRun.args, [`--dir=${workspace}`]);

    await fs.rm(marker, { force: true });
    await openFolderInExternalEditor(workspace, "nvim");
    const nvimRun = await waitForMarker();
    assert.equal(await fs.realpath(nvimRun.cwd), realWorkspace);
    assert.deepEqual(nvimRun.args, [`--dir=${workspace}`, "--", nvim, workspace]);

    // Removing the terminal makes nvim unavailable rather than claiming Linux unsupported.
    await fs.unlink(xdgTerminal);
    await assert.rejects(
      openFolderInExternalEditor(workspace, "nvim"),
      /Neovim is no longer installed/,
    );
  });
});
