//! GPU worker: inference backends, model residency, model provisioning and
//! the slop and review executors.

mod gguf;
pub mod manifest;
pub mod memory;
mod prose;
pub mod provision;
pub mod residency;
pub mod supervisor;

use std::sync::Arc;

use async_trait::async_trait;
use awm_core::{Assignment, ContextPlan, JobError, JobKind, JobResult, ReviewSpec};
use tokio_util::sync::CancellationToken;

use crate::executors::{ContextPlanner, Executor, ProgressSink};
use residency::Residency;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Stopped,
    Starting,
    Ready,
    Failed(String),
}

/// Device memory of a backend, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackendMemory {
    /// Held now.
    pub used: u64,
    /// Held once started; what residency plans with.
    pub required: u64,
}

/// Something that holds models in device memory while started: a supervised
/// `llama-server` process, or models loaded into this process.
#[async_trait]
pub trait Backend: Send + Sync + 'static {
    /// Unique name, such as the id of the model it serves.
    fn name(&self) -> &str;

    /// Loads the models; returns once the backend is ready. Starting a
    /// started backend does nothing.
    async fn start(&self) -> Result<(), JobError>;

    /// Unloads the models and frees their device memory. Stopping a stopped
    /// backend does nothing.
    async fn stop(&self) -> Result<(), JobError>;

    async fn health(&self) -> Health;

    fn memory(&self) -> BackendMemory;
}

/// Scores slop with Binoculars, the detector and the phrase markers.
pub struct SlopExecutor {
    residency: Arc<Residency>,
    model_ids: Vec<String>,
}

impl SlopExecutor {
    pub fn new(residency: Arc<Residency>, model_ids: Vec<String>) -> Self {
        Self {
            residency,
            model_ids,
        }
    }

    pub fn residency(&self) -> &Residency {
        &self.residency
    }
}

#[async_trait]
impl Executor for SlopExecutor {
    fn kind(&self) -> JobKind {
        JobKind::Slop
    }

    fn model_ids(&self) -> Vec<String> {
        self.model_ids.clone()
    }

    async fn run(
        &self,
        _job: Assignment,
        _progress: ProgressSink,
        _cancel: CancellationToken,
    ) -> Result<JobResult, JobError> {
        Err(JobError::unimplemented("the slop executor"))
    }
}

/// Reviews papers with DeepReviewer on `llama-server`.
pub struct ReviewExecutor {
    residency: Arc<Residency>,
    model_ids: Vec<String>,
}

impl ReviewExecutor {
    pub fn new(residency: Arc<Residency>, model_ids: Vec<String>) -> Self {
        Self {
            residency,
            model_ids,
        }
    }

    pub fn residency(&self) -> &Residency {
        &self.residency
    }
}

#[async_trait]
impl Executor for ReviewExecutor {
    fn kind(&self) -> JobKind {
        JobKind::Review
    }

    fn model_ids(&self) -> Vec<String> {
        self.model_ids.clone()
    }

    async fn run(
        &self,
        _job: Assignment,
        _progress: ProgressSink,
        _cancel: CancellationToken,
    ) -> Result<JobResult, JobError> {
        Err(JobError::unimplemented("the review executor"))
    }
}

#[async_trait]
impl ContextPlanner for ReviewExecutor {
    async fn plan(&self, _spec: &ReviewSpec) -> Result<ContextPlan, JobError> {
        Err(JobError::unimplemented("review context planning"))
    }
}
