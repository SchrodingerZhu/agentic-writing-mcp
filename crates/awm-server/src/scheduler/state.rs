//! The scheduler's view of workers, queues, leases and waiting reviews.
//!
//! All methods run under the scheduler's lock. They call the job store, which
//! blocks for at most one transaction, but never await.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use awm_core::{
    Assignment, Capability, ClusterEvent, ContextPlan, ErrorCode, JobError, JobId, JobKind,
    JobResult, JobSpec, JobState, NodeAction, NodeState, NodeStatus, Progress, QueueStats,
    ReviewMode, ReviewSpec, SlotUsage, WorkerId, WorkerRole, cache_key,
};
use awm_proto::pb;
use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::queue::{FOLLOW_UP_BOOST, JobQueues, QueuedJob, RETRY_BOOST};
use crate::Result;
use crate::cache::ResultCache;
use crate::store::{JobEvents, JobRecord, JobStore, Transition};

/// Cluster events kept for the dashboard.
const EVENT_HISTORY: usize = 256;

/// Progress reports of one job are written to the store at most this often;
/// every report renews the lease.
const PROGRESS_SAVE_INTERVAL: Duration = Duration::from_secs(1);

/// Durations that govern scheduling.
#[derive(Debug, Clone)]
pub(super) struct Timing {
    pub lease: Duration,
    pub heartbeat: Duration,
    pub answer_timeout: Duration,
    pub aging: Duration,
    pub affinity_grace: Duration,
    pub max_attempts: u32,
}

/// What the scheduler works with besides its own state.
pub(super) struct Env {
    pub store: Arc<dyn JobStore>,
    pub cache: Arc<dyn ResultCache>,
    pub events: JobEvents,
    pub timing: Timing,
}

impl Env {
    /// Applies `transition` to the stored job and announces the new record.
    fn transition(&self, id: JobId, transition: Transition) -> Result<JobRecord> {
        let now = Timestamp::now();
        let max_attempts = self.timing.max_attempts;
        let record = self.store.update(id, &mut |record| {
            record.apply(transition.clone(), now, max_attempts)
        })?;
        self.events.publish(record.clone());
        Ok(record)
    }
}

/// A worker's first message.
#[derive(Debug, Clone)]
pub(super) struct Registration {
    pub id: WorkerId,
    pub backend: String,
    pub version: String,
    pub capabilities: Vec<Capability>,
    /// Jobs the worker still runs, with their attempts.
    pub in_flight: Vec<(JobId, u32)>,
    pub state: NodeState,
}

/// A worker's periodic report.
#[derive(Debug, Clone, Default)]
pub(super) struct Heartbeat {
    pub load: f64,
    pub memory_used_bytes: u64,
    pub memory_budget_bytes: u64,
    pub loaded_models: Vec<String>,
    pub running: Vec<(JobId, u32)>,
}

type PlanReply = oneshot::Sender<Result<ContextPlan>>;

struct Session {
    id: u64,
    sender: mpsc::UnboundedSender<pb::ServerMsg>,
}

struct Worker {
    backend: String,
    version: String,
    capabilities: Vec<Capability>,
    state: NodeState,
    /// When a timed pause ends, on the scheduler clock.
    pause_deadline: Option<Instant>,
    /// Unset while disconnected.
    session: Option<Session>,
    /// Orders registrations, newest last.
    registered: u64,
    load: f64,
    memory_used_bytes: u64,
    memory_budget_bytes: u64,
    loaded_models: Vec<String>,
    last_heartbeat: Option<Timestamp>,
}

impl Worker {
    fn capability(&self, kind: JobKind) -> Option<&Capability> {
        self.capabilities.iter().find(|cap| cap.kind == kind)
    }

    fn slots(&self, kind: JobKind) -> u32 {
        self.capability(kind).map_or(0, |cap| cap.slots)
    }

    fn model_ids(&self, kind: JobKind) -> &[String] {
        self.capability(kind).map_or(&[], |cap| &cap.model_ids)
    }

    /// The state at `now`, with an ended pause read as online.
    fn state_at(&self, now: Instant) -> NodeState {
        match (self.state, self.pause_deadline) {
            (NodeState::Paused { .. }, Some(deadline)) if deadline <= now => NodeState::Online,
            (state, _) => state,
        }
    }

    fn accepts_jobs(&self, now: Instant) -> bool {
        self.session.is_some() && self.state_at(now).accepts_jobs()
    }

    /// Queues `msg` for the worker; false when it is not connected.
    fn send(&self, msg: pb::server_msg::Msg) -> bool {
        self.session.as_ref().is_some_and(|session| {
            session
                .sender
                .send(pb::ServerMsg { msg: Some(msg) })
                .is_ok()
        })
    }

    fn set_state(&mut self, state: NodeState, now: Instant) {
        self.pause_deadline = match state {
            NodeState::Paused { until: Some(until) } => Some(instant_at(until, now)),
            _ => None,
        };
        self.state = state;
    }
}

/// A job handed to a worker.
struct Lease {
    worker: WorkerId,
    kind: JobKind,
    attempt: u32,
    deadline: Instant,
    progress_saved: Option<Instant>,
}

/// A Best-mode review waiting for answers.
struct Awaiting {
    kind: JobKind,
    deadline: Instant,
}

struct PendingPlan {
    worker: WorkerId,
    reply: PlanReply,
}

#[derive(Default)]
pub(super) struct State {
    workers: BTreeMap<WorkerId, Worker>,
    queues: JobQueues,
    running: HashMap<JobId, Lease>,
    awaiting: HashMap<JobId, Awaiting>,
    plans: HashMap<String, PendingPlan>,
    events: VecDeque<ClusterEvent>,
    next_session: u64,
}

impl State {
    // -----------------------------------------------------------------------
    // Jobs from the API and from recovery

    /// Queues a job that the store holds in the queued state. Queuing a job
    /// twice has no effect.
    pub fn enqueue(
        &mut self,
        env: &Env,
        record: &JobRecord,
        affinity: Option<WorkerId>,
        now: Instant,
    ) -> Result<()> {
        if record.state != JobState::Queued {
            return Err(JobError::invalid_input(format!(
                "job {} is {}, not queued",
                record.id,
                record.state.name()
            )));
        }
        if self.queues.contains(record.id) || self.running.contains_key(&record.id) {
            return Ok(());
        }
        self.awaiting.remove(&record.id);
        let boost = if record.follow_up.is_some() {
            FOLLOW_UP_BOOST
        } else if record.attempts > 0 {
            RETRY_BOOST
        } else {
            0
        };
        self.queues.push(QueuedJob {
            id: record.id,
            kind: record.kind(),
            since: now,
            seq: 0,
            boost,
            affinity,
        });
        self.dispatch(env, now);
        Ok(())
    }

    /// Takes over a job that was running when the server stopped. Its worker
    /// re-attaches it when it registers; otherwise its lease runs out.
    pub fn adopt_running(&mut self, env: &Env, record: &JobRecord, now: Instant) {
        match &record.worker {
            Some(worker) => {
                self.running.insert(
                    record.id,
                    Lease {
                        worker: worker.clone(),
                        kind: record.kind(),
                        attempt: record.attempts,
                        deadline: now + env.timing.lease,
                        progress_saved: None,
                    },
                );
            }
            None => self.requeue(
                env,
                record.id,
                JobError::new(ErrorCode::WorkerLost, "the job has no worker"),
                now,
            ),
        }
    }

    /// Takes over a job that waited for answers when the server stopped.
    pub fn adopt_awaiting(&mut self, env: &Env, record: &JobRecord, now: Instant) {
        let deadline = record
            .updated_at
            .checked_add(env.timing.answer_timeout)
            .map_or(now, |at| instant_at(at, now));
        self.awaiting.insert(
            record.id,
            Awaiting {
                kind: record.kind(),
                deadline,
            },
        );
    }

    /// Removes a job from its queue or tells its worker to stop.
    pub fn cancel(&mut self, env: &Env, id: JobId, now: Instant) {
        self.queues.remove(id);
        self.awaiting.remove(&id);
        if let Some(lease) = self.running.remove(&id) {
            self.send_cancel(&lease.worker, id, "the job was cancelled");
            self.dispatch(env, now);
        }
    }

    // -----------------------------------------------------------------------
    // Sessions

    /// Registers a worker and reconciles the jobs it reports with the jobs
    /// the scheduler expects from it. Returns the session id and the
    /// receiver of the messages for the worker, which start with
    /// `Registered`. A previous session of the same worker is superseded.
    pub fn register(
        &mut self,
        env: &Env,
        registration: Registration,
        now: Instant,
    ) -> (u64, mpsc::UnboundedReceiver<pb::ServerMsg>) {
        let Registration {
            id,
            backend,
            version,
            capabilities,
            in_flight,
            state,
        } = registration;
        self.next_session += 1;
        let session = self.next_session;
        let (sender, receiver) = mpsc::unbounded_channel();

        self.remember_model_ids(env, &id, &capabilities);
        let state = match state {
            NodeState::Offline => NodeState::Online,
            state => state,
        };
        let mut worker = Worker {
            backend,
            version,
            capabilities,
            state: NodeState::Online,
            pause_deadline: None,
            session: Some(Session {
                id: session,
                sender,
            }),
            registered: session,
            load: 0.0,
            memory_used_bytes: 0,
            memory_budget_bytes: 0,
            loaded_models: Vec::new(),
            last_heartbeat: None,
        };
        worker.set_state(state, now);
        // Dropping the previous session's sender ends that session.
        let superseded = self
            .workers
            .insert(id.clone(), worker)
            .is_some_and(|previous| previous.session.is_some());

        // Re-attach what the worker still runs, tell it to drop what nobody
        // expects any more, and requeue what it lost. `Registered` goes out
        // before any assignment that the requeue may cause.
        let mut abandon = Vec::new();
        for &(job, attempt) in &in_flight {
            match self.running.get_mut(&job) {
                Some(lease) if lease.worker == id && lease.attempt == attempt => {
                    lease.deadline = now + env.timing.lease;
                }
                _ => abandon.push(job.to_string()),
            }
        }
        let reattached = in_flight.len() - abandon.len();
        self.workers[&id].send(pb::server_msg::Msg::Registered(pb::Registered {
            heartbeat_interval_ms: millis(env.timing.heartbeat),
            lease_ms: millis(env.timing.lease),
            abandon_job_ids: abandon,
        }));
        let lost: Vec<JobId> = self
            .running
            .iter()
            .filter(|(job, lease)| {
                lease.worker == id && !in_flight.contains(&(**job, lease.attempt))
            })
            .map(|(job, _)| *job)
            .collect();
        for &job in &lost {
            self.requeue(
                env,
                job,
                JobError::new(ErrorCode::WorkerLost, "the worker no longer runs the job"),
                now,
            );
        }
        tracing::info!(
            worker = %id,
            session,
            superseded,
            reattached,
            requeued = lost.len(),
            "worker registered"
        );
        self.event(format!("{id} connected"));
        self.dispatch(env, now);
        (session, receiver)
    }

    /// Ends a session: the worker is offline and its running jobs go back
    /// to the queue. Does nothing if a newer session replaced this one.
    pub fn session_closed(&mut self, env: &Env, id: &WorkerId, session: u64, now: Instant) {
        let Some(worker) = self.workers.get_mut(id) else {
            return;
        };
        if worker.session.as_ref().map(|s| s.id) != Some(session) {
            return;
        }
        worker.session = None;
        let jobs = self.jobs_of(id);
        for &job in &jobs {
            self.requeue(
                env,
                job,
                JobError::new(ErrorCode::WorkerLost, "the worker disconnected"),
                now,
            );
        }
        for (_, plan) in self.plans.extract_if(|_, plan| plan.worker == *id) {
            let _ = plan.reply.send(Err(JobError::new(
                ErrorCode::WorkerLost,
                "the worker disconnected while planning",
            )));
        }
        tracing::info!(worker = %id, session, requeued = jobs.len(), "worker disconnected");
        self.event(match jobs.len() {
            0 => format!("{id} disconnected"),
            n => format!("{id} disconnected; {n} running jobs requeued"),
        });
        self.dispatch(env, now);
    }

    /// Whether `session` is the current session of worker `id`.
    pub fn is_current(&self, id: &WorkerId, session: u64) -> bool {
        self.workers
            .get(id)
            .and_then(|worker| worker.session.as_ref())
            .is_some_and(|current| current.id == session)
    }

    // -----------------------------------------------------------------------
    // Worker messages

    pub fn heartbeat(&mut self, env: &Env, id: &WorkerId, heartbeat: Heartbeat, now: Instant) {
        let Some(worker) = self.workers.get_mut(id) else {
            return;
        };
        worker.load = heartbeat.load;
        worker.memory_used_bytes = heartbeat.memory_used_bytes;
        worker.memory_budget_bytes = heartbeat.memory_budget_bytes;
        worker.loaded_models = heartbeat.loaded_models;
        worker.last_heartbeat = Some(Timestamp::now());

        let mut unexpected = Vec::new();
        for (job, attempt) in heartbeat.running {
            match self.running.get_mut(&job) {
                Some(held) if held.worker == *id && held.attempt == attempt => {
                    held.deadline = now + env.timing.lease;
                }
                // An older attempt that a newer assignment replaces.
                Some(held) if held.worker == *id => {}
                _ => unexpected.push(job),
            }
        }
        for job in unexpected {
            self.send_cancel(id, job, "the server no longer expects this job");
        }
    }

    pub fn progress(
        &mut self,
        env: &Env,
        id: &WorkerId,
        job: JobId,
        attempt: u32,
        progress: Progress,
        now: Instant,
    ) {
        let Some(lease) = self.lease_mut(id, job, attempt) else {
            tracing::debug!(%job, attempt, "progress of a job the worker does not hold");
            return;
        };
        lease.deadline = now + env.timing.lease;
        let due = lease
            .progress_saved
            .is_none_or(|saved| now.duration_since(saved) >= PROGRESS_SAVE_INTERVAL);
        if !due {
            return;
        }
        lease.progress_saved = Some(now);
        if let Err(error) = env.transition(job, Transition::Progress(progress)) {
            tracing::warn!(%job, %error, "cannot record progress");
        }
    }

    /// A worker finished a job, or the first pass of a Best-mode review.
    pub fn finished(
        &mut self,
        env: &Env,
        id: &WorkerId,
        job: JobId,
        attempt: u32,
        result: JobResult,
        now: Instant,
    ) {
        let Some(lease) = self.take_lease(id, job, attempt) else {
            tracing::debug!(%job, attempt, "result of a job the worker does not hold");
            return;
        };
        if !result.pending_questions().is_empty() {
            match env.transition(job, Transition::AwaitingInput { result }) {
                Ok(_) => {
                    self.awaiting.insert(
                        job,
                        Awaiting {
                            kind: lease.kind,
                            deadline: now + env.timing.answer_timeout,
                        },
                    );
                }
                Err(error) => tracing::warn!(%job, %error, "cannot record the first pass"),
            }
        } else {
            let completed = Transition::Completed {
                result: result.clone(),
                cached: false,
            };
            match env.transition(job, completed) {
                Ok(record) => cache_result(env, &record, result),
                Err(error) => tracing::warn!(%job, %error, "cannot record the result"),
            }
        }
        self.dispatch(env, now);
    }

    pub fn failed(
        &mut self,
        env: &Env,
        id: &WorkerId,
        job: JobId,
        attempt: u32,
        error: JobError,
        now: Instant,
    ) {
        if self.take_lease(id, job, attempt).is_none() {
            tracing::debug!(%job, attempt, "failure of a job the worker does not hold");
            return;
        }
        if matches!(
            error.code,
            ErrorCode::Unavailable | ErrorCode::ResourceExhausted
        ) {
            // The worker handed the job back (paused, draining, full or
            // shutting down); that is not the job's fault.
            self.return_job(env, job, &error.message, now);
        } else if error.is_retryable() {
            self.requeue(env, job, error, now);
        } else {
            tracing::info!(%job, %error, "job failed");
            if let Err(error) = env.transition(job, Transition::Failed(error)) {
                tracing::warn!(%job, %error, "cannot record the failure");
            }
        }
        self.dispatch(env, now);
    }

    /// The worker changed its state on its own, for example through its
    /// local control socket.
    pub fn state_changed(&mut self, env: &Env, id: &WorkerId, state: NodeState, now: Instant) {
        let Some(worker) = self.workers.get_mut(id) else {
            return;
        };
        let state = match state {
            NodeState::Offline => NodeState::Online,
            state => state,
        };
        worker.set_state(state, now);
        self.event(format!("{id} is {}", describe(state)));
        self.dispatch(env, now);
    }

    pub fn context_planned(&mut self, id: &WorkerId, request: &str, outcome: Result<ContextPlan>) {
        match self.plans.remove(request) {
            Some(plan) if plan.worker == *id => {
                let _ = plan.reply.send(outcome);
            }
            Some(plan) => {
                // Not this worker's request; keep waiting for the right one.
                self.plans.insert(request.to_owned(), plan);
            }
            None => tracing::debug!(request, "context plan nobody waits for"),
        }
    }

    // -----------------------------------------------------------------------
    // Admin and planning

    pub fn set_node_state(
        &mut self,
        env: &Env,
        id: &WorkerId,
        action: NodeAction,
        now: Instant,
    ) -> Result<NodeStatus> {
        let worker = self
            .workers
            .get_mut(id)
            .ok_or_else(|| JobError::new(ErrorCode::NotFound, format!("unknown worker {id}")))?;
        if worker.session.is_none() {
            return Err(JobError::new(
                ErrorCode::Unavailable,
                format!("{id} is not connected"),
            ));
        }
        let (state, msg) = match action {
            NodeAction::Pause {
                until,
                now: requeue,
            } => (
                NodeState::Paused { until },
                pb::server_msg::Msg::Pause(pb::node_action::Pause {
                    until_unix_ms: until.map(awm_proto::to_unix_ms),
                    now: requeue,
                }),
            ),
            NodeAction::Resume => (
                NodeState::Online,
                pb::server_msg::Msg::Resume(pb::node_action::Resume {}),
            ),
            NodeAction::Drain => (
                NodeState::Draining,
                pb::server_msg::Msg::Drain(pb::node_action::Drain {}),
            ),
        };
        worker.set_state(state, now);
        worker.send(msg);
        if let NodeAction::Pause { now: true, .. } = action {
            for job in self.jobs_of(id) {
                self.send_cancel(id, job, "the worker was paused");
                self.return_job(env, job, "the worker was paused", now);
            }
        }
        self.event(format!("{id} is {}", describe(state)));
        self.dispatch(env, now);
        Ok(self.status(id, &self.workers[id], now))
    }

    /// Sends a planning request to a GPU worker that serves reviews.
    pub fn start_plan(
        &mut self,
        request: String,
        spec: &ReviewSpec,
        reply: PlanReply,
        now: Instant,
    ) -> Result<()> {
        let worker = self
            .workers
            .iter()
            .filter(|(id, worker)| {
                id.role == WorkerRole::Gpu
                    && worker.session.is_some()
                    && worker.capability(JobKind::Review).is_some()
            })
            .min_by(|(a_id, a), (b_id, b)| {
                (!a.accepts_jobs(now))
                    .cmp(&!b.accepts_jobs(now))
                    .then(a.load.total_cmp(&b.load))
                    .then(a_id.cmp(b_id))
            })
            .map(|(id, _)| id.clone())
            .ok_or_else(|| {
                JobError::new(
                    ErrorCode::Unavailable,
                    "no connected worker can plan a review",
                )
            })?;
        self.workers[&worker].send(pb::server_msg::Msg::PlanContext(pb::PlanContext {
            request_id: request.clone(),
            spec: Some(pb::JsonPayload::encode(spec)),
        }));
        self.plans.insert(request, PendingPlan { worker, reply });
        Ok(())
    }

    pub fn forget_plan(&mut self, request: &str) {
        self.plans.remove(request);
    }

    // -----------------------------------------------------------------------
    // Timers

    /// Expires leases, answer deadlines and pauses, assigns what can run,
    /// and returns when to look again.
    pub fn tick(&mut self, env: &Env, now: Instant) -> Option<Instant> {
        let expired: Vec<JobId> = self
            .running
            .iter()
            .filter(|(_, lease)| lease.deadline <= now)
            .map(|(job, _)| *job)
            .collect();
        for job in expired {
            if let Some(lease) = self.running.get(&job) {
                let worker = lease.worker.clone();
                tracing::info!(%job, %worker, "lease expired");
                self.send_cancel(&worker, job, "the lease expired");
            }
            self.requeue(
                env,
                job,
                JobError::new(
                    ErrorCode::WorkerLost,
                    "the worker stopped renewing the lease",
                ),
                now,
            );
        }

        let unanswered: Vec<JobId> = self
            .awaiting
            .iter()
            .filter(|(_, awaiting)| awaiting.deadline <= now)
            .map(|(job, _)| *job)
            .collect();
        for job in unanswered {
            self.awaiting.remove(&job);
            match env.transition(job, Transition::AnswerTimeout) {
                Ok(_) => tracing::info!(%job, "no answers in time; finished with the first pass"),
                // Answered or cancelled meanwhile.
                Err(error) => tracing::debug!(%job, %error, "answer timeout not applied"),
            }
        }

        let resumed: Vec<WorkerId> = self
            .workers
            .iter()
            .filter(|(_, worker)| worker.pause_deadline.is_some_and(|at| at <= now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in resumed {
            if let Some(worker) = self.workers.get_mut(&id) {
                worker.set_state(NodeState::Online, now);
            }
            self.event(format!("{id} is {}", describe(NodeState::Online)));
        }

        self.dispatch(env, now);

        let grace = env.timing.affinity_grace;
        let affinity_ends = self
            .queues
            .iter()
            .filter(|job| job.affinity.is_some())
            .map(|job| job.since + grace)
            .filter(|&at| at > now);
        self.running
            .values()
            .map(|lease| lease.deadline)
            .chain(self.awaiting.values().map(|awaiting| awaiting.deadline))
            .chain(
                self.workers
                    .values()
                    .filter_map(|worker| worker.pause_deadline),
            )
            .chain(affinity_ends)
            .min()
    }

    // -----------------------------------------------------------------------
    // Views

    pub fn nodes(&self, now: Instant) -> Vec<NodeStatus> {
        self.workers
            .iter()
            .map(|(id, worker)| self.status(id, worker, now))
            .collect()
    }

    pub fn queues(&self) -> Vec<QueueStats> {
        JobKind::ALL
            .into_iter()
            .map(|kind| QueueStats {
                kind,
                queued: count(self.queues.len(kind)),
                running: count(self.running.values().filter(|l| l.kind == kind).count()),
                awaiting_input: count(self.awaiting.values().filter(|a| a.kind == kind).count()),
            })
            .collect()
    }

    pub fn events(&self) -> Vec<ClusterEvent> {
        self.events.iter().cloned().collect()
    }

    /// The model ids of the newest registered worker that runs `kind`,
    /// preferring connected workers.
    pub fn model_ids(&self, kind: JobKind) -> Option<Vec<String>> {
        self.workers
            .values()
            .filter_map(|worker| Some((worker, worker.capability(kind)?)))
            .max_by_key(|(worker, _)| (worker.session.is_some(), worker.registered))
            .map(|(_, cap)| cap.model_ids.clone())
    }

    // -----------------------------------------------------------------------
    // Internals

    /// Assigns queued jobs to workers with free slots, highest priority
    /// first. A job with an affinity waits for its worker for the grace
    /// period unless that worker was paused or drained.
    fn dispatch(&mut self, env: &Env, now: Instant) {
        for kind in JobKind::ALL {
            for job in self.queues.ordered(kind, now, env.timing.aging) {
                let candidates = self.free_workers(kind, now);
                if candidates.is_empty() {
                    break;
                }
                let target = match &job.affinity {
                    Some(preferred) if candidates.iter().any(|(id, _)| id == preferred) => {
                        preferred.clone()
                    }
                    Some(preferred) if self.waits_for(preferred, &job, env, now) => continue,
                    _ => least_loaded(&candidates),
                };
                self.assign(env, &job, target, now);
            }
        }
    }

    /// Workers that accept `kind` and have a free slot, with their load:
    /// the share of busy slots, then the reported load.
    fn free_workers(&self, kind: JobKind, now: Instant) -> Vec<(WorkerId, (f64, f64))> {
        self.workers
            .iter()
            .filter(|(_, worker)| worker.accepts_jobs(now))
            .filter_map(|(id, worker)| {
                let slots = worker.slots(kind);
                let busy = self
                    .running
                    .values()
                    .filter(|lease| lease.worker == *id && lease.kind == kind)
                    .count() as u32;
                (busy < slots).then(|| (id.clone(), (busy as f64 / slots as f64, worker.load)))
            })
            .collect()
    }

    fn waits_for(&self, preferred: &WorkerId, job: &QueuedJob, env: &Env, now: Instant) -> bool {
        let gave_up = self.workers.get(preferred).is_some_and(|worker| {
            matches!(
                worker.state_at(now),
                NodeState::Paused { .. } | NodeState::Draining
            )
        });
        !gave_up && now < job.since + env.timing.affinity_grace
    }

    fn assign(&mut self, env: &Env, job: &QueuedJob, target: WorkerId, now: Instant) {
        let model_ids = self.workers[&target].model_ids(job.kind).to_vec();
        let max_attempts = env.timing.max_attempts;
        let at = Timestamp::now();
        let mut stale = false;
        let updated = env.store.update(job.id, &mut |record| {
            if record.state != JobState::Queued {
                stale = true;
                return Err(JobError::invalid_input("the job is no longer queued"));
            }
            if record.key.is_none() {
                record.key = Some(cache_key(&record.spec, &model_ids));
            }
            let attempt = record.attempts + 1;
            let assigned = Transition::Assigned {
                worker: target.clone(),
                attempt,
            };
            record.apply(assigned, at, max_attempts)
        });
        let record = match updated {
            Ok(record) => record,
            Err(error) if stale || error.code == ErrorCode::NotFound => {
                tracing::debug!(job = %job.id, %error, "dropping a job that is no longer queued");
                self.queues.remove(job.id);
                return;
            }
            Err(error) => {
                tracing::error!(job = %job.id, %error, "cannot record the assignment");
                return;
            }
        };
        env.events.publish(record.clone());
        self.queues.remove(job.id);
        self.running.insert(
            job.id,
            Lease {
                worker: target.clone(),
                kind: job.kind,
                attempt: record.attempts,
                deadline: now + env.timing.lease,
                progress_saved: None,
            },
        );
        tracing::info!(job = %job.id, worker = %target, attempt = record.attempts, "assigned");
        let assignment = Assignment {
            job_id: record.id,
            attempt: record.attempts,
            spec: record.spec,
            follow_up: record.follow_up,
        };
        // A closed session requeues its leases when it ends.
        self.workers[&target].send(pb::server_msg::Msg::Assign(assignment.into()));
    }

    /// Puts a running job back into its queue, or fails it when its attempts
    /// are used up.
    fn requeue(&mut self, env: &Env, job: JobId, error: JobError, now: Instant) {
        self.put_back(
            env,
            job,
            error.message.clone(),
            Transition::Requeued(error),
            now,
        );
    }

    /// Puts a running job back into its queue without counting the attempt,
    /// for hand-backs that are not the job's fault.
    fn return_job(&mut self, env: &Env, job: JobId, reason: &str, now: Instant) {
        self.put_back(env, job, reason.to_owned(), Transition::Returned, now);
    }

    fn put_back(
        &mut self,
        env: &Env,
        job: JobId,
        reason: String,
        transition: Transition,
        now: Instant,
    ) {
        self.running.remove(&job);
        match env.transition(job, transition) {
            Ok(record) if record.state == JobState::Queued => {
                self.event(format!("job {job} requeued: {reason}"));
                if let Err(error) = self.enqueue(env, &record, None, now) {
                    tracing::error!(%job, %error, "cannot queue the job again");
                }
            }
            Ok(record) => {
                tracing::info!(%job, state = record.state.name(), "job not requeued");
                self.event(format!(
                    "job {job} failed after {} attempts",
                    record.attempts
                ));
            }
            Err(error) => tracing::warn!(%job, %error, "cannot requeue the job"),
        }
    }

    fn lease_mut(&mut self, id: &WorkerId, job: JobId, attempt: u32) -> Option<&mut Lease> {
        self.running
            .get_mut(&job)
            .filter(|lease| lease.worker == *id && lease.attempt == attempt)
    }

    fn take_lease(&mut self, id: &WorkerId, job: JobId, attempt: u32) -> Option<Lease> {
        self.lease_mut(id, job, attempt)?;
        self.running.remove(&job)
    }

    fn jobs_of(&self, id: &WorkerId) -> Vec<JobId> {
        self.running
            .iter()
            .filter(|(_, lease)| lease.worker == *id)
            .map(|(job, _)| *job)
            .collect()
    }

    fn send_cancel(&self, id: &WorkerId, job: JobId, reason: &str) {
        if let Some(worker) = self.workers.get(id) {
            worker.send(pb::server_msg::Msg::Cancel(pb::Cancel {
                job_id: job.to_string(),
                reason: reason.to_owned(),
            }));
        }
    }

    /// Persists the model ids that `id` reports, so that cache keys can be
    /// computed after a restart before any worker connects.
    fn remember_model_ids(&self, env: &Env, id: &WorkerId, capabilities: &[Capability]) {
        for cap in capabilities {
            let others = self.workers.iter().filter(|(other, w)| {
                *other != id && w.session.is_some() && w.capability(cap.kind).is_some()
            });
            for (other, worker) in others {
                if sorted(worker.model_ids(cap.kind)) != sorted(&cap.model_ids) {
                    tracing::warn!(
                        kind = %cap.kind,
                        worker = %id,
                        %other,
                        "workers report different models for the same job kind"
                    );
                }
            }
            match env.store.model_ids(cap.kind) {
                Ok(Some(stored)) if stored == cap.model_ids => {}
                Ok(_) => {
                    if let Err(error) = env.store.set_model_ids(cap.kind, &cap.model_ids) {
                        tracing::warn!(kind = %cap.kind, %error, "cannot store model ids");
                    }
                }
                Err(error) => tracing::warn!(kind = %cap.kind, %error, "cannot read model ids"),
            }
        }
    }

    fn status(&self, id: &WorkerId, worker: &Worker, now: Instant) -> NodeStatus {
        let leases: Vec<(&JobId, &Lease)> = self
            .running
            .iter()
            .filter(|(_, lease)| lease.worker == *id)
            .collect();
        let slots = worker
            .capabilities
            .iter()
            .map(|cap| SlotUsage {
                kind: cap.kind,
                total: cap.slots,
                busy: count(leases.iter().filter(|(_, l)| l.kind == cap.kind).count()),
            })
            .collect();
        let mut running_jobs: Vec<JobId> = leases.iter().map(|(job, _)| **job).collect();
        running_jobs.sort_unstable();
        NodeStatus {
            node: id.node.clone(),
            role: id.role,
            backend: worker.backend.clone(),
            state: if worker.session.is_some() {
                worker.state_at(now)
            } else {
                NodeState::Offline
            },
            capabilities: worker.capabilities.clone(),
            slots,
            load: worker.load,
            memory_used_bytes: worker.memory_used_bytes,
            memory_budget_bytes: worker.memory_budget_bytes,
            loaded_models: worker.loaded_models.clone(),
            running_jobs,
            last_heartbeat: worker.last_heartbeat,
            version: worker.version.clone(),
        }
    }

    fn event(&mut self, message: String) {
        if self.events.len() == EVENT_HISTORY {
            self.events.pop_front();
        }
        self.events.push_back(ClusterEvent {
            at: Timestamp::now(),
            message,
        });
    }
}

/// Stores a fresh result under the job's cache key. Best-mode reviews depend
/// on the caller's answers, which the key does not cover, so they are not
/// cached.
fn cache_result(env: &Env, record: &JobRecord, result: JobResult) {
    let best = matches!(&record.spec, JobSpec::Review(spec) if spec.mode == ReviewMode::Best);
    let Some(key) = record.key.clone().filter(|_| !best) else {
        return;
    };
    if let Err(error) = env.cache.insert(key, result) {
        tracing::warn!(job = %record.id, %error, "cannot cache the result");
    }
}

fn least_loaded(candidates: &[(WorkerId, (f64, f64))]) -> WorkerId {
    candidates
        .iter()
        .min_by(|(a_id, (a_share, a_load)), (b_id, (b_share, b_load))| {
            a_share
                .total_cmp(b_share)
                .then(a_load.total_cmp(b_load))
                .then(a_id.cmp(b_id))
        })
        .map(|(id, _)| id.clone())
        .expect("candidates are not empty")
}

fn describe(state: NodeState) -> String {
    match state {
        NodeState::Online => "online".to_owned(),
        NodeState::Paused { until: None } => "paused".to_owned(),
        NodeState::Paused { until: Some(until) } => format!("paused until {until}"),
        NodeState::Draining => "draining".to_owned(),
        NodeState::Offline => "offline".to_owned(),
    }
}

fn sorted(ids: &[String]) -> Vec<&str> {
    let mut ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    ids.sort_unstable();
    ids
}

/// The scheduler-clock instant of wall-clock time `at`; `now` if it passed.
fn instant_at(at: Timestamp, now: Instant) -> Instant {
    let ahead = Timestamp::now().duration_until(at);
    now + Duration::try_from(ahead).unwrap_or(Duration::ZERO)
}

fn millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
