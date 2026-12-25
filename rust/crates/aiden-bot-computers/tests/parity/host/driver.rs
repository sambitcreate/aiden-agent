//! port-of: main/services/bot-computers/host.test.ts
//! Aiden's driver in the guest: Set up installs it, and Bots can then act on screen elements.

use super::*;

const DRIVER: &str = "/vendored/linux-arm64/cua-driver";
const NOTICE: &str = "/vendored/linux-arm64/LICENSE.cua-driver.md";

fn with_driver(driver: &Arc<FakeDriver>) -> Overrides {
    Overrides {
        driver: Some(Arc::clone(driver)),
        driver_executable: Some(Ok(DRIVER.to_owned())),
        driver_notice: Some(NOTICE.to_owned()),
        ..Default::default()
    }
}

/// The guest says where its user's home is, as the install asks first.
fn answer_locate(context: &Harness) {
    let answer = |args: &[String]| {
        args.last()
            .is_some_and(|script| script.contains("aiden-guest-driver %s"))
            .then(|| "aiden-guest-driver 1000 /home/lume\n".to_owned())
    };
    *context.shared.ssh_stdout.lock().unwrap() = Some(Arc::new(answer));
}

/// What analytics hears about finished Set ups.
type Reported = Arc<Mutex<Vec<bool>>>;

fn reports(reported: &Reported) -> Option<Arc<dyn Fn(bool) + Send + Sync>> {
    let reported = Arc::clone(reported);
    Some(Arc::new(move |element_control| reported.lock().unwrap().push(element_control)))
}

/// main: Set up installs the Linux guest driver automatically, probes it with no permission prompts, and clones inherit it
#[tokio::test]
async fn set_up_installs_and_checks_the_driver_and_every_computer_made_from_the_base_has_it() {
    let (driver, reported) = (Arc::new(FakeDriver::default()), Reported::default());
    let overrides = Overrides { analytics: reports(&reported), ..with_driver(&driver) };
    with_host(overrides, |context| async move {
        answer_locate(&context);
        set_up(&context).await;
        let password = context.shared.secrets.get_sync(BOT_COMPUTER_GUEST_PASSWORD_SECRET).unwrap();
        let calls = context.ssh_calls();
        let sent = |file: &str| calls.iter().find(|call| call.stdin_file.as_deref() == Some(Path::new(file)));
        assert!(sent(DRIVER).is_some(), "the vendored driver goes over ssh");
        assert!(sent(NOTICE).unwrap().script().contains("LICENSE.cua-driver.md"));
        for call in &calls {
            assert!(!call.args.iter().any(|arg| arg.contains(&password)), "no password on a command line");
        }
        let bridges = driver.bridges.lock().unwrap().clone();
        assert!(!bridges.is_empty(), "Set up checked the installed driver");
        for bridge in bridges {
            assert_eq!(bridge.command, "/usr/bin/ssh");
            let script = bridge.args.last().unwrap();
            assert!(script.contains("systemctl --user start cua-driver.service"), "{script}");
            assert!(script.contains("mcp --embedded --socket"), "{script}");
        }
        assert_eq!(driver.sessions_open.load(Ordering::SeqCst), 0, "the check closes what it opened");
        assert_eq!(driver.hosts_open.load(Ordering::SeqCst), 0);
        assert_eq!(*reported.lock().unwrap(), [true]);

        context.host.give("ada").await.unwrap();
        let runs = context.ops().iter().filter(|op| *op == "run").count();
        assert!(context.host.guest_driver("ada").await.is_some());
        assert_eq!(context.ops().iter().filter(|op| *op == "run").count(), runs, "asking starts nothing");
    })
    .await;
}

/// main: a Linux guest driver that can't be installed or fails its probe leaves a working base on the VNC lane
#[tokio::test]
async fn without_a_working_driver_set_up_still_finishes_and_bots_use_the_screen() {
    let missing = Arc::new(FakeDriver::default());
    let not_vendored = Err("The pinned Linux arm64 cua-driver has not been vendored.".to_owned());
    let no_display = Arc::new(FakeDriver { no_display: true, ..Default::default() });
    let cases = [
        (Overrides { driver_executable: Some(not_vendored), ..with_driver(&missing) }, Arc::clone(&missing)),
        (with_driver(&no_display), Arc::clone(&no_display)),
    ];
    for (overrides, driver) in cases {
        with_host(overrides, |context| async move {
            answer_locate(&context);
            set_up(&context).await;
            context.host.give("ada").await.unwrap();
            assert!(context.host.guest_driver("ada").await.is_none());
            start(&context.host, "ada").await.unwrap();
            assert_eq!(driver.hosts_open.load(Ordering::SeqCst), 0);
        })
        .await;
    }
    assert!(missing.bridges.lock().unwrap().is_empty(), "there was nothing to check");
}

/// main: host.guestDriver resolves the ready Linux base guest driver for a migrated Bot on its first turn
#[tokio::test]
async fn a_bot_whose_mac_was_removed_has_the_bases_driver_before_its_linux_computer_is_made() {
    let driver = Arc::new(FakeDriver::default());
    with_host(with_driver(&driver), |context| async move {
        answer_locate(&context);
        let vm_name = bot_computer_vm_name("ada").unwrap();
        context.leave_vm(&vm_name, "macOS");
        context.save(&migration::macos_state(&["ada"]));
        context.host.reconcile().await.unwrap();
        assert!(context.host.guest_driver("ada").await.is_none(), "there is no base yet");
        set_up(&context).await;
        assert!(!context.vm_names().contains(&vm_name));
        assert!(context.host.guest_driver("ada").await.is_some());
    })
    .await;
}
