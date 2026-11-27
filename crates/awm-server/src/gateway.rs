//! The gateway: the client socket on a host without the server.
//!
//! The gateway identifies local callers by their peer credentials and
//! forwards their requests to the server over TCP with the cluster token,
//! naming the caller in the request metadata.

use awm_client::{Client, ClusterToken, MAX_MESSAGE_SIZE};
use awm_core::GatewayConfig;
use awm_core::config::local_hostname;
use awm_proto::pb;
use awm_proto::pb::client_service_server::{ClientService, ClientServiceServer};
use tokio_stream::wrappers::UnixListenerStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use crate::api::client::ResponseStream;
use crate::api::{bind_unix, unimplemented};
use crate::shutdown_signal;

pub struct Gateway {
    upstream: Client,
    /// Host part of local callers' principals.
    host: String,
}

impl Gateway {
    pub fn new(upstream: Client, host: String) -> Self {
        Self { upstream, host }
    }

    pub fn upstream(&self) -> &Client {
        &self.upstream
    }

    pub fn host(&self) -> &str {
        &self.host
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
    Server::builder()
        .add_service(
            ClientServiceServer::new(gateway)
                .max_decoding_message_size(MAX_MESSAGE_SIZE)
                .max_encoding_message_size(MAX_MESSAGE_SIZE),
        )
        .serve_with_incoming_shutdown(UnixListenerStream::new(listener), shutdown_signal())
        .await?;
    Ok(())
}

#[tonic::async_trait]
impl ClientService for Gateway {
    type WatchJobStream = ResponseStream<pb::Job>;
    type WatchClusterStream = ResponseStream<pb::ClusterSnapshot>;

    async fn submit(&self, _: Request<pb::SubmitRequest>) -> Result<Response<pb::Job>, Status> {
        Err(unimplemented("submit through the gateway"))
    }

    async fn get_job(&self, _: Request<pb::GetJobRequest>) -> Result<Response<pb::Job>, Status> {
        Err(unimplemented("get_job through the gateway"))
    }

    async fn watch_job(
        &self,
        _: Request<pb::WatchJobRequest>,
    ) -> Result<Response<Self::WatchJobStream>, Status> {
        Err(unimplemented("watch_job through the gateway"))
    }

    async fn cancel_job(
        &self,
        _: Request<pb::CancelJobRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        Err(unimplemented("cancel_job through the gateway"))
    }

    async fn list_jobs(
        &self,
        _: Request<pb::ListJobsRequest>,
    ) -> Result<Response<pb::ListJobsResponse>, Status> {
        Err(unimplemented("list_jobs through the gateway"))
    }

    async fn plan_review_context(
        &self,
        _: Request<pb::PlanReviewContextRequest>,
    ) -> Result<Response<pb::PlanReviewContextResponse>, Status> {
        Err(unimplemented("plan_review_context through the gateway"))
    }

    async fn answer_questions(
        &self,
        _: Request<pb::AnswerQuestionsRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        Err(unimplemented("answer_questions through the gateway"))
    }

    async fn watch_cluster(
        &self,
        _: Request<pb::WatchClusterRequest>,
    ) -> Result<Response<Self::WatchClusterStream>, Status> {
        Err(unimplemented("watch_cluster through the gateway"))
    }

    async fn set_node_state(
        &self,
        _: Request<pb::SetNodeStateRequest>,
    ) -> Result<Response<pb::NodeStatus>, Status> {
        Err(unimplemented("set_node_state through the gateway"))
    }
}
