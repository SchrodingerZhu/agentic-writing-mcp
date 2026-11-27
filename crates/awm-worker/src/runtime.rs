//! The worker process: the session with the server, job dispatch and local
//! state.
//!
//! Jobs run in their own tasks and outlive sessions. When the connection
//! drops they keep running, and the next registration reports them, so the
//! server can re-attach them. Outcomes wait in an outbox until a session
//! delivers them.

use std::collections::{HashMap, VecDeque};
use std::num::NonZero;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::Context;
use async_trait::async_trait;
use awm_client::ClusterToken;
use awm_core::control::LocalStatus;
use awm_core::{
    Assignment, ErrorCode, JobError, JobId, JobKind, JobResult, NodeAction, NodeState, Progress,
    ReviewSpec, WorkerConfig, WorkerId, WorkerRole,
};
use awm_proto::pb::{self, context_planned, server_msg, worker_msg};
use futures::FutureExt;
use jiff::Timestamp;
use tokio::sync::{Notify, OnceCell, mpsc, watch};
use tokio::time::Instant;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use tonic::Streaming;
use tracing::Instrument;

use crate::artifacts::ArtifactCache;
use crate::control::{ControlSocket, ControlTarget};
use crate::executors::{ExecutorSetup, Executors, ProgressSink, Resources, SteSetup};
use crate::pause::PauseStore;

/// Heartbeat interval until the server announces its own.
const DEFAULT_HEARTBEAT: Duration = Duration::from_secs(5);
/// Shortest delay between reconnection attempts.
const MIN_BACKOFF: Duration = Duration::from_millis(500);
/// How long a shutdown lets running jobs finish before handing them back;
/// well within the stop timeout of systemd.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(20);
/// How long the server has to answer the registration.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a closing session waits for the server to end its side.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a shutdown waits for cancelled jobs to return.
const CANCEL_WAIT: Duration = Duration::from_secs(5);
/// How often changed job progress is sent.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);
/// How often unused models are unloaded.
const IDLE_CHECK: Duration = Duration::from_secs(60);
/// Longest sleep of the pause timer before it checks the wall clock again,
/// which keeps on moving while the machine is suspended.
const PAUSE_RECHECK: Duration = Duration::from_secs(60);
/// Server messages buffered before sending waits.
const SESSION_BUFFER: usize = 64;

/// How a worker process runs.
#[derive(Debug, Clone)]
pub struct RuntimeOptions {
    /// URL of the server.
    pub server: String,
    pub token: ClusterToken,
    pub worker: WorkerId,
    /// Inference backend reported to the server.
    pub backend: String,
    /// Concurrent jobs per kind.
    pub slots: Vec<(JobKind, u32)>,
    /// Where the pause state is kept.
    pub state_dir: PathBuf,
    pub control_socket: Option<PathBuf>,
    /// Bounds of the delay between reconnection attempts.
    pub min_backoff: Duration,
    pub max_backoff: Duration,
    /// How long a shutdown lets running jobs finish before handing them back
    /// to the server.
    pub shutdown_grace: Duration,
}

impl RuntimeOptions {
    pub fn from_config(config: &WorkerConfig, role: WorkerRole) -> anyhow::Result<Self> {
        let token = ClusterToken::from_file(&config.cluster_token_file)?;
        let node = match &config.node {
            Some(node) => node.clone(),
            None => awm_core::config::local_hostname().context("cannot read the host name")?,
        };
        Ok(Self {
            server: config.server.clone(),
            token,
            worker: WorkerId::new(node, role),
            backend: config.backend(role).to_owned(),
            slots: config.slots(role),
            state_dir: config.state_dir.clone(),
            control_socket: Some(config.control_socket(role)),
            min_backoff: MIN_BACKOFF,
            max_backoff: Duration::from_secs(config.max_backoff_secs),
            shutdown_grace: SHUTDOWN_GRACE,
        })
    }
}

/// Runs the worker until SIGINT or SIGTERM, reconnecting to the server with
/// capped, jittered backoff whenever the session ends.
pub async fn run(config: WorkerConfig, role: WorkerRole) -> anyhow::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let options = RuntimeOptions::from_config(&config, role)?;
    let runtime = Runtime::new(options, executor_setup(&config, role)?)?;

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let shutdown = CancellationToken::new();
    let trigger = shutdown.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
        tracing::info!("stopping");
        trigger.cancel();
    });
    runtime.run(shutdown).await
}

fn executor_setup(
    config: &WorkerConfig,
    role: WorkerRole,
) -> anyhow::Result<Arc<dyn ExecutorSetup>> {
    match role {
        WorkerRole::Cpu => Ok(Arc::new(SteSetup::new(
            ArtifactCache::new(&config.cache_dir.join("artifacts")),
            config.ste_dictionary.clone(),
        ))),
        WorkerRole::Gpu => gpu_setup(config),
    }
}

#[cfg(feature = "gpu")]
fn gpu_setup(config: &WorkerConfig) -> anyhow::Result<Arc<dyn ExecutorSetup>> {
    let gpu = config
        .gpu
        .as_ref()
        .context("a GPU worker needs a [gpu] section in its configuration")?;
    Ok(Arc::new(crate::executors::gpu_executors(gpu)))
}

#[cfg(not(feature = "gpu"))]
fn gpu_setup(_config: &WorkerConfig) -> anyhow::Result<Arc<dyn ExecutorSetup>> {
    anyhow::bail!("this build of awm-worker runs CPU jobs only; use a GPU build for --role gpu")
}

/// Delays between reconnection attempts with capped decorrelated jitter:
/// each delay is drawn uniformly between the base and three times the
/// previous delay, and capped.
#[derive(Debug, Clone)]
pub struct Backoff {
    base: Duration,
    cap: Duration,
    previous: Duration,
}

impl Backoff {
    pub fn new(base: Duration, cap: Duration) -> Self {
        let base = base.min(cap);
        Self {
            base,
            cap,
            previous: base,
        }
    }

    pub fn next_delay(&mut self) -> Duration {
        let upper = self.previous.saturating_mul(3).min(self.cap);
        let delay = if upper <= self.base {
            self.base
        } else {
            let nanos = |d: Duration| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
            Duration::from_nanos(rand::random_range(nanos(self.base)..=nanos(upper)))
        };
        self.previous = delay;
        delay
    }

    /// Starts over from the base delay, after a successful connection.
    pub fn reset(&mut self) {
        self.previous = self.base;
    }
}

/// A worker process.
pub struct Runtime {
    shared: Arc<Shared>,
    setup: Arc<dyn ExecutorSetup>,
}

/// Inspects and controls a running [`Runtime`].
#[derive(Clone)]
pub struct RuntimeHandle(Arc<Shared>);

impl Runtime {
    /// A runtime whose executors `setup` creates; restores the persisted
    /// pause state.
    pub fn new(options: RuntimeOptions, setup: Arc<dyn ExecutorSetup>) -> anyhow::Result<Self> {
        let pause = PauseStore::new(&options.state_dir, options.worker.role);
        let state = pause.load().with_context(|| {
            format!(
                "cannot restore the worker state from {}",
                pause.path().display()
            )
        })?;
        if state != NodeState::Online {
            tracing::info!(?state, "restored the worker state");
        }
        let shared = Shared {
            options,
            pause,
            executors: OnceCell::new(),
            inner: Mutex::new(Inner {
                state,
                stopping: false,
                session: None,
                jobs: HashMap::new(),
                outbox: VecDeque::new(),
                released: false,
            }),
            transitions: tokio::sync::Mutex::new(()),
            outbox_ready: Notify::new(),
            state_changed: Notify::new(),
            job_ended: Notify::new(),
        };
        Ok(Self {
            shared: Arc::new(shared),
            setup,
        })
    }

    pub fn handle(&self) -> RuntimeHandle {
        RuntimeHandle(self.shared.clone())
    }

    /// Serves the server and the control socket until `shutdown` fires, then
    /// lets running jobs finish within the grace period and hands the others
    /// back to the server.
    pub async fn run(self, shutdown: CancellationToken) -> anyhow::Result<()> {
        let shared = self.shared;
        let control = match &shared.options.control_socket {
            Some(path) => {
                let socket = ControlSocket::bind(path).context("cannot open the control socket")?;
                Some(tokio::spawn(
                    socket.serve(Arc::new(RuntimeHandle(shared.clone()))),
                ))
            }
            None => None,
        };
        let timer = tokio::spawn(shared.clone().expire_pauses());
        let maintenance = tokio::spawn(shared.clone().release_idle());
        let stop_sessions = CancellationToken::new();
        let sessions = tokio::spawn(shared.clone().sessions(self.setup, stop_sessions.clone()));

        shutdown.cancelled().await;
        shared.wind_down(&stop_sessions).await;
        if let Err(error) = sessions.await {
            tracing::error!(%error, "the session task failed");
        }
        let _ = tokio::time::timeout(CANCEL_WAIT, shared.jobs_ended(|_| true)).await;

        timer.abort();
        maintenance.abort();
        if let Some(control) = control {
            control.abort();
        }
        if let Some(resources) = shared.resources()
            && let Err(error) = resources.release().await
        {
            tracing::warn!(%error, "cannot release the models");
        }
        Ok(())
    }
}

impl RuntimeHandle {
    pub fn status(&self) -> LocalStatus {
        self.0.status()
    }

    /// Applies `action` as a local request, persists it, and tells the
    /// server when connected.
    pub async fn apply(&self, action: NodeAction) -> Result<LocalStatus, JobError> {
        self.0.apply(action, Origin::Local).await?;
        Ok(self.0.status())
    }
}

#[async_trait]
impl ControlTarget for RuntimeHandle {
    async fn status(&self) -> LocalStatus {
        RuntimeHandle::status(self)
    }

    async fn apply(&self, action: NodeAction) -> Result<LocalStatus, JobError> {
        RuntimeHandle::apply(self, action).await
    }
}

/// Who asked for a state change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Server,
    Local,
}

#[derive(Debug, thiserror::Error)]
enum SessionError {
    #[error(transparent)]
    Connect(#[from] awm_client::ClientError),
    #[error("cannot set up the executors: {0}")]
    Setup(JobError),
    #[error("the session failed: {0}")]
    Status(Box<tonic::Status>),
    #[error("{0}")]
    Protocol(&'static str),
    #[error("the session closed")]
    Closed,
}

impl From<tonic::Status> for SessionError {
    fn from(status: tonic::Status) -> Self {
        Self::Status(Box::new(status))
    }
}

struct Shared {
    options: RuntimeOptions,
    pause: PauseStore,
    executors: OnceCell<Executors>,
    inner: Mutex<Inner>,
    /// Serializes state changes, so they persist in the order they apply.
    transitions: tokio::sync::Mutex<()>,
    /// The outbox has messages.
    outbox_ready: Notify,
    /// The node state changed.
    state_changed: Notify,
    /// A job task returned.
    job_ended: Notify,
}

struct Inner {
    state: NodeState,
    /// Set by a shutdown: no new jobs.
    stopping: bool,
    /// Sends to the server while a session is up.
    session: Option<mpsc::Sender<pb::WorkerMsg>>,
    jobs: HashMap<JobId, RunningJob>,
    /// Job outcomes not yet handed to a session.
    outbox: VecDeque<pb::WorkerMsg>,
    /// Whether the resources were released for the current pause.
    released: bool,
}

struct RunningJob {
    attempt: u32,
    kind: JobKind,
    cancel: CancellationToken,
    progress: watch::Receiver<Progress>,
    /// False once the job was cancelled or handed back; its outcome is
    /// dropped.
    reportable: bool,
}

impl Inner {
    /// Why a new job cannot start, if it cannot.
    fn refusal(&self) -> Option<&'static str> {
        if self.stopping {
            return Some("the worker is shutting down");
        }
        match self.state {
            NodeState::Online => None,
            NodeState::Paused { .. } => Some("the worker is paused"),
            NodeState::Draining => Some("the worker is draining"),
            NodeState::Offline => Some("the worker is offline"),
        }
    }

    /// Jobs the server should consider this worker's: running ones and
    /// those whose outcome is not delivered yet.
    fn in_flight(&self) -> Vec<pb::InFlight> {
        let running = self
            .jobs
            .iter()
            .filter(|(_, job)| job.reportable)
            .map(|(id, job)| pb::InFlight {
                job_id: id.to_string(),
                attempt: job.attempt,
            });
        let finished = self
            .outbox
            .iter()
            .filter_map(job_of)
            .map(|(id, attempt)| pb::InFlight {
                job_id: id.to_owned(),
                attempt,
            });
        running.chain(finished).collect()
    }

    /// Cancels the running jobs and tells the server to queue them again.
    fn hand_back(&mut self, why: &str) {
        let Inner { jobs, outbox, .. } = self;
        for (&id, job) in jobs.iter_mut().filter(|(_, job)| job.reportable) {
            tracing::info!(job = %id, why, "handing back job");
            job.reportable = false;
            job.cancel.cancel();
            outbox.push_back(failed(
                id,
                job.attempt,
                JobError::new(ErrorCode::Unavailable, why),
            ));
        }
    }
}

impl Shared {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn resources(&self) -> Option<Arc<dyn Resources>> {
        self.executors.get()?.resources().cloned()
    }

    fn slots(&self, kind: JobKind) -> usize {
        self.options
            .slots
            .iter()
            .find(|(k, _)| *k == kind)
            .map_or(0, |&(_, slots)| slots as usize)
    }

    fn status(&self) -> LocalStatus {
        let resources = self.resources();
        let inner = self.inner();
        let mut running_jobs: Vec<JobId> = inner
            .jobs
            .iter()
            .filter(|(_, job)| job.reportable)
            .map(|(&id, _)| id)
            .collect();
        running_jobs.sort_unstable();
        LocalStatus {
            worker: self.options.worker.clone(),
            backend: self.options.backend.clone(),
            state: inner.state,
            connected: inner.session.is_some(),
            running_jobs,
            loaded_models: resources
                .as_ref()
                .map(|r| r.loaded_models())
                .unwrap_or_default(),
            memory_used_bytes: resources.as_ref().map_or(0, |r| r.memory_used()),
            memory_budget_bytes: resources.as_ref().map_or(0, |r| r.memory_budget()),
        }
    }

    fn post(&self, message: pb::WorkerMsg) {
        self.inner().outbox.push_back(message);
        self.outbox_ready.notify_one();
    }

    // -----------------------------------------------------------------------
    // Jobs

    fn start_job(self: &Arc<Self>, assign: pb::Assign) {
        let attempt = assign.attempt;
        let id = match awm_proto::convert::job_id(&assign.job_id) {
            Ok(id) => id,
            Err(error) => {
                tracing::warn!(%error, "ignoring an assignment with an invalid job id");
                return;
            }
        };
        let refuse = |error: JobError| {
            tracing::warn!(job = %id, %error, "refusing job");
            self.post(failed(id, attempt, error));
        };
        let assignment = match Assignment::try_from(assign) {
            Ok(assignment) => assignment,
            Err(error) => {
                return refuse(JobError::invalid_input(format!(
                    "invalid assignment: {error}"
                )));
            }
        };
        let kind = assignment.spec.kind();
        let Some(executor) = self.executors.get().and_then(|e| e.get(kind)).cloned() else {
            return refuse(JobError::new(
                ErrorCode::Unsupported,
                format!("this worker does not run {kind} jobs"),
            ));
        };

        let (sink, progress) = ProgressSink::channel();
        let cancel = CancellationToken::new();
        let refusal = {
            let mut inner = self.inner();
            let busy = inner
                .jobs
                .iter()
                .filter(|&(&other, job)| other != id && job.kind == kind && job.reportable)
                .count();
            if let Some(why) = inner.refusal() {
                Some(JobError::new(ErrorCode::Unavailable, why))
            } else if inner
                .jobs
                .get(&id)
                .is_some_and(|job| job.attempt >= attempt)
            {
                tracing::debug!(job = %id, attempt, "ignoring a repeated assignment");
                return;
            } else if busy >= self.slots(kind) {
                Some(JobError::new(
                    ErrorCode::ResourceExhausted,
                    format!("all {kind} slots of this worker are busy"),
                ))
            } else {
                let job = RunningJob {
                    attempt,
                    kind,
                    cancel: cancel.clone(),
                    progress,
                    reportable: true,
                };
                if let Some(previous) = inner.jobs.insert(id, job) {
                    previous.cancel.cancel();
                }
                inner.released = false;
                None
            }
        };
        if let Some(error) = refusal {
            return refuse(error);
        }

        let shared = self.clone();
        let span = tracing::info_span!("job", id = %id, attempt, %kind);
        tokio::spawn(
            async move {
                tracing::info!("job started");
                let result = AssertUnwindSafe(executor.run(assignment, sink, cancel))
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| Err(JobError::internal("the executor panicked")));
                match &result {
                    Ok(_) => tracing::info!("job finished"),
                    Err(error) => tracing::info!(%error, "job failed"),
                }
                shared.finish_job(id, attempt, result);
            }
            .instrument(span),
        );
    }

    fn finish_job(self: &Arc<Self>, id: JobId, attempt: u32, result: Result<JobResult, JobError>) {
        let mut inner = self.inner();
        if inner
            .jobs
            .get(&id)
            .is_some_and(|job| job.attempt == attempt)
            && let Some(job) = inner.jobs.remove(&id)
            && job.reportable
        {
            inner.outbox.push_back(outcome(id, attempt, result));
        }
        self.release_if_paused(&mut inner);
        drop(inner);
        self.outbox_ready.notify_one();
        self.job_ended.notify_one();
    }

    /// Stops job `id` and drops its outcome, delivered or not.
    fn cancel_job(&self, id: &str, why: &str) {
        let Ok(job_id) = awm_proto::convert::job_id(id) else {
            tracing::warn!(id, "ignoring a cancellation with an invalid job id");
            return;
        };
        let mut inner = self.inner();
        if let Some(job) = inner.jobs.get_mut(&job_id) {
            tracing::info!(job = id, why, "cancelling job");
            job.reportable = false;
            job.cancel.cancel();
        }
        inner
            .outbox
            .retain(|message| job_of(message).is_none_or(|(job, _)| job != id));
    }

    /// Waits until no job satisfies `running`.
    async fn jobs_ended(&self, running: impl Fn(&RunningJob) -> bool) {
        loop {
            let ended = self.job_ended.notified();
            if !self.inner().jobs.values().any(&running) {
                return;
            }
            ended.await;
        }
    }

    /// Releases the resources once a pause has let every job end.
    fn release_if_paused(&self, inner: &mut Inner) {
        if !matches!(inner.state, NodeState::Paused { .. })
            || inner.released
            || !inner.jobs.is_empty()
        {
            return;
        }
        let Some(resources) = self.resources() else {
            return;
        };
        inner.released = true;
        tokio::spawn(async move {
            match resources.release().await {
                Ok(()) => tracing::info!("released the models for the pause"),
                Err(error) => tracing::warn!(%error, "cannot release the models"),
            }
        });
    }

    async fn release_idle(self: Arc<Self>) {
        let mut interval = tokio::time::interval(IDLE_CHECK);
        loop {
            interval.tick().await;
            if let Some(resources) = self.resources()
                && let Err(error) = resources.release_idle().await
            {
                tracing::warn!(%error, "cannot unload unused models");
            }
        }
    }

    // -----------------------------------------------------------------------
    // State

    async fn apply(&self, action: NodeAction, origin: Origin) -> Result<NodeState, JobError> {
        let _transition = self.transitions.lock().await;
        self.transition(action, origin).await
    }

    /// Changes the node state; the caller holds `transitions`.
    async fn transition(&self, action: NodeAction, origin: Origin) -> Result<NodeState, JobError> {
        let state = match action {
            NodeAction::Pause { until, .. } => NodeState::Paused { until }.at(Timestamp::now()),
            NodeAction::Resume => NodeState::Online,
            NodeAction::Drain => NodeState::Draining,
        };
        let store = self.pause.clone();
        let saved = tokio::task::spawn_blocking(move || store.save(&state))
            .await
            .map_err(|err| err.to_string())
            .and_then(|saved| saved.map_err(|err| err.to_string()));

        let session = {
            let mut inner = self.inner();
            if inner.state != state {
                tracing::info!(?state, ?origin, "worker state changed");
            }
            inner.state = state;
            if matches!(action, NodeAction::Pause { now: true, .. }) {
                inner.hand_back("the worker was paused");
            }
            if !matches!(state, NodeState::Paused { .. }) {
                inner.released = false;
            }
            self.release_if_paused(&mut inner);
            inner.session.clone()
        };
        self.outbox_ready.notify_one();
        self.state_changed.notify_one();

        if origin == Origin::Local
            && let Some(session) = session
        {
            let change = pb::StateChange {
                state: Some(state.into()),
            };
            // A closed session is fine: the next registration carries the state.
            let _ = session
                .send(message(worker_msg::Msg::StateChange(change)))
                .await;
        }
        saved.map_err(|err| {
            JobError::internal(format!(
                "the state changed but cannot be saved, so it will not survive a restart: {err}"
            ))
        })?;
        Ok(state)
    }

    /// Resumes the worker when its pause ends.
    async fn expire_pauses(self: Arc<Self>) {
        loop {
            let changed = self.state_changed.notified();
            let NodeState::Paused { until: Some(until) } = self.inner().state else {
                changed.await;
                continue;
            };
            let left =
                Duration::try_from(until.duration_since(Timestamp::now())).unwrap_or_default();
            tokio::select! {
                () = tokio::time::sleep(left.min(PAUSE_RECHECK)) => {}
                () = changed => continue,
            }
            let _transition = self.transitions.lock().await;
            let state = self.inner().state;
            if state == (NodeState::Paused { until: Some(until) })
                && state.at(Timestamp::now()) == NodeState::Online
            {
                tracing::info!("the pause ended");
                if let Err(error) = self.transition(NodeAction::Resume, Origin::Local).await {
                    tracing::warn!(%error, "cannot end the pause");
                }
            }
        }
    }

    /// Stops taking jobs, lets running jobs finish within the grace period,
    /// hands the others back, and ends the session.
    async fn wind_down(&self, stop_sessions: &CancellationToken) {
        self.inner().stopping = true;
        let grace = self.options.shutdown_grace;
        if tokio::time::timeout(grace, self.jobs_ended(|job| job.reportable))
            .await
            .is_err()
        {
            self.inner().hand_back("the worker is shutting down");
            self.outbox_ready.notify_one();
        }
        stop_sessions.cancel();
    }

    // -----------------------------------------------------------------------
    // Sessions

    /// Keeps a session with the server up until `stop` fires.
    async fn sessions(self: Arc<Self>, setup: Arc<dyn ExecutorSetup>, stop: CancellationToken) {
        let mut backoff = Backoff::new(self.options.min_backoff, self.options.max_backoff);
        loop {
            match self.session(setup.as_ref(), &stop, &mut backoff).await {
                Ok(()) if stop.is_cancelled() => return,
                Ok(()) => tracing::info!("the server ended the session"),
                Err(error) => tracing::warn!(%error, "session failed"),
            }
            let delay = backoff.next_delay();
            tracing::debug!(?delay, "reconnecting");
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = stop.cancelled() => return,
            }
        }
    }

    async fn session(
        self: &Arc<Self>,
        setup: &dyn ExecutorSetup,
        stop: &CancellationToken,
        backoff: &mut Backoff,
    ) -> Result<(), SessionError> {
        let (sender, mut inbound, registered) = tokio::select! {
            connected = self.connect(setup) => connected?,
            () = stop.cancelled() => return Ok(()),
        };
        backoff.reset();
        let heartbeat = match registered.heartbeat_interval_ms {
            0 => DEFAULT_HEARTBEAT,
            ms => Duration::from_millis(ms.into()),
        };
        tracing::info!(server = self.options.server, "registered");
        for id in &registered.abandon_job_ids {
            self.cancel_job(id, "the server abandoned it");
        }
        self.inner().session = Some(sender.clone());

        let scope = CancellationToken::new();
        let result = self
            .serve(&mut inbound, &sender, heartbeat, stop, &scope)
            .await;
        self.inner().session = None;
        scope.cancel();
        if result.is_ok() && stop.is_cancelled() {
            // Ending our side lets the server finish reading what we sent.
            drop(sender);
            let drain = async { while let Ok(Some(_)) = inbound.message().await {} };
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, drain).await;
        }
        result
    }

    /// Connects, creates the executors if needed, and registers.
    async fn connect(
        &self,
        setup: &dyn ExecutorSetup,
    ) -> Result<
        (
            mpsc::Sender<pb::WorkerMsg>,
            Streaming<pb::ServerMsg>,
            pb::Registered,
        ),
        SessionError,
    > {
        let channel = awm_client::tcp_channel(&self.options.server).await?;
        let mut client = awm_client::worker_client(channel, &self.options.token);
        let executors = self
            .executors
            .get_or_try_init(|| setup.build(&mut client))
            .await
            .map_err(SessionError::Setup)?;

        let (sender, receiver) = mpsc::channel(SESSION_BUFFER);
        sender
            .send(self.register(executors))
            .await
            .map_err(|_| SessionError::Closed)?;
        let mut inbound = client
            .session(ReceiverStream::new(receiver))
            .await?
            .into_inner();
        let first = tokio::time::timeout(REGISTER_TIMEOUT, inbound.message())
            .await
            .map_err(|_| SessionError::Protocol("the server did not answer the registration"))??;
        match first.and_then(|message| message.msg) {
            Some(server_msg::Msg::Registered(registered)) => Ok((sender, inbound, registered)),
            Some(_) => Err(SessionError::Protocol(
                "the server did not start with a registration answer",
            )),
            None => Err(SessionError::Protocol(
                "the server closed the session during registration",
            )),
        }
    }

    fn register(&self, executors: &Executors) -> pb::WorkerMsg {
        let capabilities = self
            .options
            .slots
            .iter()
            .filter(|&&(_, slots)| slots > 0)
            .filter_map(|&(kind, slots)| {
                let executor = executors.get(kind)?;
                Some(pb::Capability {
                    kind: pb::JobKind::from(kind).into(),
                    slots,
                    model_ids: executor.model_ids(),
                })
            })
            .collect();
        let inner = self.inner();
        message(worker_msg::Msg::Register(pb::Register {
            node: self.options.worker.node.clone(),
            role: pb::WorkerRole::from(self.options.worker.role).into(),
            backend: self.options.backend.clone(),
            capabilities,
            in_flight: inner.in_flight(),
            state: Some(inner.state.into()),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }))
    }

    async fn serve(
        self: &Arc<Self>,
        inbound: &mut Streaming<pb::ServerMsg>,
        sender: &mpsc::Sender<pb::WorkerMsg>,
        heartbeat: Duration,
        stop: &CancellationToken,
        scope: &CancellationToken,
    ) -> Result<(), SessionError> {
        let mut heartbeats = tokio::time::interval(heartbeat);
        heartbeats.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut progress =
            tokio::time::interval_at(Instant::now() + PROGRESS_INTERVAL, PROGRESS_INTERVAL);
        loop {
            self.flush(sender).await?;
            tokio::select! {
                () = stop.cancelled() => return self.flush(sender).await,
                received = inbound.message() => match received? {
                    Some(pb::ServerMsg { msg: Some(msg) }) => self.handle(msg, sender, scope).await,
                    Some(pb::ServerMsg { msg: None }) => tracing::warn!("ignoring an empty server message"),
                    None => return Ok(()),
                },
                _ = heartbeats.tick() => send(sender, self.heartbeat()).await?,
                _ = progress.tick() => {
                    for update in self.progress_updates() {
                        send(sender, update).await?;
                    }
                }
                () = self.outbox_ready.notified() => {}
            }
        }
    }

    /// Hands the outbox to the session, keeping what it cannot take.
    async fn flush(&self, sender: &mpsc::Sender<pb::WorkerMsg>) -> Result<(), SessionError> {
        loop {
            let Some(message) = self.inner().outbox.pop_front() else {
                return Ok(());
            };
            if let Err(mpsc::error::SendError(message)) = sender.send(message).await {
                self.inner().outbox.push_front(message);
                return Err(SessionError::Closed);
            }
        }
    }

    async fn handle(
        self: &Arc<Self>,
        msg: server_msg::Msg,
        sender: &mpsc::Sender<pb::WorkerMsg>,
        scope: &CancellationToken,
    ) {
        let action = match msg {
            server_msg::Msg::Registered(_) => {
                tracing::warn!("ignoring a repeated registration answer");
                return;
            }
            server_msg::Msg::Assign(assign) => return self.start_job(assign),
            server_msg::Msg::Cancel(cancel) => {
                return self.cancel_job(&cancel.job_id, &cancel.reason);
            }
            server_msg::Msg::PlanContext(request) => {
                return self.plan(request, sender.clone(), scope.clone());
            }
            server_msg::Msg::Pause(pause) => match NodeAction::try_from(pause) {
                Ok(action) => action,
                Err(error) => {
                    tracing::warn!(%error, "ignoring an invalid pause request");
                    return;
                }
            },
            server_msg::Msg::Resume(_) => NodeAction::Resume,
            server_msg::Msg::Drain(_) => NodeAction::Drain,
        };
        if let Err(error) = self.apply(action, Origin::Server).await {
            tracing::warn!(%error, "cannot apply the state change from the server");
        }
    }

    fn plan(
        &self,
        request: pb::PlanContext,
        sender: mpsc::Sender<pb::WorkerMsg>,
        scope: CancellationToken,
    ) {
        let planner = self.executors.get().and_then(|e| e.planner()).cloned();
        let span = tracing::info_span!("plan_context", request = request.request_id);
        tokio::spawn(
            async move {
                let planning = async {
                    let planner = planner.ok_or_else(|| {
                        JobError::new(
                            ErrorCode::Unsupported,
                            "this worker does not plan review contexts",
                        )
                    })?;
                    let spec: ReviewSpec = request
                        .spec
                        .ok_or_else(|| JobError::invalid_input("the request has no review"))?
                        .decode()
                        .map_err(|err| JobError::invalid_input(format!("invalid review: {err}")))?;
                    planner.plan(&spec).await
                };
                let outcome = tokio::select! {
                    outcome = planning => outcome,
                    () = scope.cancelled() => return,
                };
                let outcome = match outcome {
                    Ok(plan) => context_planned::Outcome::Plan(pb::JsonPayload::encode(&plan)),
                    Err(error) => {
                        tracing::info!(%error, "cannot plan the review context");
                        context_planned::Outcome::Error(error.into())
                    }
                };
                let planned = pb::ContextPlanned {
                    request_id: request.request_id,
                    outcome: Some(outcome),
                };
                let _ = sender
                    .send(message(worker_msg::Msg::ContextPlanned(planned)))
                    .await;
            }
            .instrument(span),
        );
    }

    fn heartbeat(&self) -> pb::WorkerMsg {
        let resources = self.resources();
        let running = self.inner().in_flight();
        message(worker_msg::Msg::Heartbeat(pb::Heartbeat {
            load: load_per_cpu(),
            memory_used_bytes: resources.as_ref().map_or(0, |r| r.memory_used()),
            memory_budget_bytes: resources.as_ref().map_or(0, |r| r.memory_budget()),
            loaded_models: resources
                .as_ref()
                .map(|r| r.loaded_models())
                .unwrap_or_default(),
            running,
        }))
    }

    /// Progress reports of the jobs whose progress changed since the last.
    fn progress_updates(&self) -> Vec<pb::WorkerMsg> {
        let mut inner = self.inner();
        inner
            .jobs
            .iter_mut()
            .filter(|(_, job)| job.reportable && job.progress.has_changed().unwrap_or(false))
            .map(|(id, job)| {
                message(worker_msg::Msg::Progress(pb::JobProgress {
                    job_id: id.to_string(),
                    attempt: job.attempt,
                    progress: Some(job.progress.borrow_and_update().clone().into()),
                }))
            })
            .collect()
    }
}

async fn send(
    sender: &mpsc::Sender<pb::WorkerMsg>,
    message: pb::WorkerMsg,
) -> Result<(), SessionError> {
    sender.send(message).await.map_err(|_| SessionError::Closed)
}

fn message(msg: worker_msg::Msg) -> pb::WorkerMsg {
    pb::WorkerMsg { msg: Some(msg) }
}

fn failed(id: JobId, attempt: u32, error: JobError) -> pb::WorkerMsg {
    message(worker_msg::Msg::Failed(pb::JobFailed {
        job_id: id.to_string(),
        attempt,
        error: Some(error.into()),
    }))
}

fn outcome(id: JobId, attempt: u32, result: Result<JobResult, JobError>) -> pb::WorkerMsg {
    let job_id = id.to_string();
    match result {
        Ok(result) if !result.pending_questions().is_empty() => {
            message(worker_msg::Msg::AwaitingInput(pb::JobAwaitingInput {
                job_id,
                attempt,
                questions: result
                    .pending_questions()
                    .iter()
                    .cloned()
                    .map(Into::into)
                    .collect(),
                result: Some(pb::JsonPayload::encode(&result)),
            }))
        }
        Ok(result) => message(worker_msg::Msg::Result(pb::JobResult {
            job_id,
            attempt,
            result: Some(pb::JsonPayload::encode(&result)),
        })),
        Err(error) => failed(id, attempt, error),
    }
}

/// The job and attempt an outcome message is about.
fn job_of(message: &pb::WorkerMsg) -> Option<(&str, u32)> {
    match message.msg.as_ref()? {
        worker_msg::Msg::Result(m) => Some((&m.job_id, m.attempt)),
        worker_msg::Msg::Failed(m) => Some((&m.job_id, m.attempt)),
        worker_msg::Msg::AwaitingInput(m) => Some((&m.job_id, m.attempt)),
        _ => None,
    }
}

/// The one-minute load average divided by the number of logical CPUs.
fn load_per_cpu() -> f64 {
    let cpus = std::thread::available_parallelism().map_or(1, NonZero::get) as f64;
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
        .map_or(0.0, |load| load / cpus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_stays_within_bounds() {
        let base = Duration::from_millis(100);
        let cap = Duration::from_secs(2);
        let mut backoff = Backoff::new(base, cap);
        let delays: Vec<_> = (0..200).map(|_| backoff.next_delay()).collect();
        assert!(delays.iter().all(|&d| base <= d && d <= cap));
        assert!(delays.iter().any(|&d| d > base * 3), "the delay grows");
        backoff.reset();
        assert!(backoff.next_delay() <= base * 3);

        let mut tight = Backoff::new(Duration::from_secs(5), Duration::from_secs(1));
        assert_eq!(tight.next_delay(), Duration::from_secs(1));
    }
}
