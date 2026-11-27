//! Durable job records and the job state machine.
//!
//! The server keeps every job in a [`JobStore`]. A record holds what the
//! public [`Job`] view shows plus what the server needs to run the job again
//! after a restart: the spec, the cache key, attempts and worker affinity.

use std::sync::Arc;

use awm_core::{
    Answer, CacheKey, FollowUp, Job, JobError, JobId, JobKind, JobResult, JobSpec, JobState,
    Principal, Progress, WorkerId,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::Result;

/// Everything the server stores about a job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: JobId,
    pub owner: Principal,
    /// The normalized spec.
    pub spec: JobSpec,
    /// Unset while no worker has reported the models that results of this
    /// kind depend on; computed at the first assignment then.
    pub key: Option<CacheKey>,
    /// An earlier job on a previous revision of the same document.
    pub revision_of: Option<JobId>,
    pub state: JobState,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Attempts started so far; the next assignment uses `attempts + 1`.
    pub attempts: u32,
    /// The worker of the latest attempt. The scheduler prefers it for the
    /// second pass of a Best-mode review and for later revisions.
    pub worker: Option<WorkerId>,
    /// Input of the second pass of a Best-mode review.
    pub follow_up: Option<FollowUp>,
    /// Set when completed, and for the first pass while awaiting input.
    pub result: Option<JobResult>,
}

impl JobRecord {
    /// A new queued job.
    pub fn new(
        owner: Principal,
        spec: JobSpec,
        key: Option<CacheKey>,
        revision_of: Option<JobId>,
        now: Timestamp,
    ) -> Self {
        Self {
            id: JobId::new(),
            owner,
            spec,
            key,
            revision_of,
            state: JobState::Queued,
            created_at: now,
            updated_at: now,
            attempts: 0,
            worker: None,
            follow_up: None,
            result: None,
        }
    }

    pub fn kind(&self) -> JobKind {
        self.spec.kind()
    }

    /// The job as clients see it; the result is left out unless asked for.
    pub fn view(&self, with_result: bool) -> Job {
        Job {
            id: self.id,
            kind: self.kind(),
            owner: self.owner.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            state: self.state.clone(),
            result: if with_result {
                self.result.clone()
            } else {
                None
            },
        }
    }

    /// Applies `transition` at `now`, or fails with
    /// [`ErrorCode::InvalidInput`](awm_core::ErrorCode::InvalidInput) when the
    /// job's state does not allow it. A requeue past `max_attempts` fails the
    /// job instead.
    pub fn apply(
        &mut self,
        transition: Transition,
        now: Timestamp,
        max_attempts: u32,
    ) -> Result<()> {
        let _ = (transition, now, max_attempts);
        Err(JobError::unimplemented("the job state machine"))
    }
}

/// A change of a job's state.
#[derive(Debug, Clone, PartialEq)]
pub enum Transition {
    /// A worker took the job; queued to running.
    Assigned {
        worker: WorkerId,
        attempt: u32,
    },
    /// The running job reported progress.
    Progress(Progress),
    /// The first pass of a Best-mode review finished with questions.
    AwaitingInput {
        result: JobResult,
    },
    /// The caller answered the questions; awaiting input to queued, with the
    /// follow-up set for the second pass.
    Answered(Vec<Answer>),
    /// No answers arrived in time; awaiting input to completed with the
    /// first-pass review.
    AnswerTimeout,
    Completed {
        result: JobResult,
        cached: bool,
    },
    /// A final error.
    Failed(JobError),
    /// The worker was lost or reported a retryable error; running to queued,
    /// or to failed once the attempts are used up.
    Requeued(JobError),
    Cancelled,
}

/// Which jobs to list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobFilter {
    /// Only jobs of this owner; `None` means all owners.
    pub owner: Option<Principal>,
    /// Only queued, running and awaiting-input jobs.
    pub active_only: bool,
    pub limit: usize,
}

/// Durable storage of job records.
///
/// Methods block for at most one database transaction.
pub trait JobStore: Send + Sync + 'static {
    /// Stores a new record; fails if the id exists.
    fn insert(&self, record: &JobRecord) -> Result<()>;

    fn get(&self, id: JobId) -> Result<Option<JobRecord>>;

    /// Runs `change` on the record in one transaction and returns the stored
    /// result. Nothing is written when `change` fails. Fails with
    /// [`ErrorCode::NotFound`](awm_core::ErrorCode::NotFound) for an unknown id.
    fn update(
        &self,
        id: JobId,
        change: &mut dyn FnMut(&mut JobRecord) -> Result<()>,
    ) -> Result<JobRecord>;

    /// Matching records, newest first.
    fn list(&self, filter: &JobFilter) -> Result<Vec<JobRecord>>;

    /// All queued, running and awaiting-input records, oldest first; used to
    /// recover after a restart.
    fn active(&self) -> Result<Vec<JobRecord>>;

    /// The active record with this cache key, if any, so that equal requests
    /// share one execution.
    fn find_active(&self, key: &CacheKey) -> Result<Option<JobRecord>>;

    /// Deletes finished records last updated before `before`; returns how
    /// many were deleted.
    fn purge_finished(&self, before: Timestamp) -> Result<usize>;

    /// The model ids that workers last reported for `kind`, kept across
    /// restarts so that cache keys can be computed before a worker connects.
    fn model_ids(&self, kind: JobKind) -> Result<Option<Vec<String>>>;

    fn set_model_ids(&self, kind: JobKind, ids: &[String]) -> Result<()>;
}

/// The [`JobStore`] on a redb database file.
#[derive(Debug)]
pub struct RedbJobStore {
    _private: (),
}

impl RedbJobStore {
    /// Opens or creates the database at `path`.
    pub fn open(path: &std::path::Path) -> Result<Self> {
        let _ = path;
        Ok(Self { _private: () })
    }
}

impl JobStore for RedbJobStore {
    fn insert(&self, _record: &JobRecord) -> Result<()> {
        Err(unimplemented())
    }

    fn get(&self, _id: JobId) -> Result<Option<JobRecord>> {
        Err(unimplemented())
    }

    fn update(
        &self,
        _id: JobId,
        _change: &mut dyn FnMut(&mut JobRecord) -> Result<()>,
    ) -> Result<JobRecord> {
        Err(unimplemented())
    }

    fn list(&self, _filter: &JobFilter) -> Result<Vec<JobRecord>> {
        Err(unimplemented())
    }

    fn active(&self) -> Result<Vec<JobRecord>> {
        Err(unimplemented())
    }

    fn find_active(&self, _key: &CacheKey) -> Result<Option<JobRecord>> {
        Err(unimplemented())
    }

    fn purge_finished(&self, _before: Timestamp) -> Result<usize> {
        Err(unimplemented())
    }

    fn model_ids(&self, _kind: JobKind) -> Result<Option<Vec<String>>> {
        Err(unimplemented())
    }

    fn set_model_ids(&self, _kind: JobKind, _ids: &[String]) -> Result<()> {
        Err(unimplemented())
    }
}

fn unimplemented() -> JobError {
    JobError::unimplemented("the job store")
}

/// Broadcasts every stored change of a job, for watchers and long polls.
#[derive(Debug, Clone)]
pub struct JobEvents {
    sender: broadcast::Sender<Arc<JobRecord>>,
}

impl JobEvents {
    /// Changes a slow receiver may lag behind before it misses some.
    const CAPACITY: usize = 1024;

    pub fn new() -> Self {
        Self {
            sender: broadcast::channel(Self::CAPACITY).0,
        }
    }

    pub fn publish(&self, record: JobRecord) {
        // Without receivers there is nobody to tell.
        let _ = self.sender.send(Arc::new(record));
    }

    /// Receives the changes published from now on. A receiver that lags
    /// should reread the jobs it watches from the store.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<JobRecord>> {
        self.sender.subscribe()
    }
}

impl Default for JobEvents {
    fn default() -> Self {
        Self::new()
    }
}
