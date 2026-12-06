//! The per-turn Pi extensions and tool policy the server's chat turns run with
//! (`llm-client.ts` `generationExtensions` + `chatTurnToolRefusal`).
//!
//! Every `aiden serve` turn is a paired phone's turn, so the server binds the shared
//! [`aiden_remote_server::turn_extensions::RemoteTurnExtensions`] (the desktop uses the same type
//! for the turns its paired phones start): `ask_user_question` prompts publish
//! `chat:questionnaire` into the turn's Remote stream and the stream service's `respondQuestion`
//! settles them; a device that never negotiated `questions:respond` has the call refused.

pub use aiden_remote_server::turn_extensions::RemoteTurnExtensions as ServerExtensions;
