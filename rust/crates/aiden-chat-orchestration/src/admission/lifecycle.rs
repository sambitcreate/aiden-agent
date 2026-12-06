//! `main/services/chat-turn-admission-lifecycle.ts`: pure transitions for one chat's
//! append-to-generation lease. The owner in [`super::ChatTurnAdmission`] keeps the expiry,
//! release callbacks and pool counters and executes the effects returned here.

/// `ChatTurnPoolName`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatTurnPoolName {
    /// Saved user messages waiting for their write.
    Append,
    /// Prepared skill prompts waiting for their generation.
    Skill,
}

impl ChatTurnPoolName {
    /// `append` or `skill`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Append => "append",
            Self::Skill => "skill",
        }
    }
}

/// `ChatTurnPool`: a pool's current charge and its limits, read for one event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChatTurnPool {
    /// Turns charged.
    pub turns: f64,
    /// Bytes charged.
    pub bytes: f64,
    /// Turn limit.
    pub max_turns: f64,
    /// Byte limit.
    pub max_bytes: f64,
}

/// `ChatTurnSlot`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChatTurnSlot {
    /// `{ holder: "none" }`.
    None,
    /// `{ holder: "lease", bytes }`.
    Lease(f64),
}

/// `ChatTurnLifecycle["authority"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authority {
    /// `active`.
    Active,
    /// `revoked`.
    Revoked,
}

/// `ChatTurnLifecycle["preparation"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preparation {
    /// `pending`.
    Pending,
    /// `settled`.
    Settled,
}

/// `ChatTurnLifecycle["registration"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registration {
    /// `none`.
    None,
    /// `registering`.
    Registering,
}

/// `ChatTurnLifecycle`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChatTurnLifecycle {
    /// Whether this turn may still start work.
    pub authority: Authority,
    /// Whether the admitted async work has settled.
    pub preparation: Preparation,
    /// Whether a generation is registering from this lease.
    pub registration: Registration,
    /// The append payload's charge.
    pub append: ChatTurnSlot,
    /// The skill preparation's charge.
    pub skill: ChatTurnSlot,
    /// Whether the skill payload was measured.
    pub skill_prepared: bool,
}

/// `ChatTurnEvent`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChatTurnEvent {
    /// `reserve-append`.
    ReserveAppend {
        /// Payload bytes (any number; malformed values are refused).
        bytes: f64,
        /// The pool now.
        pool: ChatTurnPool,
    },
    /// `reserve-skill`.
    ReserveSkill {
        /// The slot's bytes.
        bytes: f64,
        /// The pool now.
        pool: ChatTurnPool,
    },
    /// `prepare-skill`.
    PrepareSkill {
        /// The formatted prompt's bytes.
        bytes: f64,
    },
    /// `settle`.
    Settle {
        /// Keep the append charge until the lease ends (a cached receipt).
        retain_append: bool,
    },
    /// `revoke`.
    Revoke,
    /// `begin-registration`.
    BeginRegistration,
    /// `registration-succeeded`.
    RegistrationSucceeded,
    /// `registration-failed`.
    RegistrationFailed,
}

/// `ChatTurnEffect`; effects run in order, so the budget is complete before `Finalize`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChatTurnEffect {
    /// `{ type: "budget", pool, turns, bytes }`.
    Budget {
        /// Pool.
        pool: ChatTurnPoolName,
        /// Turn delta.
        turns: f64,
        /// Byte delta.
        bytes: f64,
    },
    /// `revoked`: run the release callbacks.
    Revoked,
    /// `finalize`: the lease leaves the chat.
    Finalize,
}

/// `ChatTurnRejection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatTurnRejection {
    /// `unavailable`.
    Unavailable,
    /// `capacity`.
    Capacity,
    /// `ignored`.
    Ignored,
}

/// `ChatTurnTransition`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatTurnTransition {
    /// The next state.
    pub state: ChatTurnLifecycle,
    /// Effects, in order.
    pub effects: Vec<ChatTurnEffect>,
    /// Set when the event was refused.
    pub rejected: Option<ChatTurnRejection>,
}

/// `INITIAL_CHAT_TURN_LIFECYCLE`.
pub const INITIAL_CHAT_TURN_LIFECYCLE: ChatTurnLifecycle = ChatTurnLifecycle {
    authority: Authority::Active,
    preparation: Preparation::Pending,
    registration: Registration::None,
    append: ChatTurnSlot::None,
    skill: ChatTurnSlot::None,
    skill_prepared: false,
};

fn reject(state: ChatTurnLifecycle, rejected: ChatTurnRejection) -> ChatTurnTransition {
    ChatTurnTransition { state, effects: Vec::new(), rejected: Some(rejected) }
}

fn accept(state: ChatTurnLifecycle, effects: Vec<ChatTurnEffect>) -> ChatTurnTransition {
    ChatTurnTransition { state, effects, rejected: None }
}

fn pool_has_room(pool: &ChatTurnPool, bytes: f64) -> bool {
    pool.turns < pool.max_turns && bytes <= pool.max_bytes - pool.bytes
}

fn refund(pool: ChatTurnPoolName, slot: ChatTurnSlot) -> Option<ChatTurnEffect> {
    match slot {
        ChatTurnSlot::Lease(bytes) => Some(ChatTurnEffect::Budget { pool, turns: -1.0, bytes: -bytes }),
        ChatTurnSlot::None => None,
    }
}

/// `holdsChatTurnAuthority`: whether this turn may still start work.
pub fn holds_chat_turn_authority(state: &ChatTurnLifecycle) -> bool {
    state.authority == Authority::Active
}

/// `isChatTurnReadyForHandoff`: whether generation may take over from this lease.
pub fn is_chat_turn_ready_for_handoff(state: &ChatTurnLifecycle) -> bool {
    state.authority == Authority::Active && state.preparation == Preparation::Settled
}

/// `canPrepareChatTurnSkill`: whether a prepared skill could still be recorded.
pub fn can_prepare_chat_turn_skill(state: &ChatTurnLifecycle) -> bool {
    state.authority == Authority::Active
        && state.registration == Registration::None
        && matches!(state.skill, ChatTurnSlot::Lease(_))
        && !state.skill_prepared
}

/// `chatTurnSkillBytes`: bytes the generation takes over if registration succeeds.
pub fn chat_turn_skill_bytes(state: &ChatTurnLifecycle) -> Option<f64> {
    match state.skill {
        ChatTurnSlot::Lease(bytes) => Some(bytes),
        ChatTurnSlot::None => None,
    }
}

/// Revoked, settled and out of registration: the lease has no reason to exist.
fn finish(state: ChatTurnLifecycle, mut effects: Vec<ChatTurnEffect>) -> ChatTurnTransition {
    if state.authority == Authority::Active
        || state.preparation == Preparation::Pending
        || state.registration == Registration::Registering
    {
        return accept(state, effects);
    }
    effects.extend(refund(ChatTurnPoolName::Skill, state.skill));
    effects.extend(refund(ChatTurnPoolName::Append, state.append));
    effects.push(ChatTurnEffect::Finalize);
    accept(ChatTurnLifecycle { append: ChatTurnSlot::None, skill: ChatTurnSlot::None, ..state }, effects)
}

/// `Number.isSafeInteger`.
fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// `transitionChatTurn`.
pub fn transition_chat_turn(state: ChatTurnLifecycle, event: ChatTurnEvent) -> ChatTurnTransition {
    let reservations_open = state.authority == Authority::Active && state.registration == Registration::None;
    match event {
        ChatTurnEvent::ReserveAppend { bytes, pool } => {
            if !reservations_open
                || matches!(state.append, ChatTurnSlot::Lease(_))
                || !is_safe_integer(bytes)
                || bytes < 0.0
            {
                return reject(state, ChatTurnRejection::Unavailable);
            }
            if !pool_has_room(&pool, bytes) {
                return reject(state, ChatTurnRejection::Capacity);
            }
            accept(
                ChatTurnLifecycle { append: ChatTurnSlot::Lease(bytes), ..state },
                vec![ChatTurnEffect::Budget { pool: ChatTurnPoolName::Append, turns: 1.0, bytes }],
            )
        }
        ChatTurnEvent::ReserveSkill { bytes, pool } => {
            if !reservations_open || matches!(state.skill, ChatTurnSlot::Lease(_)) {
                return reject(state, ChatTurnRejection::Unavailable);
            }
            if !pool_has_room(&pool, bytes) {
                return reject(state, ChatTurnRejection::Capacity);
            }
            accept(
                ChatTurnLifecycle { skill: ChatTurnSlot::Lease(bytes), ..state },
                vec![ChatTurnEffect::Budget { pool: ChatTurnPoolName::Skill, turns: 1.0, bytes }],
            )
        }
        ChatTurnEvent::PrepareSkill { bytes } => {
            let ChatTurnSlot::Lease(held) = state.skill else {
                return reject(state, ChatTurnRejection::Unavailable);
            };
            if !can_prepare_chat_turn_skill(&state) {
                return reject(state, ChatTurnRejection::Unavailable);
            }
            if bytes > held {
                return reject(state, ChatTurnRejection::Capacity);
            }
            accept(
                ChatTurnLifecycle { skill: ChatTurnSlot::Lease(bytes), skill_prepared: true, ..state },
                vec![ChatTurnEffect::Budget { pool: ChatTurnPoolName::Skill, turns: 0.0, bytes: bytes - held }],
            )
        }
        ChatTurnEvent::Settle { retain_append } => {
            if state.preparation == Preparation::Settled {
                return reject(state, ChatTurnRejection::Ignored);
            }
            let next = ChatTurnLifecycle {
                preparation: Preparation::Settled,
                append: if retain_append { state.append } else { ChatTurnSlot::None },
                ..state
            };
            let effects = if retain_append {
                Vec::new()
            } else {
                refund(ChatTurnPoolName::Append, state.append).into_iter().collect()
            };
            finish(next, effects)
        }
        ChatTurnEvent::Revoke => {
            if state.authority == Authority::Revoked {
                return reject(state, ChatTurnRejection::Ignored);
            }
            finish(ChatTurnLifecycle { authority: Authority::Revoked, ..state }, vec![ChatTurnEffect::Revoked])
        }
        ChatTurnEvent::BeginRegistration => {
            if !is_chat_turn_ready_for_handoff(&state) || state.registration == Registration::Registering {
                return reject(state, ChatTurnRejection::Unavailable);
            }
            accept(ChatTurnLifecycle { registration: Registration::Registering, ..state }, Vec::new())
        }
        ChatTurnEvent::RegistrationSucceeded => {
            if state.registration != Registration::Registering {
                return reject(state, ChatTurnRejection::Ignored);
            }
            // The generation now holds the skill bytes; only its custody refunds them.
            let effects = if state.authority == Authority::Active { vec![ChatTurnEffect::Revoked] } else { Vec::new() };
            finish(
                ChatTurnLifecycle {
                    authority: Authority::Revoked,
                    registration: Registration::None,
                    skill: ChatTurnSlot::None,
                    ..state
                },
                effects,
            )
        }
        ChatTurnEvent::RegistrationFailed => {
            if state.registration != Registration::Registering {
                return reject(state, ChatTurnRejection::Ignored);
            }
            finish(ChatTurnLifecycle { registration: Registration::None, ..state }, Vec::new())
        }
    }
}

/// `ChatTurnSkillCustody`: who owes the refund for a skill reservation once handoff starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatTurnSkillCustody {
    /// `lease`.
    Lease,
    /// `lease_release_requested`.
    LeaseReleaseRequested,
    /// `generation`.
    Generation,
    /// `returned`.
    Returned,
    /// `released`.
    Released,
}

/// `ChatTurnSkillCustodyEvent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatTurnSkillCustodyEvent {
    /// `release-requested`.
    ReleaseRequested,
    /// `transferred`.
    Transferred,
    /// `registration-failed`.
    RegistrationFailed,
}

/// `transitionChatTurnSkillCustody`: the next custody and whether it refunds now.
pub fn transition_chat_turn_skill_custody(
    custody: ChatTurnSkillCustody,
    event: ChatTurnSkillCustodyEvent,
) -> (ChatTurnSkillCustody, bool) {
    use ChatTurnSkillCustody as C;
    match event {
        ChatTurnSkillCustodyEvent::ReleaseRequested => match custody {
            C::Lease => (C::LeaseReleaseRequested, false),
            C::Generation => (C::Released, true),
            other => (other, false),
        },
        ChatTurnSkillCustodyEvent::Transferred => match custody {
            C::Lease => (C::Generation, false),
            C::LeaseReleaseRequested => (C::Released, true),
            other => (other, false),
        },
        ChatTurnSkillCustodyEvent::RegistrationFailed => match custody {
            C::Lease | C::LeaseReleaseRequested => (C::Returned, false),
            other => (other, false),
        },
    }
}
