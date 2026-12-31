//! port-of: tests/e2e/settings-simulator-ssh-hosts.spec.ts

use aiden_core::Platform;
use aiden_devices::ssh_host_store::read_ssh_hosts;
use aiden_e2e::{AppHarness, Options};

use crate::environment_devices_support::{FakeDeviceBackend, TestPortsGuard, click_in_view, fill_in_view};

fn open_simulator_settings(app: &mut AppHarness) {
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Simulator);
    app.wait_until("the SSH hosts heading", |a| a.role("heading", "SSH hosts").is_some());
}

/// ts: adds, validates, persists, and removes an SSH host without contacting it
#[test]
fn adds_validates_persists_and_removes_an_ssh_host_without_contacting_it() {
    let backend = FakeDeviceBackend::new();
    let _guard = TestPortsGuard::install(backend.clone());
    let mut app = AppHarness::launch(
        Options::default().with_platform(Platform::MacOs).with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"),
    );
    app.finish_lm_studio_onboarding();
    open_simulator_settings(&mut app);

    // Opening Add SSH host shows the dialog with its fields and a disabled Test button until valid.
    click_in_view(&mut app, "ssh-add-host");
    app.wait_until("the Add SSH host dialog", |a| a.role("dialog", "Add SSH host").is_some());
    fill_in_view(&mut app, "ssh-editor-target", "-oProxyCommand=touch /tmp/aiden-e2e");
    app.wait_until("the target error", |a| a.has_text_containing("not starting with a dash"));
    assert!(app.is_disabled("button", "Test connection"));
    click_in_view(&mut app, "ssh-editor-confirm");
    app.pump();
    assert!(app.role("dialog", "Add SSH host").is_some(), "an invalid draft keeps the dialog open");
    assert!(backend.ssh_inspect_calls().is_empty());

    // A valid draft saves; streaming is off so Connect is disabled.
    fill_in_view(&mut app, "ssh-editor-name", "Build Mac");
    fill_in_view(&mut app, "ssh-editor-target", "me@build-mac.invalid");
    fill_in_view(&mut app, "ssh-editor-identity", "~/.ssh/build_mac");
    fill_in_view(&mut app, "ssh-editor-port", "2222");
    click_in_view(&mut app, "ssh-editor-confirm");
    app.wait_until("the dialog to close", |a| a.role("dialog", "Add SSH host").is_none());
    let rows = app.h.state().devices.ssh_hosts.len();
    assert_eq!(rows, 1);
    let host_id = app.h.state().devices.ssh_hosts[0].config.id.clone();
    app.wait_until("the SSH host row", |a| a.h.by_key(&format!("ssh-host-{host_id}")).is_some());
    assert!(app.has_text_containing("Build Mac"));
    assert!(app.has_text_containing("me@build-mac.invalid, port 2222"));
    assert!(app.has_text_containing("Not connected"));
    assert!(app.is_disabled("button", "Connect Build Mac"));
    assert_eq!(backend.ssh_inspect_calls().len(), 0, "saving never contacts the host");
    let persisted = read_ssh_hosts(&app.h.state().devices.ssh_store_dir).hosts;
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].target, "me@build-mac.invalid");
    assert_eq!(persisted[0].port, Some(2222));

    assert_eq!(persisted[0].identity_file.as_deref(), Some("~/.ssh/build_mac"));

    // Saving an edit keeps what was not touched, the identity file included.
    click_in_view(&mut app, &format!("ssh-more-{host_id}"));
    app.wait_until("the Edit menuitem", |a| a.role("menuitem", "Edit…").is_some());
    app.click_role("menuitem", "Edit…");
    app.wait_until("the Edit SSH host dialog", |a| a.role("dialog", "Edit SSH host").is_some());
    // Enter in a field saves, as the button does (`submitOnEnter`, simulator-ssh-hosts.tsx:409).
    click_in_view(&mut app, "ssh-editor-port");
    app.h.press("Enter");
    app.wait_until("the edit to save", |a| a.role("dialog", "Edit SSH host").is_none());
    assert_eq!(read_ssh_hosts(&app.h.state().devices.ssh_store_dir).hosts, persisted);

    // Test connection runs the probe without installing or saving anything.
    click_in_view(&mut app, &format!("ssh-more-{host_id}"));
    app.wait_until("the Test menuitem", |a| a.role("menuitem", "Test connection").is_some());
    app.click_role("menuitem", "Test connection");
    app.wait_until("the SSH probe", |a| {
        a.h.state()
            .devices
            .ui
            .ssh_editor
            .checks
            .get(&host_id)
            .is_some_and(|check| !matches!(check, aiden_devices::shared::device_ssh_hosts::DeviceHostCheck::Pending))
    });
    assert_eq!(backend.ssh_inspect_calls(), vec![host_id.clone()]);

    // Relaunching keeps the saved host, disconnected until asked.
    let mut app = app.relaunch();
    open_simulator_settings(&mut app);
    app.wait_until("the reloaded host row", |a| a.h.by_key(&format!("ssh-host-{host_id}")).is_some());
    assert!(app.has_text_containing("Not connected"));

    // The row menu opens Remove… and asks before deleting from disk.
    click_in_view(&mut app, &format!("ssh-more-{host_id}"));
    app.wait_until("the Remove menuitem", |a| a.role("menuitem", "Remove…").is_some());
    app.click_role("menuitem", "Remove…");
    app.wait_until("the remove confirmation", |a| a.role("alertdialog", "Remove Build Mac?").is_some());
    click_in_view(&mut app, "ssh-remove-confirm");
    app.wait_until("the row to disappear", |a| a.h.by_key(&format!("ssh-host-{host_id}")).is_none());
    // The row goes first; the saved file follows on the device thread.
    app.wait_until("the host to leave the saved file", |a| {
        read_ssh_hosts(&a.h.state().devices.ssh_store_dir).hosts.is_empty()
    });
    assert_eq!(backend.ssh_inspect_calls(), vec![host_id]);
}
