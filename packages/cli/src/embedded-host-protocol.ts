import type { Readable, Writable } from "node:stream";

export const EMBEDDED_PROTOCOL_VERSION = 1;
export const EMBEDDED_MAX_FRAME_BYTES = 65_536;
const MAX_FRAME_BYTES = EMBEDDED_MAX_FRAME_BYTES;
const MAX_PENDING_COMMANDS = 32;
const MAX_OUTPUT_BYTES = 1_048_576;
export interface EmbeddedRequest { id: string; method: string; params: Record<string, unknown>; }

/** A private parent pipe, never a TCP/admin endpoint. No untrusted error text crosses it. */
export function createEmbeddedChannel(input: Readable, output: Writable, dispatch: (request: EmbeddedRequest) => Promise<unknown>, stop: () => void) {
  let buffer = Buffer.alloc(0), closed = false, pending = 0;
  const ids = new Set<string>();
  const close = () => { if (closed) return; closed = true; stop(); };
  const send = (value: unknown) => {
    if (closed) return;
    let frame: string;
    try { frame = JSON.stringify(value) + "\n"; } catch { close(); return; }
    if (Buffer.byteLength(frame) > MAX_FRAME_BYTES || output.writableLength + Buffer.byteLength(frame) > MAX_OUTPUT_BYTES) { close(); return; }
    output.write(frame);
  };
  const onData = (chunk: Buffer | string) => {
    if (closed) return;
    buffer = Buffer.concat([buffer, Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)]);
    for (;;) {
      const end = buffer.indexOf(10);
      if (end < 0) { if (buffer.length > MAX_FRAME_BYTES) close(); return; }
      if (end > MAX_FRAME_BYTES || pending >= MAX_PENDING_COMMANDS) { close(); return; }
      const line = buffer.subarray(0, end).toString("utf8"); buffer = buffer.subarray(end + 1);
      let request: EmbeddedRequest;
      try {
        const value = JSON.parse(line);
        if (!value || typeof value !== "object" || Array.isArray(value) || typeof value.id !== "string" || !/^[A-Za-z0-9_-]{1,80}$/u.test(value.id)
          || typeof value.method !== "string" || value.method.length > 80 || !value.params || typeof value.params !== "object" || Array.isArray(value.params) || ids.has(value.id)) throw new Error();
        request = value;
      } catch { close(); return; }
      ids.add(request.id); pending++;
      void dispatch(request).then((result) => send({ type: "response", id: request.id, result }), () => send({ type: "response", id: request.id, error: { code: "request_failed", message: "The host could not complete this request." } }))
        .finally(() => { pending--; ids.delete(request.id); });
    }
  };
  input.on("data", onData); input.on("end", close); input.on("error", close); output.on("error", close);
  return { send, close, dispose() { closed = true; buffer = Buffer.alloc(0); input.off("data", onData); input.off("end", close); input.off("error", close); output.off("error", close); } };
}
