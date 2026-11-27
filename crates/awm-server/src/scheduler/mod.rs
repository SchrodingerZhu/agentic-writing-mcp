//! Job queues and worker sessions.
//!
//! The scheduler keeps one priority queue per job kind and the sessions of
//! the connected workers. It assigns each queued job to the least-loaded
//! eligible worker with a free slot, renews leases on heartbeats, requeues the
//! jobs of lost workers, and records outcomes in the [`JobStore`].

use std::sync::Arc;

use async_trait::async_trait;
use awm_core::config::JobsConfig;
use awm_core::{
    ClusterEvent, ContextPlan, JobError, JobId, JobKind, NodeAction, NodeStatus, QueueStats,
    ReviewSpec, WorkerId,
};
use awm_proto::pb;
use futures::stream::BoxStream;
use tokio::sync::mpsc;

use crate::Result;
use crate::cache::ResultCache;
use crate::store::{JobEvents, JobRecord, JobStore};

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
    _deps: SchedulerDeps,
}

impl QueueScheduler {
    pub fn new(deps: SchedulerDeps) -> Self {
        Self { _deps: deps }
    }
}

#[async_trait]
impl Scheduler for QueueScheduler {
    fn enqueue(&self, _record: &JobRecord) -> Result<()> {
        Err(unimplemented())
    }

    fn cancel(&self, _id: JobId) -> Result<()> {
        Err(unimplemented())
    }

    fn model_ids(&self, _kind: JobKind) -> Option<Vec<String>> {
        None
    }

    async fn plan_context(&self, _spec: &ReviewSpec) -> Result<ContextPlan> {
        Err(unimplemented())
    }

    async fn set_node_state(&self, _worker: &WorkerId, _action: NodeAction) -> Result<NodeStatus> {
        Err(unimplemented())
    }

    fn nodes(&self) -> Vec<NodeStatus> {
        Vec::new()
    }

    fn queues(&self) -> Vec<QueueStats> {
        Vec::new()
    }

    fn events(&self) -> Vec<ClusterEvent> {
        Vec::new()
    }

    async fn run_session(&self, _inbound: Inbound, _outbound: Outbound) -> Result<()> {
        Err(unimplemented())
    }
}

fn unimplemented() -> JobError {
    JobError::unimplemented("the scheduler")
}
