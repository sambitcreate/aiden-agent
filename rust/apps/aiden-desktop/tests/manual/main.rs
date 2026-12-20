//! Opt-in headless desktop performance harness for `aiden-desktop` (Wave 0, W0-2).
//!
//! Drives the real app (`aiden_desktop::App`, its `view`, `poll`, `on_key`, the command keymap,
//! the command palette and the Settings shell) through [`aiden_e2e::AppHarness`]: a temp profile,
//! a loopback fake LM Studio, a `FakeClock` for app time, offscreen Rune frames and no window.
//! Wall time is read only through the allowlisted real clock ([`aiden_e2e::Stopwatch`]).
//!
//! Workloads (plan §3.1 and W0-2):
//! - warm chat switch between two seeded chats of 50 / 500 / 2,000 messages, with 0 and 300
//!   managed worktree workspaces in the sidebar;
//! - `chat.next` (`mod+shift+]`) 20 times, both as one press plus 19 Rune auto-repeats
//!   (`rt.repeat_key`, `tx.key_repeat()` true) and as 20 fresh taps;
//! - Settings search keystrokes and `⌘K` palette open (and palette query keystrokes) over 500
//!   sidebar chats, with 0 and 300 managed worktrees.
//!
//! Every case prints one `[perf:desktop-*]` line per measurement. The numbers are informational
//! baselines, not gates: the only assertions are functional (the chat opened, the palette showed,
//! the search filtered). One timed sample is one or more `AppHarness::pump` frames (each frame
//! also advances the fake clock by 16 ms) until the workload's ready condition holds.
//!
//! Run serially, outside CI (`test = false`):
//! - Debug:   `cargo xtask test --profile manual -p aiden-desktop`
//! - Release: `cargo test --locked --profile release-quick -p aiden-desktop --test manual -- --test-threads=1 --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "opt-in perf harness fails loudly")]

use std::path::Path;

use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options, START_MS, Stopwatch};
use aiden_shell_core::route::Route;
use serde_json::{Value, json};

/// Message counts of the warm chat-switch fixtures.
const SWITCH_SIZES: [usize; 3] = [50, 500, 2_000];
/// Managed worktree counts every workload runs with (0 vs 300, plan §3.1).
const WORKTREE_COUNTS: [usize; 2] = [0, 300];
/// Timed warm switches per size (alternating between the pair).
const SWITCH_SAMPLES: usize = 20;
/// Untimed warm-up switches per size before sampling.
const SWITCH_WARMUP: usize = 4;
/// `chat.next` steps per held-key run.
const CHAT_NEXT_STEPS: usize = 20;
/// Chats in the held-key fixture: more than the steps, so a tap always has a next row.
const CHAT_NEXT_CHATS: usize = 30;
/// Sidebar chats in the Settings / palette fixture.
const CATALOG_CHATS: usize = 500;
/// Timed palette opens.
const PALETTE_SAMPLES: usize = 20;
/// ⌘K palette queries (typed one key at a time into the default command list).
const PALETTE_QUERIES: [&str; 3] = ["new chat", "settings", "toggle sidebar"];
/// Settings search queries (typed one key at a time).
const SETTINGS_QUERIES: [&str; 10] =
    ["appearance", "theme", "model", "keyboard", "privacy", "memory", "voice", "browser", "approvals", "update"];
/// Frames a workload may take before the harness gives up (a hang, not a slow frame).
const MAX_FRAMES: usize = 600;

fn build_profile() -> &'static str {
    if cfg!(debug_assertions) { "debug" } else { "optimized" }
}

fn ms(watch: &Stopwatch) -> f64 {
    watch.elapsed().as_secs_f64() * 1_000.0
}

/// `min / median / p95 / max` of `samples` (ms).
struct Stats {
    n: usize,
    min: f64,
    median: f64,
    p95: f64,
    max: f64,
}

impl Stats {
    fn of(samples: &[f64]) -> Self {
        assert!(!samples.is_empty(), "no samples");
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        let at = |num: usize, den: usize| sorted[((sorted.len() * num) / den).min(sorted.len() - 1)];
        Self { n: sorted.len(), min: sorted[0], median: at(1, 2), p95: at(95, 100), max: sorted[sorted.len() - 1] }
    }
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "n={} min_ms={:.2} median_ms={:.2} p95_ms={:.2} max_ms={:.2}",
            self.n, self.min, self.median, self.p95, self.max
        )
    }
}

fn rss_kib() -> Option<u64> {
    #[cfg(unix)]
    {
        let pid = std::process::id().to_string();
        let output = std::process::Command::new("ps").args(["-o", "rss=", "-p", &pid]).output().ok()?;
        String::from_utf8_lossy(&output.stdout).trim().parse::<u64>().ok()
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn rss_field() -> String {
    rss_kib().map_or_else(|| "rss_kib=n/a".to_owned(), |kib| format!("rss_kib={kib}"))
}

// ---------------------------------------------------------------------------------------------
// Fixture.

/// One seeded chat in the primary workspace.
struct SeedChat {
    id: String,
    title: String,
    messages: usize,
    /// Newer chats sort first in the sidebar.
    updated_at: i64,
}

/// What the relaunched profile holds besides the onboarded primary workspace.
struct Fixture {
    chats: Vec<SeedChat>,
    worktrees: usize,
}

/// Message `i` of a seeded chat: alternating user/assistant turns with a fenced code block and a
/// list on assistant turns, and on `i % 10 == 1` a completed v3 tool timeline and a text
/// attachment (the transcript manual fixture, `features/transcript/tests/manual/main.rs`).
fn seed_message(chat: &str, i: usize, at: i64) -> Value {
    let assistant = i % 2 == 1;
    let body = if assistant {
        "This response describes a measured change and its validation.\n\n```ts\nconst value = 42;\n```\n\n- Scope preserved\n- Validation complete"
    } else {
        "Please examine this synthetic fixture and explain its behavior."
    };
    let mut msg = json!({
        "id": format!("{chat}-m{i}"),
        "role": if assistant { "assistant" } else { "user" },
        "createdAt": at,
        "content": format!("Fixture message {chat}-{i}.\n\n{body}"),
    });
    if i % 10 == 1 {
        msg["timeline"] = json!({
            "version": 3,
            "generationId": format!("{chat}-g{i}"),
            "status": "completed",
            "startedAt": at,
            "finishedAt": at + 1,
            "steps": [{
                "id": format!("{chat}-s{i}"),
                "order": 0,
                "kind": "tool",
                "toolCallId": format!("{chat}-t{i}"),
                "toolName": "read_file",
                "label": "Read fixture",
                "status": "completed",
                "startedAt": at,
                "updatedAt": at + 1,
                "finishedAt": at + 1,
            }],
        });
        msg["attachments"] = json!([{
            "id": format!("{chat}-a{i}"),
            "name": "fixture.txt",
            "mimeType": "text/plain",
            "kind": "text",
            "size": 16,
            "text": "Fixture artifact",
        }]);
    }
    msg
}

fn write_private(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, format!("{}\n", serde_json::to_string(value).unwrap())).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Writes the fixture into a quit app's profile: chat files plus their index entries, and
/// `worktrees` managed worktree workspaces (each with its own empty folder) appended to the
/// workspace list, as `workspace-worktree-application-service` records them.
fn seed_profile(paths: &aiden_desktop::AppPaths, root: &Path, workspace_dir: &Path, fixture: &Fixture) {
    let chats_dir = paths.user_data.join("chats");
    let index_path = chats_dir.join("index.json");
    let mut index = read_json(&index_path).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    for chat in &fixture.chats {
        let created = chat.updated_at - 1_000;
        let messages: Vec<Value> = (0..chat.messages).map(|i| seed_message(&chat.id, i, created + i as i64)).collect();
        let entry = json!({
            "id": chat.id,
            "workspaceId": E2E_WORKSPACE_ID,
            "title": chat.title,
            "createdAt": created,
            "updatedAt": chat.updated_at,
        });
        let mut file = entry.clone();
        file["messages"] = Value::Array(messages);
        write_private(&chats_dir.join(format!("{}.json", chat.id)), &file);
        index.push(entry);
    }
    write_private(&index_path, &Value::Array(index));

    if fixture.worktrees > 0 {
        let config_path = paths.user_data.join("config.json");
        let mut config = read_json(&config_path).expect("the onboarded profile has a config.json");
        let repository = workspace_dir.to_string_lossy().into_owned();
        let workspaces = config["workspaces"].as_array_mut().expect("seeded workspaces");
        for i in 0..fixture.worktrees {
            let folder = root.join("worktrees").join(format!("perf-wt-{i:03}"));
            std::fs::create_dir_all(&folder).unwrap();
            let folder = folder.to_string_lossy().into_owned();
            workspaces.push(json!({
                "id": format!("perf-wt-{i:03}"),
                "name": format!("perf-wt-{i:03}"),
                "folderPath": folder,
                "permission": "full",
                "createdAt": START_MS,
                "updatedAt": START_MS,
                "managedWorktree": {
                    "repositoryPath": repository,
                    "worktreePath": folder,
                    "branch": format!("aiden/perf-{i:03}"),
                    "createdFromHead": "0".repeat(40),
                },
            }));
        }
        write_private(&config_path, &config);
    }
}

/// Launches over a fresh temp profile, finishes onboarding, quits, seeds `fixture` and launches
/// again, then waits until the seeded chats and worktrees are loaded.
fn launch(fixture: &Fixture) -> AppHarness {
    let mut options = Options::default().with_workspace("Perf workspace");
    options.chat_titles = false;
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    let mut app =
        app.relaunch_with(|profile| seed_profile(&profile.paths, profile.root(), &profile.workspace_dir, fixture));
    let chats = fixture.chats.len();
    let worktrees = fixture.worktrees;
    app.wait_until("the seeded chats and worktrees", move |a| {
        let s = a.state();
        s.sidebar.chats.len() >= chats && s.workspaces.iter().filter(|w| w.managed_worktree).count() == worktrees
    });
    app
}

fn chat(id: &str, messages: usize, updated_at: i64) -> SeedChat {
    SeedChat { id: id.to_owned(), title: format!("Perf {id}"), messages, updated_at }
}

fn chat_ready(app: &AppHarness, id: &str, messages: usize) -> bool {
    let s = app.state();
    s.open_chat_id() == Some(id) && s.transcript.messages.len() == messages
}

/// Pumps at least one frame, then until `ready` holds; returns the frames taken.
fn pump_until(app: &mut AppHarness, what: &str, ready: impl Fn(&AppHarness) -> bool) -> usize {
    let mut frames = 0;
    loop {
        app.pump();
        frames += 1;
        if ready(app) {
            return frames;
        }
        assert!(frames < MAX_FRAMES, "{what} was not ready after {MAX_FRAMES} frames");
    }
}

/// Navigates to `id` and times it until its transcript holds all `messages`.
fn switch_to(app: &mut AppHarness, id: &str, messages: usize) -> (f64, usize) {
    let watch = Stopwatch::start();
    let route = Route::Chat { chat_id: id.to_owned() };
    app.h.update(move |s, _| s.navigate(route));
    let frames = pump_until(app, id, |a| chat_ready(a, id, messages));
    (ms(&watch), frames)
}

// ---------------------------------------------------------------------------------------------
// Workloads.

#[test]
fn warm_chat_switch_50_500_2000_msgs_with_0_and_300_worktrees() {
    for worktrees in WORKTREE_COUNTS {
        let mut chats = Vec::new();
        for (index, size) in SWITCH_SIZES.into_iter().enumerate() {
            let at = START_MS + 10_000 * (index as i64 + 1);
            chats.push(chat(&format!("switch-{size}-a"), size, at));
            chats.push(chat(&format!("switch-{size}-b"), size, at + 1));
        }
        let mut app = launch(&Fixture { chats, worktrees });
        for size in SWITCH_SIZES {
            let a = format!("switch-{size}-a");
            let b = format!("switch-{size}-b");
            // The first open of each chat reads it from disk: logged, not part of the warm stats.
            let (cold_a, cold_frames) = switch_to(&mut app, &a, size);
            let (cold_b, _) = switch_to(&mut app, &b, size);
            for step in 0..SWITCH_WARMUP {
                let id = if step % 2 == 0 { &a } else { &b };
                switch_to(&mut app, id, size);
            }
            let mut samples = Vec::with_capacity(SWITCH_SAMPLES);
            let mut max_frames = 0;
            for step in 0..SWITCH_SAMPLES {
                let id = if step % 2 == 0 { &a } else { &b };
                let (elapsed, frames) = switch_to(&mut app, id, size);
                samples.push(elapsed);
                max_frames = max_frames.max(frames);
            }
            let elements = app.h.elements().len();
            println!(
                "[perf:desktop-chat-switch] profile={} msgs={size} worktrees={worktrees} warmup={SWITCH_WARMUP} {} \
                 frames_max={max_frames} first_open_ms={cold_a:.2} first_open_frames={cold_frames} \
                 first_open_b_ms={cold_b:.2} elements={elements} {}",
                build_profile(),
                Stats::of(&samples),
                rss_field()
            );
        }
    }
}

/// `chat.next`'s default chord (`Command+Shift+]`, `Ctrl+Shift+]` off macOS).
fn chat_next_event() -> rune::KeyEvent {
    rune::KeyEvent {
        key: rune::Key::Command(']'),
        mods: rune::Mods { shift: true, cmd: true, ..rune::Mods::default() },
    }
}

/// The chats `chat.next` steps through, in sidebar order (`SidebarModel::selectable`, what
/// `commands::step_chat` reads).
fn selectable_chats(app: &AppHarness) -> Vec<String> {
    aiden_shell::sidebar::SidebarModel::of(app.state()).selectable
}

/// Opens the first selectable chat, then sends 20 `chat.next` events (one press then
/// auto-repeats when `held`, otherwise fresh presses), timing one frame per event. Returns the
/// per-event samples and how many events changed the open chat.
fn chat_next_run(app: &mut AppHarness, held: bool) -> (Vec<f64>, usize) {
    let first = selectable_chats(app).first().cloned().expect("a selectable chat");
    switch_to(app, &first, 50);
    app.h.update(|_, tx| tx.blur());
    app.pump();
    let mut samples = Vec::with_capacity(CHAT_NEXT_STEPS);
    let mut navigations = 0;
    for step in 0..CHAT_NEXT_STEPS {
        let before = app.state().open_chat_id().map(str::to_owned);
        let watch = Stopwatch::start();
        if held && step > 0 {
            app.h.rt.repeat_key(chat_next_event());
        } else {
            app.h.rt.key(chat_next_event());
        }
        app.pump();
        samples.push(ms(&watch));
        if app.state().open_chat_id().map(str::to_owned) != before {
            navigations += 1;
        }
    }
    // Let whatever the last open chat loads finish before the next run.
    app.pump();
    (samples, navigations)
}

#[test]
fn held_key_chat_next_20_repeats_and_taps_with_0_and_300_worktrees() {
    for worktrees in WORKTREE_COUNTS {
        let chats = (0..CHAT_NEXT_CHATS)
            .map(|i| chat(&format!("next-{i:02}"), 50, START_MS + 100_000 - i as i64 * 1_000))
            .collect();
        let mut app = launch(&Fixture { chats, worktrees });
        // Warm-up: visit every chat once so the timed runs are warm switches.
        for i in 0..CHAT_NEXT_CHATS {
            switch_to(&mut app, &format!("next-{i:02}"), 50);
        }
        // A workspace group previews COLLAPSED_WORKSPACE_CHAT_LIMIT chats; "Show N more" reveals the
        // rest, so every one of the 20 steps has a next row to open.
        let hidden = CHAT_NEXT_CHATS - aiden_shell_core::sidebar::COLLAPSED_WORKSPACE_CHAT_LIMIT;
        app.click_button(&aiden_shell_core::sidebar::show_more_label(hidden));
        let selectable = selectable_chats(&app).len();
        assert!(selectable > CHAT_NEXT_STEPS, "only {selectable} selectable chats after Show more");
        for held in [true, false] {
            let (samples, navigations) = chat_next_run(&mut app, held);
            if held {
                // Before W2-3, `chat.next` has no `allow_repeat`, so the auto-repeats are dropped.
                assert!(navigations >= 1, "the held chat.next press opened no other chat");
            } else {
                assert_eq!(navigations, CHAT_NEXT_STEPS, "every chat.next tap opens the next chat");
            }
            let total: f64 = samples.iter().sum();
            println!(
                "[perf:desktop-chat-next] profile={} mode={} worktrees={worktrees} events={CHAT_NEXT_STEPS} \
                 selectable={selectable} navigations={navigations} total_ms={total:.2} {} {}",
                build_profile(),
                if held { "held(1 press + 19 rt.repeat_key)" } else { "taps(20 fresh presses)" },
                Stats::of(&samples),
                rss_field()
            );
        }
    }
}

/// Options the palette lists for its current query.
fn palette_options(app: &AppHarness) -> usize {
    app.h.by_key("command-palette-list").map_or(0, |list| app.within(&list.info.path, "option").len())
}

fn palette_open(app: &AppHarness) -> bool {
    app.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_some()
}

fn settings_nav_buttons(app: &AppHarness) -> usize {
    app.h.by_key(aiden_feature_settings::shell::NAV_KEY).map_or(0, |nav| app.within(&nav.info.path, "button").len())
}

#[test]
fn settings_search_and_command_palette_open_over_500_chats_with_0_and_300_worktrees() {
    for worktrees in WORKTREE_COUNTS {
        let chats = (0..CATALOG_CHATS)
            .map(|i| chat(&format!("catalog-{i:03}"), 1, START_MS + 1_000_000 - i as i64 * 1_000))
            .collect();
        let mut app = launch(&Fixture { chats, worktrees });
        switch_to(&mut app, "catalog-000", 1);

        // ⌘K open: press, then frames until the palette content is laid out. Escape closes it
        // (untimed) between samples; the first open is a warm-up.
        let mut opens = Vec::with_capacity(PALETTE_SAMPLES);
        let mut open_frames_max = 0;
        for sample in 0..=PALETTE_SAMPLES {
            let watch = Stopwatch::start();
            app.h.press("mod+k");
            let frames = pump_until(&mut app, "the command palette", palette_open);
            if sample > 0 {
                opens.push(ms(&watch));
                open_frames_max = open_frames_max.max(frames);
            }
            app.press("Escape");
            pump_until(&mut app, "the command palette to close", |a| !palette_open(a));
        }
        println!(
            "[perf:desktop-cmdk-open] profile={} chats={CATALOG_CHATS} worktrees={worktrees} {} frames_max={open_frames_max} {}",
            build_profile(),
            Stats::of(&opens),
            rss_field()
        );

        // Palette query keystrokes over the open palette (one frame per key).
        app.press("mod+k");
        pump_until(&mut app, "the command palette", palette_open);
        let mut keys = Vec::new();
        let mut options = Vec::new();
        for query in PALETTE_QUERIES {
            app.h.press("mod+a");
            app.h.press("Backspace");
            app.pump();
            for ch in query.chars() {
                let watch = Stopwatch::start();
                app.h.type_text(&ch.to_string());
                app.pump();
                keys.push(ms(&watch));
            }
            options.push(palette_options(&app));
        }
        assert!(options.iter().any(|&n| n > 0), "no palette query matched a command ({options:?})");
        let options = options.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        println!(
            "[perf:desktop-cmdk-query] profile={} chats={CATALOG_CHATS} worktrees={worktrees} {} query_options={options} {}",
            build_profile(),
            Stats::of(&keys),
            rss_field()
        );
        app.press("Escape");
        pump_until(&mut app, "the command palette to close", |a| !palette_open(a));

        // Settings search: open Settings, focus its search field, then type each query one key at a
        // time (one frame per key), clearing it untimed between queries.
        app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
        pump_until(&mut app, "the Settings search field", |a| {
            a.h.by_key(aiden_feature_settings::shell::SEARCH_KEY).is_some()
        });
        let unfiltered = settings_nav_buttons(&app);
        app.click_key(aiden_feature_settings::shell::SEARCH_KEY);
        let mut keys = Vec::new();
        let mut per_query = Vec::new();
        let mut filtered_min = usize::MAX;
        for query in SETTINGS_QUERIES {
            app.h.press("mod+a");
            app.h.press("Backspace");
            app.pump();
            let query_watch = Stopwatch::start();
            for ch in query.chars() {
                let watch = Stopwatch::start();
                app.h.type_text(&ch.to_string());
                app.pump();
                keys.push(ms(&watch));
            }
            per_query.push(ms(&query_watch));
            filtered_min = filtered_min.min(settings_nav_buttons(&app));
        }
        assert!(unfiltered > 0, "the Settings navigation lists pages");
        assert!(filtered_min < unfiltered, "a Settings query filters the navigation ({filtered_min} of {unfiltered})");
        println!(
            "[perf:desktop-settings-search-key] profile={} chats={CATALOG_CHATS} worktrees={worktrees} queries={} {} \
             nav_unfiltered={unfiltered} nav_filtered_min={filtered_min} {}",
            build_profile(),
            SETTINGS_QUERIES.len(),
            Stats::of(&keys),
            rss_field()
        );
        println!(
            "[perf:desktop-settings-search-query] profile={} chats={CATALOG_CHATS} worktrees={worktrees} {}",
            build_profile(),
            Stats::of(&per_query)
        );
    }
}
