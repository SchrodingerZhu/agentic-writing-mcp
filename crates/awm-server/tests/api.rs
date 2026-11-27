//! Runs the client service in process over a temporary Unix socket and TCP,
//! with the redb store and the result cache, and either a fake scheduler
//! whose worker finishes jobs at once or the real scheduler with a fake
//! worker that speaks the worker protocol over TCP.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use awm_client::{Client, ClientError, ClusterToken, RawClient, forwarded, worker_client};
use awm_core::config::{ArtifactsConfig, ByteSize, JobsConfig, ResultCacheConfig};
use awm_core::report::{
    ContextPlan, Ratings, ReviewPass, ReviewResult, ReviewText, SentenceStats, SteReport,
};
use awm_core::{
    Answer, ClusterEvent, ErrorCode, Job, JobError, JobId, JobKind, JobResult, JobSpec, JobState,
    ListJobsQuery, NodeAction, NodeState, NodeStatus, Principal, QueueStats, REVIEW_LABEL,
    ReviewMode, ReviewSpec, STE_DICTIONARY_ARTIFACT, ServerConfig, SteSpec, TextFormat, WorkerId,
    WorkerRole, WritingType,
};
use awm_proto::pb;
use awm_proto::pb::server_msg::Msg as ServerMsg;
use awm_proto::pb::worker_msg::Msg as WorkerMsg;
use awm_server::api::auth::Authenticator;
use awm_server::artifacts::FileArtifactStore;
use awm_server::cache::{HybridResultCache, ResultCache};
use awm_server::gateway::Gateway;
use awm_server::scheduler::{Inbound, Outbound, QueueScheduler, Scheduler, SchedulerDeps};
use awm_server::store::{JobEvents, JobStore, RedbJobStore, Transition};
use awm_server::{Services, api, serve};
use futures::StreamExt;
use jiff::Timestamp;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const TOKEN: &str = "t0ken";
const MODELS: &str = "dictionary:test";

/// A scheduler whose single worker runs every queued job at once, except
/// jobs whose text contains "hold", which stay queued.
struct FakeScheduler {
    queue: mpsc::UnboundedSender<JobId>,
    cancelled: Mutex<Vec<JobId>>,
    planned: Mutex<Option<ReviewSpec>>,
}

impl FakeScheduler {
    fn start(
        store: Arc<dyn JobStore>,
        cache: Arc<dyn ResultCache>,
        events: JobEvents,
    ) -> Arc<Self> {
        let (queue, mut jobs) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(id) = jobs.recv().await {
                run(&*store, &*cache, &events, id);
            }
        });
        Arc::new(Self {
            queue,
            cancelled: Mutex::default(),
            planned: Mutex::default(),
        })
    }
}

fn run(store: &dyn JobStore, cache: &dyn ResultCache, events: &JobEvents, id: JobId) {
    let record = store.get(id).unwrap().unwrap();
    let (text, result) = match &record.spec {
        JobSpec::Ste(spec) => (&spec.text, ste_report()),
        JobSpec::Review(spec) => {
            let pass = match (spec.mode, &record.follow_up) {
                (ReviewMode::Best, None) => ReviewPass::First,
                _ => ReviewPass::Final,
            };
            (&spec.paper, review(spec.mode, pass))
        }
        JobSpec::Slop(_) => unreachable!("the tests submit no slop jobs"),
    };
    if text.contains("hold") || !record.state.is_active() {
        return;
    }
    let worker = WorkerId::new("w1", record.kind().role());
    let attempt = record.attempts + 1;
    let step = |transition: Transition| {
        let record = store
            .update(id, &mut |r| {
                r.apply(transition.clone(), Timestamp::now(), 3)
            })
            .unwrap();
        events.publish(record.clone());
        record
    };
    step(Transition::Assigned { worker, attempt });
    if result.pending_questions().is_empty() {
        let record = step(Transition::Completed {
            result: result.clone(),
            cached: false,
        });
        if let Some(key) = record.key {
            cache.insert(key, result).unwrap();
        }
    } else {
        step(Transition::AwaitingInput { result });
    }
}

fn ste_report() -> JobResult {
    JobResult::Ste(SteReport {
        writing: WritingType::Procedural,
        issues: vec![],
        rule_counts: vec![],
        sentences: SentenceStats::default(),
        compliant_share: 1.0,
    })
}

fn review(mode: ReviewMode, pass: ReviewPass) -> JobResult {
    let questions = match pass {
        ReviewPass::First => vec![awm_core::Question {
            id: "q1".into(),
            text: "Which baseline?".into(),
        }],
        ReviewPass::Final => vec![],
    };
    JobResult::Review(Box::new(ReviewResult {
        label: REVIEW_LABEL.into(),
        mode,
        pass,
        meta_review: ReviewText::default(),
        reviews: vec![],
        decision: None,
        ratings: Ratings::default(),
        removed_sections: vec![],
        questions,
        raw_text: None,
    }))
}

fn node(state: NodeState) -> NodeStatus {
    NodeStatus {
        node: "w1".into(),
        role: WorkerRole::Gpu,
        backend: "cpu".into(),
        state,
        capabilities: vec![],
        slots: vec![],
        load: 0.0,
        memory_used_bytes: 0,
        memory_budget_bytes: 0,
        loaded_models: vec![],
        running_jobs: vec![],
        last_heartbeat: None,
        version: "test".into(),
    }
}

#[async_trait]
impl Scheduler for FakeScheduler {
    fn enqueue(&self, record: &awm_server::store::JobRecord) -> awm_server::Result<()> {
        self.queue
            .send(record.id)
            .map_err(|_| JobError::internal("fake worker stopped"))
    }

    fn cancel(&self, id: JobId) -> awm_server::Result<()> {
        self.cancelled.lock().unwrap().push(id);
        Ok(())
    }

    fn model_ids(&self, _kind: JobKind) -> Option<Vec<String>> {
        Some(vec![MODELS.into()])
    }

    async fn plan_context(&self, spec: &ReviewSpec) -> awm_server::Result<ContextPlan> {
        *self.planned.lock().unwrap() = Some(spec.clone());
        Ok(ContextPlan {
            sections: vec![],
            budget: 100,
            total: 10,
            overflow: 0,
            suggested_cuts: vec![],
        })
    }

    async fn set_node_state(
        &self,
        _worker: &WorkerId,
        action: NodeAction,
    ) -> awm_server::Result<NodeStatus> {
        Ok(node(match action {
            NodeAction::Pause { until, .. } => NodeState::Paused { until },
            NodeAction::Resume => NodeState::Online,
            NodeAction::Drain => NodeState::Draining,
        }))
    }

    fn nodes(&self) -> Vec<NodeStatus> {
        vec![node(NodeState::Online)]
    }

    fn queues(&self) -> Vec<QueueStats> {
        vec![]
    }

    fn events(&self) -> Vec<ClusterEvent> {
        vec![]
    }

    async fn run_session(&self, _inbound: Inbound, _outbound: Outbound) -> awm_server::Result<()> {
        Err(JobError::unimplemented("fake worker sessions"))
    }
}

struct Harness<S = FakeScheduler> {
    dir: tempfile::TempDir,
    services: Arc<Services>,
    scheduler: Arc<S>,
    socket: PathBuf,
    url: String,
    artifact: Vec<u8>,
    server: JoinHandle<anyhow::Result<()>>,
}

impl Harness {
    async fn start() -> Self {
        Self::start_with(JobsConfig::default(), |deps| {
            FakeScheduler::start(deps.store, deps.cache, deps.events)
        })
        .await
    }
}

impl<S: Scheduler> Harness<S> {
    async fn start_with(jobs: JobsConfig, scheduler: impl FnOnce(SchedulerDeps) -> Arc<S>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("client.sock");
        let pdf = dir.path().join("ste.pdf");
        let artifact: Vec<u8> = (0..2_500_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&pdf, &artifact).unwrap();
        let config = Arc::new(ServerConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            client_socket: socket.clone(),
            host: Some("server".into()),
            state_dir: dir.path().to_owned(),
            cache_dir: dir.path().to_owned(),
            cluster_token_file: dir.path().join("token"),
            admins: vec!["carol".into()],
            artifacts: ArtifactsConfig {
                ste_dictionary: Some(pdf),
            },
            result_cache: ResultCacheConfig {
                memory: ByteSize::mib(4),
                disk: ByteSize::mib(64),
            },
            jobs,
        });

        let store: Arc<dyn JobStore> =
            Arc::new(RedbJobStore::open(&dir.path().join("jobs.redb")).unwrap());
        let cache: Arc<dyn ResultCache> = Arc::new(
            HybridResultCache::open(&dir.path().join("results"), &config.result_cache)
                .await
                .unwrap(),
        );
        let events = JobEvents::new();
        let scheduler = scheduler(SchedulerDeps {
            store: store.clone(),
            cache: cache.clone(),
            events: events.clone(),
            jobs: config.jobs.clone(),
        });
        let artifacts = FileArtifactStore::load(&config.artifacts, None).unwrap();
        let token = ClusterToken::new(TOKEN).unwrap();
        let services = Arc::new(Services::new(
            config.clone(),
            Authenticator::new(config.clone(), token, "server".into()),
            store,
            scheduler.clone(),
            cache,
            Arc::new(artifacts),
            events,
        ));

        let tcp = api::bind_tcp(config.listen).unwrap();
        let url = format!("http://{}", tcp.local_addr().unwrap());
        let unix = api::bind_unix(&socket).unwrap();
        let server = tokio::spawn(serve(services.clone(), tcp, unix));
        Self {
            dir,
            services,
            scheduler,
            socket,
            url,
            artifact,
            server,
        }
    }

    async fn local(&self) -> Client {
        Client::connect_unix(&self.socket).await.unwrap()
    }

    /// A client that, like a gateway, names `user@gw` as the caller.
    async fn remote(&self, user: &str) -> Remote {
        let token = ClusterToken::new(TOKEN).unwrap();
        let client = Client::connect_tcp(&self.url, &token).await.unwrap();
        Remote {
            raw: client.raw(),
            who: Principal::new(user, "gw"),
        }
    }
}

struct Remote {
    raw: RawClient,
    who: Principal,
}

impl Remote {
    fn request<T>(&self, message: T) -> tonic::Request<T> {
        forwarded(message, &self.who).unwrap()
    }

    async fn submit(&self, spec: &JobSpec) -> Result<Job, JobError> {
        let request = self.request(pb::SubmitRequest {
            spec: Some(pb::JsonPayload::encode(spec)),
            revision_of: None,
        });
        job(self.raw.clone().submit(request).await)
    }

    async fn get(&self, id: JobId) -> Result<Job, JobError> {
        let request = self.request(pb::GetJobRequest {
            id: id.to_string(),
            wait_ms: 0,
        });
        job(self.raw.clone().get_job(request).await)
    }

    async fn cancel(&self, id: JobId) -> Result<Job, JobError> {
        let request = self.request(pb::CancelJobRequest { id: id.to_string() });
        job(self.raw.clone().cancel_job(request).await)
    }

    async fn list(&self, all_users: bool) -> Result<Vec<JobId>, JobError> {
        let request = self.request(pb::ListJobsRequest {
            all_users,
            active_only: false,
            limit: 0,
        });
        let response = self
            .raw
            .clone()
            .list_jobs(request)
            .await
            .map_err(|s| awm_proto::status_to_job_error(&s))?;
        Ok(response
            .into_inner()
            .jobs
            .into_iter()
            .map(|job| job.id.parse().unwrap())
            .collect())
    }

    async fn set_node_state(&self, action: NodeAction) -> Result<NodeStatus, JobError> {
        let request = self.request(pb::SetNodeStateRequest {
            node: "w1".into(),
            role: pb::WorkerRole::Gpu.into(),
            action: Some(action.into()),
        });
        let response = self
            .raw
            .clone()
            .set_node_state(request)
            .await
            .map_err(|s| awm_proto::status_to_job_error(&s))?;
        Ok(response.into_inner().try_into().unwrap())
    }
}

fn job(response: Result<tonic::Response<pb::Job>, tonic::Status>) -> Result<Job, JobError> {
    match response {
        Ok(response) => Ok(response.into_inner().try_into().unwrap()),
        Err(status) => Err(awm_proto::status_to_job_error(&status)),
    }
}

fn ste(text: &str) -> JobSpec {
    JobSpec::Ste(SteSpec {
        text: text.into(),
        format: TextFormat::Plain,
        writing: WritingType::Auto,
        technical_nouns: vec![],
        technical_verbs: vec![],
    })
}

fn code(error: ClientError) -> ErrorCode {
    match error {
        ClientError::Job(error) => error.code,
        other => panic!("unexpected client error {other}"),
    }
}

fn local_user() -> String {
    nix::unistd::User::from_uid(nix::unistd::getuid())
        .unwrap()
        .unwrap()
        .name
}

#[tokio::test]
async fn local_submit_completes_then_hits_the_cache() {
    let harness = Harness::start().await;
    let client = harness.local().await;

    let job = client.submit(&ste("Close the valve."), None).await.unwrap();
    assert_eq!(job.owner, Principal::new(local_user(), "server"));
    let job = client
        .get_job(job.id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Completed { cached: false });
    assert_eq!(job.result, Some(ste_report()));

    let again = client.submit(&ste("Close the valve."), None).await.unwrap();
    assert_ne!(again.id, job.id);
    assert_eq!(again.state, JobState::Completed { cached: true });
    assert_eq!(again.result, Some(ste_report()));

    let mut cluster = client.watch_cluster().await.unwrap();
    let snapshot = cluster.next().await.unwrap().unwrap();
    assert_eq!(snapshot.cache.hits, 1);
    assert_eq!(snapshot.nodes.len(), 1);
    let ids: Vec<JobId> = snapshot.jobs.iter().map(|job| job.id).collect();
    assert_eq!(ids, [again.id, job.id]);

    // Shutdown ends the open stream instead of waiting for the grace period.
    let started = Instant::now();
    harness.services.shutdown.cancel();
    harness.server.await.unwrap().unwrap();
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(cluster.next().await.is_none_or(|item| item.is_err()));
}

#[tokio::test]
async fn jobs_are_private_and_shared_only_with_their_owner() {
    let harness = Harness::start().await;
    let alice = harness.remote("alice").await;
    let bob = harness.remote("bob").await;
    let carol = harness.remote("carol").await;

    let job = alice.submit(&ste("hold this")).await.unwrap();
    assert_eq!(job.state, JobState::Queued);
    assert_eq!(alice.submit(&ste("hold this")).await.unwrap().id, job.id);
    let bobs = bob.submit(&ste("hold this")).await.unwrap();
    assert_ne!(bobs.id, job.id);

    assert_eq!(bob.get(job.id).await.unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(
        bob.cancel(job.id).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(alice.list(false).await.unwrap(), [job.id]);
    let denied = bob.list(true).await.unwrap_err();
    assert_eq!(denied.code, ErrorCode::PermissionDenied);
    assert_eq!(carol.list(true).await.unwrap(), [bobs.id, job.id]);
    assert_eq!(carol.get(job.id).await.unwrap().owner, alice.who);

    let cancelled = alice.cancel(job.id).await.unwrap();
    assert_eq!(cancelled.state, JobState::Cancelled);
    assert_eq!(*harness.scheduler.cancelled.lock().unwrap(), [job.id]);
    assert_eq!(
        alice.cancel(job.id).await.unwrap().state,
        JobState::Cancelled
    );

    let pause = NodeAction::Pause {
        until: None,
        now: false,
    };
    let denied = alice.set_node_state(pause).await.unwrap_err();
    assert_eq!(denied.code, ErrorCode::PermissionDenied);
    let node = carol.set_node_state(pause).await.unwrap();
    assert_eq!(node.state, NodeState::Paused { until: None });
}

#[tokio::test]
async fn best_review_waits_for_answers() {
    let harness = Harness::start().await;
    let client = harness.local().await;
    let spec = JobSpec::Review(ReviewSpec {
        paper: "# Introduction\n\nWe compare two methods.\n".into(),
        format: TextFormat::Markdown,
        mode: ReviewMode::Best,
        reviewer_num: 4,
        exclude_sections: vec![],
        replace_sections: Default::default(),
        strip_references: true,
    });
    let job = client.submit(&spec, None).await.unwrap();
    let mut watch = client.watch_job(job.id).await.unwrap();

    let waiting = client
        .get_job(job.id, Duration::from_secs(10))
        .await
        .unwrap();
    assert!(matches!(waiting.state, JobState::AwaitingInput { .. }));
    assert!(waiting.result.is_some());

    let answer = |id: &str| Answer {
        id: id.into(),
        text: "The strongest published one.".into(),
    };
    let wrong = client.answer_questions(job.id, vec![answer("q9")]).await;
    assert_eq!(code(wrong.unwrap_err()), ErrorCode::InvalidInput);
    let queued = client
        .answer_questions(job.id, vec![answer("q1")])
        .await
        .unwrap();
    assert_eq!(queued.state, JobState::Queued);

    let done = client
        .get_job(job.id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(done.state, JobState::Completed { cached: false });
    assert_eq!(
        done.result,
        Some(review(ReviewMode::Best, ReviewPass::Final))
    );

    let mut states = Vec::new();
    while let Some(job) = watch.next().await {
        states.push(job.unwrap().state.name());
    }
    assert_eq!(states.last(), Some(&"completed"));
    assert!(states.contains(&"awaiting_input"), "{states:?}");
}

#[tokio::test]
async fn plan_review_context_converts_latex() {
    if std::process::Command::new("pandoc")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipped: pandoc is not installed");
        return;
    }
    let harness = Harness::start().await;
    let client = harness.local().await;
    let spec = ReviewSpec {
        paper: "\\documentclass{article}\n\\begin{document}\n\\section{Introduction}\nText.\n\
                \\end{document}\n"
            .into(),
        format: TextFormat::Auto,
        mode: ReviewMode::Fast,
        reviewer_num: 1,
        exclude_sections: vec![],
        replace_sections: Default::default(),
        strip_references: true,
    };
    let plan = client.plan_review_context(&spec).await.unwrap();
    assert_eq!(plan.budget, 100);
    let planned = harness.scheduler.planned.lock().unwrap().clone().unwrap();
    assert_eq!(planned.format, TextFormat::Markdown);
    assert!(
        planned.paper.contains("# Introduction"),
        "{}",
        planned.paper
    );
}

#[tokio::test]
async fn tcp_needs_the_cluster_token() {
    let harness = Harness::start().await;
    let token = ClusterToken::new(TOKEN).unwrap();
    let channel = awm_client::tcp_channel(&harness.url).await.unwrap();

    let mut worker = worker_client(channel.clone(), &token);
    let request = pb::FetchArtifactRequest {
        name: STE_DICTIONARY_ARTIFACT.into(),
    };
    let mut chunks = worker.fetch_artifact(request).await.unwrap().into_inner();
    let mut data = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.unwrap();
        assert_eq!(chunk.offset, data.len() as u64);
        assert_eq!(chunk.total_size, harness.artifact.len() as u64);
        assert_eq!(
            chunk.blake3,
            blake3::hash(&harness.artifact).to_hex().as_str()
        );
        data.extend_from_slice(&chunk.data);
    }
    assert_eq!(data, harness.artifact);
    let missing = pb::FetchArtifactRequest {
        name: "other".into(),
    };
    let status = worker.fetch_artifact(missing).await.unwrap_err();
    assert_eq!(status.code(), tonic::Code::NotFound);

    let wrong = ClusterToken::new("wrong").unwrap();
    let mut intruder = worker_client(channel.clone(), &wrong);
    let request = pb::FetchArtifactRequest {
        name: STE_DICTIONARY_ARTIFACT.into(),
    };
    let status = intruder.fetch_artifact(request).await.unwrap_err();
    assert_eq!(status.code(), tonic::Code::Unauthenticated);

    // A token holder must name the caller.
    let client = Client::from_channel(channel, Some(&token));
    let error = client
        .submit(&ste("Open the door."), None)
        .await
        .unwrap_err();
    assert_eq!(code(error), ErrorCode::PermissionDenied);
}

#[tokio::test]
async fn gateway_forwards_the_local_user() {
    let harness = Harness::start().await;
    let token = ClusterToken::new(TOKEN).unwrap();
    let upstream = Client::connect_tcp(&harness.url, &token).await.unwrap();
    let gateway = Gateway::new(upstream, "gw".into());
    let shutdown = gateway.shutdown_token();
    let socket = harness.dir.path().join("gateway.sock");
    let listener = api::bind_unix(&socket).unwrap();
    let served = tokio::spawn(gateway.serve(listener));

    let client = Client::connect_unix(&socket).await.unwrap();
    let job = client.submit(&ste("Close the valve."), None).await.unwrap();
    assert_eq!(job.owner, Principal::new(local_user(), "gw"));
    let job = client
        .get_job(job.id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(job.state, JobState::Completed { cached: false });
    let listed = client.list_jobs(&ListJobsQuery::default()).await.unwrap();
    assert_eq!(listed.len(), 1);
    let error = client
        .list_jobs(&ListJobsQuery {
            all_users: true,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(code(error), ErrorCode::PermissionDenied);

    let mut watch = client.watch_job(job.id).await.unwrap();
    assert!(watch.next().await.unwrap().unwrap().state.is_terminal());
    assert!(watch.next().await.is_none());

    shutdown.cancel();
    served.await.unwrap().unwrap();
}

/// A worker session over TCP, driven by the test.
struct WorkerSession {
    send: mpsc::UnboundedSender<pb::WorkerMsg>,
    recv: tonic::Streaming<pb::ServerMsg>,
}

impl WorkerSession {
    /// Opens a session for a CPU worker with one STE slot and registers it.
    async fn connect(url: &str) -> (Self, pb::Registered) {
        let token = ClusterToken::new(TOKEN).unwrap();
        let channel = awm_client::tcp_channel(url).await.unwrap();
        let (send, outbound) = mpsc::unbounded_channel();
        let register = pb::Register {
            node: "w1".into(),
            role: pb::WorkerRole::Cpu.into(),
            backend: "cpu".into(),
            capabilities: vec![pb::Capability {
                kind: pb::JobKind::Ste.into(),
                slots: 1,
                model_ids: vec![MODELS.into()],
            }],
            in_flight: vec![],
            state: None,
            version: "test".into(),
        };
        send.send(pb::WorkerMsg {
            msg: Some(WorkerMsg::Register(register)),
        })
        .unwrap();
        let recv = worker_client(channel, &token)
            .session(tokio_stream::wrappers::UnboundedReceiverStream::new(
                outbound,
            ))
            .await
            .unwrap()
            .into_inner();
        let mut session = Self { send, recv };
        match session.next().await {
            ServerMsg::Registered(registered) => (session, registered),
            other => panic!("expected registration, got {other:?}"),
        }
    }

    fn send(&self, msg: WorkerMsg) {
        self.send.send(pb::WorkerMsg { msg: Some(msg) }).unwrap();
    }

    async fn next(&mut self) -> ServerMsg {
        let next = tokio::time::timeout(Duration::from_secs(10), self.recv.next()).await;
        match next {
            Ok(Some(Ok(msg))) => msg.msg.expect("server message"),
            other => panic!("expected a server message, got {other:?}"),
        }
    }

    async fn assignment(&mut self) -> pb::Assign {
        match self.next().await {
            ServerMsg::Assign(assign) => assign,
            other => panic!("expected an assignment, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn queue_scheduler_runs_jobs_on_a_worker_session() {
    let jobs = JobsConfig {
        lease_secs: 2,
        heartbeat_secs: 1,
        ..JobsConfig::default()
    };
    let harness = Harness::start_with(jobs, |deps| Arc::new(QueueScheduler::new(deps))).await;
    let client = harness.local().await;

    // A job submitted while no worker is connected waits in its queue.
    let first = client.submit(&ste("Close the valve."), None).await.unwrap();
    assert_eq!(first.state, JobState::Queued);

    let (mut worker, registered) = WorkerSession::connect(&harness.url).await;
    assert_eq!(registered.lease_ms, 2_000);
    let assign = worker.assignment().await;
    assert_eq!(assign.job_id, first.id.to_string());
    assert_eq!(assign.attempt, 1);
    let spec: JobSpec = assign.spec.unwrap().decode().unwrap();
    assert_eq!(spec, ste("Close the valve."));

    // The worker disconnects while running the job, which goes back to its
    // queue and runs again on the next session as a new attempt.
    drop(worker);
    let (mut worker, _) = WorkerSession::connect(&harness.url).await;
    let assign = worker.assignment().await;
    assert_eq!(assign.job_id, first.id.to_string());
    assert_eq!(assign.attempt, 2);
    worker.send(WorkerMsg::Result(pb::JobResult {
        job_id: assign.job_id,
        attempt: assign.attempt,
        result: Some(pb::JsonPayload::encode(&ste_report())),
    }));

    let done = client
        .get_job(first.id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(done.state, JobState::Completed { cached: false });
    assert_eq!(done.result, Some(ste_report()));

    // The result is cached under the model ids that the worker reported.
    let again = client.submit(&ste("Close the valve."), None).await.unwrap();
    assert_eq!(again.state, JobState::Completed { cached: true });
}
