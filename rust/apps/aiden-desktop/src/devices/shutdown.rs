//! How Devices ends when the app quits.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use aiden_core::{Clock as _, SystemClock};
use aiden_devices::local_device_host::terminate_running_device_commands;
use aiden_kernel::TeardownWork;

use super::{DesktopDevicesState, FeatureHost, QUIT_TIMEOUT, RECORDER_STOP_GRACE, unregister_shared_device_service};

impl DesktopDevicesState {
    /// App quit: the hub, the agent daemon, SSH tunnels and recorders end with the app. Returns
    /// the wait for them, bounded by [`QUIT_TIMEOUT`]; a second call has nothing left to end.
    pub fn begin_shutdown(&mut self) -> Option<TeardownWork> {
        if self.mailbox.closing.swap(true, Ordering::SeqCst) {
            return None;
        }
        self.stop_feeds();
        self.close_computer_screen();
        for (_, stream) in self.streams.drain() {
            stream.stop.store(true, Ordering::SeqCst);
        }
        self.jobs = None;
        unregister_shared_device_service(&self.service);
        let clock = SystemClock::new();
        let started = clock.monotonic();
        let (stopped, wait) = std::sync::mpsc::channel();
        let service = Arc::clone(&self.service);
        std::thread::spawn(move || {
            service.lock().unwrap_or_else(PoisonError::into_inner).stop();
            let _ignored = stopped.send(());
        });
        // Recordings stop on their own thread within the same budget, however long its job takes.
        let recorders = self.feature_jobs.take().map(|jobs| {
            let (stopped, wait) = std::sync::mpsc::channel();
            let _ignored = jobs.send(Box::new(move |host: &mut FeatureHost| {
                host.features.stop();
                let _ignored = stopped.send(());
                None
            }));
            wait
        });
        let host = Arc::clone(&self.host);
        Some(Box::new(move || {
            let left = || QUIT_TIMEOUT.saturating_sub(clock.monotonic().saturating_sub(started));
            let service_stopped = wait.recv_timeout(left()).is_ok();
            let recorders_stopped = recorders.as_ref().is_none_or(|wait| wait.recv_timeout(left()).is_ok());
            if !(service_stopped && recorders_stopped) {
                host.interrupt();
                let _ = terminate_running_device_commands();
            }
            // The command a recorder waited behind has ended now, so its own stop can still run.
            if let Some(wait) = recorders.filter(|_| !recorders_stopped) {
                let _ignored = wait.recv_timeout(RECORDER_STOP_GRACE);
            }
        }))
    }
}

impl Drop for DesktopDevicesState {
    fn drop(&mut self) {
        if let Some(wait) = self.begin_shutdown() {
            wait();
        }
    }
}
