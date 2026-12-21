//! Rust-only: a state that holds its own kernel (slots, overlays, commands and stages together).

use aiden_kernel::{
    CommandHandler, Feature, Kernel, KernelBuilder, KernelError, KernelHost, LayerId, OverlayRegistration, Phase, Slot,
    Stage,
};
use aiden_keymap::{CommandId, CommandSurface};

struct App {
    kernel: Kernel<App>,
    log: Vec<&'static str>,
}

impl KernelHost for App {
    fn kernel(&self) -> &Kernel<Self> {
        &self.kernel
    }
    fn kernel_mut(&mut self) -> &mut Kernel<Self> {
        &mut self.kernel
    }
}

fn app(build: impl FnOnce(&mut KernelBuilder<App>) -> Result<(), KernelError>) -> Result<App, KernelError> {
    let mut builder = Kernel::builder(CommandSurface::full());
    build(&mut builder)?;
    Ok(App { kernel: builder.build()?, log: Vec::new() })
}

fn quiet(_: &mut App, _: &mut rune::Tx) -> bool {
    false
}

#[test]
fn stages_run_by_phase_then_edges_then_registration_and_report_any_change() {
    let mut app = app(|b| {
        b.add_stage(Stage::new("save", Phase::Persist, |app: &mut App, _| {
            app.log.push("save");
            false
        }))?
        .add_stage(
            Stage::new("focus", Phase::React, |app: &mut App, _| {
                app.log.push("focus");
                false
            })
            .after("announce")
            .after("deadline"),
        )?
        .add_stage(Stage::new("announce", Phase::React, |app: &mut App, _| {
            app.log.push("announce");
            false
        }))?
        .add_stage(Stage::new("deadline", Phase::Derive, |app: &mut App, _| {
            app.log.push("deadline");
            true
        }))?
        .add_stage(Stage::new("worker", Phase::Ingest, |app: &mut App, _| {
            app.log.push("worker");
            false
        }))?;
        Ok(())
    })
    .unwrap();
    let expected = ["worker", "deadline", "announce", "focus", "save"];
    assert_eq!(app.kernel.lifecycle.order(), expected);
    assert_eq!(app.kernel.lifecycle.phase_of("focus"), Some(Phase::React));

    let mut tx = rune::Tx::default();
    assert!(app.run_lifecycle(&mut tx), "one stage changed something");
    assert_eq!(app.log, expected, "a stage that changed something does not stop the rest");
}

#[test]
fn stage_table_errors_are_reported_not_panicked() {
    let duplicate = app(|b| {
        b.add_stage(Stage::new("a", Phase::Ingest, quiet))?.add_stage(Stage::new("a", Phase::React, quiet))?;
        Ok(())
    });
    assert_eq!(duplicate.err(), Some(KernelError::DuplicateStage("a")));

    let unknown = app(|b| b.add_stage(Stage::new("a", Phase::Ingest, quiet).after("ghost")).map(drop));
    assert_eq!(unknown.err(), Some(KernelError::UnknownStage { stage: "a", after: "ghost" }));

    let backward = app(|b| {
        b.add_stage(Stage::new("late", Phase::Persist, quiet))?
            .add_stage(Stage::new("early", Phase::Ingest, quiet).after("late"))?;
        Ok(())
    });
    assert_eq!(backward.err(), Some(KernelError::BackwardStage { stage: "early", after: "late" }));

    let cycle = app(|b| {
        b.add_stage(Stage::new("a", Phase::Derive, quiet).after("c"))?
            .add_stage(Stage::new("b", Phase::Derive, quiet).after("a"))?
            .add_stage(Stage::new("c", Phase::Derive, quiet).after("b"))?
            .add_stage(Stage::new("free", Phase::Derive, quiet))?;
        Ok(())
    });
    assert_eq!(cycle.err(), Some(KernelError::StageCycle(vec!["a", "b", "c"])));
}

#[test]
fn an_untracked_slot_changes_without_rebuilding_its_readers() {
    static DRAWN: Slot<u32> = Slot::new();
    static CACHE: Slot<u32> = Slot::new_untracked_mut();
    let mut app = app(|b| b.register_slot(&DRAWN)?.register_slot(&CACHE).map(drop)).unwrap();

    let slots = &app.kernel.slots;
    let (_, drawn) = rune::tracked_reads(|| slots.get(&DRAWN).copied());
    let (_, cached) = rune::tracked_reads(|| slots.get(&CACHE).copied());

    *app.kernel.slots.get_mut(&CACHE).unwrap() = 7;
    assert_eq!(app.kernel.slots.get(&CACHE), Some(&7), "the write lands");
    assert!(!cached.changed(), "and nothing rebuilds for it");
    assert!(!drawn.changed());

    *app.kernel.slots.get_mut(&DRAWN).unwrap() = 7;
    assert!(drawn.changed(), "a tracked slot still does");
}

#[test]
fn an_overlay_opens_and_closes_together_with_its_state() {
    static TARGET: Slot<Option<String>> = Slot::new();
    static MISSING: Slot<Option<String>> = Slot::new();
    const DIALOG: LayerId = LayerId("dialog");
    let mut app = app(|b| {
        b.add_overlay_layers(&[DIALOG])?.register_slot(&TARGET)?;
        b.register_overlay(OverlayRegistration::new("confirm", DIALOG).on_dismiss(|app: &mut App, _| {
            app.kernel.close_with("confirm", &TARGET);
            app.log.push("dismissed");
        }))?;
        Ok(())
    })
    .unwrap();
    let mut tx = rune::Tx::default();

    app.kernel.open_with("confirm", &TARGET, "chat-1".to_owned(), Some("row:chat-1".to_owned())).unwrap();
    assert!(app.kernel.overlays.is_open("confirm"));
    assert_eq!(app.kernel.close_with("confirm", &TARGET).as_deref(), Some("chat-1"));
    assert!(!app.kernel.overlays.is_open("confirm"));
    let version = app.kernel.slots.version(&TARGET);
    assert_eq!(app.kernel.close_with("confirm", &TARGET), None);
    assert_eq!(app.kernel.slots.version(&TARGET), version, "closing a closed overlay rebuilds nothing");

    // An unregistered half leaves the other alone.
    let value = || "chat-2".to_owned();
    assert_eq!(app.kernel.open_with("ghost", &TARGET, value(), None), Err(KernelError::NotRegistered("ghost")));
    assert_eq!(app.kernel.slots.peek(&TARGET), Some(&None));
    let missing = app.kernel.open_with("confirm", &MISSING, value(), None);
    assert!(matches!(missing, Err(KernelError::SlotNotRegistered(_))), "{missing:?}");
    assert!(!app.kernel.overlays.is_open("confirm"));

    // Escape from inside the state that holds the kernel runs the dismissal on that state.
    app.kernel.open_with("confirm", &TARGET, value(), Some("row:chat-2".to_owned())).unwrap();
    let dismissed = app.escape_overlay(&mut tx).unwrap();
    assert_eq!((dismissed.id, dismissed.return_focus.as_deref()), ("confirm", Some("row:chat-2")));
    assert_eq!(app.log, ["dismissed"]);
    assert_eq!(app.kernel.slots.peek(&TARGET), Some(&None));
    assert_eq!(app.escape_overlay(&mut tx), None);
}

#[test]
fn a_state_runs_its_own_commands_and_overlay_keys() {
    struct Keys;
    impl Feature<App> for Keys {
        fn id(&self) -> &'static str {
            "keys"
        }
        fn register(&self, b: &mut KernelBuilder<App>) -> Result<(), KernelError> {
            const MENU: LayerId = LayerId("menu");
            b.add_overlay_layers(&[MENU])?;
            b.add_command(
                CommandHandler::new(CommandId::ChatNew, |app: &mut App, _| app.log.push("new chat"))
                    .enabled_when(|app: &App| !app.kernel.overlays.any_open()),
            )?;
            b.register_overlay(OverlayRegistration::new("menu", MENU).on_key(|app: &mut App, key, _| {
                app.log.push("menu key");
                key.key == rune::Key::Enter
            }))?;
            Ok(())
        }
    }
    let mut app = app(|b| b.with_feature(&Keys).map(drop)).unwrap();
    let mut tx = rune::Tx::default();
    let key = |key| rune::KeyEvent { key, mods: rune::Mods::default() };

    assert!(!app.dispatch_overlay_key(&key(rune::Key::Enter), &mut tx), "nothing is open");
    assert!(app.dispatch_command(CommandId::ChatNew, &mut tx));
    app.kernel.overlays.open("menu", None).unwrap();
    assert!(!app.dispatch_command(CommandId::ChatNew, &mut tx), "disabled while the menu is open");
    assert!(app.dispatch_overlay_key(&key(rune::Key::Enter), &mut tx));
    assert!(!app.dispatch_overlay_key(&key(rune::Key::Tab), &mut tx), "the menu passed it on");
    assert_eq!(app.log, ["new chat", "menu key", "menu key"]);
}
