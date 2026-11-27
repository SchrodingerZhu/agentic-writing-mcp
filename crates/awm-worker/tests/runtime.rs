//! The worker runtime against an in-process fake server.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use awm_client::ClusterToken;
use awm_core::control::{ControlRequest, ControlResponse};
use awm_core::report::{SentenceStats, SteReport};
use awm_core::{
    Assignment, ContextPlan, ErrorCode, JobError, JobId, JobKind, JobResult, JobSpec, NodeAction,
    NodeState, ReviewSpec, SteSpec, TextFormat, WorkerId, WorkerRole, WritingType,
};
use awm_proto::pb::worker_service_server::{WorkerService, WorkerServiceServer};
use awm_proto::pb::{self, context_planned, server_msg, worker_msg};
use awm_worker::artifacts::ArtifactCache;
use awm_worker::executors::{ContextPlanner, Executor, Executors, ProgressSink, Resources};
use awm_worker::pause::PauseStore;
use awm_worker::runtime::{Runtime, RuntimeOptions};
use futures::StreamExt;
use futures::stream::BoxStream;
use jiff::Timestamp;
use tokio::sync::{Notify, mpsc};
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status, Streaming};

const TOKEN: &str = "test-token";
const WAIT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Fake server

struct FakeServer {
    sessions: mpsc::Sender<Session>,
    artifacts: HashMap<String, (Vec<u8>, String)>,
}

/// One worker session as the server sees it.
struct Session {
    inbound: Streaming<pb::WorkerMsg>,
    outbound: mpsc::Sender<Result<pb::ServerMsg, Status>>,
}

fn authorized<T>(request: &Request<T>) -> Result<(), Status> {
    ClusterToken::new(TOKEN).unwrap().verify_request(request)
}

#[tonic::async_trait]
impl WorkerService for FakeServer {
    type SessionStream = ReceiverStream<Result<pb::ServerMsg, Status>>;
    type FetchArtifactStream = BoxStream<'static, Result<pb::ArtifactChunk, Status>>;

    async fn session(
        &self,
        request: Request<Streaming<pb::WorkerMsg>>,
    ) -> Result<Response<Self::SessionStream>, Status> {
        authorized(&request)?;
        let (outbound, receiver) = mpsc::channel(16);
        let session = Session {
            inbound: request.into_inner(),
            outbound,
        };
        self.sessions
            .send(session)
            .await
            .map_err(|_| Status::unavailable("the test ended"))?;
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    async fn fetch_artifact(
        &self,
        request: Request<pb::FetchArtifactRequest>,
    ) -> Result<Response<Self::FetchArtifactStream>, Status> {
        authorized(&request)?;
        let (data, hash) = self
            .artifacts
            .get(&request.get_ref().name)
            .cloned()
            .ok_or_else(|| Status::not_found("no such artifact"))?;
        let total_size = data.len() as u64;
        let chunks: Vec<_> = data
            .chunks(4)
            .enumerate()
            .map(|(i, chunk)| {
                Ok(pb::ArtifactChunk {
                    total_size,
                    blake3: hash.clone(),
                    offset: 4 * i as u64,
                    data: chunk.to_vec(),
                })
            })
            .collect();
        Ok(Response::new(futures::stream::iter(chunks).boxed()))
    }
}

/// Starts a fake server; `artifacts` maps names to data and the hash the
/// server announces.
async fn start_server(
    artifacts: HashMap<String, (Vec<u8>, String)>,
) -> (String, mpsc::Receiver<Session>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sessions, receiver) = mpsc::channel(4);
    let server = FakeServer {
        sessions,
        artifacts,
    };
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(WorkerServiceServer::new(server))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    (url, receiver)
}

impl Session {
    async fn send(&self, msg: server_msg::Msg) {
        self.outbound
            .send(Ok(pb::ServerMsg { msg: Some(msg) }))
            .await
            .unwrap();
    }

    /// The next message other than a heartbeat or progress report.
    async fn recv(&mut self) -> worker_msg::Msg {
        self.recv_matching(|msg| {
            !matches!(
                msg,
                worker_msg::Msg::Heartbeat(_) | worker_msg::Msg::Progress(_)
            )
        })
        .await
    }

    async fn recv_matching(&mut self, want: impl Fn(&worker_msg::Msg) -> bool) -> worker_msg::Msg {
        tokio::time::timeout(WAIT, async {
            loop {
                let msg = self.inbound.message().await.unwrap().unwrap().msg.unwrap();
                if want(&msg) {
                    return msg;
                }
            }
        })
        .await
        .expect("the worker sent nothing in time")
    }

    async fn register(&mut self, abandon: &[JobId]) -> pb::Register {
        let worker_msg::Msg::Register(register) = self.recv().await else {
            panic!("expected a registration");
        };
        self.send(server_msg::Msg::Registered(pb::Registered {
            heartbeat_interval_ms: 50,
            lease_ms: 1_000,
            abandon_job_ids: abandon.iter().map(ToString::to_string).collect(),
        }))
        .await;
        register
    }

    /// Waits for the worker to end the session, then ends the server's side.
    async fn close(mut self) {
        let end = async { while let Ok(Some(_)) = self.inbound.message().await {} };
        tokio::time::timeout(WAIT, end)
            .await
            .expect("the worker kept the session open");
    }

    async fn assign(&self, id: JobId) {
        let assignment = Assignment {
            job_id: id,
            attempt: 1,
            spec: ste_spec(),
            follow_up: None,
        };
        self.send(server_msg::Msg::Assign(assignment.into())).await;
    }
}

async fn next_session(sessions: &mut mpsc::Receiver<Session>) -> Session {
    tokio::time::timeout(WAIT, sessions.recv())
        .await
        .expect("the worker did not connect")
        .unwrap()
}

// ---------------------------------------------------------------------------
// Fake executors

fn ste_spec() -> JobSpec {
    JobSpec::Ste(SteSpec {
        text: "Close the valve.".into(),
        format: TextFormat::Plain,
        writing: WritingType::Procedural,
        technical_nouns: vec![],
        technical_verbs: vec![],
    })
}

fn ste_result() -> JobResult {
    JobResult::Ste(SteReport {
        writing: WritingType::Procedural,
        issues: vec![],
        rule_counts: vec![],
        sentences: SentenceStats::default(),
        compliant_share: 1.0,
    })
}

/// Runs STE jobs until released through `finish` or cancelled.
#[derive(Default)]
struct Gate {
    finish: Notify,
    started: AtomicUsize,
    cancelled: AtomicUsize,
}

struct GateExecutor(Arc<Gate>);

#[async_trait]
impl Executor for GateExecutor {
    fn kind(&self) -> JobKind {
        JobKind::Ste
    }

    fn model_ids(&self) -> Vec<String> {
        vec!["test-dictionary".into()]
    }

    async fn run(
        &self,
        _job: Assignment,
        progress: ProgressSink,
        cancel: CancellationToken,
    ) -> Result<JobResult, JobError> {
        self.0.started.fetch_add(1, Ordering::SeqCst);
        progress.stage("checking", 1, 2);
        tokio::select! {
            () = self.0.finish.notified() => Ok(ste_result()),
            () = cancel.cancelled() => {
                self.0.cancelled.fetch_add(1, Ordering::SeqCst);
                Err(JobError::new(ErrorCode::Unavailable, "cancelled"))
            }
        }
    }
}

struct FixedPlanner;

#[async_trait]
impl ContextPlanner for FixedPlanner {
    async fn plan(&self, spec: &ReviewSpec) -> Result<ContextPlan, JobError> {
        Ok(ContextPlan {
            sections: vec![],
            budget: 100,
            total: spec.paper.len() as u32,
            overflow: 0,
            suggested_cuts: vec![],
        })
    }
}

#[derive(Default)]
struct CountingResources {
    releases: AtomicUsize,
}

#[async_trait]
impl Resources for CountingResources {
    async fn release(&self) -> Result<(), JobError> {
        self.releases.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn release_idle(&self) -> Result<(), JobError> {
        Ok(())
    }

    fn loaded_models(&self) -> Vec<String> {
        vec!["model-a".into()]
    }

    fn memory_used(&self) -> u64 {
        7
    }

    fn memory_budget(&self) -> u64 {
        10
    }
}

struct Worker {
    gate: Arc<Gate>,
    resources: Arc<CountingResources>,
    runtime: Option<Runtime>,
}

fn options(url: &str, state_dir: &Path, control_socket: Option<&Path>) -> RuntimeOptions {
    RuntimeOptions {
        server: url.to_owned(),
        token: ClusterToken::new(TOKEN).unwrap(),
        worker: WorkerId::new("node-1", WorkerRole::Cpu),
        backend: "cpu".into(),
        slots: vec![(JobKind::Ste, 2)],
        state_dir: state_dir.to_owned(),
        control_socket: control_socket.map(Path::to_owned),
        min_backoff: Duration::from_millis(10),
        max_backoff: Duration::from_millis(50),
        shutdown_grace: Duration::from_millis(200),
    }
}

fn worker(options: RuntimeOptions) -> Worker {
    let gate = Arc::new(Gate::default());
    let resources = Arc::new(CountingResources::default());
    let mut executors = Executors::new();
    executors.insert(Arc::new(GateExecutor(gate.clone())));
    executors.set_planner(Arc::new(FixedPlanner));
    executors.set_resources(resources.clone());
    let runtime = Runtime::new(options, Arc::new(executors)).unwrap();
    Worker {
        gate,
        resources,
        runtime: Some(runtime),
    }
}

impl Worker {
    fn spawn(
        &mut self,
    ) -> (
        CancellationToken,
        tokio::task::JoinHandle<anyhow::Result<()>>,
    ) {
        let shutdown = CancellationToken::new();
        let runtime = self.runtime.take().unwrap();
        (shutdown.clone(), tokio::spawn(runtime.run(shutdown)))
    }
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

fn failure(msg: &worker_msg::Msg) -> &pb::JobFailed {
    match msg {
        worker_msg::Msg::Failed(failed) => failed,
        other => panic!("expected a failure, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Tests

#[tokio::test]
async fn runs_jobs_and_reports_results() {
    let (url, mut sessions) = start_server(HashMap::new()).await;
    let state = tempfile::tempdir().unwrap();
    let mut worker = worker(options(&url, state.path(), None));
    let (_shutdown, _task) = worker.spawn();

    let mut session = next_session(&mut sessions).await;
    let register = session.register(&[]).await;
    assert_eq!(register.node, "node-1");
    assert_eq!(register.role, i32::from(pb::WorkerRole::Cpu));
    assert_eq!(
        register.capabilities,
        [pb::Capability {
            kind: pb::JobKind::Ste.into(),
            slots: 2,
            model_ids: vec!["test-dictionary".into()],
        }]
    );
    assert_eq!(register.state, Some(NodeState::Online.into()));
    assert!(register.in_flight.is_empty());

    let id = JobId::new();
    session.assign(id).await;
    let progress = session
        .recv_matching(|msg| matches!(msg, worker_msg::Msg::Progress(_)))
        .await;
    let worker_msg::Msg::Progress(progress) = progress else {
        unreachable!()
    };
    assert_eq!(progress.job_id, id.to_string());
    assert_eq!(progress.progress.unwrap().stage, "checking");
    let heartbeat = session
        .recv_matching(|msg| matches!(msg, worker_msg::Msg::Heartbeat(_)))
        .await;
    let worker_msg::Msg::Heartbeat(heartbeat) = heartbeat else {
        unreachable!()
    };
    assert_eq!(heartbeat.running[0].job_id, id.to_string());
    assert_eq!(heartbeat.loaded_models, ["model-a"]);

    worker.gate.finish.notify_one();
    let worker_msg::Msg::Result(result) = session.recv().await else {
        panic!("expected a result");
    };
    assert_eq!(result.job_id, id.to_string());
    assert_eq!(
        result.result.unwrap().decode::<JobResult>().unwrap(),
        ste_result()
    );

    // A third job does not fit into two slots.
    let (first, second, third) = (JobId::new(), JobId::new(), JobId::new());
    for id in [first, second, third] {
        session.assign(id).await;
    }
    let refused = session.recv().await;
    let refused = failure(&refused);
    assert_eq!(refused.job_id, third.to_string());
    assert_eq!(
        refused.error.as_ref().unwrap().code,
        i32::from(pb::ErrorCode::ResourceExhausted)
    );
}

#[tokio::test]
async fn cancelled_jobs_report_nothing() {
    let (url, mut sessions) = start_server(HashMap::new()).await;
    let state = tempfile::tempdir().unwrap();
    let mut worker = worker(options(&url, state.path(), None));
    let (_shutdown, _task) = worker.spawn();
    let mut session = next_session(&mut sessions).await;
    session.register(&[]).await;

    let (cancelled, other) = (JobId::new(), JobId::new());
    session.assign(cancelled).await;
    eventually("the job starts", || {
        worker.gate.started.load(Ordering::SeqCst) == 1
    })
    .await;
    session
        .send(server_msg::Msg::Cancel(pb::Cancel {
            job_id: cancelled.to_string(),
            reason: "the owner cancelled it".into(),
        }))
        .await;
    eventually("the job sees the cancellation", || {
        worker.gate.cancelled.load(Ordering::SeqCst) == 1
    })
    .await;

    // The next outcome is the other job's, not a failure of the cancelled one.
    session.assign(other).await;
    eventually("the other job starts", || {
        worker.gate.started.load(Ordering::SeqCst) == 2
    })
    .await;
    worker.gate.finish.notify_one();
    let worker_msg::Msg::Result(result) = session.recv().await else {
        panic!("expected a result");
    };
    assert_eq!(result.job_id, other.to_string());
}

#[tokio::test]
async fn reconnects_and_reports_jobs_in_flight() {
    let (url, mut sessions) = start_server(HashMap::new()).await;
    let state = tempfile::tempdir().unwrap();
    let mut worker = worker(options(&url, state.path(), None));
    let (_shutdown, _task) = worker.spawn();
    let mut session = next_session(&mut sessions).await;
    session.register(&[]).await;

    let (kept, abandoned) = (JobId::new(), JobId::new());
    session.assign(kept).await;
    session.assign(abandoned).await;
    eventually("both jobs start", || {
        worker.gate.started.load(Ordering::SeqCst) == 2
    })
    .await;
    drop(session);

    let mut session = next_session(&mut sessions).await;
    let register = session.register(&[abandoned]).await;
    let mut in_flight: Vec<_> = register
        .in_flight
        .iter()
        .map(|job| job.job_id.clone())
        .collect();
    in_flight.sort();
    let mut expected = vec![kept.to_string(), abandoned.to_string()];
    expected.sort();
    assert_eq!(in_flight, expected);
    eventually("the abandoned job is cancelled", || {
        worker.gate.cancelled.load(Ordering::SeqCst) == 1
    })
    .await;

    worker.gate.finish.notify_one();
    let worker_msg::Msg::Result(result) = session.recv().await else {
        panic!("expected a result");
    };
    assert_eq!(result.job_id, kept.to_string());
}

#[tokio::test]
async fn pause_now_hands_back_jobs_and_persists() {
    let (url, mut sessions) = start_server(HashMap::new()).await;
    let state = tempfile::tempdir().unwrap();
    let mut worker = worker(options(&url, state.path(), None));
    let (shutdown, task) = worker.spawn();
    let mut session = next_session(&mut sessions).await;
    session.register(&[]).await;

    let running = JobId::new();
    session.assign(running).await;
    eventually("the job starts", || {
        worker.gate.started.load(Ordering::SeqCst) == 1
    })
    .await;
    session
        .send(server_msg::Msg::Pause(pb::node_action::Pause {
            until_unix_ms: None,
            now: true,
        }))
        .await;
    let handed_back = session.recv().await;
    let handed_back = failure(&handed_back);
    assert_eq!(handed_back.job_id, running.to_string());
    assert_eq!(
        handed_back.error.as_ref().unwrap().code,
        i32::from(pb::ErrorCode::Unavailable)
    );
    eventually("the models are released", || {
        worker.resources.releases.load(Ordering::SeqCst) == 1
    })
    .await;

    let store = PauseStore::new(state.path(), WorkerRole::Cpu);
    assert_eq!(store.load().unwrap(), NodeState::Paused { until: None });
    let refused = JobId::new();
    session.assign(refused).await;
    let refusal = session.recv().await;
    assert_eq!(failure(&refusal).job_id, refused.to_string());

    shutdown.cancel();
    session.close().await;
    task.await.unwrap().unwrap();

    // A new process restores the pause.
    let mut restarted = self::worker(options(&url, state.path(), None));
    let (_shutdown, _task) = restarted.spawn();
    let mut session = next_session(&mut sessions).await;
    let register = session.register(&[]).await;
    assert_eq!(
        register.state,
        Some(NodeState::Paused { until: None }.into())
    );
}

#[tokio::test]
async fn plans_review_contexts() {
    let (url, mut sessions) = start_server(HashMap::new()).await;
    let state = tempfile::tempdir().unwrap();
    let mut worker = worker(options(&url, state.path(), None));
    let (_shutdown, _task) = worker.spawn();
    let mut session = next_session(&mut sessions).await;
    session.register(&[]).await;

    let spec: ReviewSpec = serde_json::from_str(r#"{"paper": "twelve bytes"}"#).unwrap();
    session
        .send(server_msg::Msg::PlanContext(pb::PlanContext {
            request_id: "r1".into(),
            spec: Some(pb::JsonPayload::encode(&spec)),
        }))
        .await;
    let worker_msg::Msg::ContextPlanned(planned) = session.recv().await else {
        panic!("expected a context plan");
    };
    assert_eq!(planned.request_id, "r1");
    let Some(context_planned::Outcome::Plan(plan)) = planned.outcome else {
        panic!("expected a plan, got {:?}", planned.outcome);
    };
    assert_eq!(plan.decode::<ContextPlan>().unwrap().total, 12);

    session
        .send(server_msg::Msg::PlanContext(pb::PlanContext {
            request_id: "r2".into(),
            spec: None,
        }))
        .await;
    let worker_msg::Msg::ContextPlanned(planned) = session.recv().await else {
        panic!("expected a context plan");
    };
    let Some(context_planned::Outcome::Error(error)) = planned.outcome else {
        panic!("expected an error");
    };
    assert_eq!(error.code, i32::from(pb::ErrorCode::InvalidInput));
}

#[tokio::test]
async fn control_socket_pauses_until_a_time() {
    let (url, mut sessions) = start_server(HashMap::new()).await;
    let state = tempfile::tempdir().unwrap();
    let socket = state.path().join("control.sock");
    let mut worker = worker(options(&url, state.path(), Some(&socket)));
    let (shutdown, task) = worker.spawn();
    let mut session = next_session(&mut sessions).await;
    session.register(&[]).await;
    session
        .recv_matching(|msg| matches!(msg, worker_msg::Msg::Heartbeat(_)))
        .await;
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o660);

    let until = Timestamp::now() + Duration::from_millis(500);
    let request = ControlRequest::Apply {
        action: NodeAction::Pause {
            until: Some(until),
            now: false,
        },
    };
    let ControlResponse::Status(status) = awm_client::control::request(&socket, &request)
        .await
        .unwrap()
    else {
        panic!("expected a status");
    };
    let paused = NodeState::Paused { until: Some(until) };
    assert_eq!(status.state, paused);
    assert!(status.connected);
    assert_eq!(status.loaded_models, ["model-a"]);

    let worker_msg::Msg::StateChange(change) = session.recv().await else {
        panic!("expected a state change");
    };
    assert_eq!(change.state, Some(paused.into()));
    assert_eq!(
        PauseStore::new(state.path(), WorkerRole::Cpu)
            .load()
            .unwrap(),
        paused
    );

    // The pause ends on its own and the server hears of it.
    let worker_msg::Msg::StateChange(change) = session.recv().await else {
        panic!("expected a state change");
    };
    assert_eq!(change.state, Some(NodeState::Online.into()));
    let ControlResponse::Status(status) =
        awm_client::control::request(&socket, &ControlRequest::Status)
            .await
            .unwrap()
    else {
        panic!("expected a status");
    };
    assert_eq!(status.state, NodeState::Online);

    let garbage = tokio::net::UnixStream::connect(&socket).await.unwrap();
    let (read, mut write) = garbage.into_split();
    tokio::io::AsyncWriteExt::write_all(&mut write, b"nonsense\n")
        .await
        .unwrap();
    let mut answer = String::new();
    tokio::io::AsyncBufReadExt::read_line(&mut tokio::io::BufReader::new(read), &mut answer)
        .await
        .unwrap();
    assert!(matches!(
        serde_json::from_str(&answer).unwrap(),
        ControlResponse::Error(JobError {
            code: ErrorCode::InvalidInput,
            ..
        })
    ));

    shutdown.cancel();
    session.close().await;
    task.await.unwrap().unwrap();
    assert!(!socket.exists(), "the socket file is removed");
}

#[tokio::test]
async fn shutdown_hands_back_unfinished_jobs() {
    let (url, mut sessions) = start_server(HashMap::new()).await;
    let state = tempfile::tempdir().unwrap();
    let mut worker = worker(options(&url, state.path(), None));
    let (shutdown, task) = worker.spawn();
    let mut session = next_session(&mut sessions).await;
    session.register(&[]).await;

    let id = JobId::new();
    session.assign(id).await;
    eventually("the job starts", || {
        worker.gate.started.load(Ordering::SeqCst) == 1
    })
    .await;
    shutdown.cancel();
    let handed_back = session.recv().await;
    assert_eq!(failure(&handed_back).job_id, id.to_string());
    session.close().await;
    task.await.unwrap().unwrap();
    assert_eq!(worker.gate.cancelled.load(Ordering::SeqCst), 1);
    assert_eq!(worker.resources.releases.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// Artifacts

async fn worker_client(url: &str) -> awm_client::WorkerClient {
    let channel = awm_client::tcp_channel(url).await.unwrap();
    awm_client::worker_client(channel, &ClusterToken::new(TOKEN).unwrap())
}

#[tokio::test]
async fn artifacts_are_verified_and_cached() {
    let data = b"the dictionary bytes".to_vec();
    let hash = blake3::hash(&data).to_hex().to_string();
    let artifacts = HashMap::from([
        ("good".to_owned(), (data.clone(), hash.clone())),
        (
            "bad".to_owned(),
            (data.clone(), blake3::hash(b"other").to_hex().to_string()),
        ),
    ]);
    let (url, _sessions) = start_server(artifacts).await;
    let mut client = worker_client(&url).await;
    let dir = tempfile::tempdir().unwrap();
    let cache = ArtifactCache::new(&dir.path().join("artifacts"));

    assert_eq!(cache.get(&mut client, "good", None).await.unwrap(), data);
    let cached = cache.dir().join("good");
    assert_eq!(std::fs::read(&cached).unwrap(), data);
    assert_eq!(
        std::fs::metadata(&cached).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // A damaged copy is fetched again.
    std::fs::write(&cached, b"damaged").unwrap();
    assert_eq!(cache.get(&mut client, "good", None).await.unwrap(), data);
    assert_eq!(std::fs::read(&cached).unwrap(), data);

    let error = cache.get(&mut client, "bad", None).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(!cache.dir().join("bad").exists());

    let error = cache.get(&mut client, "missing", None).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);

    let local = dir.path().join("local.pdf");
    std::fs::write(&local, b"local copy").unwrap();
    assert_eq!(
        cache
            .get(&mut client, "missing", Some(&local))
            .await
            .unwrap(),
        b"local copy"
    );
}
