//! Executors: what runs a job of one kind.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use awm_core::{Assignment, ContextPlan, JobError, JobKind, JobResult, Progress, ReviewSpec};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Where a running job reports progress. Only the latest report is kept, so
/// reporting never waits.
#[derive(Debug, Clone)]
pub struct ProgressSink {
    sender: Arc<watch::Sender<Progress>>,
}

impl ProgressSink {
    /// A sink and the receiver that sees its latest report.
    pub fn channel() -> (Self, watch::Receiver<Progress>) {
        let (sender, receiver) = watch::channel(Progress::default());
        let sink = Self {
            sender: Arc::new(sender),
        };
        (sink, receiver)
    }

    pub fn report(&self, progress: Progress) {
        self.sender.send_replace(progress);
    }

    pub fn stage(&self, stage: &str, done: u64, total: u64) {
        self.report(Progress::new(stage, done, total));
    }
}

#[async_trait]
pub trait Executor: Send + Sync + 'static {
    fn kind(&self) -> JobKind;

    /// The models and data files that results depend on, as they go into
    /// cache keys; reported to the server at registration.
    fn model_ids(&self) -> Vec<String>;

    /// Runs one attempt of `job`. Returns soon after `cancel` fires, with
    /// any error; the result of a cancelled job is discarded.
    ///
    /// A review result with pending questions ends the first pass of a
    /// Best-mode review; see [`JobResult::pending_questions`].
    async fn run(
        &self,
        job: Assignment,
        progress: ProgressSink,
        cancel: CancellationToken,
    ) -> Result<JobResult, JobError>;
}

/// Plans the context of a review without running it.
#[async_trait]
pub trait ContextPlanner: Send + Sync + 'static {
    async fn plan(&self, spec: &ReviewSpec) -> Result<ContextPlan, JobError>;
}

/// The executors of one worker, at most one per kind.
#[derive(Clone, Default)]
pub struct Executors {
    by_kind: BTreeMap<JobKind, Arc<dyn Executor>>,
    planner: Option<Arc<dyn ContextPlanner>>,
}

impl Executors {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `executor`, replacing one of the same kind.
    pub fn insert(&mut self, executor: Arc<dyn Executor>) {
        self.by_kind.insert(executor.kind(), executor);
    }

    pub fn set_planner(&mut self, planner: Arc<dyn ContextPlanner>) {
        self.planner = Some(planner);
    }

    pub fn get(&self, kind: JobKind) -> Option<&Arc<dyn Executor>> {
        self.by_kind.get(&kind)
    }

    pub fn planner(&self) -> Option<&Arc<dyn ContextPlanner>> {
        self.planner.as_ref()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Executor>> {
        self.by_kind.values()
    }
}

/// Runs STE checks with one dictionary.
pub struct SteExecutor {
    dictionary: Arc<awm_ste::Dictionary>,
}

impl SteExecutor {
    pub fn new(dictionary: Arc<awm_ste::Dictionary>) -> Self {
        Self { dictionary }
    }
}

#[async_trait]
impl Executor for SteExecutor {
    fn kind(&self) -> JobKind {
        JobKind::Ste
    }

    fn model_ids(&self) -> Vec<String> {
        vec![self.dictionary.id()]
    }

    async fn run(
        &self,
        _job: Assignment,
        _progress: ProgressSink,
        _cancel: CancellationToken,
    ) -> Result<JobResult, JobError> {
        Err(JobError::unimplemented("the STE executor"))
    }
}
