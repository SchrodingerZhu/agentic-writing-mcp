//! Client of the agentic-writing-mcp server.
//!
//! Local programs (the CLI and the MCP adapter) connect to the Unix socket of
//! the server or of a gateway with [`Client::connect_unix`]; the socket peer
//! credentials identify the caller. A gateway connects to the server over TCP
//! with [`Client::connect_tcp`] and the cluster token. Workers open a
//! [`tcp_channel`] and call the worker service through [`worker_client`].

mod auth;
pub mod control;

use std::path::{Path, PathBuf};
use std::time::Duration;

pub use awm_core::config::DEFAULT_CLIENT_SOCKET;
use awm_core::{
    Answer, ClusterSnapshot, ContextPlan, Job, JobError, JobId, JobSpec, ListJobsQuery, NodeAction,
    NodeStatus, Principal, ReviewSpec, WorkerRole,
};
use awm_proto::metadata::PRINCIPAL;
use awm_proto::pb;
use awm_proto::pb::client_service_client::ClientServiceClient;
use awm_proto::pb::worker_service_client::WorkerServiceClient;
use awm_proto::{ConvertError, status_to_job_error};
use futures::stream::{BoxStream, StreamExt};
use hyper_util::rt::TokioIo;
use tonic::Request;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Channel, Endpoint, Uri};

pub use auth::{ClusterToken, TokenError, TokenInterceptor};

/// The generated client with the token interceptor, for callers that forward
/// raw protobuf messages.
pub type RawClient = ClientServiceClient<InterceptedService<Channel, TokenInterceptor>>;

/// The generated worker-service client with the token interceptor.
pub type WorkerClient = WorkerServiceClient<InterceptedService<Channel, TokenInterceptor>>;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("cannot connect to {target}: {source}")]
    Connect {
        target: String,
        source: tonic::transport::Error,
    },
    #[error("invalid server address {target:?}: {source}")]
    InvalidAddress {
        target: String,
        source: tonic::transport::Error,
    },
    /// The server rejected the request or the job operation failed.
    #[error(transparent)]
    Job(#[from] JobError),
    #[error("invalid response from the server: {0}")]
    Convert(#[from] ConvertError),
    #[error("principal {0} cannot be sent as gRPC metadata")]
    InvalidPrincipal(Principal),
}

impl From<tonic::Status> for ClientError {
    fn from(status: tonic::Status) -> Self {
        Self::Job(status_to_job_error(&status))
    }
}

pub type Result<T, E = ClientError> = std::result::Result<T, E>;

/// Opens a channel to a server or gateway listening on a Unix socket.
///
/// The channel reconnects through the same socket path when the connection
/// drops.
pub async fn unix_channel(path: impl Into<PathBuf>) -> Result<Channel> {
    let path = path.into();
    let target = path.display().to_string();
    unix_endpoint()
        .connect_with_connector(unix_connector(path))
        .await
        .map_err(|source| ClientError::Connect { target, source })
}

/// Like [`unix_channel`], but connects on first use, so the socket need not
/// exist yet.
pub fn unix_channel_lazy(path: impl Into<PathBuf>) -> Channel {
    unix_endpoint().connect_with_connector_lazy(unix_connector(path.into()))
}

fn unix_endpoint() -> Endpoint {
    // The URI only fills the HTTP/2 authority; the connector ignores it.
    Endpoint::from_static("http://localhost")
}

fn unix_connector(
    path: PathBuf,
) -> impl tower::Service<
    Uri,
    Response = TokioIo<tokio::net::UnixStream>,
    Error = std::io::Error,
    Future = impl Send,
> + Clone
+ Send {
    tower::service_fn(move |_: Uri| {
        let path = path.clone();
        async move {
            let stream = tokio::net::UnixStream::connect(path).await?;
            Ok::<_, std::io::Error>(TokioIo::new(stream))
        }
    })
}

/// An endpoint for a server reachable over TCP, such as
/// `http://server.example:7400`.
///
/// HTTP/2 keep-alive pings detect a dead peer on long-lived streams. Use
/// [`Endpoint::connect_lazy`] for a channel that connects on first use.
pub fn tcp_endpoint(url: &str) -> Result<Endpoint> {
    let endpoint =
        Endpoint::from_shared(url.to_owned()).map_err(|source| ClientError::InvalidAddress {
            target: url.to_owned(),
            source,
        })?;
    Ok(endpoint
        .connect_timeout(Duration::from_secs(5))
        .tcp_keepalive(Some(Duration::from_secs(30)))
        .http2_keep_alive_interval(Duration::from_secs(15))
        .keep_alive_timeout(Duration::from_secs(10))
        .keep_alive_while_idle(true))
}

/// Opens a channel to a server over TCP; see [`tcp_endpoint`].
pub async fn tcp_channel(url: &str) -> Result<Channel> {
    tcp_endpoint(url)?
        .connect()
        .await
        .map_err(|source| ClientError::Connect {
            target: url.to_owned(),
            source,
        })
}

/// Wraps `message` in a request that names `principal` as the caller, for a
/// gateway forwarding a local client's request.
pub fn forwarded<T>(message: T, principal: &Principal) -> Result<Request<T>> {
    let value = principal
        .to_string()
        .parse()
        .map_err(|_| ClientError::InvalidPrincipal(principal.clone()))?;
    let mut request = Request::new(message);
    request.metadata_mut().insert(PRINCIPAL, value);
    Ok(request)
}

/// A worker-service client on `channel` that presents `token`.
pub fn worker_client(channel: Channel, token: &ClusterToken) -> WorkerClient {
    WorkerServiceClient::with_interceptor(channel, TokenInterceptor::new(Some(token)))
        .max_decoding_message_size(MAX_MESSAGE_SIZE)
        .max_encoding_message_size(MAX_MESSAGE_SIZE)
}

/// A connection to the client service.
#[derive(Debug, Clone)]
pub struct Client {
    inner: RawClient,
}

impl Client {
    /// Connects to the local socket at `path`, or at
    /// [`DEFAULT_CLIENT_SOCKET`] when `path` is `None`.
    pub async fn connect_local(path: Option<&Path>) -> Result<Self> {
        Self::connect_unix(path.unwrap_or(Path::new(DEFAULT_CLIENT_SOCKET))).await
    }

    /// A client for the local socket at `path`, or at [`DEFAULT_CLIENT_SOCKET`],
    /// that connects on first use.
    pub fn local_lazy(path: Option<&Path>) -> Self {
        let path = path.unwrap_or(Path::new(DEFAULT_CLIENT_SOCKET));
        Self::from_channel(unix_channel_lazy(path), None)
    }

    /// Connects to the local socket of a server or gateway.
    pub async fn connect_unix(path: impl AsRef<Path>) -> Result<Self> {
        let channel = unix_channel(path.as_ref()).await?;
        Ok(Self::from_channel(channel, None))
    }

    /// Connects to a server over TCP, presenting the cluster token.
    pub async fn connect_tcp(url: &str, token: &ClusterToken) -> Result<Self> {
        let channel = tcp_channel(url).await?;
        Ok(Self::from_channel(channel, Some(token)))
    }

    pub fn from_channel(channel: Channel, token: Option<&ClusterToken>) -> Self {
        let inner = ClientServiceClient::with_interceptor(channel, TokenInterceptor::new(token))
            .max_decoding_message_size(MAX_MESSAGE_SIZE)
            .max_encoding_message_size(MAX_MESSAGE_SIZE);
        Self { inner }
    }

    /// The underlying generated client.
    pub fn raw(&self) -> RawClient {
        self.inner.clone()
    }

    /// Submits a job. The returned job may already be completed when the
    /// result was cached.
    pub async fn submit(&self, spec: &JobSpec, revision_of: Option<JobId>) -> Result<Job> {
        let request = pb::SubmitRequest {
            spec: Some(pb::JsonPayload::encode(spec)),
            revision_of: revision_of.map(|id| id.to_string()),
        };
        let job = self.inner.clone().submit(request).await?.into_inner();
        Ok(job.try_into()?)
    }

    /// Fetches a job, waiting up to `wait` for it to finish or to await input.
    pub async fn get_job(&self, id: JobId, wait: Duration) -> Result<Job> {
        let request = pb::GetJobRequest {
            id: id.to_string(),
            wait_ms: wait.as_millis().try_into().unwrap_or(u32::MAX),
        };
        let job = self.inner.clone().get_job(request).await?.into_inner();
        Ok(job.try_into()?)
    }

    /// Streams the job now and after every change, until it finishes.
    pub async fn watch_job(&self, id: JobId) -> Result<BoxStream<'static, Result<Job>>> {
        let request = pb::WatchJobRequest { id: id.to_string() };
        let stream = self.inner.clone().watch_job(request).await?.into_inner();
        Ok(stream.map(|item| Ok(Job::try_from(item?)?)).boxed())
    }

    pub async fn cancel_job(&self, id: JobId) -> Result<Job> {
        let request = pb::CancelJobRequest { id: id.to_string() };
        let job = self.inner.clone().cancel_job(request).await?.into_inner();
        Ok(job.try_into()?)
    }

    /// Lists jobs, newest first, without their results.
    pub async fn list_jobs(&self, query: &ListJobsQuery) -> Result<Vec<Job>> {
        let request = pb::ListJobsRequest {
            all_users: query.all_users,
            active_only: query.active_only,
            limit: query.limit.unwrap_or(0),
        };
        let response = self.inner.clone().list_jobs(request).await?.into_inner();
        Ok(response
            .jobs
            .into_iter()
            .map(Job::try_from)
            .collect::<Result<_, _>>()?)
    }

    /// Splits a paper into sections and counts their tokens.
    pub async fn plan_review_context(&self, spec: &ReviewSpec) -> Result<ContextPlan> {
        let request = pb::PlanReviewContextRequest {
            spec: Some(pb::JsonPayload::encode(spec)),
        };
        let response = self
            .inner
            .clone()
            .plan_review_context(request)
            .await?
            .into_inner();
        let plan = response.plan.ok_or(ConvertError::Missing("plan"))?;
        Ok(plan.decode()?)
    }

    /// Answers the questions of a job that awaits input.
    pub async fn answer_questions(&self, id: JobId, answers: Vec<Answer>) -> Result<Job> {
        let request = pb::AnswerQuestionsRequest {
            id: id.to_string(),
            answers: answers.into_iter().map(Into::into).collect(),
        };
        let job = self
            .inner
            .clone()
            .answer_questions(request)
            .await?
            .into_inner();
        Ok(job.try_into()?)
    }

    /// Streams cluster snapshots.
    pub async fn watch_cluster(&self) -> Result<BoxStream<'static, Result<ClusterSnapshot>>> {
        let stream = self
            .inner
            .clone()
            .watch_cluster(pb::WatchClusterRequest {})
            .await?
            .into_inner();
        Ok(stream
            .map(|item| Ok(ClusterSnapshot::try_from(item?)?))
            .boxed())
    }

    /// Pauses, resumes or drains a worker.
    pub async fn set_node_state(
        &self,
        node: &str,
        role: WorkerRole,
        action: NodeAction,
    ) -> Result<NodeStatus> {
        let request = pb::SetNodeStateRequest {
            node: node.to_owned(),
            role: pb::WorkerRole::from(role).into(),
            action: Some(action.into()),
        };
        let status = self
            .inner
            .clone()
            .set_node_state(request)
            .await?
            .into_inner();
        Ok(status.try_into()?)
    }
}

/// Largest message the client sends or accepts; papers and token-level slop
/// reports exceed the 4 MiB default.
pub const MAX_MESSAGE_SIZE: usize = 64 << 20;
