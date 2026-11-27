//! The gateway: the client socket on a host without the server.
//!
//! The gateway identifies local callers by their peer credentials and
//! forwards their requests to the server over TCP with the cluster token,
//! naming the caller in the request metadata. Metadata from the local caller
//! is not forwarded, so a caller cannot name someone else.

use awm_client::{Client, ClusterToken, MAX_MESSAGE_SIZE, RawClient};
use awm_core::GatewayConfig;
use awm_core::config::local_hostname;
use awm_proto::pb;
use awm_proto::pb::client_service_server::{ClientService, ClientServiceServer};
use futures::StreamExt;
use tokio::net::UnixListener;
use tokio_stream::wrappers::UnixListenerStream;
use tokio_util::sync::CancellationToken;
use tonic::transport::Server;
use tonic::{Request, Response, Status, Streaming};

use crate::api::auth::local_principal;
use crate::api::bind_unix;
use crate::api::client::ResponseStream;
use crate::{shutdown_signal, with_grace};

pub struct Gateway {
    upstream: Client,
    /// Host part of local callers' principals.
    host: String,
    /// Cancelled when the gateway shuts down; ends forwarded streams.
    shutdown: CancellationToken,
}

impl Gateway {
    pub fn new(upstream: Client, host: String) -> Self {
        Self {
            upstream,
            host,
            shutdown: CancellationToken::new(),
        }
    }

    pub fn upstream(&self) -> &Client {
        &self.upstream
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// Cancel it to shut the gateway down.
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// Serves the client service on `listener` until the shutdown token is
    /// cancelled.
    pub async fn serve(self, listener: UnixListener) -> anyhow::Result<()> {
        let shutdown = self.shutdown.clone();
        let server = Server::builder()
            .add_service(
                ClientServiceServer::new(self)
                    .max_decoding_message_size(MAX_MESSAGE_SIZE)
                    .max_encoding_message_size(MAX_MESSAGE_SIZE),
            )
            .serve_with_incoming_shutdown(
                UnixListenerStream::new(listener),
                shutdown.clone().cancelled_owned(),
            );
        with_grace(async { Ok(server.await?) }, &shutdown).await
    }

    /// The request to send upstream: the same message, naming the local
    /// caller.
    fn forward<T>(&self, request: Request<T>) -> Result<Request<T>, Status> {
        let principal = local_principal(&request, &self.host)?;
        awm_client::forwarded(request.into_inner(), &principal)
            .map_err(|err| Status::internal(err.to_string()))
    }

    fn raw(&self) -> RawClient {
        self.upstream.raw()
    }

    /// Passes an upstream stream on until it ends or the gateway shuts down.
    fn relay<T: Send + 'static>(&self, stream: Streaming<T>) -> ResponseStream<T> {
        stream
            .take_until(self.shutdown.clone().cancelled_owned())
            .boxed()
    }
}

/// Serves the client socket and forwards to the server until SIGINT or
/// SIGTERM. The server need not be reachable at start-up.
pub async fn run_gateway(config: GatewayConfig) -> anyhow::Result<()> {
    let token = ClusterToken::from_file(&config.cluster_token_file)?;
    let host = match config.host {
        Some(host) => host,
        None => local_hostname()?,
    };
    let channel = awm_client::tcp_endpoint(&config.server)?.connect_lazy();
    let gateway = Gateway::new(Client::from_channel(channel, Some(&token)), host);

    let listener = bind_unix(&config.client_socket)?;
    tracing::info!(socket = %config.client_socket.display(), server = %config.server, "gateway listening");
    tokio::spawn({
        let shutdown = gateway.shutdown_token();
        async move {
            shutdown_signal().await;
            shutdown.cancel();
        }
    });
    gateway.serve(listener).await
}

#[tonic::async_trait]
impl ClientService for Gateway {
    type WatchJobStream = ResponseStream<pb::Job>;
    type WatchClusterStream = ResponseStream<pb::ClusterSnapshot>;

    async fn submit(
        &self,
        request: Request<pb::SubmitRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        self.raw().submit(self.forward(request)?).await
    }

    async fn get_job(
        &self,
        request: Request<pb::GetJobRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        self.raw().get_job(self.forward(request)?).await
    }

    async fn watch_job(
        &self,
        request: Request<pb::WatchJobRequest>,
    ) -> Result<Response<Self::WatchJobStream>, Status> {
        let stream = self.raw().watch_job(self.forward(request)?).await?;
        Ok(Response::new(self.relay(stream.into_inner())))
    }

    async fn cancel_job(
        &self,
        request: Request<pb::CancelJobRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        self.raw().cancel_job(self.forward(request)?).await
    }

    async fn list_jobs(
        &self,
        request: Request<pb::ListJobsRequest>,
    ) -> Result<Response<pb::ListJobsResponse>, Status> {
        self.raw().list_jobs(self.forward(request)?).await
    }

    async fn plan_review_context(
        &self,
        request: Request<pb::PlanReviewContextRequest>,
    ) -> Result<Response<pb::PlanReviewContextResponse>, Status> {
        self.raw().plan_review_context(self.forward(request)?).await
    }

    async fn answer_questions(
        &self,
        request: Request<pb::AnswerQuestionsRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        self.raw().answer_questions(self.forward(request)?).await
    }

    async fn watch_cluster(
        &self,
        request: Request<pb::WatchClusterRequest>,
    ) -> Result<Response<Self::WatchClusterStream>, Status> {
        let stream = self.raw().watch_cluster(self.forward(request)?).await?;
        Ok(Response::new(self.relay(stream.into_inner())))
    }

    async fn set_node_state(
        &self,
        request: Request<pb::SetNodeStateRequest>,
    ) -> Result<Response<pb::NodeStatus>, Status> {
        self.raw().set_node_state(self.forward(request)?).await
    }
}
