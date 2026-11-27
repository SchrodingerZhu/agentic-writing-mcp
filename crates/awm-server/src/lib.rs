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

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awm_client::{ClusterToken, MAX_MESSAGE_SIZE};
use awm_core::config::local_hostname;
use awm_core::{JobError, JobState, ServerConfig};
use awm_proto::pb::client_service_server::ClientServiceServer;
use awm_proto::pb::worker_service_server::WorkerServiceServer;
use tokio::net::{TcpListener, UnixListener};
use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tokio_util::sync::CancellationToken;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::Server;

pub use gateway::run_gateway;

use crate::api::auth::Authenticator;
use crate::api::{ClientApi, WorkerApi};
use crate::artifacts::{ArtifactStore, FileArtifactStore};
use crate::cache::{HybridResultCache, ResultCache};
use crate::scheduler::{QueueScheduler, Scheduler, SchedulerDeps};
use crate::store::{JobEvents, JobStore, RedbJobStore};

pub type Result<T, E = JobError> = std::result::Result<T, E>;

/// How long requests and streams may take to finish after shutdown begins.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// The parts of a running server, shared by its services.
pub struct Services {
    pub config: Arc<ServerConfig>,
    pub auth: Authenticator,
    pub store: Arc<dyn JobStore>,
    pub scheduler: Arc<dyn Scheduler>,
    pub cache: Arc<dyn ResultCache>,
    pub artifacts: Arc<dyn ArtifactStore>,
    pub events: JobEvents,
    /// Cancelled when the server shuts down; ends long polls and streams.
    pub shutdown: CancellationToken,
    /// Held while looking up an equal active job and storing a new one.
    submit_lock: Mutex<()>,
}

impl Services {
    pub fn new(
        config: Arc<ServerConfig>,
        auth: Authenticator,
        store: Arc<dyn JobStore>,
        scheduler: Arc<dyn Scheduler>,
        cache: Arc<dyn ResultCache>,
        artifacts: Arc<dyn ArtifactStore>,
        events: JobEvents,
    ) -> Self {
        Self {
            config,
            auth,
            store,
            scheduler,
            cache,
            artifacts,
            events,
            shutdown: CancellationToken::new(),
            submit_lock: Mutex::new(()),
        }
    }

    /// Queues the jobs that the store holds as queued, after a restart.
    /// Running and awaiting-input jobs stay with the scheduler's sessions
    /// and timers.
    pub fn recover(&self) -> Result<()> {
        let active = self.store.active()?;
        let mut queued = 0;
        for record in &active {
            if record.state == JobState::Queued {
                self.scheduler.enqueue(record)?;
                queued += 1;
            }
        }
        tracing::info!(
            queued,
            others = active.len() - queued,
            "recovered active jobs"
        );
        Ok(())
    }
}

/// Runs the server until SIGINT or SIGTERM.
pub async fn run_server(config: ServerConfig) -> anyhow::Result<()> {
    let config = Arc::new(config);
    let token = ClusterToken::from_file(&config.cluster_token_file)?;
    let host = match &config.host {
        Some(host) => host.clone(),
        None => local_hostname()?,
    };
    std::fs::create_dir_all(&config.state_dir)?;

    let store: Arc<dyn JobStore> =
        Arc::new(RedbJobStore::open(&config.state_dir.join("jobs.redb"))?);
    let cache = Arc::new(
        HybridResultCache::open(&config.cache_dir.join("results"), &config.result_cache).await?,
    );
    let credentials = std::env::var_os("CREDENTIALS_DIRECTORY").map(PathBuf::from);
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(FileArtifactStore::load(
        &config.artifacts,
        credentials.as_deref(),
    )?);
    let events = JobEvents::new();
    let scheduler: Arc<dyn Scheduler> = Arc::new(QueueScheduler::new(SchedulerDeps {
        store: store.clone(),
        cache: cache.clone(),
        events: events.clone(),
        jobs: config.jobs.clone(),
    }));
    let services = Arc::new(Services::new(
        config.clone(),
        Authenticator::new(config.clone(), token, host),
        store,
        scheduler,
        cache.clone(),
        artifacts,
        events,
    ));
    services.recover()?;
    tokio::spawn(store::purge_periodically(
        services.store.clone(),
        config.jobs.retention_days,
        services.shutdown.clone(),
    ));

    let tcp = api::bind_tcp(config.listen)?;
    let unix = api::bind_unix(&config.client_socket)?;
    tracing::info!(
        listen = %config.listen,
        socket = %config.client_socket.display(),
        "server listening"
    );
    tokio::spawn({
        let shutdown = services.shutdown.clone();
        async move {
            shutdown_signal().await;
            shutdown.cancel();
        }
    });
    let served = serve(services, tcp, unix).await;
    if let Err(error) = cache.close().await {
        tracing::warn!(%error, "cannot flush the result cache");
    }
    served
}

/// Serves the client service on `unix`, and the client and worker services
/// on `tcp` for holders of the cluster token, until `services.shutdown` is
/// cancelled.
pub async fn serve(
    services: Arc<Services>,
    tcp: TcpListener,
    unix: UnixListener,
) -> anyhow::Result<()> {
    let shutdown = services.shutdown.clone();
    let token = services.auth.token_interceptor();
    let tcp_server = Server::builder()
        .add_service(InterceptedService::new(
            client_service(&services),
            token.clone(),
        ))
        .add_service(InterceptedService::new(
            WorkerServiceServer::new(WorkerApi::new(services.clone()))
                .max_decoding_message_size(MAX_MESSAGE_SIZE)
                .max_encoding_message_size(MAX_MESSAGE_SIZE),
            token,
        ))
        .serve_with_incoming_shutdown(
            TcpListenerStream::new(tcp),
            shutdown.clone().cancelled_owned(),
        );
    let unix_server = Server::builder()
        .add_service(client_service(&services))
        .serve_with_incoming_shutdown(
            UnixListenerStream::new(unix),
            shutdown.clone().cancelled_owned(),
        );
    let servers = async {
        tokio::try_join!(tcp_server, unix_server)?;
        Ok(())
    };
    with_grace(servers, &shutdown).await
}

fn client_service(services: &Arc<Services>) -> ClientServiceServer<ClientApi> {
    ClientServiceServer::new(ClientApi::new(services.clone()))
        .max_decoding_message_size(MAX_MESSAGE_SIZE)
        .max_encoding_message_size(MAX_MESSAGE_SIZE)
}

/// Runs `serve` until it ends, or until [`SHUTDOWN_GRACE`] after `shutdown`
/// is cancelled; connections still open then are dropped.
pub(crate) async fn with_grace(
    serve: impl Future<Output = anyhow::Result<()>>,
    shutdown: &CancellationToken,
) -> anyhow::Result<()> {
    tokio::pin!(serve);
    tokio::select! {
        result = &mut serve => return result,
        _ = shutdown.cancelled() => {}
    }
    match tokio::time::timeout(SHUTDOWN_GRACE, serve).await {
        Ok(result) => result,
        Err(_) => {
            tracing::warn!("dropping connections that did not close in time");
            Ok(())
        }
    }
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
