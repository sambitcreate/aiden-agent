//! port-of: renderer/shared/bot-sprite.test.ts

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_json::{Value, parse};
use aiden_shared::bots::activity::BotActivityPhase;
use aiden_shared::bots::bot_types::{BOT_AVATAR_COLORS, BOT_AVATAR_SHAPES, BotAvatarActivityInput};
use aiden_shared::bots::sprite::{
    BOT_SPRITE_BODIES, BOT_SPRITE_GRID_SIZE, BOT_SPRITE_SMALL_GLINT_HEX, BOT_SPRITE_SMALL_MAX_PX, BOT_SPRITE_VIEWBOX,
    BotAvatarSettler, BotAvatarSettlerTimers, BotAvatarState, bot_avatar_ends_quietly, bot_avatar_target,
    bot_sprite_grid, bot_sprite_is_small, bot_sprite_rows, bot_sprite_tones, create_bot_avatar_settler,
};

fn contract() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../protocol/aiden-remote/v1/fixtures/contract.json");
    let text = std::fs::read_to_string(path).expect("contract fixture");
    parse(&text).expect("contract json")
}

fn sprite_fixture() -> Value {
    contract().get("botAvatarSprite").cloned().expect("botAvatarSprite fixture")
}

fn shape_from_str(shape: &str) -> aiden_shared::bots::bot_types::BotAvatarShape {
    aiden_shared::bots::bot_types::BotAvatarShape::parse(shape).expect("shape")
}

fn color_from_str(color: &str) -> aiden_shared::bots::bot_types::BotAvatarColor {
    aiden_shared::bots::bot_types::BotAvatarColor::parse(color).expect("color")
}

/// ts: geometry constants match
#[test]
fn geometry_constants_match() {
    let fixture = sprite_fixture();
    assert_eq!(fixture.get("gridSize").and_then(Value::as_f64), Some(BOT_SPRITE_GRID_SIZE as f64));
    assert_eq!(fixture.get("viewBox").and_then(Value::as_f64), Some(BOT_SPRITE_VIEWBOX));
    assert_eq!(fixture.get("smallMaxPx").and_then(Value::as_f64), Some(BOT_SPRITE_SMALL_MAX_PX));
    let glint = fixture.get("smallGlintHex").and_then(Value::as_str).unwrap_or_default();
    assert_eq!(BOT_SPRITE_SMALL_GLINT_HEX.to_uppercase(), glint.to_uppercase());
}

/// ts: every shape's body bits and every colour's tones match
#[test]
fn every_shapes_body_bits_and_every_colours_tones_match() {
    let fixture = sprite_fixture();
    let bodies = fixture.get("bodies").and_then(Value::as_object).expect("bodies");
    let mut fixture_shapes: Vec<&str> = bodies.keys().map(String::as_str).collect();
    fixture_shapes.sort_unstable();
    let mut shapes: Vec<&str> = BOT_AVATAR_SHAPES.to_vec();
    shapes.sort_unstable();
    assert_eq!(fixture_shapes, shapes);
    for shape in BOT_AVATAR_SHAPES {
        let actual =
            BOT_SPRITE_BODIES.iter().find(|(name, _)| *name == shape).map(|(_, body)| *body).expect("sprite body");
        let expected = bodies.get(shape).and_then(Value::as_str).expect("fixture body");
        assert_eq!(actual, expected, "{shape}");
    }
    let tones = fixture.get("tones").and_then(Value::as_object).expect("tones");
    let mut fixture_colors: Vec<&str> = tones.keys().map(String::as_str).collect();
    fixture_colors.sort_unstable();
    let mut colors: Vec<&str> = BOT_AVATAR_COLORS.to_vec();
    colors.sort_unstable();
    assert_eq!(fixture_colors, colors);
    for color in BOT_AVATAR_COLORS {
        let expected_object = tones.get(color).and_then(Value::as_object).expect("fixture tones");
        let expected: BTreeMap<String, String> = expected_object
            .iter()
            .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_uppercase()))
            .collect();
        let actual_tones = bot_sprite_tones(color_from_str(color));
        let actual: BTreeMap<String, String> = [
            ("tint", actual_tones.tint),
            ("shade", actual_tones.shade),
            ("deep", actual_tones.deep),
            ("light", actual_tones.light),
            ("markLight", actual_tones.mark_light),
            ("markDark", actual_tones.mark_dark),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_uppercase()))
        .collect();
        assert_eq!(actual, expected, "{color}");
    }
}

/// ts: the expanded full and small grids match cell for cell
#[test]
fn the_expanded_full_and_small_grids_match_cell_for_cell() {
    let fixture = sprite_fixture();
    let grids = fixture.get("grids").and_then(Value::as_object).expect("grids");
    for shape in BOT_AVATAR_SHAPES {
        let expected = grids.get(shape).and_then(Value::as_object).expect("shape grids");
        let strings = |key: &str| -> Vec<String> {
            expected
                .get(key)
                .and_then(Value::as_array)
                .map(|rows| rows.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default()
        };
        assert_eq!(bot_sprite_grid(shape_from_str(shape), false), strings("full"), "{shape} full");
        assert_eq!(bot_sprite_grid(shape_from_str(shape), true), strings("small"), "{shape} small");
    }
}

/// ts: the small cut drops highlight cells and starts at the contract's threshold
#[test]
fn the_small_cut_drops_highlight_cells_and_starts_at_the_contracts_threshold() {
    let fixture = sprite_fixture();
    let small_max = fixture.get("smallMaxPx").and_then(Value::as_f64).unwrap_or(24.0);
    assert!(bot_sprite_is_small(small_max));
    assert!(!bot_sprite_is_small(small_max + 1.0));
    for shape in BOT_AVATAR_SHAPES {
        let full = bot_sprite_grid(shape_from_str(shape), false).join("");
        let small = bot_sprite_grid(shape_from_str(shape), true).join("");
        assert!(full.contains('h'), "{shape} full has highlights");
        assert!(!small.contains('h'), "{shape} small has none");
    }
}

/// ts: merged rectangles cover exactly the grid's filled cells
#[test]
fn merged_rectangles_cover_exactly_the_grids_filled_cells() {
    let cell = BOT_SPRITE_VIEWBOX / BOT_SPRITE_GRID_SIZE as f64;
    for shape in BOT_AVATAR_SHAPES {
        let grid = bot_sprite_grid(shape_from_str(shape), false);
        let mut painted: Vec<Vec<char>> = grid.iter().map(|row| row.chars().map(|_| '.').collect()).collect();
        for row in bot_sprite_rows(&grid) {
            for run in row.runs {
                let mut y = run.y;
                while y < run.y + run.height {
                    let mut x = run.x;
                    while x < run.x + run.width {
                        let gx = (x / cell).round() as usize;
                        let gy = (y / cell).round() as usize;
                        assert_eq!(painted[gy][gx], '.', "{shape} cell {gx},{gy} painted twice");
                        painted[gy][gx] = run.cell;
                        x += cell;
                    }
                    y += cell;
                }
            }
        }
        let painted: Vec<String> = painted.into_iter().map(|row| row.into_iter().collect()).collect();
        assert_eq!(painted, grid, "{shape}");
    }
}

fn activity(session: Option<&str>, phase: Option<BotActivityPhase>) -> BotAvatarActivityInput {
    BotAvatarActivityInput {
        session: session.map(str::to_owned),
        phase: phase.map(|phase| phase.as_str().to_owned()),
        ..Default::default()
    }
}

/// ts: a running turn acts out its live phase
#[test]
fn a_running_turn_acts_out_its_live_phase() {
    assert_eq!(bot_avatar_target(&activity(Some("running"), Some(BotActivityPhase::Thinking))).as_str(), "thinking");
    assert_eq!(bot_avatar_target(&activity(Some("running"), Some(BotActivityPhase::Searching))).as_str(), "reading");
    assert_eq!(bot_avatar_target(&activity(Some("running"), Some(BotActivityPhase::Command))).as_str(), "tool");
    assert_eq!(bot_avatar_target(&activity(Some("running"), Some(BotActivityPhase::Editing))).as_str(), "editing");
    assert_eq!(bot_avatar_target(&activity(Some("running"), Some(BotActivityPhase::Writing))).as_str(), "writing");
    assert_eq!(bot_avatar_target(&activity(Some("running"), Some(BotActivityPhase::Routine))).as_str(), "tool");
    assert_eq!(bot_avatar_target(&activity(Some("running"), Some(BotActivityPhase::Tidying))).as_str(), "thinking");
}

/// ts: a running turn without a known phase reads as thinking
#[test]
fn a_running_turn_without_a_known_phase_reads_as_thinking() {
    assert_eq!(bot_avatar_target(&activity(Some("running"), None)).as_str(), "thinking");
    assert_eq!(bot_avatar_target(&activity(Some("running"), None)).as_str(), "thinking");
}

/// ts: getting ready for a turn reads as thinking
#[test]
fn getting_ready_for_a_turn_reads_as_thinking() {
    assert_eq!(bot_avatar_target(&activity(Some("running"), Some(BotActivityPhase::Preparing))).as_str(), "thinking");
}

/// ts: anything waiting on the person wins over the turn's phase
#[test]
fn anything_waiting_on_the_person_wins_over_the_turns_phase() {
    let mut input = activity(Some("running"), Some(BotActivityPhase::Command));
    input.awaiting_person = true;
    assert_eq!(bot_avatar_target(&input).as_str(), "waiting");
    let mut idle = activity(Some("idle"), None);
    idle.awaiting_person = true;
    assert_eq!(bot_avatar_target(&idle).as_str(), "waiting");
    let mut error = activity(Some("model_error"), None);
    error.awaiting_person = true;
    assert_eq!(bot_avatar_target(&error).as_str(), "waiting");
}

/// ts: failed sessions point at error and resting ones at idle
#[test]
fn failed_sessions_point_at_error_and_resting_ones_at_idle() {
    assert_eq!(bot_avatar_target(&activity(Some("model_error"), None)).as_str(), "error");
    assert_eq!(bot_avatar_target(&activity(Some("interrupted"), None)).as_str(), "error");
    assert_eq!(bot_avatar_target(&activity(Some("needs_model"), None)).as_str(), "error");
    assert_eq!(bot_avatar_target(&activity(Some("idle"), None)).as_str(), "idle");
    assert_eq!(bot_avatar_target(&activity(Some("paused"), None)).as_str(), "idle");
    assert_eq!(bot_avatar_target(&BotAvatarActivityInput::default()).as_str(), "idle");
}

/// ts: a turn that failed points at error once the session rests, but a new turn wins
#[test]
fn a_turn_that_failed_points_at_error_once_the_session_rests_but_a_new_turn_wins() {
    let mut idle = activity(Some("idle"), None);
    idle.failed = true;
    assert_eq!(bot_avatar_target(&idle).as_str(), "error");
    let mut running = activity(Some("running"), Some(BotActivityPhase::Writing));
    running.failed = true;
    assert_eq!(bot_avatar_target(&running).as_str(), "writing");
}

/// ts: a turn the person stopped, or a paused Bot, ends quietly
#[test]
fn a_turn_the_person_stopped_or_a_paused_bot_ends_quietly() {
    let mut stopped = activity(Some("idle"), None);
    stopped.stopped = true;
    assert!(bot_avatar_ends_quietly(&stopped));
    assert!(bot_avatar_ends_quietly(&activity(Some("paused"), None)));
}

/// ts: a turn that simply finished or failed does not
#[test]
fn a_turn_that_simply_finished_or_failed_does_not() {
    assert!(!bot_avatar_ends_quietly(&activity(Some("idle"), None)));
    let mut failed = activity(Some("idle"), None);
    failed.failed = true;
    assert!(!bot_avatar_ends_quietly(&failed));
    assert!(!bot_avatar_ends_quietly(&BotAvatarActivityInput::default()));
}

/// ts: a session that failed after a Stop still shows its error
#[test]
fn a_session_that_failed_after_a_stop_still_shows_its_error() {
    for session in ["interrupted", "model_error", "needs_model"] {
        let mut input = activity(Some(session), None);
        input.stopped = true;
        assert!(!bot_avatar_ends_quietly(&input), "{session}");
        let harness = settler_harness(None);
        harness.settler.update(BotAvatarState::Writing, false);
        harness.advance(300);
        harness.settler.update(bot_avatar_target(&input), bot_avatar_ends_quietly(&input));
        assert_eq!(harness.settler.current(), BotAvatarState::Error, "{session}");
        harness.advance(2_000);
        assert_eq!(
            harness.shown(),
            vec![BotAvatarState::Writing, BotAvatarState::Error, BotAvatarState::Idle],
            "{session}"
        );
    }
}

struct FakeClock {
    state: RefCell<FakeClockState>,
}

struct FakeClockState {
    now: u64,
    next_id: u64,
    pending: Vec<(u64, u64, Box<dyn FnOnce()>)>,
}

impl FakeClock {
    fn new() -> Rc<Self> {
        Rc::new(Self { state: RefCell::new(FakeClockState { now: 0, next_id: 0, pending: Vec::new() }) })
    }

    fn advance(&self, ms: u64) {
        let until = self.state.borrow().now + ms;
        loop {
            let next = {
                let state = self.state.borrow();
                state
                    .pending
                    .iter()
                    .enumerate()
                    .filter(|(_, (at, _, _))| *at <= until)
                    .min_by_key(|(_, (at, id, _))| (*at, *id))
                    .map(|(index, (at, _, _))| (index, *at))
            };
            let Some((index, at)) = next else { break };
            let callback = {
                let mut state = self.state.borrow_mut();
                let (_, _, callback) = state.pending.remove(index);
                state.now = at;
                callback
            };
            callback();
        }
        self.state.borrow_mut().now = until;
    }
}

impl BotAvatarSettlerTimers for FakeClock {
    fn set_timeout(&self, callback: Box<dyn FnOnce()>, ms: u64) -> u64 {
        let mut state = self.state.borrow_mut();
        state.next_id += 1;
        let id = state.next_id;
        let at = state.now + ms;
        state.pending.push((at, id, callback));
        id
    }

    fn clear_timeout(&self, handle: u64) {
        self.state.borrow_mut().pending.retain(|(_, id, _)| *id != handle);
    }
}

struct SettlerHarness {
    settler: BotAvatarSettler,
    shown_states: Rc<RefCell<Vec<BotAvatarState>>>,
    clock: Rc<FakeClock>,
}

impl SettlerHarness {
    fn advance(&self, ms: u64) {
        self.clock.advance(ms);
    }

    fn shown(&self) -> Vec<BotAvatarState> {
        self.shown_states.borrow().clone()
    }
}

fn settler_harness(initial: Option<BotAvatarState>) -> SettlerHarness {
    let clock = FakeClock::new();
    let shown_states = Rc::new(RefCell::new(Vec::new()));
    let shown_capture = Rc::clone(&shown_states);
    let timers: Rc<dyn BotAvatarSettlerTimers> = clock.clone();
    let on_change = Rc::new(move |state: BotAvatarState| shown_capture.borrow_mut().push(state));
    let settler = create_bot_avatar_settler(timers, on_change, initial, None, None);
    SettlerHarness { settler, shown_states, clock }
}

/// ts: a working state appears only after the debounce
#[test]
fn a_working_state_appears_only_after_the_debounce() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Thinking, false);
    harness.advance(200);
    assert_eq!(harness.settler.current(), BotAvatarState::Idle);
    harness.advance(60);
    assert_eq!(harness.settler.current(), BotAvatarState::Thinking);
    assert_eq!(harness.shown(), vec![BotAvatarState::Thinking]);
}

/// ts: a quick burst of phases shows only the one that lasts
#[test]
fn a_quick_burst_of_phases_shows_only_the_one_that_lasts() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Thinking, false);
    harness.advance(300);
    harness.settler.update(BotAvatarState::Tool, false);
    harness.advance(100);
    harness.settler.update(BotAvatarState::Reading, false);
    harness.advance(100);
    harness.settler.update(BotAvatarState::Writing, false);
    harness.advance(300);
    assert_eq!(harness.shown(), vec![BotAvatarState::Thinking, BotAvatarState::Writing]);
}

/// ts: finished work shows done at once, then rests
#[test]
fn finished_work_shows_done_at_once_then_rests() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Writing, false);
    harness.advance(300);
    harness.settler.update(BotAvatarState::Idle, false);
    assert_eq!(harness.settler.current(), BotAvatarState::Done);
    harness.advance(1_400);
    assert_eq!(harness.settler.current(), BotAvatarState::Done);
    harness.advance(200);
    assert_eq!(harness.shown(), vec![BotAvatarState::Writing, BotAvatarState::Done, BotAvatarState::Idle]);
}

/// ts: a failed turn shows error, then rests
#[test]
fn a_failed_turn_shows_error_then_rests() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Tool, false);
    harness.advance(300);
    harness.settler.update(BotAvatarState::Error, false);
    harness.advance(2_000);
    assert_eq!(harness.shown(), vec![BotAvatarState::Tool, BotAvatarState::Error, BotAvatarState::Idle]);
}

/// ts: a stopped or paused turn rests at once, with no done moment
#[test]
fn a_stopped_or_paused_turn_rests_at_once_with_no_done_moment() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Writing, false);
    harness.advance(300);
    harness.settler.update(BotAvatarState::Idle, true);
    assert_eq!(harness.settler.current(), BotAvatarState::Idle);
    harness.advance(2_000);
    assert_eq!(harness.shown(), vec![BotAvatarState::Writing, BotAvatarState::Idle]);
}

/// ts: a stop that lands during the done moment cuts it short
#[test]
fn a_stop_that_lands_during_the_done_moment_cuts_it_short() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Thinking, false);
    harness.advance(300);
    harness.settler.update(BotAvatarState::Idle, false);
    harness.advance(200);
    harness.settler.update(BotAvatarState::Idle, true);
    assert_eq!(harness.settler.current(), BotAvatarState::Idle);
    harness.advance(2_000);
    assert_eq!(harness.shown(), vec![BotAvatarState::Thinking, BotAvatarState::Done, BotAvatarState::Idle]);
}

/// ts: a quiet end before the debounce shows nothing
#[test]
fn a_quiet_end_before_the_debounce_shows_nothing() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Thinking, false);
    harness.advance(100);
    harness.settler.update(BotAvatarState::Idle, true);
    harness.advance(2_000);
    assert_eq!(harness.shown(), Vec::<BotAvatarState>::new());
}

/// ts: a failure reported just after the turn ended turns the done moment into error
#[test]
fn a_failure_reported_just_after_the_turn_ended_turns_the_done_moment_into_error() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Tool, false);
    harness.advance(300);
    harness.settler.update(BotAvatarState::Idle, false);
    harness.advance(100);
    harness.settler.update(BotAvatarState::Error, false);
    assert_eq!(harness.settler.current(), BotAvatarState::Error);
    harness.advance(1_400);
    assert_eq!(harness.settler.current(), BotAvatarState::Error);
    harness.advance(200);
    assert_eq!(
        harness.shown(),
        vec![BotAvatarState::Tool, BotAvatarState::Done, BotAvatarState::Error, BotAvatarState::Idle]
    );
}

/// ts: work too short to show leaves the face idle
#[test]
fn work_too_short_to_show_leaves_the_face_idle() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Thinking, false);
    harness.advance(100);
    harness.settler.update(BotAvatarState::Idle, false);
    harness.advance(2_000);
    assert_eq!(harness.shown(), Vec::<BotAvatarState>::new());
}

/// ts: a Bot that opens already failed stays idle
#[test]
fn a_bot_that_opens_already_failed_stays_idle() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Error, false);
    harness.advance(2_000);
    assert_eq!(harness.shown(), Vec::<BotAvatarState>::new());
    assert_eq!(harness.settler.current(), BotAvatarState::Idle);
}

/// ts: a short turn started during the done moment still returns to idle
#[test]
fn a_short_turn_started_during_the_done_moment_still_returns_to_idle() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Thinking, false);
    harness.advance(300);
    harness.settler.update(BotAvatarState::Idle, false);
    harness.advance(500);
    harness.settler.update(BotAvatarState::Thinking, false);
    harness.advance(100);
    harness.settler.update(BotAvatarState::Idle, false);
    harness.advance(2_000);
    assert_eq!(harness.shown(), vec![BotAvatarState::Thinking, BotAvatarState::Done, BotAvatarState::Idle]);
}

/// ts: an avatar mounted mid-turn shows the turn without waiting
#[test]
fn an_avatar_mounted_mid_turn_shows_the_turn_without_waiting() {
    let harness = settler_harness(Some(BotAvatarState::Reading));
    assert_eq!(harness.settler.current(), BotAvatarState::Reading);
    harness.settler.update(BotAvatarState::Reading, false);
    harness.advance(500);
    assert_eq!(harness.shown(), Vec::<BotAvatarState>::new());
}

/// ts: dispose cancels a pending change
#[test]
fn dispose_cancels_a_pending_change() {
    let harness = settler_harness(None);
    harness.settler.update(BotAvatarState::Thinking, false);
    harness.settler.dispose();
    harness.advance(1_000);
    assert_eq!(harness.shown(), Vec::<BotAvatarState>::new());
}
