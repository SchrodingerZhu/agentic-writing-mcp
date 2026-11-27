//! Job queues and worker sessions.
//!
//! The scheduler keeps one priority queue per job kind and the sessions of
//! the connected workers. It assigns each queued job to the least-loaded
//! eligible worker with a free slot, renews leases on heartbeats, requeues the
//! jobs of lost workers, and records outcomes in the [`JobStore`].
//!
//! Queued jobs gain a priority level for every
//! [`aging_secs`](JobsConfig::aging_secs) they wait. Second passes of
//! Best-mode reviews start two levels up and requeued jobs one level up.
//!
//! A job prefers the worker that ran its earlier pass or the previous
//! revision of its document, whose caches still hold the work. While that
//! worker is busy the job waits for it up to the affinity grace period, then
//! runs elsewhere; it does not wait for a paused or draining worker.
//!
//! Every assignment holds a lease that heartbeats and progress reports renew.
//! A job whose lease runs out, or whose worker disconnects, goes back to its
//! queue until its attempts are used up. A worker that registers again
//! reports the jobs it still runs: the scheduler re-attaches those it
//! expects, requeues those the worker lost, and tells the worker to abandon
//! the rest.

mod queue;
mod session;
mod state;
#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use async_trait::async_trait;
use awm_core::config::JobsConfig;
use awm_core::{
    ClusterEvent, ContextPlan, ErrorCode, JobError, JobId, JobKind, JobState, NodeAction,
    NodeStatus, QueueStats, ReviewSpec, WorkerId,
};
use awm_proto::pb;
use futures::stream::BoxStream;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use self::state::{Env, State, Timing};
use crate::Result;
use crate::cache::ResultCache;
use crate::store::{JobEvents, JobRecord, JobStore};

/// How long a job waits for the worker it prefers while that worker is busy.
pub const DEFAULT_AFFINITY_GRACE: Duration = Duration::from_secs(120);

/// How long a context planning request may take on the worker.
const PLAN_TIMEOUT: Duration = Duration::from_secs(60);

/// Messages from one worker, as the session stream delivers them.
pub type Inbound = BoxStream<'static, std::result::Result<pb::WorkerMsg, tonic::Status>>;

/// Messages to one worker. An error ends the session.
pub type Outbound = mpsc::Sender<std::result::Result<pb::ServerMsg, tonic::Status>>;

#[async_trait]
pub trait Scheduler: Send + Sync + 'static {
    /// Queues a job that the store holds in the queued state, for example a
    /// new job, an answered Best-mode review or a job recovered at start-up.
    fn enqueue(&self, record: &JobRecord) -> Result<()>;

    /// Drops a job from its queue, or tells its worker to stop it. The caller
    /// records the cancellation in the store.
    fn cancel(&self, id: JobId) -> Result<()>;

    /// The model ids that results of `kind` depend on, as the connected
    /// workers report them; `None` while no such worker is known.
    fn model_ids(&self, kind: JobKind) -> Option<Vec<String>>;

    /// Splits a paper into sections and counts their tokens on a GPU worker.
    async fn plan_context(&self, spec: &ReviewSpec) -> Result<ContextPlan>;

    /// Pauses, resumes or drains a worker.
    async fn set_node_state(&self, worker: &WorkerId, action: NodeAction) -> Result<NodeStatus>;

    /// Every worker known since start-up, connected or not.
    fn nodes(&self) -> Vec<NodeStatus>;

    fn queues(&self) -> Vec<QueueStats>;

    /// Recent cluster events, oldest first.
    fn events(&self) -> Vec<ClusterEvent>;

    /// Serves one worker session until `inbound` ends or fails. The first
    /// inbound message must be a registration.
    async fn run_session(&self, inbound: Inbound, outbound: Outbound) -> Result<()>;
}

/// What the scheduler works with.
#[derive(Clone)]
pub struct SchedulerDeps {
    pub store: Arc<dyn JobStore>,
    pub cache: Arc<dyn ResultCache>,
    pub events: JobEvents,
    pub jobs: JobsConfig,
}

/// The [`Scheduler`] of the server.
pub struct QueueScheduler {
    shared: Arc<Shared>,
    /// Stops the timer task when the scheduler is dropped.
    stop: CancellationToken,
}

struct Shared {
    env: Env,
    state: Mutex<State>,
    /// Wakes the timer task after a change that may add an earlier deadline.
    wake: Arc<Notify>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `change` under the lock, then lets the timer task look at the
    /// new deadlines.
    fn with_state<R>(&self, change: impl FnOnce(&mut State, &Env) -> R) -> R {
        let result = change(&mut self.lock(), &self.env);
        self.wake.notify_one();
        result
    }
}

impl QueueScheduler {
    /// Creates the scheduler and starts its timer task; must be called
    /// within a Tokio runtime.
    pub fn new(deps: SchedulerDeps) -> Self {
        Self::with_affinity_grace(deps, DEFAULT_AFFINITY_GRACE)
    }

    /// Like [`QueueScheduler::new`], with `grace` as the longest time a job
    /// waits for the worker it prefers.
    pub fn with_affinity_grace(deps: SchedulerDeps, grace: Duration) -> Self {
        let jobs = &deps.jobs;
        let timing = Timing {
            lease: Duration::from_secs(jobs.lease_secs),
            heartbeat: Duration::from_secs(jobs.heartbeat_secs),
            answer_timeout: Duration::from_secs(jobs.answer_timeout_secs),
            aging: Duration::from_secs(jobs.aging_secs),
            affinity_grace: grace,
            max_attempts: jobs.max_attempts,
        };
        let shared = Arc::new(Shared {
            env: Env {
                store: deps.store,
                cache: deps.cache,
                events: deps.events,
                timing,
            },
            state: Mutex::new(State::default()),
            wake: Arc::new(Notify::new()),
        });
        let stop = CancellationToken::new();
        tokio::spawn(run_timers(Arc::downgrade(&shared), stop.clone()));
        Self { shared, stop }
    }

    /// Takes over the active jobs in the store after a start: queues the
    /// queued ones, waits for the workers of running ones to re-attach them,
    /// and restarts the answer timeouts of reviews awaiting input. Returns
    /// how many jobs it took over.
    pub fn recover(&self) -> Result<usize> {
        let records = self.shared.env.store.active()?;
        for record in &records {
            match &record.state {
                JobState::Queued => self.enqueue(record)?,
                JobState::Running { .. } => self
                    .shared
                    .with_state(|state, env| state.adopt_running(env, record, Instant::now())),
                JobState::AwaitingInput { .. } => self
                    .shared
                    .with_state(|state, env| state.adopt_awaiting(env, record, Instant::now())),
                JobState::Completed { .. } | JobState::Failed(_) | JobState::Cancelled => {}
            }
        }
        tracing::info!(jobs = records.len(), "recovered active jobs");
        Ok(records.len())
    }

    /// The worker a job should prefer: the one that ran its first pass, or
    /// the one that ran the previous revision of its document.
    fn affinity(&self, record: &JobRecord) -> Option<WorkerId> {
        if record.follow_up.is_some() {
            return record.worker.clone();
        }
        let previous = record.revision_of?;
        match self.shared.env.store.get(previous) {
            Ok(previous) => previous?.worker,
            Err(error) => {
                tracing::warn!(job = %record.id, %previous, %error, "cannot read the previous revision");
                None
            }
        }
    }
}

impl Drop for QueueScheduler {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// Fires lease expiries, answer timeouts, pause ends and affinity grace ends.
async fn run_timers(shared: Weak<Shared>, stop: CancellationToken) {
    let Some(wake) = shared.upgrade().map(|shared| shared.wake.clone()) else {
        return;
    };
    loop {
        let next = match shared.upgrade() {
            Some(shared) => shared.lock().tick(&shared.env, Instant::now()),
            None => return,
        };
        tokio::select! {
            () = stop.cancelled() => return,
            () = wake.notified() => {}
            () = sleep_until_some(next) => {}
        }
    }
}

async fn sleep_until_some(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[async_trait]
impl Scheduler for QueueScheduler {
    fn enqueue(&self, record: &JobRecord) -> Result<()> {
        let affinity = self.affinity(record);
        self.shared
            .with_state(|state, env| state.enqueue(env, record, affinity, Instant::now()))
    }

    fn cancel(&self, id: JobId) -> Result<()> {
        self.shared
            .with_state(|state, env| state.cancel(env, id, Instant::now()));
        Ok(())
    }

    fn model_ids(&self, kind: JobKind) -> Option<Vec<String>> {
        if let Some(ids) = self.shared.lock().model_ids(kind) {
            return Some(ids);
        }
        self.shared
            .env
            .store
            .model_ids(kind)
            .inspect_err(|error| tracing::warn!(%kind, %error, "cannot read model ids"))
            .ok()
            .flatten()
    }

    async fn plan_context(&self, spec: &ReviewSpec) -> Result<ContextPlan> {
        let request = JobId::new().to_string();
        let (reply, outcome) = oneshot::channel();
        self.shared.with_state(|state, _| {
            state.start_plan(request.clone(), spec, reply, Instant::now())
        })?;
        let _forget = PlanGuard {
            shared: &self.shared,
            request: &request,
        };
        match tokio::time::timeout(PLAN_TIMEOUT, outcome).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err(JobError::new(
                ErrorCode::WorkerLost,
                "the worker stopped planning",
            )),
            Err(_) => Err(JobError::new(
                ErrorCode::Timeout,
                "the worker did not plan the context in time",
            )),
        }
    }

    async fn set_node_state(&self, worker: &WorkerId, action: NodeAction) -> Result<NodeStatus> {
        self.shared
            .with_state(|state, env| state.set_node_state(env, worker, action, Instant::now()))
    }

    fn nodes(&self) -> Vec<NodeStatus> {
        self.shared.lock().nodes(Instant::now())
    }

    fn queues(&self) -> Vec<QueueStats> {
        self.shared.lock().queues()
    }

    fn events(&self) -> Vec<ClusterEvent> {
        self.shared.lock().events()
    }

    async fn run_session(&self, inbound: Inbound, outbound: Outbound) -> Result<()> {
        session::run(self.shared.clone(), inbound, outbound).await
    }
}

/// Forgets a planning request however its future ends.
struct PlanGuard<'a> {
    shared: &'a Shared,
    request: &'a str,
}

impl Drop for PlanGuard<'_> {
    fn drop(&mut self) {
        self.shared.lock().forget_plan(self.request);
    }
}
