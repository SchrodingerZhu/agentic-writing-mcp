//! The job service as the MCP server sees it.
//!
//! [`JobApi`] is the part of the client service that the tools call. The
//! server uses [`LocalApi`], which talks to the local client socket; tests
//! substitute their own implementation.

use std::path::PathBuf;
use std::time::Duration;

use awm_client::{Client, ClientError};
use awm_core::{
    Answer, ContextPlan, ErrorCode, Job, JobError, JobId, JobSpec, ListJobsQuery, ReviewSpec,
};
use futures::future::BoxFuture;

pub type ApiResult<T> = Result<T, JobError>;

/// Job operations of the client service.
pub trait JobApi: Send + Sync + 'static {
    /// Submits a job. The returned job may already be completed when the
    /// result was cached.
    fn submit(&self, spec: JobSpec, revision_of: Option<JobId>) -> BoxFuture<'_, ApiResult<Job>>;

    /// Fetches a job, waiting up to `wait` for it to finish or to await input.
    fn get_job(&self, id: JobId, wait: Duration) -> BoxFuture<'_, ApiResult<Job>>;

    fn cancel_job(&self, id: JobId) -> BoxFuture<'_, ApiResult<Job>>;

    /// Lists jobs, newest first, without their results.
    fn list_jobs(&self, query: ListJobsQuery) -> BoxFuture<'_, ApiResult<Vec<Job>>>;

    fn plan_review_context(&self, spec: ReviewSpec) -> BoxFuture<'_, ApiResult<ContextPlan>>;

    fn answer_questions(&self, id: JobId, answers: Vec<Answer>) -> BoxFuture<'_, ApiResult<Job>>;
}

/// [`JobApi`] over the local client socket of a server or gateway.
#[derive(Debug, Clone)]
pub struct LocalApi {
    client: Client,
    socket: PathBuf,
}

impl LocalApi {
    /// A client for `socket` that connects on first use, so the server need
    /// not run when the MCP server starts.
    pub fn new(socket: PathBuf) -> Self {
        Self {
            client: Client::local_lazy(Some(&socket)),
            socket,
        }
    }

    fn error(&self, error: ClientError) -> JobError {
        let mut error = match error {
            ClientError::Job(error) => error,
            ClientError::Connect { .. } => JobError::new(ErrorCode::Unavailable, error.to_string()),
            ClientError::InvalidAddress { .. }
            | ClientError::Convert(_)
            | ClientError::InvalidPrincipal(_) => JobError::internal(error.to_string()),
        };
        if error.code == ErrorCode::Unavailable {
            error.message = format!(
                "{} (is the agentic-writing server or gateway running at {}?)",
                error.message,
                self.socket.display()
            );
        }
        error
    }
}

impl JobApi for LocalApi {
    fn submit(&self, spec: JobSpec, revision_of: Option<JobId>) -> BoxFuture<'_, ApiResult<Job>> {
        Box::pin(async move {
            self.client
                .submit(&spec, revision_of)
                .await
                .map_err(|e| self.error(e))
        })
    }

    fn get_job(&self, id: JobId, wait: Duration) -> BoxFuture<'_, ApiResult<Job>> {
        Box::pin(async move {
            self.client
                .get_job(id, wait)
                .await
                .map_err(|e| self.error(e))
        })
    }

    fn cancel_job(&self, id: JobId) -> BoxFuture<'_, ApiResult<Job>> {
        Box::pin(async move { self.client.cancel_job(id).await.map_err(|e| self.error(e)) })
    }

    fn list_jobs(&self, query: ListJobsQuery) -> BoxFuture<'_, ApiResult<Vec<Job>>> {
        Box::pin(async move {
            self.client
                .list_jobs(&query)
                .await
                .map_err(|e| self.error(e))
        })
    }

    fn plan_review_context(&self, spec: ReviewSpec) -> BoxFuture<'_, ApiResult<ContextPlan>> {
        Box::pin(async move {
            self.client
                .plan_review_context(&spec)
                .await
                .map_err(|e| self.error(e))
        })
    }

    fn answer_questions(&self, id: JobId, answers: Vec<Answer>) -> BoxFuture<'_, ApiResult<Job>> {
        Box::pin(async move {
            self.client
                .answer_questions(id, answers)
                .await
                .map_err(|e| self.error(e))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unreachable_socket_names_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("client.sock");
        let api = LocalApi::new(socket.clone());
        let error = api.list_jobs(ListJobsQuery::default()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable, "{error}");
        assert!(
            error.message.contains(&socket.display().to_string()),
            "{error}"
        );
    }
}
