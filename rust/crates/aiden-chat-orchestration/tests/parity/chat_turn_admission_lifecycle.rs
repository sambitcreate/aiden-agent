//! port-of: main/services/chat-turn-admission-lifecycle.test.ts

use std::sync::Arc;

use aiden_chat_orchestration::admission::{
    ChatTurnAdmission, ChatTurnAdmissionOptions, ChatTurnEffect, ChatTurnError, ChatTurnEvent, ChatTurnLifecycle,
    ChatTurnPool, ChatTurnRejection, ChatTurnSkillCustody, ChatTurnSkillCustodyEvent, FORMATTED_INVOCATION_BYTES,
    INITIAL_CHAT_TURN_LIFECYCLE, LeaseTimerId, LeaseTimers, PreparedSkillInvocation, SkillReservationRelease,
    transition_chat_turn, transition_chat_turn_skill_custody,
};
use aiden_shared::skill_provenance::SkillProvenanceV1;

const ROOMY: ChatTurnPool = ChatTurnPool { turns: 0.0, bytes: 0.0, max_turns: 4.0, max_bytes: 100.0 };

fn run(events: &[ChatTurnEvent], from: ChatTurnLifecycle) -> (ChatTurnLifecycle, Vec<String>) {
    let mut state = from;
    let mut effects = Vec::new();
    for event in events {
        let next = transition_chat_turn(state, *event);
        state = next.state;
        for effect in &next.effects {
            effects.push(match effect {
                ChatTurnEffect::Budget { pool, turns, bytes } => {
                    format!("{}:{turns}:{bytes}", pool.as_str())
                }
                ChatTurnEffect::Revoked => "revoked".to_owned(),
                ChatTurnEffect::Finalize => "finalize".to_owned(),
            });
        }
    }
    (state, effects)
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// ts: expiry before settlement refunds nothing until the admitted work settles
#[test]
fn expiry_before_settlement_refunds_nothing_until_the_admitted_work_settles() {
    let revoked = run(
        &[ChatTurnEvent::ReserveAppend { bytes: 10.0, pool: ROOMY }, ChatTurnEvent::Revoke],
        INITIAL_CHAT_TURN_LIFECYCLE,
    );
    assert_eq!(revoked.1, strings(&["append:1:10", "revoked"]));
    assert_eq!(
        run(&[ChatTurnEvent::Settle { retain_append: false }], revoked.0).1,
        strings(&["append:-1:-10", "finalize"]),
    );
}

/// ts: a retained receipt is refunded only when its lease ends
#[test]
fn a_retained_receipt_is_refunded_only_when_its_lease_ends() {
    let settled = run(
        &[ChatTurnEvent::ReserveAppend { bytes: 10.0, pool: ROOMY }, ChatTurnEvent::Settle { retain_append: true }],
        INITIAL_CHAT_TURN_LIFECYCLE,
    );
    assert_eq!(settled.1, strings(&["append:1:10"]));
    assert_eq!(run(&[ChatTurnEvent::Revoke], settled.0).1, strings(&["revoked", "append:-1:-10", "finalize"]));
}

/// ts: registration succeeding moves the skill charge out of the lease
#[test]
fn registration_succeeding_moves_the_skill_charge_out_of_the_lease() {
    let registering = run(
        &[
            ChatTurnEvent::ReserveSkill { bytes: 50.0, pool: ROOMY },
            ChatTurnEvent::PrepareSkill { bytes: 20.0 },
            ChatTurnEvent::Settle { retain_append: false },
            ChatTurnEvent::BeginRegistration,
        ],
        INITIAL_CHAT_TURN_LIFECYCLE,
    );
    assert_eq!(registering.1, strings(&["skill:1:50", "skill:0:-30"]));
    assert_eq!(
        run(&[ChatTurnEvent::RegistrationSucceeded], registering.0).1,
        strings(&["revoked", "finalize"]),
        "The lease does not refund bytes the generation now holds",
    );
}

/// ts: a revoke during registration waits for its outcome
#[test]
fn a_revoke_during_registration_waits_for_its_outcome() {
    let registering = run(
        &[
            ChatTurnEvent::ReserveSkill { bytes: 50.0, pool: ROOMY },
            ChatTurnEvent::Settle { retain_append: false },
            ChatTurnEvent::BeginRegistration,
        ],
        INITIAL_CHAT_TURN_LIFECYCLE,
    )
    .0;
    let revoked = run(&[ChatTurnEvent::Revoke], registering);
    assert_eq!(revoked.1, strings(&["revoked"]));
    assert_eq!(
        run(&[ChatTurnEvent::RegistrationFailed], revoked.0).1,
        strings(&["skill:-1:-50", "finalize"]),
        "With no generation, the lease still holds the charge and refunds it",
    );
    assert_eq!(run(&[ChatTurnEvent::RegistrationSucceeded], revoked.0).1, strings(&["finalize"]));
}

/// ts: slots are frozen during registration so custody bytes cannot go stale
#[test]
fn slots_are_frozen_during_registration_so_custody_bytes_cannot_go_stale() {
    let registering = run(
        &[
            ChatTurnEvent::ReserveSkill { bytes: 50.0, pool: ROOMY },
            ChatTurnEvent::Settle { retain_append: false },
            ChatTurnEvent::BeginRegistration,
        ],
        INITIAL_CHAT_TURN_LIFECYCLE,
    )
    .0;
    for event in [
        ChatTurnEvent::PrepareSkill { bytes: 1.0 },
        ChatTurnEvent::ReserveAppend { bytes: 1.0, pool: ROOMY },
        ChatTurnEvent::BeginRegistration,
    ] {
        assert_eq!(transition_chat_turn(registering, event).rejected, Some(ChatTurnRejection::Unavailable));
    }
}

/// ts: handoff needs live authority and settled preparation
#[test]
fn handoff_needs_live_authority_and_settled_preparation() {
    assert_eq!(
        transition_chat_turn(INITIAL_CHAT_TURN_LIFECYCLE, ChatTurnEvent::BeginRegistration).rejected,
        Some(ChatTurnRejection::Unavailable),
    );
    let settled_then_revoked =
        run(&[ChatTurnEvent::Settle { retain_append: false }, ChatTurnEvent::Revoke], INITIAL_CHAT_TURN_LIFECYCLE).0;
    assert_eq!(
        transition_chat_turn(settled_then_revoked, ChatTurnEvent::BeginRegistration).rejected,
        Some(ChatTurnRejection::Unavailable),
    );
}

/// ts: reservations reject malformed bytes and full pools without a charge
#[test]
fn reservations_reject_malformed_bytes_and_full_pools_without_a_charge() {
    for bytes in [-1.0, 1.5, f64::NAN, 9_007_199_254_740_992.0] {
        assert_eq!(
            transition_chat_turn(INITIAL_CHAT_TURN_LIFECYCLE, ChatTurnEvent::ReserveAppend { bytes, pool: ROOMY })
                .rejected,
            Some(ChatTurnRejection::Unavailable),
        );
    }
    for pool in [ChatTurnPool { turns: 4.0, ..ROOMY }, ChatTurnPool { bytes: 91.0, ..ROOMY }] {
        let result =
            transition_chat_turn(INITIAL_CHAT_TURN_LIFECYCLE, ChatTurnEvent::ReserveAppend { bytes: 10.0, pool });
        assert_eq!(result.rejected, Some(ChatTurnRejection::Capacity));
        assert_eq!(result.effects, Vec::new());
    }
}

/// ts: skill custody refunds at most once in every order
#[test]
fn skill_custody_refunds_at_most_once_in_every_order() {
    let events = [
        ChatTurnSkillCustodyEvent::ReleaseRequested,
        ChatTurnSkillCustodyEvent::Transferred,
        ChatTurnSkillCustodyEvent::RegistrationFailed,
    ];
    let mut orders = Vec::new();
    for a in events {
        for b in events {
            for c in events {
                orders.push([a, b, c]);
            }
        }
    }
    for start in [ChatTurnSkillCustody::Lease, ChatTurnSkillCustody::Released] {
        for order in &orders {
            let mut custody = start;
            let mut refunds = 0;
            for event in order {
                let (next, refund) = transition_chat_turn_skill_custody(custody, *event);
                custody = next;
                if refund {
                    refunds += 1;
                }
            }
            let failed_first = order.iter().position(|event| *event == ChatTurnSkillCustodyEvent::RegistrationFailed);
            let transferred = order.iter().position(|event| *event == ChatTurnSkillCustodyEvent::Transferred);
            let should_refund = start == ChatTurnSkillCustody::Lease
                && transferred.is_some()
                && failed_first.is_none_or(|failed| transferred.is_some_and(|transferred| transferred < failed))
                && order.contains(&ChatTurnSkillCustodyEvent::ReleaseRequested);
            assert_eq!(refunds, usize::from(should_refund), "{start:?}: {order:?}");
        }
    }
}

/// Timers that never fire: the generated orders below release every lease themselves.
struct NeverFiringTimers;

impl LeaseTimers for NeverFiringTimers {
    fn schedule(&self, _delay_ms: f64, _callback: Box<dyn FnOnce() + Send + Sync>) -> LeaseTimerId {
        0
    }

    fn cancel(&self, _id: LeaseTimerId) {}
}

/// Small seeded generator, so a failure names a replayable sequence.
struct Mulberry32(u32);

impl Mulberry32 {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = (self.0 ^ (self.0 >> 15)).wrapping_mul(1 | self.0);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[(self.next() * items.len() as f64).floor() as usize]
    }
}

const MAX_TURNS: f64 = 3.0;
const MAX_APPEND_BYTES: f64 = 30.0;
const CHATS: [&str; 4] = ["chat-a", "chat-b", "chat-c", "chat-d"];
const HANDOFF_MODES: [&str; 5] = ["plain", "throws", "releases", "refunds", "nested"];

fn skill_prompt() -> PreparedSkillInvocation {
    PreparedSkillInvocation {
        formatted_prompt: "x".repeat(32),
        provenance: SkillProvenanceV1 { name: "Review".to_owned(), source: "configured" },
        workspace_id: "workspace-1".to_owned(),
        user_message_id: "message-1".to_owned(),
    }
}

fn one_byte_skill() -> PreparedSkillInvocation {
    PreparedSkillInvocation { formatted_prompt: "x".to_owned(), ..skill_prompt() }
}

type Lease = aiden_chat_orchestration::admission::ChatTurnLease;

fn begin(admission: &ChatTurnAdmission, leases: &mut Vec<Lease>, index: usize, label: &str) -> Lease {
    let lease = admission.try_begin(&format!("probe-{index}"), &format!("probe-{index}"), "probe", false);
    assert!(lease.is_some(), "{label}: chat stayed occupied");
    let lease = lease.unwrap_or_else(|| unreachable!());
    leases.push(lease.clone());
    lease
}

fn end(lease: &Lease, label: &str) {
    assert_eq!(lease.release(), Ok(()), "{label}: release");
    assert_eq!(lease.settle_async_work(false), Ok(()), "{label}: settle");
}

fn assert_pool_is_whole(admission: &ChatTurnAdmission, label: &str) {
    // The owner exposes no counters, so a pool is measured the way a sender meets it. A negative
    // charge would admit more than the limit; a leaked one, less.
    let mut leases: Vec<Lease> = Vec::new();
    let ok = Ok(());

    // Append: every turn slot, then exactly the byte limit.
    for index in 0..MAX_TURNS as usize {
        let lease = begin(admission, &mut leases, index, label);
        assert_eq!(lease.reserve_append_payload(if index == 0 { MAX_APPEND_BYTES } else { 0.0 }), ok, "{label}");
    }
    let over_append = begin(admission, &mut leases, MAX_TURNS as usize, label);
    assert_eq!(over_append.reserve_append_payload(0.0), Err(ChatTurnError::AppendCapacity), "{label}: append turns");
    for lease in std::mem::take(&mut leases) {
        end(&lease, label);
    }
    let byte_probe = begin(admission, &mut leases, 0, label);
    assert_eq!(
        byte_probe.reserve_append_payload(MAX_APPEND_BYTES + 1.0),
        Err(ChatTurnError::AppendCapacity),
        "{label}: append bytes over"
    );
    assert_eq!(byte_probe.reserve_append_payload(MAX_APPEND_BYTES), ok, "{label}");
    for lease in std::mem::take(&mut leases) {
        end(&lease, label);
    }

    // Skill bytes bind before skill turns here: three slots fill the byte limit and a fourth turn
    // is still free. One byte short must refuse a fourth slot.
    let first = begin(admission, &mut leases, 0, label);
    let second = begin(admission, &mut leases, 1, label);
    let third = begin(admission, &mut leases, 2, label);
    for lease in [&first, &second, &third] {
        assert_eq!(lease.reserve_skill_preparation(), ok, "{label}");
    }
    assert_eq!(first.prepare_skill_invocation(one_byte_skill()), ok, "{label}");
    let fourth = begin(admission, &mut leases, 3, label);
    assert_eq!(
        fourth.reserve_skill_preparation(),
        Err(ChatTurnError::SkillCapacity),
        "{label}: one byte short of a slot"
    );
    end(&first, label);
    assert_eq!(fourth.reserve_skill_preparation(), ok, "{label}");

    // Shrink everything: bytes are free, so now only the turn limit can refuse.
    assert_eq!(second.prepare_skill_invocation(one_byte_skill()), ok, "{label}");
    assert_eq!(third.prepare_skill_invocation(one_byte_skill()), ok, "{label}");
    assert_eq!(fourth.prepare_skill_invocation(one_byte_skill()), ok, "{label}");
    let fifth = begin(admission, &mut leases, 4, label);
    assert_eq!(fifth.reserve_skill_preparation(), ok, "{label}");
    let sixth = begin(admission, &mut leases, 5, label);
    assert_eq!(sixth.reserve_skill_preparation(), Err(ChatTurnError::SkillCapacity), "{label}: skill turns");
    for lease in std::mem::take(&mut leases) {
        end(&lease, label);
    }
}

/// ts: generated event orders keep one owner per chat and exact pool accounting
#[test]
fn generated_event_orders_keep_one_owner_per_chat_and_exact_pool_accounting() {
    for seed in 1..=300u32 {
        let mut random = Mulberry32(seed);
        let admission = ChatTurnAdmission::with_timers(
            ChatTurnAdmissionOptions {
                max_append_turns: MAX_TURNS,
                max_append_bytes: MAX_APPEND_BYTES,
                max_prepared_turns: MAX_TURNS + 1.0,
                max_prepared_bytes: MAX_TURNS * FORMATTED_INVOCATION_BYTES,
                ..ChatTurnAdmissionOptions::default()
            },
            Arc::new(NeverFiringTimers),
        );
        let mut leases: Vec<aiden_chat_orchestration::admission::ChatTurnLease> = Vec::new();
        let mut generation_refunds: Vec<SkillReservationRelease> = Vec::new();
        let mut registrations_by_turn: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut trace: Vec<&str> = Vec::new();
        let mut turn = 0usize;
        let any_lease = |leases: &Vec<aiden_chat_orchestration::admission::ChatTurnLease>, random: &mut Mulberry32| {
            if leases.is_empty() { None } else { Some(random.pick(leases).clone()) }
        };
        let names = [
            "begin",
            "reserveAppend",
            "reserveSkill",
            "prepareSkill",
            "settle",
            "settleRetained",
            "release",
            "releaseChat",
            "refundGeneration",
            "handoff",
        ];
        for _ in 0..60 {
            let name = *random.pick(&names);
            trace.push(name);
            match name {
                "begin" => {
                    turn += 1;
                    let chat_id = (*random.pick(&CHATS)).to_owned();
                    let owner = (*random.pick(&["a", "b"])).to_owned();
                    if let Some(lease) = admission.try_begin(&chat_id, &format!("turn-{turn}"), &owner, false) {
                        leases.push(lease);
                    }
                }
                "reserveAppend" => {
                    if let Some(lease) = any_lease(&leases, &mut random) {
                        let bytes = (random.next() * 12.0).floor();
                        let _ = lease.reserve_append_payload(bytes);
                    }
                }
                "reserveSkill" => {
                    if let Some(lease) = any_lease(&leases, &mut random) {
                        let _ = lease.reserve_skill_preparation();
                    }
                }
                "prepareSkill" => {
                    if let Some(lease) = any_lease(&leases, &mut random) {
                        let _ = lease.prepare_skill_invocation(skill_prompt());
                    }
                }
                "settle" => {
                    if let Some(lease) = any_lease(&leases, &mut random) {
                        let _ = lease.settle_async_work(false);
                    }
                }
                "settleRetained" => {
                    if let Some(lease) = any_lease(&leases, &mut random) {
                        let _ = lease.settle_async_work(true);
                    }
                }
                "release" => {
                    if let Some(lease) = any_lease(&leases, &mut random) {
                        let _ = lease.release();
                    }
                }
                "releaseChat" => {
                    let chat_id = (*random.pick(&CHATS)).to_owned();
                    admission.release_chat(&chat_id);
                }
                "refundGeneration" => {
                    if !generation_refunds.is_empty() {
                        random.pick(&generation_refunds).release();
                    }
                }
                "handoff" => {
                    let Some(lease) = any_lease(&leases, &mut random) else { continue };
                    let mode = *random.pick(&HANDOFF_MODES);
                    let chat_id = lease.chat_id().to_owned();
                    let turn_id = lease.turn_id().to_owned();
                    let owner_id = lease.owner_id().to_owned();
                    let _ = admission.handoff(&chat_id, &turn_id, &owner_id, |_skill, refund| {
                        let key = lease.turn_id().to_owned();
                        *registrations_by_turn.entry(key).or_default() += 1;
                        if mode == "throws" {
                            if let Some(count) = registrations_by_turn.get_mut(lease.turn_id()) {
                                *count = count.saturating_sub(1);
                            }
                            generation_refunds.push(refund);
                            return Err("registration failed");
                        }
                        generation_refunds.push(refund.clone());
                        if mode == "releases" {
                            let _ = lease.release();
                        }
                        if mode == "refunds" {
                            refund.release();
                        }
                        if mode == "nested" {
                            let _ = admission.handoff(&chat_id, &turn_id, &owner_id, |_skill, _refund| {
                                *registrations_by_turn.entry(lease.turn_id().to_owned()).or_default() += 1;
                                Ok::<(), ()>(())
                            });
                        }
                        Ok::<(), &str>(())
                    });
                }
                _ => unreachable!(),
            }
        }

        let label = format!("seed {seed}: {}", trace.join(" "));
        for count in registrations_by_turn.values() {
            assert!(*count <= 1, "{label}");
        }
        for lease in &leases {
            end(lease, &label);
        }
        for refund in &generation_refunds {
            refund.release();
            refund.release();
        }
        for chat_id in CHATS {
            assert!(!admission.is_admitted(chat_id), "{label}");
        }
        assert_pool_is_whole(&admission, &label);
    }
}
