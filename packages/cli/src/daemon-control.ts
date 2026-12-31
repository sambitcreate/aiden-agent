import { ensurePrivateDirectory } from "../../../main/services/private-storage.ts";
import { join } from "node:path";
import { createConnection } from "node:net";
export const daemonSocket = (agentDir: string) => join(agentDir, "serve.sock");

/**
 * Unix socket paths hold 104 bytes on macOS and 108 on Linux, including the
 * final NUL. A longer path fails at `listen` or `chmod` with an error that
 * never names the cause (macOS even binds a truncated path), so refuse it first.
 */
export function assertDaemonSocketPathFits(
  agentDir: string,
  platform: NodeJS.Platform = process.platform,
): void {
  if (platform === "win32") return; // A named pipe, not a filesystem path.
  const path = daemonSocket(agentDir),
    limit = platform === "darwin" ? 103 : 107,
    bytes = Buffer.byteLength(path);
  if (bytes <= limit) return;
  throw new Error(
    `The server's control socket path is ${bytes} bytes, over the ${limit}-byte limit for Unix sockets on this system: ${path}. Set AIDEN_CODING_AGENT_DIR to a shorter directory (the default ~/.aiden/agent fits).`,
  );
}
export async function remoteDaemonCommand(
  agentDir: string,
  command: string,
  args: string[],
): Promise<unknown> {
  ensurePrivateDirectory(agentDir, "reject");
  return new Promise((resolve, reject) => {
    const socket = createConnection(daemonSocket(agentDir));
    // Decode across chunk boundaries so a multi-byte character split by the kernel is not mangled.
    socket.setEncoding("utf8");
    let buffer = "",
      framed = false;
    socket.setTimeout(610_000, () => socket.destroy(new Error("Daemon response timed out.")));
    socket.on("connect", () => socket.write(JSON.stringify({ command, args }) + "\n"));
    socket.on("error", (error) => {
      const code = (error as NodeJS.ErrnoException).code;
      if (code === "ENOENT" || code === "ECONNREFUSED") {
        const friendly = new Error(
          "The Aiden daemon is not running. Start it with `aiden serve` (or `aiden serve --daemon` to run it in the background).",
        );
        Object.assign(friendly, { code });
        reject(friendly);
        return;
      }
      reject(error);
    });
    socket.on("data", (data) => {
      if (framed) return;
      buffer += data;
      const end = buffer.indexOf("\n");
      // The ceiling is on the frame: bytes after its newline are ignored, not counted.
      if (Buffer.byteLength(end < 0 ? buffer : buffer.slice(0, end)) > 8 * 1024 * 1024) {
        socket.destroy(new Error("Daemon response is too large."));
        return;
      }
      if (end < 0) return;
      // The first frame is the whole answer, so nothing a peer sends after it is read.
      framed = true;
      socket.destroy();
      try {
        const response = JSON.parse(buffer.slice(0, end));
        if (response.error) reject(new Error(response.error));
        else resolve(response.result);
      } catch (error) {
        reject(error);
      }
    });
    socket.on("end", () => {
      if (!buffer.includes("\n")) reject(new Error("Daemon closed without a response."));
    });
  });
}
