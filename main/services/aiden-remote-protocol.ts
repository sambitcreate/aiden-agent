// Thin re-export barrel for the Aiden Remote wire protocol.
// Add new protocol types, constants, and parsers under main/services/remote-protocol/.
export * from "./remote-protocol/core.js";
export * from "./remote-protocol/pairing.js";
export * from "./remote-protocol/approvals.js";
export * from "./remote-protocol/workspaces.js";
export * from "./remote-protocol/bots.js";
export * from "./remote-protocol/chats.js";
export * from "./remote-protocol/streams.js";
export * from "./remote-protocol/host-feed.js";
