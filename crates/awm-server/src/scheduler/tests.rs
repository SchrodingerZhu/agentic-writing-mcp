//! Fake-worker tests of the scheduler, on an in-memory job store.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use awm_core::config::JobsConfig;
use awm_core::report::{ReviewPass, ReviewText, SentenceStats};
use awm_core::{
    Answer, Assignment, CacheKey, CacheStats, ContextPlan, ErrorCode, JobError, JobId, JobKind,
    JobResult, JobSpec, JobState, NodeAction, NodeState, Principal, Question, REVIEW_LABEL,
    ReviewMode, ReviewResult, ReviewSpec, SteReport, SteSpec, TextFormat, WorkerId, WorkerRole,
    WritingType,
};
use awm_proto::pb;
use awm_proto::pb::server_msg::Msg as ServerMsg;
use awm_proto::pb::worker_msg::Msg as WorkerMsg;
use futures::StreamExt;
use jiff::Timestamp;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::wrappers::UnboundedReceiverStream;

use super::{QueueScheduler, Scheduler, SchedulerDeps};
use crate::Result;
use crate::cache::ResultCache;
use crate::store::{JobEvents, JobFilter, JobRecord, JobStore, Transition};

const GRACE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct MemoryStore {
    jobs: Mutex<BTreeMap<JobId, JobRecord>>,
    models: Mutex<HashMap<JobKind, Vec<String>>>,
}

impl JobStore for MemoryStore {
    fn insert(&self, record: &JobRecord) -> Result<()> {
        let previous = self.jobs.lock().unwrap().insert(record.id, record.clone());
        assert!(previous.is_none());
        Ok(())
    }

    fn get(&self, id: JobId) -> Result<Option<JobRecord>> {
        Ok(self.jobs.lock().unwrap().get(&id).cloned())
    }

    fn update(
        &self,
        id: JobId,
        change: &mut dyn FnMut(&mut JobRecord) -> Result<()>,
    ) -> Result<JobRecord> {
        let mut jobs = self.jobs.lock().unwrap();
        let stored = jobs
            .get_mut(&id)
            .ok_or_else(|| JobError::new(ErrorCode::NotFound, "no such job"))?;
        let mut record = stored.clone();
        change(&mut record)?;
        *stored = record.clone();
        Ok(record)
    }

    fn list(&self, _filter: &JobFilter) -> Result<Vec<JobRecord>> {
        Ok(self.jobs.lock().unwrap().values().rev().cloned().collect())
    }

    fn active(&self) -> Result<Vec<JobRecord>> {
        let jobs = self.jobs.lock().unwrap();
        Ok(jobs
            .values()
            .filter(|r| r.state.is_active())
            .cloned()
            .collect())
    }

    fn find_active(&self, key: &CacheKey) -> Result<Option<JobRecord>> {
        let jobs = self.jobs.lock().unwrap();
        let mut active = jobs.values().filter(|r| r.state.is_active());
        Ok(active.find(|r| r.key.as_ref() == Some(key)).cloned())
    }

    fn purge_finished(&self, _before: Timestamp) -> Result<usize> {
        Ok(0)
    }

    fn model_ids(&self, kind: JobKind) -> Result<Option<Vec<String>>> {
        Ok(self.models.lock().unwrap().get(&kind).cloned())
    }

    fn set_model_ids(&self, kind: JobKind, ids: &[String]) -> Result<()> {
        self.models.lock().unwrap().insert(kind, ids.to_vec());
        Ok(())
    }
}

#[derive(Default)]
struct MemoryCache {
    entries: Mutex<HashMap<CacheKey, JobResult>>,
}

#[async_trait]
impl ResultCache for MemoryCache {
    async fn get(&self, key: &CacheKey) -> Result<Option<JobResult>> {
        Ok(self.entries.lock().unwrap().get(key).cloned())
    }

    fn insert(&self, key: CacheKey, result: JobResult) -> Result<()> {
        self.entries.lock().unwrap().insert(key, result);
        Ok(())
    }

    fn stats(&self) -> CacheStats {
        CacheStats::default()
    }
}

struct Harness {
    scheduler: Arc<QueueScheduler>,
    store: Arc<MemoryStore>,
    cache: Arc<MemoryCache>,
}

impl Harness {
    fn new() -> Self {
        Self::with_store(MemoryStore::default())
    }

    fn with_store(store: MemoryStore) -> Self {
        let store = Arc::new(store);
        let cache = Arc::new(MemoryCache::default());
        let jobs = JobsConfig {
            lease_secs: 60,
            answer_timeout_secs: 600,
            ..JobsConfig::default()
        };
        let deps = SchedulerDeps {
            store: store.clone(),
            cache: cache.clone(),
            events: JobEvents::new(),
            jobs,
        };
        Self {
            scheduler: Arc::new(QueueScheduler::with_affinity_grace(deps, GRACE)),
            store,
            cache,
        }
    }

    fn submit(&self, spec: JobSpec) -> JobId {
        self.submit_revision(spec, None)
    }

    fn submit_revision(&self, spec: JobSpec, revision_of: Option<JobId>) -> JobId {
        let owner = Principal::new("alice", "h1");
        let record = JobRecord::new(owner, spec, None, revision_of, Timestamp::now());
        self.store.insert(&record).unwrap();
        self.scheduler.enqueue(&record).unwrap();
        record.id
    }

    fn job(&self, id: JobId) -> JobRecord {
        self.store.get(id).unwrap().unwrap()
    }

    /// Waits until the stored job satisfies `done`.
    async fn wait_for(&self, id: JobId, done: impl Fn(&JobRecord) -> bool) -> JobRecord {
        for _ in 0..100 {
            let record = self.job(id);
            if done(&record) {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job {id} did not get there: {:?}", self.job(id).state);
    }

    async fn connect(&self, node: &str, role: WorkerRole) -> FakeWorker {
        let (worker, registered) = self.connect_with(node, role, Vec::new()).await;
        assert_eq!(registered.lease_ms, 60_000);
        assert!(registered.abandon_job_ids.is_empty());
        worker
    }

    async fn connect_with(
        &self,
        node: &str,
        role: WorkerRole,
        in_flight: Vec<(JobId, u32)>,
    ) -> (FakeWorker, pb::Registered) {
        let capabilities = role
            .kinds()
            .iter()
            .map(|&kind| pb::Capability {
                kind: pb::JobKind::from(kind).into(),
                slots: if kind == JobKind::Ste { 2 } else { 1 },
                model_ids: vec![format!("{kind}-model")],
            })
            .collect();
        let register = pb::Register {
            node: node.into(),
            role: pb::WorkerRole::from(role).into(),
            backend: "cpu".into(),
            capabilities,
            in_flight: in_flight
                .into_iter()
                .map(|(job, attempt)| pb::InFlight {
                    job_id: job.to_string(),
                    attempt,
                })
                .collect(),
            state: None,
            version: "test".into(),
        };
        let (inbound, inbound_rx) = mpsc::unbounded_channel();
        let (outbound, outbound_rx) = mpsc::channel(64);
        let scheduler = self.scheduler.clone();
        let session = tokio::spawn(async move {
            let inbound = UnboundedReceiverStream::new(inbound_rx).map(Ok).boxed();
            scheduler.run_session(inbound, outbound).await
        });
        let mut worker = FakeWorker {
            id: WorkerId::new(node, role),
            inbound,
            outbound: outbound_rx,
            session,
        };
        worker.send(WorkerMsg::Register(register));
        match worker.recv().await {
            ServerMsg::Registered(registered) => (worker, registered),
            other => panic!("expected registration, got {other:?}"),
        }
    }
}

struct FakeWorker {
    id: WorkerId,
    inbound: mpsc::UnboundedSender<pb::WorkerMsg>,
    outbound: mpsc::Receiver<std::result::Result<pb::ServerMsg, tonic::Status>>,
    session: JoinHandle<Result<()>>,
}

impl FakeWorker {
    fn send(&self, msg: WorkerMsg) {
        self.inbound.send(pb::WorkerMsg { msg: Some(msg) }).unwrap();
    }

    async fn recv(&mut self) -> ServerMsg {
        let next = tokio::time::timeout(Duration::from_secs(1), self.outbound.recv()).await;
        match next {
            Ok(Some(Ok(msg))) => msg.msg.expect("server message"),
            other => panic!("{} expected a message, got {other:?}", self.id),
        }
    }

    async fn assert_idle(&mut self) {
        let next = tokio::time::timeout(Duration::from_millis(500), self.outbound.recv()).await;
        assert!(next.is_err(), "{} got {next:?}", self.id);
    }

    async fn assignment(&mut self) -> Assignment {
        match self.recv().await {
            ServerMsg::Assign(assign) => assign.try_into().unwrap(),
            other => panic!("{} expected an assignment, got {other:?}", self.id),
        }
    }

    async fn cancelled(&mut self) -> JobId {
        match self.recv().await {
            ServerMsg::Cancel(cancel) => cancel.job_id.parse().unwrap(),
            other => panic!("{} expected a cancellation, got {other:?}", self.id),
        }
    }

    fn finish(&self, assignment: &Assignment, result: JobResult) {
        self.send(WorkerMsg::Result(pb::JobResult {
            job_id: assignment.job_id.to_string(),
            attempt: assignment.attempt,
            result: Some(pb::JsonPayload::encode(&result)),
        }));
    }

    fn heartbeat(&self, running: &[&Assignment]) {
        self.send(WorkerMsg::Heartbeat(pb::Heartbeat {
            running: running
                .iter()
                .map(|a| pb::InFlight {
                    job_id: a.job_id.to_string(),
                    attempt: a.attempt,
                })
                .collect(),
            ..Default::default()
        }));
    }

    async fn disconnect(self) {
        drop(self.inbound);
        self.session.await.unwrap().unwrap();
    }
}

fn ste(text: &str) -> JobSpec {
    JobSpec::Ste(SteSpec {
        text: text.into(),
        format: TextFormat::Plain,
        writing: WritingType::Procedural,
        technical_nouns: vec![],
        technical_verbs: vec![],
    })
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

fn review(paper: &str, mode: ReviewMode) -> JobSpec {
    JobSpec::Review(ReviewSpec {
        paper: paper.into(),
        format: TextFormat::Markdown,
        mode,
        reviewer_num: 4,
        exclude_sections: vec![],
        replace_sections: BTreeMap::new(),
        strip_references: true,
    })
}

fn review_result(mode: ReviewMode, pass: ReviewPass) -> JobResult {
    let questions = match pass {
        ReviewPass::First => vec![Question {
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
        ratings: Default::default(),
        removed_sections: vec![],
        questions,
        raw_text: None,
    }))
}

fn is_queued(record: &JobRecord) -> bool {
    record.state == JobState::Queued
}

fn is_completed(record: &JobRecord) -> bool {
    matches!(record.state, JobState::Completed { .. })
}

#[tokio::test(start_paused = true)]
async fn runs_a_job_and_caches_the_result() {
    let h = Harness::new();
    let mut worker = h.connect("c1", WorkerRole::Cpu).await;
    let id = h.submit(ste("Close the valve."));
    let assignment = worker.assignment().await;
    assert_eq!((assignment.job_id, assignment.attempt), (id, 1));
    assert_eq!(h.scheduler.nodes()[0].running_jobs, [id]);

    worker.finish(&assignment, ste_report());
    let record = h.wait_for(id, is_completed).await;
    assert_eq!(record.result, Some(ste_report()));
    let key = record.key.expect("cache key computed at assignment");
    assert_eq!(
        key,
        awm_core::cache_key(&record.spec, &["ste-model".into()])
    );
    assert_eq!(
        h.cache.entries.lock().unwrap().get(&key),
        Some(&ste_report())
    );
    assert_eq!(
        h.scheduler.model_ids(JobKind::Ste),
        Some(vec!["ste-model".to_owned()])
    );
}

#[tokio::test(start_paused = true)]
async fn disconnect_requeues_until_attempts_are_used_up() {
    let h = Harness::new();
    let id = h.submit(ste("Close the valve."));
    for attempt in 1..=3 {
        let mut worker = h.connect("c1", WorkerRole::Cpu).await;
        assert_eq!(worker.assignment().await.attempt, attempt);
        worker.disconnect().await;
    }
    let record = h.job(id);
    match record.state {
        JobState::Failed(error) => assert_eq!(error.code, ErrorCode::WorkerLost),
        state => panic!("expected failure, got {state:?}"),
    }
    let offline = &h.scheduler.nodes()[0];
    assert_eq!(offline.state, NodeState::Offline);
}

#[tokio::test(start_paused = true)]
async fn expired_lease_requeues_and_cancels() {
    let h = Harness::new();
    let mut worker = h.connect("c1", WorkerRole::Cpu).await;
    let id = h.submit(ste("Close the valve."));
    let first = worker.assignment().await;

    // Heartbeats that list the job keep it; later ones that leave it out
    // keep the session but let the lease run out.
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_secs(20)).await;
        worker.heartbeat(&[&first]);
    }
    assert_eq!(h.job(id).attempts, 1);
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_secs(20)).await;
        worker.heartbeat(&[]);
    }
    assert_eq!(worker.cancelled().await, id);
    let second = worker.assignment().await;
    assert_eq!((second.job_id, second.attempt), (id, 2));

    // A late result of the first attempt is ignored.
    worker.finish(&first, ste_report());
    worker.heartbeat(&[&second]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(matches!(h.job(id).state, JobState::Running { .. }));
    worker.finish(&second, ste_report());
    h.wait_for(id, is_completed).await;
}

#[tokio::test(start_paused = true)]
async fn pause_lets_running_jobs_finish_and_pause_now_requeues_them() {
    let h = Harness::new();
    let mut worker = h.connect("c1", WorkerRole::Cpu).await;
    let first = h.submit(ste("one"));
    let running = worker.assignment().await;

    let pause = NodeAction::Pause {
        until: None,
        now: false,
    };
    let status = h.scheduler.set_node_state(&worker.id, pause).await.unwrap();
    assert_eq!(status.state, NodeState::Paused { until: None });
    assert!(matches!(worker.recv().await, ServerMsg::Pause(p) if !p.now));
    let second = h.submit(ste("two"));
    worker.assert_idle().await;
    worker.finish(&running, ste_report());
    h.wait_for(first, is_completed).await;
    assert!(is_queued(&h.job(second)));

    h.scheduler
        .set_node_state(&worker.id, NodeAction::Resume)
        .await
        .unwrap();
    assert!(matches!(worker.recv().await, ServerMsg::Resume(_)));
    let running = worker.assignment().await;
    assert_eq!(running.job_id, second);

    let pause_now = NodeAction::Pause {
        until: None,
        now: true,
    };
    h.scheduler
        .set_node_state(&worker.id, pause_now)
        .await
        .unwrap();
    assert!(matches!(worker.recv().await, ServerMsg::Pause(p) if p.now));
    assert_eq!(worker.cancelled().await, second);
    assert!(is_queued(&h.job(second)));
    worker.finish(&running, ste_report());
    worker.assert_idle().await;
    assert!(is_queued(&h.job(second)));
}

#[tokio::test(start_paused = true)]
async fn timed_pause_ends_on_its_own() {
    let h = Harness::new();
    let mut worker = h.connect("c1", WorkerRole::Cpu).await;
    let until = Timestamp::now() + Duration::from_secs(30);
    let pause = NodeAction::Pause {
        until: Some(until),
        now: false,
    };
    h.scheduler.set_node_state(&worker.id, pause).await.unwrap();
    assert!(matches!(worker.recv().await, ServerMsg::Pause(_)));
    let id = h.submit(ste("one"));
    worker.assert_idle().await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(worker.assignment().await.job_id, id);
    assert_eq!(h.scheduler.nodes()[0].state, NodeState::Online);
}

#[tokio::test(start_paused = true)]
async fn drain_keeps_running_jobs_and_takes_no_new_ones() {
    let h = Harness::new();
    let mut worker = h.connect("c1", WorkerRole::Cpu).await;
    let first = h.submit(ste("one"));
    let running = worker.assignment().await;
    h.scheduler
        .set_node_state(&worker.id, NodeAction::Drain)
        .await
        .unwrap();
    assert!(matches!(worker.recv().await, ServerMsg::Drain(_)));
    h.submit(ste("two"));
    worker.finish(&running, ste_report());
    h.wait_for(first, is_completed).await;
    worker.assert_idle().await;
    assert_eq!(h.scheduler.nodes()[0].state, NodeState::Draining);
}

#[tokio::test(start_paused = true)]
async fn revisions_wait_for_their_worker_within_the_grace_period() {
    let h = Harness::new();
    let mut g1 = h.connect("g1", WorkerRole::Gpu).await;
    let mut g2 = h.connect("g2", WorkerRole::Gpu).await;

    let original = h.submit(review("v1", ReviewMode::Standard));
    let ran = g1.assignment().await;
    g1.finish(&ran, review_result(ReviewMode::Standard, ReviewPass::Final));
    h.wait_for(original, is_completed).await;

    let filler = h.submit(review("other paper", ReviewMode::Standard));
    let busy = g1.assignment().await;
    assert_eq!(busy.job_id, filler);

    // g2 is free, but the revision waits for g1.
    let revision = h.submit_revision(review("v2", ReviewMode::Standard), Some(original));
    g2.assert_idle().await;
    g1.finish(
        &busy,
        review_result(ReviewMode::Standard, ReviewPass::Final),
    );
    let next = g1.assignment().await;
    assert_eq!(next.job_id, revision);

    // With g1 busy past the grace period, the next revision runs on g2.
    let late = h.submit_revision(review("v3", ReviewMode::Standard), Some(original));
    g2.assert_idle().await;
    tokio::time::sleep(GRACE).await;
    assert_eq!(g2.assignment().await.job_id, late);
}

#[tokio::test(start_paused = true)]
async fn best_mode_second_pass_returns_to_its_worker() {
    let h = Harness::new();
    let mut g1 = h.connect("g1", WorkerRole::Gpu).await;
    let mut g2 = h.connect("g2", WorkerRole::Gpu).await;
    let filler = h.submit(review("other paper", ReviewMode::Standard));
    let busy = g1.assignment().await;
    assert_eq!(busy.job_id, filler);

    let id = h.submit(review("paper", ReviewMode::Best));
    let first = g2.assignment().await;
    g2.send(WorkerMsg::AwaitingInput(pb::JobAwaitingInput {
        job_id: id.to_string(),
        attempt: first.attempt,
        questions: vec![pb::Question {
            id: "q1".into(),
            text: "Which baseline?".into(),
        }],
        result: Some(pb::JsonPayload::encode(&review_result(
            ReviewMode::Best,
            ReviewPass::First,
        ))),
    }));
    h.wait_for(id, |r| matches!(r.state, JobState::AwaitingInput { .. }))
        .await;
    assert_eq!(h.scheduler.queues()[2].awaiting_input, 1);
    g1.finish(
        &busy,
        review_result(ReviewMode::Standard, ReviewPass::Final),
    );
    h.wait_for(filler, is_completed).await;

    // Both workers are free; the second pass goes back to g2.
    let answers = vec![Answer {
        id: "q1".into(),
        text: "The strongest one.".into(),
    }];
    let answered = h
        .store
        .update(id, &mut |r| {
            r.apply(Transition::Answered(answers.clone()), Timestamp::now(), 3)
        })
        .unwrap();
    h.scheduler.enqueue(&answered).unwrap();
    let second = g2.assignment().await;
    assert_eq!((second.job_id, second.attempt), (id, 2));
    assert_eq!(second.follow_up.as_ref().unwrap().answers, answers);
    g1.assert_idle().await;

    let result = review_result(ReviewMode::Best, ReviewPass::Final);
    g2.finish(&second, result.clone());
    let record = h.wait_for(id, is_completed).await;
    assert_eq!(record.result, Some(result));
    // The result depends on the answers, so it is not cached.
    assert!(
        h.cache
            .entries
            .lock()
            .unwrap()
            .get(&record.key.unwrap())
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn unanswered_questions_finish_with_the_first_pass() {
    let h = Harness::new();
    let mut g1 = h.connect("g1", WorkerRole::Gpu).await;
    let id = h.submit(review("paper", ReviewMode::Best));
    let first = g1.assignment().await;
    let first_pass = review_result(ReviewMode::Best, ReviewPass::First);
    g1.finish(&first, first_pass.clone());
    h.wait_for(id, |r| matches!(r.state, JobState::AwaitingInput { .. }))
        .await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    let record = h.wait_for(id, is_completed).await;
    assert_eq!(record.result, Some(first_pass));
}

#[tokio::test(start_paused = true)]
async fn reconnecting_worker_reattaches_known_jobs_and_abandons_others() {
    // The store as a previous server process left it.
    let store = MemoryStore::default();
    let worker = WorkerId::new("c1", WorkerRole::Cpu);
    let running = |text: &str| {
        let mut record = JobRecord::new(
            Principal::new("alice", "h1"),
            ste(text),
            None,
            None,
            Timestamp::now(),
        );
        record.state = JobState::Running {
            node: "c1".into(),
            progress: Default::default(),
        };
        record.worker = Some(worker.clone());
        record.attempts = 1;
        store.insert(&record).unwrap();
        record.id
    };
    let kept = running("kept");
    let lost = running("lost");
    let unknown = JobId::new();
    let h = Harness::with_store(store);
    assert_eq!(h.scheduler.recover().unwrap(), 2);

    let queued = h.submit(ste("queued"));

    // The worker still runs `kept` and an attempt the server never knew;
    // it lost `lost`. Both slots are taken again: by `kept` and by `lost`,
    // which as a retried job goes before `queued`.
    let in_flight = vec![(kept, 1), (unknown, 1)];
    let (mut c1, registered) = h.connect_with("c1", WorkerRole::Cpu, in_flight).await;
    assert_eq!(registered.abandon_job_ids, [unknown.to_string()]);
    let retry = c1.assignment().await;
    assert_eq!((retry.job_id, retry.attempt), (lost, 2));
    c1.assert_idle().await;

    let reattached = Assignment {
        job_id: kept,
        attempt: 1,
        spec: ste("kept"),
        follow_up: None,
    };
    c1.finish(&reattached, ste_report());
    h.wait_for(kept, is_completed).await;
    assert_eq!(c1.assignment().await.job_id, queued);
}

#[tokio::test(start_paused = true)]
async fn jobs_of_a_worker_that_does_not_return_are_requeued() {
    let store = MemoryStore::default();
    let mut record = JobRecord::new(
        Principal::new("alice", "h1"),
        ste("text"),
        None,
        None,
        Timestamp::now(),
    );
    record.state = JobState::Running {
        node: "gone".into(),
        progress: Default::default(),
    };
    record.worker = Some(WorkerId::new("gone", WorkerRole::Cpu));
    record.attempts = 1;
    store.insert(&record).unwrap();
    let h = Harness::with_store(store);
    h.scheduler.recover().unwrap();

    // Its lease runs out with no worker to re-attach it.
    tokio::time::sleep(Duration::from_secs(61)).await;
    assert!(is_queued(&h.job(record.id)));
    let mut c1 = h.connect("c1", WorkerRole::Cpu).await;
    let retry = c1.assignment().await;
    assert_eq!((retry.job_id, retry.attempt), (record.id, 2));
}

#[tokio::test(start_paused = true)]
async fn plans_context_on_a_gpu_worker() {
    let h = Harness::new();
    let spec = match review("paper", ReviewMode::Fast) {
        JobSpec::Review(spec) => spec,
        _ => unreachable!(),
    };
    let error = h.scheduler.plan_context(&spec).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);

    let mut g1 = h.connect("g1", WorkerRole::Gpu).await;
    let scheduler = h.scheduler.clone();
    let planning = tokio::spawn({
        let spec = spec.clone();
        async move { scheduler.plan_context(&spec).await }
    });
    let request = match g1.recv().await {
        ServerMsg::PlanContext(request) => request,
        other => panic!("expected a planning request, got {other:?}"),
    };
    assert_eq!(request.spec.unwrap().decode::<ReviewSpec>().unwrap(), spec);
    let plan = ContextPlan {
        sections: vec![],
        budget: 100,
        total: 10,
        overflow: 0,
        suggested_cuts: vec![],
    };
    g1.send(WorkerMsg::ContextPlanned(pb::ContextPlanned {
        request_id: request.request_id,
        outcome: Some(pb::context_planned::Outcome::Plan(pb::JsonPayload::encode(
            &plan,
        ))),
    }));
    assert_eq!(planning.await.unwrap().unwrap(), plan);
}
