//! The worker service: worker sessions and artifact downloads.

use std::sync::Arc;

use awm_proto::pb;
use awm_proto::pb::worker_service_server::WorkerService;
use futures::StreamExt;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};

use super::client::ResponseStream;
use super::{status, unimplemented};
use crate::Services;

/// Server messages buffered per session before sending waits.
const SESSION_BUFFER: usize = 64;

pub struct WorkerApi {
    services: Arc<Services>,
}

impl WorkerApi {
    pub fn new(services: Arc<Services>) -> Self {
        Self { services }
    }
}

#[tonic::async_trait]
impl WorkerService for WorkerApi {
    type SessionStream = ResponseStream<pb::ServerMsg>;
    type FetchArtifactStream = ResponseStream<pb::ArtifactChunk>;

    async fn session(
        &self,
        request: Request<Streaming<pb::WorkerMsg>>,
    ) -> Result<Response<Self::SessionStream>, Status> {
        self.services.auth.check_worker(&request)?;
        let inbound = request.into_inner().boxed();
        let (outbound, receiver) = mpsc::channel(SESSION_BUFFER);
        let scheduler = self.services.scheduler.clone();
        tokio::spawn(async move {
            if let Err(error) = scheduler.run_session(inbound, outbound.clone()).await {
                tracing::warn!(%error, "worker session ended");
                let _ = outbound.send(Err(status(error))).await;
            }
        });
        Ok(Response::new(ReceiverStream::new(receiver).boxed()))
    }

    async fn fetch_artifact(
        &self,
        request: Request<pb::FetchArtifactRequest>,
    ) -> Result<Response<Self::FetchArtifactStream>, Status> {
        self.services.auth.check_worker(&request)?;
        Err(unimplemented("fetch_artifact"))
    }
}
