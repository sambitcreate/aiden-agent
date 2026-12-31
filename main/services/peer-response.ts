import type { ValidateFunction } from "ajv/dist/2020.js";

type PeerValidatorsModule = typeof import("./remote-protocol/peer-validators.js");

// Remote TypeBox schemas and Ajv validators load on the first peer response
// rather than on the Electron main-process startup path.
let validatorsLoading: Promise<PeerValidatorsModule> | null = null;
function loadPeerValidators(): Promise<PeerValidatorsModule> {
  validatorsLoading ??= import("./remote-protocol/peer-validators.js").catch((error: unknown) => {
    validatorsLoading = null;
    throw error;
  });
  return validatorsLoading;
}

async function validator(operation: string): Promise<ValidateFunction | null> {
  const { getPeerResponseValidator } = await loadPeerValidators();
  return getPeerResponseValidator(operation);
}

/** Validate the entire protocol envelope; content fields are not scanned for secret-like words. */
export async function validatePeerResponse(operation: string, value: unknown): Promise<void> {
  let nodes = 0;
  let bytes = 0;
  const visit = (node: unknown, depth: number): void => {
    if (++nodes > 50_000 || depth > 64) throw new Error("Peer response exceeds structural limits.");
    if (typeof node === "string") bytes += Buffer.byteLength(node);
    else if (Array.isArray(node)) {
      if (node.length > 4000) throw new Error("Peer response array exceeds its limit.");
      for (const child of node) visit(child, depth + 1);
    } else if (node && typeof node === "object") {
      const entries = Object.entries(node);
      if (entries.length > 256) throw new Error("Peer response object exceeds its limit.");
      for (const [key, child] of entries) {
        bytes += Buffer.byteLength(key);
        visit(child, depth + 1);
      }
    }
    if (bytes > 1_048_576) throw new Error("Peer response exceeds its byte limit.");
  };
  visit(value, 0);
  const check = await validator(operation);
  if (check === null ? value !== undefined : !check(value))
    throw new Error("Invalid peer response contract.");
}
