//! The worker service: worker sessions and artifact downloads.
//!
//! The service is served only on the TCP listener, behind the cluster-token
//! interceptor.

use std::sync::Arc;

use awm_proto::pb;
use awm_proto::pb::worker_service_server::WorkerService;
use futures::StreamExt;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};

use super::client::ResponseStream;
use super::status;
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
        let inbound = request.into_inner().boxed();
        let (outbound, receiver) = mpsc::channel(SESSION_BUFFER);
        let scheduler = self.services.scheduler.clone();
        let shutdown = self.services.shutdown.clone();
        tokio::spawn(async move {
            // On shutdown the session ends as if the worker had disconnected;
            // dropping `outbound` ends the response stream.
            tokio::select! {
                result = scheduler.run_session(inbound, outbound.clone()) => {
                    if let Err(error) = result {
                        tracing::warn!(%error, "worker session ended");
                        let _ = outbound.send(Err(status(error))).await;
                    }
                }
                _ = shutdown.cancelled() => {}
            }
        });
        Ok(Response::new(ReceiverStream::new(receiver).boxed()))
    }

    async fn fetch_artifact(
        &self,
        request: Request<pb::FetchArtifactRequest>,
    ) -> Result<Response<Self::FetchArtifactStream>, Status> {
        let name = request.into_inner().name;
        let artifact = self.services.artifacts.get(&name).map_err(status)?;
        tracing::debug!(name, bytes = artifact.data.len(), "sending artifact");
        let chunks = futures::stream::iter(artifact.chunks().map(Ok));
        Ok(Response::new(chunks.boxed()))
    }
}
