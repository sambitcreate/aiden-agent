//! Claims jobs and keeps their leases alive (`durable-jobs/worker.ts`).

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use super::contract::{HEARTBEAT_MS, JobError, JobErrorCode};
use super::service::DurableJobService;
use super::store::{ClaimedJob, JobLease};

const POLL: Duration = Duration::from_millis(1_000);
/// The most jobs one tick claims.
const CLAIMS_PER_TICK: usize = 16;
/// The longest [`DurableJobWorker::stop`] may wait.
pub const MAX_SHUTDOWN_MS: u64 = 30_000;

/// One attempt that has not settled. A cancel frees the lease at once, so the same job can be
/// claimed again while its earlier attempt is still in here.
struct Attempt {
    id: u64,
    job_id: String,
    cancel: CancellationToken,
    /// Cancelled when the attempt is over.
    done: CancellationToken,
}

#[derive(Default)]
struct State {
    stopping: bool,
    timer: Option<JoinHandle<()>>,
    active: Vec<Attempt>,
    next_id: u64,
}

struct Shared {
    service: DurableJobService,
    on_error: Box<dyn Fn(JobError) + Send + Sync>,
    owner: String,
    state: Mutex<State>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs one claim to its end, renewing its lease meanwhile.
    async fn run(&self, lease: &JobLease, cancel: &CancellationToken) {
        let mut run = std::pin::pin!(self.service.run(lease, cancel));
        let period = Duration::from_millis(HEARTBEAT_MS);
        let mut heartbeat = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let result = loop {
            tokio::select! {
                result = &mut run => break result,
                _ = heartbeat.tick() => {
                    if self.service.store.heartbeat(lease).is_err() {
                        cancel.cancel();
                    }
                }
            }
        };
        if let Err(error) = result {
            (self.on_error)(error);
        }
    }
}

/// Forgets an attempt however it ends, then tells whoever waits for it.
struct Settled {
    shared: Arc<Shared>,
    id: u64,
    done: CancellationToken,
}

impl Drop for Settled {
    fn drop(&mut self) {
        self.shared.state().active.retain(|attempt| attempt.id != self.id);
        self.done.cancel();
    }
}

/// Polls the ledger and owns the attempts it claims. Needs a Tokio runtime.
pub struct DurableJobWorker {
    shared: Arc<Shared>,
}

impl DurableJobWorker {
    pub fn new(service: DurableJobService, on_error: impl Fn(JobError) + Send + Sync + 'static) -> Self {
        Self {
            shared: Arc::new(Shared {
                service,
                on_error: Box::new(on_error),
                owner: uuid::Uuid::new_v4().to_string(),
                state: Mutex::default(),
            }),
        }
    }

    /// Looks for work now and every second until [`Self::stop`].
    pub fn start(&self) {
        let mut state = self.shared.state();
        if state.timer.is_some() {
            return;
        }
        state.stopping = false;
        let shared = Arc::clone(&self.shared);
        state.timer = Some(tokio::spawn(async move {
            let mut poll = tokio::time::interval(POLL);
            poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                poll.tick().await;
                // Not awaited: a long job never keeps the next tick from claiming more.
                drop(claim_ready(&shared));
            }
        }));
    }

    /// Claims what the ledger allows before returning; the future resolves once those jobs settle.
    /// They run whether or not it is awaited, and only the ledger limits how many run at once.
    pub fn tick(&self) -> impl Future<Output = ()> + Send + use<> {
        let claimed = claim_ready(&self.shared);
        async move {
            for done in claimed {
                done.cancelled().await;
            }
        }
    }

    /// Call after a control commits, to end the attempts it superseded promptly.
    pub fn notify_control(&self, job_id: &str) {
        for attempt in self.shared.state().active.iter().filter(|attempt| attempt.job_id == job_id) {
            attempt.cancel.cancel();
        }
    }

    /// Stops claiming, cancels every attempt and waits up to `timeout_ms` for them. `false` means
    /// one still holds its chat.
    pub async fn stop(&self, timeout_ms: u64) -> Result<bool, JobError> {
        if timeout_ms > MAX_SHUTDOWN_MS {
            return Err(JobError::new(JobErrorCode::Invalid, "Invalid job shutdown deadline."));
        }
        let running: Vec<CancellationToken> = {
            let mut state = self.shared.state();
            state.stopping = true;
            if let Some(timer) = state.timer.take() {
                timer.abort();
            }
            state
                .active
                .iter()
                .map(|attempt| {
                    attempt.cancel.cancel();
                    attempt.done.clone()
                })
                .collect()
        };
        let settled = async {
            for done in running {
                done.cancelled().await;
            }
        };
        Ok(tokio::time::timeout(Duration::from_millis(timeout_ms), settled).await.is_ok())
    }
}

/// Starts every job the ledger lets this worker have now.
fn claim_ready(shared: &Arc<Shared>) -> Vec<CancellationToken> {
    let mut claimed = Vec::new();
    while claimed.len() < CLAIMS_PER_TICK && !shared.state().stopping {
        match shared.service.store.claim(&shared.owner) {
            Ok(Some(claim)) => claimed.push(begin(shared, claim)),
            Ok(None) => break,
            Err(error) => {
                (shared.on_error)(error);
                break;
            }
        }
    }
    claimed
}

fn begin(shared: &Arc<Shared>, claim: ClaimedJob) -> CancellationToken {
    let (cancel, done) = (CancellationToken::new(), CancellationToken::new());
    let id = {
        let mut state = shared.state();
        state.next_id += 1;
        let id = state.next_id;
        state.active.push(Attempt { id, job_id: claim.job.id, cancel: cancel.clone(), done: done.clone() });
        id
    };
    let settled = Settled { shared: Arc::clone(shared), id, done: done.clone() };
    tokio::spawn(async move {
        settled.shared.run(&claim.lease, &cancel).await;
        drop(settled);
    });
    done
}
