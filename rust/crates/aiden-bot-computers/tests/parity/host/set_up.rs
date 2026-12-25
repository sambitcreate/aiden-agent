//! port-of: main/services/bot-computers/host.test.ts
//! Set up and Update base: the download, the build and what Settings says about them.

use super::*;

/// ts: Set up downloads the pinned image, builds and provisions the base, then deletes the image
#[tokio::test]
async fn set_up_downloads_the_pinned_image_builds_and_provisions_the_base_then_deletes_the_image() {
    with_host(Overrides::default(), |context| async move {
        let before = context.host.status().await.unwrap();
        assert_eq!(before.setup, BotComputerSetupState::NotSetUp);
        assert!(!context.host.base_ready().await, "no Bot can use a computer before Set up");
        assert_eq!(context.calls().len(), 0, "status alone never runs Lume");
        assert_eq!(context.fetches().len(), 0, "nothing downloads before Set up");

        set_up(&context).await;
        assert!(context.host.base_ready().await);
        let status = context.host.status().await.unwrap();
        assert_eq!(status.setup, ready_setup("26.6.2", "25G83", false));
        assert_eq!(context.fetches(), vec![debian_pin().url]);
        let ops = context.ops();
        let create_at = ops.iter().position(|op| op == "create").unwrap();
        let run_at = ops.iter().position(|op| op == "run").unwrap();
        assert!(create_at < run_at);
        assert_eq!(last(&ops).map(String::as_str), Some("stop"), "the base is shut down at the end");
        let create = call_op(&context.calls(), "create").remove(0);
        assert_eq!(arg_after(&create, "--os"), Some("linux"));
        assert!(!context.ops().contains(&"ssh".to_owned()), "provisioning never uses Lume's password ssh");
        assert!(context.ssh_calls().len() >= 6, "provisioning runs over Aiden's own ssh");
        let stored = context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET).unwrap_or_default();
        assert_eq!(stored.len(), 32);
        assert!(stored.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(
            context
                .shared
                .ssh_calls
                .lock()
                .unwrap()
                .iter()
                .all(|call| !call.args.iter().any(|arg| arg.contains(&stored))),
            "the password never appears in ssh argv"
        );
        assert_eq!(
            std::fs::read_to_string(context.root().join("known_hosts")).unwrap(),
            format!("aiden-bot-computer {HOST_KEY}\n")
        );
        assert!(!context.root().join("restore-images").join("debian-25G83.raw").exists());
        assert!(!context.vm_running(BOT_COMPUTER_BASE_VM));
        assert_eq!(context.shared.events.ready.load(Ordering::SeqCst), 1);
    })
    .await;
}

/// ts: Set up with too little disk says so before downloading
#[tokio::test]
async fn set_up_with_too_little_disk_says_so_before_downloading() {
    let probe = Arc::new(FnProbe { disk: Arc::new(|| 1_000), ..FnProbe::plenty() });
    with_host(Overrides { resources: Some(probe), ..Default::default() }, |context| async move {
        let err = context.host.set_up().await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LowDisk);
        assert_eq!(context.fetches().len(), 0);
        let status = context.host.status().await.unwrap();
        assert!(matches!(status.setup, BotComputerSetupState::Failed { .. }));
        assert_eq!(context.calls().len(), 0);
    })
    .await;
}

/// ts: Set up with too little free memory says so before downloading, and again before it boots the base
#[tokio::test]
async fn set_up_with_too_little_free_memory_says_so_before_downloading_and_again_before_it_boots_the_base() {
    let plenty = 64 * GIB;
    let short = GIB;
    let memory = Arc::new(AtomicU64::new(short));
    let memory_after_download = Arc::new(AtomicU64::new(plenty));
    let memory_for_probe = Arc::clone(&memory);
    let downloads = Arc::new(AtomicUsize::new(0));
    let downloads_for_fetch = Arc::clone(&downloads);
    struct Fetch {
        memory: Arc<AtomicU64>,
        memory_after: Arc<AtomicU64>,
        downloads: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl RestoreImageFetcher for Fetch {
        async fn download(
            &self,
            _url: &str,
            _have: u64,
            partial_path: &Path,
            _total: u64,
            _cancel: CancelToken,
            _on_received: Arc<dyn Fn(u64) + Send + Sync>,
        ) -> Result<(), BotComputerError> {
            self.downloads.fetch_add(1, Ordering::SeqCst);
            self.memory.store(self.memory_after.load(Ordering::SeqCst), Ordering::SeqCst);
            std::fs::write(partial_path, restore_image()).unwrap();
            Ok(())
        }
    }
    let probe: Arc<dyn BotComputerResourceProbe> = Arc::new(FnProbe {
        disk: Arc::new(|| 10_000_000_000_000),
        mem: Arc::new(move || memory_for_probe.load(Ordering::SeqCst)),
    });
    with_host(
        Overrides {
            resources: Some(probe),
            fetcher: Some(Arc::new(Fetch {
                memory: Arc::clone(&memory),
                memory_after: Arc::clone(&memory_after_download),
                downloads: Arc::clone(&downloads_for_fetch),
            })),
            ..Default::default()
        },
        |context| async move {
            let err = context.host.set_up().await.unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::LowMemory);
            assert!(err.message.contains("free memory"), "message: {}", err.message);
            assert_eq!(downloads.load(Ordering::SeqCst), 0, "nothing downloads");
            assert_eq!(context.calls().len(), 0, "no Lume runs");
            assert!(matches!(context.host.status().await.unwrap().setup, BotComputerSetupState::Failed { .. }));

            memory.store(plenty, Ordering::SeqCst);
            memory_after_download.store(short, Ordering::SeqCst);
            let err = context.host.set_up().await.unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::LowMemory);
            assert_eq!(downloads.load(Ordering::SeqCst), 1);
            assert!(
                !context.calls().iter().any(|call| call.op.as_deref() == Some("create")),
                "no VM is made without the memory to boot it"
            );

            memory.store(plenty, Ordering::SeqCst);
            memory_after_download.store(plenty, Ordering::SeqCst);
            context.host.set_up().await.unwrap();
            assert!(is_ready(&context.host).await);
            assert_eq!(downloads.load(Ordering::SeqCst), 1, "the verified download is reused");
        },
    )
    .await;
}

/// ts: cancelling Set up keeps the partial download, and the next Set up resumes it with Range
#[tokio::test]
async fn cancelling_set_up_keeps_the_partial_download_and_the_next_set_up_resumes_it_with_range() {
    let image = restore_image();
    let half = image.len() / 2;
    let ranges: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    struct Fetch {
        ranges: Arc<Mutex<Vec<Option<String>>>>,
        image: Vec<u8>,
        half: usize,
    }
    #[async_trait]
    impl RestoreImageFetcher for Fetch {
        async fn download(
            &self,
            _url: &str,
            have: u64,
            partial_path: &Path,
            _total: u64,
            cancel: CancelToken,
            _on_received: Arc<dyn Fn(u64) + Send + Sync>,
        ) -> Result<(), BotComputerError> {
            use std::io::Write as _;
            if have > 0 {
                let range = format!("bytes={have}-");
                self.ranges.lock().unwrap().push(Some(range));
                let mut file = std::fs::OpenOptions::new().create(true).append(true).open(partial_path).unwrap();
                file.write_all(&self.image[have as usize..]).unwrap();
                return Ok(());
            }
            self.ranges.lock().unwrap().push(None);
            std::fs::write(partial_path, &self.image[..self.half]).unwrap();
            cancel.cancelled().await;
            Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "Setting up Bot computers was cancelled."))
        }
    }
    let fetch = Fetch { ranges: Arc::clone(&ranges), image, half };
    with_host(Overrides { fetcher: Some(Arc::new(fetch)), ..Default::default() }, |context| async move {
        let partial = context.root().join("restore-images").join("debian-25G83.raw.part");
        let host_for_first = context.host.clone();
        let first = tokio::spawn(async move { host_for_first.set_up().await });
        wait_until("half the image", || std::fs::metadata(&partial).is_ok_and(|meta| meta.len() as usize == half))
            .await;
        assert_eq!(std::fs::metadata(&partial).unwrap().len() as usize, half, "half the image arrived before Cancel");
        context.host.cancel_set_up();
        first.await.unwrap().unwrap();
        assert_eq!(
            context.host.status().await.unwrap().setup,
            failed_setup("Set up was cancelled. Choose Set up to continue where it stopped.", true)
        );
        assert_eq!(context.calls().len(), 0, "no VM work starts after Cancel");
        set_up(&context).await;
        assert_eq!(*ranges.lock().unwrap(), vec![None, Some(format!("bytes={half}-"))]);
    })
    .await;
}

/// ts: the free space Settings states before Set up is the space Set up checks for
#[tokio::test]
async fn the_free_space_settings_states_before_set_up_is_the_space_set_up_checks_for() {
    let free = Arc::new(AtomicU64::new(0));
    let free_for_probe = Arc::clone(&free);
    let probe: Arc<dyn BotComputerResourceProbe> =
        Arc::new(FnProbe { disk: Arc::new(move || free_for_probe.load(Ordering::SeqCst)), mem: Arc::new(|| 64 * GIB) });
    let image_len = restore_image().len() as u64;
    with_host(Overrides { resources: Some(probe), ..Default::default() }, |context| async move {
        let requirements = context.host.status().await.unwrap().requirements;
        assert_eq!(requirements.download_bytes, image_len);
        free.store(requirements.setup_free_bytes - 1, Ordering::SeqCst);
        let err = context.host.set_up().await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::LowDisk);
        assert_eq!(context.fetches().len(), 0);
        free.store(requirements.setup_free_bytes, Ordering::SeqCst);
        set_up(&context).await;
    })
    .await;
}

/// ts: an unsupported Mac reports why and never runs Lume
#[tokio::test]
async fn an_unsupported_mac_reports_why_and_never_runs_lume() {
    with_host(
        Overrides {
            support: Some(HostSupport::unsupported(BotComputerUnsupportedReason::HostOs)),
            ..Default::default()
        },
        |context| async move {
            assert_eq!(
                context.host.status().await.unwrap().setup,
                BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::HostOs }
            );
            assert!(!context.host.base_ready().await);
            let err = context.host.set_up().await.unwrap_err();
            assert_eq!(err.code, BotComputerErrorCode::Unsupported);
            context.host.reconcile().await.unwrap();
            assert_eq!(context.calls().len(), 0);
        },
    )
    .await;
}

/// ts: Set up checks the bundled Lume before it downloads anything
#[tokio::test]
async fn set_up_checks_the_bundled_lume_before_it_downloads_anything() {
    with_host(
        Overrides {
            lume_error: Some(BotComputerError::new(BotComputerErrorCode::LumeFailed, NOT_VENDORED)),
            ..Default::default()
        },
        |context| async move {
            let err = context.host.set_up().await.unwrap_err();
            assert_eq!(err.message, NOT_VENDORED);
            assert_eq!(
                context.fetches().len(),
                0,
                "nothing of the download is fetched for a Mac that can't build a base"
            );
            assert_eq!(context.host.status().await.unwrap().setup, failed_setup(NOT_VENDORED, false));
            // Nothing that would make later Bot deletes or startups run Lume is left behind.
            assert!(!context.root().join("vms").exists());
        },
    )
    .await;
}

/// ts: Update base builds the newer pinned base beside the old one; Bot computers keep theirs until Reset
#[tokio::test]
async fn update_base_builds_the_newer_pinned_base_beside_the_old_one() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        context.host.shutdown(Duration::from_millis(5_000)).await;

        // The next Aiden release pins a newer Debian.
        let newer = newer_image();
        let pin = newer_pin(&newer);
        context.serve(&pin.url, &newer);
        let host = context.relaunch_with(|spec| spec.image = Some(pin.clone()));
        assert_eq!(host.status().await.unwrap().setup, ready_setup("26.6.2", "25G83", true));
        assert!(!host.computer("ada").await.unwrap().outdated);

        host.update_base().await.unwrap();
        assert_eq!(host.status().await.unwrap().setup, ready_setup("26.7", "25H5", false));
        assert_eq!(context.fetches().last(), Some(&pin.url));
        let installs = call_op(&context.calls(), "create");
        assert_eq!(installs.len(), 2);
        assert_eq!(
            installs[1].args.get(1).map(String::as_str),
            Some(BOT_COMPUTER_STAGING_BASE_VM),
            "the new base is built under the staging name"
        );
        let mut expected = vec![BOT_COMPUTER_BASE_VM.to_owned(), bot_computer_vm_name("ada").unwrap()];
        expected.sort();
        assert_eq!(context.vm_names(), expected, "the new base is swapped in, nothing left beside it");
        assert!(!context.root().join("restore-images").join("debian-25H5.raw").exists());
        assert_eq!(context.shared.events.ready.load(Ordering::SeqCst), 2);

        let ada = host.computer("ada").await.unwrap();
        assert!(ada.outdated);
        assert_eq!(ada.base_build, "25G83");
        // Ada's computer still starts on its old base; Reset moves it to the new one.
        start(&host, "ada").await.unwrap();
        let reset = host.reset("ada", false).await.unwrap();
        assert!(!reset.outdated);
        assert_eq!(reset.base_build, "25H5");

        let fetched = context.fetches().len();
        host.update_base().await.unwrap();
        assert_eq!(context.fetches().len(), fetched, "an up-to-date base downloads nothing");
    })
    .await;
}

/// ts: building a base needs a running place: an idle computer gives up its own, a busy Mac is refused, and Try again keeps the working base
#[tokio::test]
async fn building_a_base_needs_a_running_place() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        for bot_id in ["ada", "ben", "cyd"] {
            context.host.give(bot_id).await.unwrap();
        }
        context.host.shutdown(Duration::from_millis(5_000)).await;
        let newer = newer_image();
        let pin = newer_pin(&newer);
        context.serve(&pin.url, &newer);
        let host = context.relaunch_with(|spec| spec.image = Some(pin.clone()));
        // This Mac runs two at most; the fake refuses a third start.
        context.config().limit = 2;
        start(&host, "ada").await.unwrap();
        context.advance(10_000);
        start(&host, "ben").await.unwrap();

        // Both were used within the last minute, so neither gives up its place.
        let err = host.update_base().await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Busy);
        assert!(err.message.contains("Stop a Bot's computer"), "message: {}", err.message);
        assert!(matches!(host.status().await.unwrap().setup, BotComputerSetupState::Failed { .. }));
        assert!(host.base_ready().await, "a failed update leaves the working base usable");
        assert!(context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        assert!(context.vm_running(&bot_computer_vm_name("ben").unwrap()));
        assert_eq!(call_op(&context.calls(), "create").len(), 1, "no install is tried past the limit");

        // Another app holds the second place, so the base can't boot.
        host.stop("ben", BotComputerStopReason::Person).await.unwrap();
        context.config().limit = 1;
        // "Try again" in Settings is Set up. With a working base it retries the update;
        // it never rebuilds, in place, the base the Bots' computers came from.
        let err = host.set_up().await.unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::VmLimit);
        assert!(err.message.contains("available slot"), "message: {}", err.message);
        let base_names: Vec<String> =
            context.vm_names().into_iter().filter(|name| name.starts_with("aiden-base")).collect();
        assert_eq!(
            base_names,
            vec![BOT_COMPUTER_BASE_VM.to_owned()],
            "the working base is kept and the half-made one removed"
        );
        assert_eq!(
            host.give("dot").await.unwrap().base_build,
            "25G83",
            "Bots can still get a computer from the working base"
        );

        // Once the computers have sat idle, the one used longest ago stops for the base.
        context.config().limit = 2;
        context.advance(20_000);
        start(&host, "ben").await.unwrap();
        context.advance(2 * 60_000);
        host.update_base().await.unwrap();
        assert!(is_ready(&host).await);
        assert_eq!(run_state(&host, "ada").await, BotComputerRunState::Stopped, "Ada's was used longest ago");
        assert_eq!(run_state(&host, "ben").await, BotComputerRunState::Running);
    })
    .await;
}

/// ts: Update base keeps reaching the Bots' older computers and keeps their password, even when the update fails
#[tokio::test]
async fn update_base_keeps_reaching_the_bots_older_computers_and_keeps_their_password_even_when_the_update_fails() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        let password = context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET).unwrap();
        assert_eq!(password.len(), 32);
        assert!(password.chars().all(|c| c.is_ascii_alphanumeric()));
        context.host.shutdown(Duration::from_millis(5_000)).await;

        // A newer pinned image; a fresh base makes its own SSH host key.
        context.config().host_key = Some(NEWER_HOST_KEY.to_owned());
        let newer = newer_image();
        let pin = newer_pin(&newer);
        context.serve(&pin.url, &newer);
        let host = context.relaunch_with(|spec| spec.image = Some(pin.clone()));

        // The update fails after it pinned the new base's host key and changed its password.
        *context.shared.ssh_fail.lock().unwrap() =
            Some(Arc::new(|args: &[String]| args.iter().any(|arg| arg.contains("sshd -T"))));
        assert!(host.update_base().await.is_err());
        *context.shared.ssh_fail.lock().unwrap() = None;
        assert_eq!(
            context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET),
            Some(password.clone()),
            "Ada's computer's password is still known"
        );
        assert_eq!(
            host.run_guest_command("ada", "true", 5_000, 4_096, None).await.unwrap().exit_code,
            Some(0),
            "Ada's computer still accepts Aiden's ssh"
        );
        host.stop("ada", BotComputerStopReason::Person).await.unwrap();

        host.update_base().await.unwrap();
        assert!(is_ready(&host).await);
        assert_eq!(
            context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET),
            Some(password.clone()),
            "one password opens every Bot computer"
        );
        let ada = host.computer("ada").await.unwrap();
        assert!(ada.outdated);
        assert_eq!(
            host.run_guest_command("ada", "true", 5_000, 4_096, None).await.unwrap().exit_code,
            Some(0),
            "the outdated computer is still reachable"
        );
        host.stop("ada", BotComputerStopReason::Person).await.unwrap();
        // Reset moves Ada to the new base, which is reachable too.
        host.reset("ada", false).await.unwrap();
        assert_eq!(host.run_guest_command("ada", "true", 5_000, 4_096, None).await.unwrap().exit_code, Some(0));
    })
    .await;
}

/// ts: a base left half-installed by a crash is deleted at the next launch, and Settings says Set up was interrupted
#[tokio::test]
async fn a_base_left_half_installed_by_a_crash_is_deleted_at_the_next_launch_and_settings_says_set_up_was_interrupted()
{
    with_host(Overrides::default(), |context| async move {
        // An earlier launch quit while Lume was creating the Linux base.
        context.leave_vm(BOT_COMPUTER_BASE_VM, "linux");
        context.config().stale.insert(BOT_COMPUTER_BASE_VM.to_owned());
        context.host.reconcile().await.unwrap();
        assert_eq!(context.vm_names(), Vec::<String>::new());
        assert_eq!(
            context.host.status().await.unwrap().setup,
            failed_setup("Set up was interrupted. Choose Set up to try again.", true)
        );
        context.config().stale.remove(BOT_COMPUTER_BASE_VM);
        set_up(&context).await;
    })
    .await;
}

/// ts: a finished Set up counts once, and one that failed counts nothing
#[tokio::test]
async fn a_finished_set_up_counts_once_and_one_that_failed_counts_nothing() {
    let sent = Arc::new(Mutex::new(Vec::<bool>::new()));
    let sent_for_first = Arc::clone(&sent);
    let low_probe = Arc::new(FnProbe { disk: Arc::new(|| 1_000), ..FnProbe::plenty() });
    with_host(
        Overrides {
            resources: Some(low_probe),
            analytics: Some(Arc::new(move |flag| sent_for_first.lock().unwrap().push(flag))),
            ..Default::default()
        },
        |context| async move {
            assert!(context.host.set_up().await.is_err());
        },
    )
    .await;
    assert!(sent.lock().unwrap().is_empty());

    let sent_for_second = Arc::clone(&sent);
    with_host(
        Overrides {
            analytics: Some(Arc::new(move |flag| sent_for_second.lock().unwrap().push(flag))),
            ..Default::default()
        },
        |context| async move {
            set_up(&context).await;
        },
    )
    .await;
    assert_eq!(*sent.lock().unwrap(), vec![false]);
}

/// main: Linux Set up downloads via HTTPS mirror redirect, creates and provisions a Linux base with no permissions step, and cleans up
#[tokio::test]
async fn the_base_is_the_machine_settings_describes_and_its_first_boot_disk_is_deleted() {
    with_host(Overrides::default(), |context| async move {
        let requirements = context.host.status().await.unwrap().requirements;
        assert_eq!(requirements.max_running_limit, 4);
        assert_eq!(requirements.memory_per_computer_bytes, 4 * GIB);
        assert_eq!(requirements.base_disk_bytes, 8_000_000_000);

        // The first-boot disk is there while the base boots, and holds no readable password.
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (images, at_boot) = (context.root().join("restore-images"), Arc::clone(&seen));
        context.on_ssh(move |_| {
            let seeds = std::fs::read_dir(&images).into_iter().flatten().flatten().map(|file| file.path());
            at_boot.lock().unwrap().extend(seeds.filter(|path| path.extension().is_some_and(|kind| kind == "iso")));
            Box::pin(async {})
        });
        set_up(&context).await;
        let create = call_op(&context.calls(), "create").remove(0);
        for (option, value) in [("--memory", "4GB"), ("--disk-size", "24GB"), ("--display", "1280x800")] {
            assert_eq!(arg_after(&create, option), Some(value), "{option}");
        }
        assert!(!create.args.iter().any(|arg| arg == "--ipsw"));
        let runs = call_op(&context.calls(), "run");
        assert_eq!(runs.len(), 1);
        let seed = PathBuf::from(arg_after(&runs[0], "--mount").expect("the first boot has its disk"));
        assert!(seen.lock().unwrap().contains(&seed));
        assert!(!seed.exists());

        // No other start gets one.
        context.host.give("ada").await.unwrap();
        start(&context.host, "ada").await.unwrap();
        let run = call_op(&context.calls(), "run").remove(1);
        assert_eq!(arg_after(&run, "--mount"), None);
    })
    .await;
}

/// rust-only: with Set up turned off nothing is offered, downloaded or built, and callers hear why
#[tokio::test]
async fn set_up_turned_off_offers_downloads_and_builds_nothing() {
    with_host(Overrides { set_up_off: true, ..Default::default() }, |context| async move {
        let host = &context.host;
        let off = BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff };
        assert_eq!(host.status().await.unwrap().setup, off);
        for refused in [host.set_up().await, host.update_base().await, host.give("ada").await.map(drop)] {
            assert_eq!(refused.unwrap_err().message, BOT_COMPUTER_SET_UP_OFF);
        }
        assert_eq!(host.status().await.unwrap().setup, off, "a refusal is not a failed Set up");
        assert!(context.fetches().is_empty() && context.calls().is_empty());
    })
    .await;
}

/// rust-only: while Set up is off, computers that Electron set up stay off on every path that starts,
/// makes or changes one, what Electron saved stays as it was, and Remove everything still works
#[tokio::test]
async fn with_set_up_off_no_computer_electron_set_up_starts() {
    with_host(Overrides { set_up_off: true, ..Default::default() }, |context| async move {
        // Written by main's store.ts (f50cd3847e), with the element driver this build would use.
        let saved = include_str!("../../fixtures/electron-linux-state.json").replace("0.38.0", CUA_DRIVER_VERSION);
        let state: Value = serde_json::from_str(&saved).unwrap();
        context.save(&state);
        let vm_name = |id: &str| state["vms"][id]["vmName"].as_str().unwrap().to_owned();
        let vms = [BOT_COMPUTER_BASE_VM.to_owned(), vm_name("shared"), vm_name("vm-research")];
        for name in &vms {
            context.leave_vm(name, "linux");
        }
        let host = &context.host;
        host.reconcile().await.unwrap();

        let off = BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::SetUpOff };
        let status = host.status().await.unwrap();
        assert_eq!((status.setup, status.vms.len(), status.computers.len()), (off, 2, 2));
        assert!(!host.may_start(), "no Bot is offered a computer");
        // main: host.ts:2378-2380. A Bot whose saved access names its computer keeps that access.
        assert!(host.base_ready().await, "the base Electron set up is still there");

        let (shared, own) = ("bot-planner", "bot-grocer");
        let mut refused = Vec::new();
        for bot_id in [shared, own] {
            use BotComputerStartReason::{Routine, Tool, Viewer};
            for reason in [Tool, Routine, Viewer] {
                refused.push(host.ensure_running(bot_id, reason, None).await.map(drop));
            }
            refused.push(host.run_guest_command(bot_id, "ls", 1_000, 1_000, None).await.map(drop));
            refused.push(host.give(bot_id).await.map(drop));
            refused.push(host.reset(bot_id, true).await.map(drop));
            refused.push(host.assign_computer(bot_id, BotComputerAssignTarget::New { name: None }).await.map(drop));
        }
        refused.push(host.assign_computer(own, BotComputerAssignTarget::Shared).await.map(drop));
        refused.push(host.give("a-new-bot").await.map(drop));
        refused.push(host.create_computer(Some("Another")).await.map(drop));
        refused.push(host.reset_computer("vm-research", true).await.map(drop));
        refused.push(host.set_up().await);
        refused.push(host.update_base().await);
        for (at, refused) in refused.into_iter().enumerate() {
            let refused = refused.expect_err("a refusal");
            assert_eq!(
                (refused.code, refused.message.as_str()),
                (BotComputerErrorCode::Unsupported, BOT_COMPUTER_SET_UP_OFF),
                "step {at}"
            );
        }
        let driver = host.guest_driver(shared).await.expect("the driver Electron installed");
        let opened = driver.create_host(CancellationToken::new()).await.unwrap();
        let refused = opened.create_session(CancellationToken::new()).await.err().expect("a refusal");
        assert!(refused.to_string().contains(BOT_COMPUTER_SET_UP_OFF), "{refused}");
        opened.shutdown().await.unwrap();

        assert!(context.ops().iter().all(|op| op == "list"), "nothing was made or started: {:?}", context.ops());
        assert!(context.ssh_calls().is_empty() && context.fetches().is_empty());
        // The first launch only notes that there were no macOS computers to remove.
        let mut kept = context.saved();
        assert_eq!(kept.as_object_mut().unwrap().remove("macosMigration").unwrap()["freedBytes"], 0);
        assert_eq!(kept, state);

        host.remove_everything().await.unwrap();
        assert!(context.vm_names().is_empty(), "{:?}", context.vm_names());
        let left = host.status().await.unwrap();
        assert!(left.vms.is_empty() && left.computers.is_empty());
        assert!(!context.ops().iter().any(|op| op == "run"));
    })
    .await;
}
