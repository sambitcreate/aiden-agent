//! Chat-turn admission: the pure lifecycle of one chat's append-to-generation lease
//! ([`lifecycle`], port of `main/services/chat-turn-admission-lifecycle.ts`) and the owner that
//! keeps its expiry, release callbacks and pool counters ([`owner`], port of
//! `main/services/chat-turn-admission.ts`), plus the foreground run-input boundary ([`run_input`],
//! port of `main/services/chat-run-input-admission.ts`).

pub mod lifecycle;
pub mod owner;
pub mod run_input;

pub use lifecycle::{
    Authority, ChatTurnEffect, ChatTurnEvent, ChatTurnLifecycle, ChatTurnPool, ChatTurnPoolName, ChatTurnRejection,
    ChatTurnSkillCustody, ChatTurnSkillCustodyEvent, ChatTurnSlot, ChatTurnTransition, INITIAL_CHAT_TURN_LIFECYCLE,
    Preparation, Registration, can_prepare_chat_turn_skill, chat_turn_skill_bytes, holds_chat_turn_authority,
    is_chat_turn_ready_for_handoff, transition_chat_turn, transition_chat_turn_skill_custody,
};
pub use owner::{
    ChatTurnAdmission, ChatTurnAdmissionOptions, ChatTurnError, ChatTurnLease, FORMATTED_INVOCATION_BYTES,
    HandoffFailure, LeaseTimerId, LeaseTimers, PreparedSkillInvocation, SkillReservationRelease, ThreadLeaseTimers,
};
pub use run_input::{
    ActiveGenerations, AppendUserMessageError, AppendUserMessageMeta, ChatInputSource, ChatRunInputAdmission,
    ChatRunInputAdmissionDeps, ChatRunInputAdmissionRequest, ChatRunInputAdmissionResult, ChatRunInputMode,
    InMemoryActiveGenerations, OwedChatInput, OwedInputHold, QueueBlocked, QueueDispatchError, QueueReceipt,
    RunInputAdmissionError, RunInputGeneration, RunInputMessage, RunInputQueue, RunInputRejectionReason, RunInputRole,
    RunInputScreening, RunInputStore, message_brings_outside_content,
};
