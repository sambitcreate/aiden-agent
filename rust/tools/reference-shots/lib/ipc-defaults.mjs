// The answers every story gets unless its fixture says otherwise: an Aiden profile with nothing
// optional switched on, on a Mac. These are inert reads the app shell makes on mount (feature
// status, empty lists, no pending prompts); story data (workspaces, chats, providers, settings)
// belongs in the story's fixture, which both the React story and the Rust golden read.
// A channel missing from both is an error, never a silent `undefined`.

export const IPC_DEFAULTS = {
};
