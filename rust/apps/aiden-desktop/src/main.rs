//! The `aiden-desktop` binary: `--version`, `--list-scenes`, `--unwind-check`, then the profile
//! (or `--profile-dir` for tests and offscreen renders), the lease, and the Rune app.

fn main() {
    let open_files = aiden_core::raise_open_file_limit();
    // W4-4: cap glibc arenas (`mallopt(M_ARENA_MAX, 4)`) before worker threads spawn on Linux.
    // macOS strictly keeps `std::alloc::System` (`libmalloc`/`xzone_malloc`).
    #[cfg(target_os = "linux")]
    let _ = aiden_desktop::memory_reclaim::linux_alloc::configure_process_allocator_at_startup();

    let argv: Vec<String> = std::env::args().collect();
    // NOTE R-voice2: the on-device speech worker (`local-speech-worker.ts`) is this executable
    // started by `dictation::LocalVoice` with the worker flag; it never opens a window.
    if argv.get(1).map(String::as_str) == Some(aiden_voice_native::WORKER_FLAG) {
        // `SHERPA_ONNX_LIBRARY` overrides the bundled sherpa-onnx library, like `TRANSCRIBE_LIBRARY`.
        #[allow(clippy::disallowed_methods, reason = "the app reads the worker's library override once")]
        let sherpa_override = std::env::var_os("SHERPA_ONNX_LIBRARY").map(std::path::PathBuf::from);
        std::process::exit(aiden_voice_native::run_worker(
            argv.get(2).map(std::path::PathBuf::from),
            sherpa_override.as_deref(),
        ));
    }
    let args = aiden_desktop::launch::parse_args(&argv);
    if args.version {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.list_scenes {
        for name in aiden_desktop::launch::scene_names() {
            println!("{name}");
        }
        return;
    }
    if args.unwind_check {
        match aiden_desktop::launch::run_unwind_check() {
            Ok(report) => {
                println!("unwind-check ok: {} frames, {} drops", report.frames, report.dropped);
                println!("open files: {}", open_files.map_or("unlimited".to_owned(), |limit| limit.to_string()));
                return;
            }
            Err(message) => {
                eprintln!("aiden: unwind-check failed: {message}");
                std::process::exit(1);
            }
        }
    }
    let env = aiden_core::EnvSnapshot::capture(aiden_desktop::launch::ENV_NAMES);
    let platform = aiden_core::Platform::current();
    let paths = match &args.profile_dir {
        Some(dir) => aiden_desktop::launch::test_profile(dir),
        None => match aiden_desktop::launch::resolve_paths(&env, platform) {
            Ok(paths) => paths,
            Err(message) => {
                eprintln!("aiden: {message}");
                std::process::exit(1);
            }
        },
    };
    let cwd = std::env::current_dir().map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_else(|_| ".".to_owned());
    let profile_lock = match aiden_desktop::singleton::acquire_for_launch(&paths, &env, &cwd, &argv) {
        Ok(aiden_desktop::singleton::StartupOutcome::Owned(lock)) => lock,
        Ok(aiden_desktop::singleton::StartupOutcome::Activated) => return,
        Err(message) => {
            eprintln!("aiden: {message}");
            std::process::exit(1);
        }
    };
    // Restore the saved size and maximized state; size and maximized changes are written back
    // (debounced and on close), keeping stored x/y bounds since Rune exposes no window position.
    let window = aiden_desktop::ui_state::load_window_state(&paths.user_data);
    let launch = aiden_desktop::launch::launch_env(&env, platform, aiden_desktop::initial_window_size(&window));
    let post_exit_update = aiden_desktop::PostExitUpdateSlot::new();
    let post_exit_for_app = post_exit_update.clone();
    // Every quit step has its own time limit; this ends a quit that hangs outside them.
    let quit_ceiling = aiden_desktop::kernel_features::QuitCeiling::new(|running| {
        eprintln!("aiden: quitting took too long; ending without waiting for: {}", running.join(", "));
        std::process::exit(1);
    });
    let quit_ceiling_for_app = quit_ceiling.clone();
    let launch_argv = argv;
    // Read now: an update may replace the file before the app is done with it.
    let exe = std::env::current_exe();
    let exe_for_app = exe.as_ref().map(Clone::clone).map_err(|_| ());
    let user_data = paths.user_data.clone();
    // Tell Rune that only `aiden://` launch arguments are deep links (never `--flag http://...`).
    rune::url_schemes([aiden_shared::deep_link::AIDEN_PROTOCOL_SCHEME]);
    let app = aiden_desktop::rune_app(
        move || {
            let mut app = aiden_desktop::App::new(paths, launch);
            app.attach_post_exit_update(post_exit_for_app);
            if let Ok(exe) = &exe_for_app {
                aiden_desktop::terminal::start_hosting(&mut app, exe);
            }
            if let Some(ceiling) = app.kernel.slots.get_mut(&aiden_desktop::kernel_features::QUIT_CEILING) {
                *ceiling = Some(quit_ceiling_for_app);
            }
            // Queue any cold-start `aiden://chat/<id>` argument; it flushes once `App::start` finishes.
            let _ = aiden_desktop::singleton::deep_link::handle_cold_start_argv(&mut app, &launch_argv[1..]);
            // The window's `online` event (the follow chip's listener): the OS's own reachability,
            // never a network probe.
            aiden_desktop::online_signal::watch_os(app.services.ui.clone());
            #[cfg(unix)]
            aiden_desktop::kernel_features::quit_signals::watch(app.services.ui.clone());
            app
        },
        &window,
    );
    let _ = aiden_desktop::singleton::deep_link::register_protocol_if_enabled(&app.handle(), &env, platform);
    profile_lock.attach_app_handle(app.handle());
    let run_result = app.try_run();
    profile_lock.release();
    quit_ceiling.disarm();
    match run_result {
        Ok(()) => {
            let restarting = post_exit_update.run_after_lease_release();
            if let (false, Ok(exe)) = (restarting, &exe) {
                aiden_desktop::terminal::end_handed_over(&user_data, exe);
            }
        }
        Err(message) => {
            eprintln!("aiden: {message}");
            std::process::exit(1);
        }
    }
}
