//! Job server and gateway of agentic-writing-mcp.
//!
//! The server stores jobs, schedules them on workers, caches results and
//! serves the client service on a local Unix socket and, together with the
//! worker service, on TCP for workers and gateways.

pub mod api;
pub mod artifacts;
pub mod cache;
pub mod gateway;
pub mod scheduler;
pub mod store;

use std::sync::Arc;

use awm_client::{ClusterToken, MAX_MESSAGE_SIZE};
use awm_core::config::local_hostname;
use awm_core::{JobError, ServerConfig};
use awm_proto::pb::client_service_server::ClientServiceServer;
use awm_proto::pb::worker_service_server::WorkerServiceServer;
use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tokio_util::sync::CancellationToken;
use tonic::transport::Server;

pub use gateway::run_gateway;

use crate::api::auth::Authenticator;
use crate::api::{ClientApi, WorkerApi};
use crate::artifacts::{ArtifactStore, FileArtifactStore};
use crate::cache::{HybridResultCache, ResultCache};
use crate::scheduler::{QueueScheduler, Scheduler, SchedulerDeps};
use crate::store::{JobEvents, JobStore, RedbJobStore};

pub type Result<T, E = JobError> = std::result::Result<T, E>;

/// The parts of a running server, shared by its services.
pub struct Services {
    pub config: Arc<ServerConfig>,
    pub auth: Authenticator,
    pub store: Arc<dyn JobStore>,
    pub scheduler: Arc<dyn Scheduler>,
    pub cache: Arc<dyn ResultCache>,
    pub artifacts: Arc<dyn ArtifactStore>,
    pub events: JobEvents,
}

/// Runs the server until SIGINT or SIGTERM.
pub async fn run_server(config: ServerConfig) -> anyhow::Result<()> {
    let config = Arc::new(config);
    let token = ClusterToken::from_file(&config.cluster_token_file)?;
    let host = match &config.host {
        Some(host) => host.clone(),
        None => local_hostname()?,
    };

    let store: Arc<dyn JobStore> =
        Arc::new(RedbJobStore::open(&config.state_dir.join("jobs.redb"))?);
    let cache: Arc<dyn ResultCache> = Arc::new(
        HybridResultCache::open(&config.cache_dir.join("results"), &config.result_cache).await?,
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(FileArtifactStore::load(&config.artifacts)?);
    let events = JobEvents::new();
    let scheduler: Arc<dyn Scheduler> = Arc::new(QueueScheduler::new(SchedulerDeps {
        store: store.clone(),
        cache: cache.clone(),
        events: events.clone(),
        jobs: config.jobs.clone(),
    }));
    let services = Arc::new(Services {
        auth: Authenticator::new(config.clone(), token, host),
        config: config.clone(),
        store,
        scheduler,
        cache,
        artifacts,
        events,
    });

    let tcp = api::bind_tcp(config.listen)?;
    let unix = api::bind_unix(&config.client_socket)?;
    tracing::info!(
        listen = %config.listen,
        socket = %config.client_socket.display(),
        "server listening"
    );

    let shutdown = CancellationToken::new();
    tokio::spawn({
        let shutdown = shutdown.clone();
        async move {
            shutdown_signal().await;
            shutdown.cancel();
        }
    });
    let tcp_server = Server::builder()
        .add_service(client_service(&services))
        .add_service(
            WorkerServiceServer::new(WorkerApi::new(services.clone()))
                .max_decoding_message_size(MAX_MESSAGE_SIZE)
                .max_encoding_message_size(MAX_MESSAGE_SIZE),
        )
        .serve_with_incoming_shutdown(
            TcpListenerStream::new(tcp),
            shutdown.clone().cancelled_owned(),
        );
    let unix_server = Server::builder()
        .add_service(client_service(&services))
        .serve_with_incoming_shutdown(UnixListenerStream::new(unix), shutdown.cancelled_owned());
    tokio::try_join!(tcp_server, unix_server)?;
    Ok(())
}

fn client_service(services: &Arc<Services>) -> ClientServiceServer<ClientApi> {
    ClientServiceServer::new(ClientApi::new(services.clone()))
        .max_decoding_message_size(MAX_MESSAGE_SIZE)
        .max_encoding_message_size(MAX_MESSAGE_SIZE)
}

/// Completes on SIGINT or SIGTERM.
pub(crate) async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = match signal(SignalKind::terminate()) {
        Ok(terminate) => terminate,
        Err(error) => {
            tracing::warn!(%error, "cannot listen for SIGTERM");
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
    tracing::info!("shutting down");
}
