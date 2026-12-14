//! Generation activation gate and settlement cancellation for Computer Use
//! (`main/services/computer-use/generation-gate.ts`).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Monotonic generation gate (`ComputerUseGenerationGate`).
#[derive(Debug, Default)]
pub struct ComputerUseGenerationGate {
    revision: AtomicU64,
}

impl ComputerUseGenerationGate {
    /// Creates a new gate starting at revision 0.
    #[must_use]
    pub fn new() -> Self {
        Self { revision: AtomicU64::new(0) }
    }

    /// Captures the current revision snapshot.
    #[must_use]
    pub fn snapshot(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// Returns whether `snapshot` is still current.
    #[must_use]
    pub fn is_current(&self, snapshot: u64) -> bool {
        snapshot == self.revision.load(Ordering::SeqCst)
    }

    /// Advances the revision so prior snapshots can no longer activate Computer Use.
    pub fn close(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }
}

/// Activation state tracked per stream (`ComputerUseActivationEntry`).
#[derive(Debug, Default)]
pub struct ComputerUseActivationEntry<C = ()> {
    /// Optional Computer Use controller handle attached to this stream.
    pub computer_use: Option<C>,
    /// True once a `computer_use` or `fill_form` call actually reached the access gate.
    pub computer_use_activated: bool,
}

/// Marks a stream as using Computer Use unless the gate closed after `snapshot`.
pub fn activate_computer_use_stream<C>(
    gate: &ComputerUseGenerationGate,
    snapshot: u64,
    entry: Option<&mut ComputerUseActivationEntry<C>>,
) -> bool {
    let Some(entry) = entry else {
        return false;
    };
    if !gate.is_current(snapshot) {
        return false;
    }
    entry.computer_use_activated = true;
    true
}

/// Returns stream IDs that have activated Computer Use.
#[must_use]
pub fn activated_computer_use_stream_ids<'a, C, I>(entries: I) -> Vec<String>
where
    C: 'a,
    I: IntoIterator<Item = (&'a str, &'a ComputerUseActivationEntry<C>)>,
{
    entries
        .into_iter()
        .filter(|(_, entry)| entry.computer_use_activated)
        .map(|(stream_id, _)| stream_id.to_owned())
        .collect()
}

/// Boxed async future used for driver close & stream completion settlement.
pub type BoxSettlementFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

/// One stream entry inspected by [`cancel_computer_use_and_settle`].
pub struct ComputerUseSettlementEntry {
    /// Whether this stream activated Computer Use.
    pub computer_use_activated: bool,
    /// Closure that initiates and awaits `closeAndSettle()` on the stream's controller.
    pub close_and_settle: Option<Box<dyn FnOnce() -> BoxSettlementFuture + Send>>,
    /// Optional generation completion future.
    pub completion: Option<BoxSettlementFuture>,
}

/// Closes the gate, cancels every stream that activated Computer Use, and waits for driver
/// teardown, generation completion, and removal from both owner maps.
pub async fn cancel_computer_use_and_settle<FInit, FActive, FCancel, FHas>(
    gate: &ComputerUseGenerationGate,
    take_entries: FInit,
    is_still_present: FHas,
    mut cancel: FCancel,
    timeout: Duration,
) -> Result<(), String>
where
    FInit: FnOnce() -> Vec<(String, ComputerUseSettlementEntry)>,
    FActive: FnOnce() -> Vec<(String, ComputerUseSettlementEntry)>,
    FCancel: FnMut(&str),
    FHas: Fn(&str) -> bool,
{
    let _ = std::marker::PhantomData::<FActive>;
    gate.close();
    let entries: Vec<(String, ComputerUseSettlementEntry)> = take_entries()
        .into_iter()
        .filter(|(_, entry)| entry.computer_use_activated && entry.close_and_settle.is_some())
        .collect();
    let ids: BTreeSet<String> = entries.iter().map(|(id, _)| id.clone()).collect();
    for id in &ids {
        cancel(id);
    }

    let mut tasks: Vec<BoxSettlementFuture> = Vec::new();
    for (_, entry) in entries {
        if let Some(close_fn) = entry.close_and_settle {
            tasks.push(close_fn());
        }
        if let Some(completion) = entry.completion {
            tasks.push(completion);
        }
    }

    let drain = async {
        let mut failed = false;
        let results = futures_join_all(tasks).await;
        for res in results {
            if res.is_err() {
                failed = true;
            }
        }
        // Wait until all cancelled ids have been removed from both maps.
        loop {
            if !ids.iter().any(|id| is_still_present(id)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        failed
    };

    match tokio::time::timeout(timeout, drain).await {
        Ok(true) => Err("Computer Use teardown failed. The model was not removed.".to_owned()),
        Ok(false) => Ok(()),
        Err(_) => Err("Computer Use has not stopped yet. The model was not removed. Try again.".to_owned()),
    }
}

/// Simpler two-map helper matching the TS signature (`initializations` + `active`).
pub async fn cancel_computer_use_maps_and_settle<FCancel, FHas>(
    gate: &ComputerUseGenerationGate,
    initializations: &mut BTreeMap<String, ComputerUseSettlementEntry>,
    active: &mut BTreeMap<String, ComputerUseSettlementEntry>,
    mut cancel: FCancel,
    is_still_present: FHas,
    timeout: Duration,
) -> Result<(), String>
where
    FCancel: FnMut(&str),
    FHas: Fn(&str) -> bool,
{
    gate.close();
    let mut selected = Vec::new();
    let init_ids: Vec<String> = initializations
        .iter()
        .filter(|(_, e)| e.computer_use_activated && e.close_and_settle.is_some())
        .map(|(k, _)| k.clone())
        .collect();
    for id in init_ids {
        if let Some(entry) = initializations.remove(&id) {
            selected.push((id, entry));
        }
    }
    let active_ids: Vec<String> = active
        .iter()
        .filter(|(_, e)| e.computer_use_activated && e.close_and_settle.is_some())
        .map(|(k, _)| k.clone())
        .collect();
    for id in active_ids {
        if let Some(entry) = active.remove(&id) {
            selected.push((id, entry));
        }
    }
    let ids: BTreeSet<String> = selected.iter().map(|(id, _)| id.clone()).collect();
    for id in &ids {
        cancel(id);
    }
    let mut tasks = Vec::new();
    for (_, entry) in selected {
        if let Some(close_fn) = entry.close_and_settle {
            tasks.push(close_fn());
        }
        if let Some(completion) = entry.completion {
            tasks.push(completion);
        }
    }
    let drain = async {
        let mut failed = false;
        for res in futures_join_all(tasks).await {
            if res.is_err() {
                failed = true;
            }
        }
        while ids.iter().any(|id| is_still_present(id)) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        failed
    };
    match tokio::time::timeout(timeout, drain).await {
        Ok(true) => Err("Computer Use teardown failed. The model was not removed.".to_owned()),
        Ok(false) => Ok(()),
        Err(_) => Err("Computer Use has not stopped yet. The model was not removed. Try again.".to_owned()),
    }
}

async fn futures_join_all(tasks: Vec<BoxSettlementFuture>) -> Vec<Result<(), String>> {
    let mut handles = Vec::with_capacity(tasks.len());
    for task in tasks {
        handles.push(tokio::spawn(task));
    }
    let mut out = Vec::with_capacity(handles.len());
    for handle in handles {
        match handle.await {
            Ok(res) => out.push(res),
            Err(join_err) => out.push(Err(join_err.to_string())),
        }
    }
    out
}
