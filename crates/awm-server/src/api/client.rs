//! The client service: submitting, watching and managing jobs.

use std::collections::HashSet;
use std::pin::Pin;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use awm_core::{
    Answer, ClusterSnapshot, ErrorCode, JobError, JobId, JobSpec, JobState, Principal, Question,
    ReviewSpec, WorkerId, cache_key,
};
use awm_proto::pb::client_service_server::ClientService;
use awm_proto::{ConvertError, convert, pb};
use futures::{Stream, StreamExt};
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use tokio::sync::{broadcast, mpsc};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};

use super::auth::Caller;
use super::{paper, status};
use crate::Services;
use crate::store::{JobFilter, JobRecord, Transition};

pub type ResponseStream<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

/// Longest long poll regardless of the configuration: HTTP clients and
/// proxies commonly drop requests that stay silent for a minute.
const MAX_WAIT: Duration = Duration::from_secs(55);

const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(1);

/// Most jobs a list request returns.
const MAX_LIST_LIMIT: u32 = 1000;

/// Messages buffered per watch stream before sending waits.
const STREAM_BUFFER: usize = 16;

pub struct ClientApi {
    services: Arc<Services>,
}

impl ClientApi {
    pub fn new(services: Arc<Services>) -> Self {
        Self { services }
    }

    pub fn services(&self) -> &Services {
        &self.services
    }

    fn caller<T>(&self, request: &Request<T>) -> Result<Caller, Status> {
        self.services.auth.client_caller(request)
    }

    /// The job `id` if `caller` may see it. Other users' jobs are reported as
    /// missing, so their ids reveal nothing.
    async fn accessible(&self, caller: &Caller, id: JobId) -> Result<JobRecord, Status> {
        match blocking(&self.services, move |s| s.store.get(id)).await? {
            Some(record) if caller.may_access(&record.owner) => Ok(record),
            _ => Err(status(not_found(id))),
        }
    }

    fn max_wait(&self) -> Duration {
        Duration::from_secs(self.services.config.jobs.max_wait_secs).min(MAX_WAIT)
    }

    fn max_attempts(&self) -> u32 {
        self.services.config.jobs.max_attempts
    }
}

#[tonic::async_trait]
impl ClientService for ClientApi {
    type WatchJobStream = ResponseStream<pb::Job>;
    type WatchClusterStream = ResponseStream<pb::ClusterSnapshot>;

    async fn submit(
        &self,
        request: Request<pb::SubmitRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        let caller = self.caller(&request)?;
        let request = request.into_inner();
        let mut spec: JobSpec = payload(request.spec, "spec")?;
        let revision_of = request
            .revision_of
            .as_deref()
            .map(parse_job_id)
            .transpose()?;
        check_text(&spec)?;
        spec.normalize();
        if let JobSpec::Review(review) = &mut spec {
            paper::prepare_review(review).await.map_err(status)?;
        }
        if let Some(earlier) = revision_of {
            self.accessible(&caller, earlier).await?;
        }

        let kind = spec.kind();
        let key = {
            let spec = spec.clone();
            blocking(&self.services, move |s| {
                let ids = match s.scheduler.model_ids(kind) {
                    Some(ids) => Some(ids),
                    None => s.store.model_ids(kind)?,
                };
                Ok(ids.map(|ids| cache_key(&spec, &ids)))
            })
            .await?
        };

        if let Some(key) = &key {
            let cached = self.services.cache.get(key).await.unwrap_or_else(|error| {
                tracing::warn!(%key, %error, "result cache lookup failed");
                None
            });
            if let Some(result) = cached {
                let mut record = JobRecord::new(
                    caller.principal,
                    spec,
                    Some(key.clone()),
                    revision_of,
                    Timestamp::now(),
                );
                let completed = Transition::Completed {
                    result,
                    cached: true,
                };
                record
                    .apply(completed, Timestamp::now(), self.max_attempts())
                    .map_err(status)?;
                let record = blocking(&self.services, move |s| {
                    s.store.insert(&record)?;
                    s.events.publish(record.clone());
                    Ok(record)
                })
                .await?;
                tracing::info!(job = %record.id, %kind, owner = %record.owner, "answered from the cache");
                return Ok(Response::new(record.view(true).into()));
            }
        }

        let owner = caller.principal;
        let record = blocking(&self.services, move |s| {
            create_job(s, owner, spec, key, revision_of)
        })
        .await?;
        Ok(Response::new(record.view(true).into()))
    }

    async fn get_job(
        &self,
        request: Request<pb::GetJobRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        let caller = self.caller(&request)?;
        let request = request.into_inner();
        let id = parse_job_id(&request.id)?;
        let wait = Duration::from_millis(request.wait_ms.into()).min(self.max_wait());

        // Subscribe before reading, so no change between the two is missed.
        let mut changes = self.services.events.subscribe();
        let mut record = self.accessible(&caller, id).await?;
        let deadline = Instant::now() + wait;
        while !settled(&record.state) && Instant::now() < deadline {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                _ = self.services.shutdown.cancelled() => break,
                change = next_change(&self.services, &mut changes, id) => match change? {
                    Some(changed) => record = changed,
                    None => break,
                },
            }
        }
        Ok(Response::new(record.view(true).into()))
    }

    async fn watch_job(
        &self,
        request: Request<pb::WatchJobRequest>,
    ) -> Result<Response<Self::WatchJobStream>, Status> {
        let caller = self.caller(&request)?;
        let id = parse_job_id(&request.into_inner().id)?;
        let mut changes = self.services.events.subscribe();
        let mut record = self.accessible(&caller, id).await?;

        let (sender, receiver) = mpsc::channel(STREAM_BUFFER);
        let services = self.services.clone();
        tokio::spawn(async move {
            loop {
                let finished = record.state.is_terminal();
                if sender.send(Ok(record.view(true).into())).await.is_err() || finished {
                    return;
                }
                tokio::select! {
                    _ = sender.closed() => return,
                    _ = services.shutdown.cancelled() => return,
                    change = next_change(&services, &mut changes, id) => match change {
                        Ok(Some(changed)) => record = changed,
                        Ok(None) => return,
                        Err(error) => {
                            let _ = sender.send(Err(error)).await;
                            return;
                        }
                    },
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(receiver).boxed()))
    }

    async fn cancel_job(
        &self,
        request: Request<pb::CancelJobRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        let caller = self.caller(&request)?;
        let id = parse_job_id(&request.into_inner().id)?;
        self.accessible(&caller, id).await?;
        let max_attempts = self.max_attempts();
        let by = caller.principal;
        let record = blocking(&self.services, move |s| {
            let mut cancelled = false;
            let record = s.store.update(id, &mut |record| {
                if record.state.is_terminal() {
                    return Ok(());
                }
                record.apply(Transition::Cancelled, Timestamp::now(), max_attempts)?;
                cancelled = true;
                Ok(())
            })?;
            if cancelled {
                tracing::info!(job = %id, %by, "cancelled");
                s.events.publish(record.clone());
                if let Err(error) = s.scheduler.cancel(id) {
                    tracing::warn!(job = %id, %error, "scheduler did not cancel the job");
                }
            }
            Ok(record)
        })
        .await?;
        Ok(Response::new(record.view(true).into()))
    }

    async fn list_jobs(
        &self,
        request: Request<pb::ListJobsRequest>,
    ) -> Result<Response<pb::ListJobsResponse>, Status> {
        let caller = self.caller(&request)?;
        let request = request.into_inner();
        let owner = if request.all_users {
            caller.require_admin("listing other users' jobs")?;
            None
        } else {
            Some(caller.principal)
        };
        let limit = match request.limit {
            0 => self.services.config.jobs.default_list_limit,
            limit => limit.min(MAX_LIST_LIMIT),
        };
        let filter = JobFilter {
            owner,
            active_only: request.active_only,
            limit: limit as usize,
        };
        let records = blocking(&self.services, move |s| s.store.list(&filter)).await?;
        let jobs = records.iter().map(|r| r.view(false).into()).collect();
        Ok(Response::new(pb::ListJobsResponse { jobs }))
    }

    async fn plan_review_context(
        &self,
        request: Request<pb::PlanReviewContextRequest>,
    ) -> Result<Response<pb::PlanReviewContextResponse>, Status> {
        self.caller(&request)?;
        let mut spec: ReviewSpec = payload(request.into_inner().spec, "spec")?;
        check_paper(&spec)?;
        spec.normalize();
        paper::prepare_review(&mut spec).await.map_err(status)?;
        let plan = self
            .services
            .scheduler
            .plan_context(&spec)
            .await
            .map_err(status)?;
        Ok(Response::new(pb::PlanReviewContextResponse {
            plan: Some(pb::JsonPayload::encode(&plan)),
        }))
    }

    async fn answer_questions(
        &self,
        request: Request<pb::AnswerQuestionsRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        let caller = self.caller(&request)?;
        let request = request.into_inner();
        let id = parse_job_id(&request.id)?;
        let answers: Vec<Answer> = request.answers.into_iter().map(Into::into).collect();
        let record = self.accessible(&caller, id).await?;
        let JobState::AwaitingInput { questions } = &record.state else {
            return Err(status(JobError::invalid_input(format!(
                "job {id} is {} and awaits no answers",
                record.state.name()
            ))));
        };
        check_answers(questions, &answers)?;

        let max_attempts = self.max_attempts();
        let record = blocking(&self.services, move |s| {
            let record = s.store.update(id, &mut |record| {
                let answers = Transition::Answered(answers.clone());
                record.apply(answers, Timestamp::now(), max_attempts)
            })?;
            tracing::info!(job = %id, "answers received");
            enqueue(s, record)
        })
        .await?;
        Ok(Response::new(record.view(true).into()))
    }

    async fn watch_cluster(
        &self,
        request: Request<pb::WatchClusterRequest>,
    ) -> Result<Response<Self::WatchClusterStream>, Status> {
        let caller = self.caller(&request)?;
        let (sender, receiver) = mpsc::channel(2);
        let services = self.services.clone();
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(SNAPSHOT_INTERVAL);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = ticks.tick() => {}
                    _ = sender.closed() => return,
                    _ = services.shutdown.cancelled() => return,
                }
                let snapshot = snapshot(&services, &caller).await.map(Into::into);
                let failed = snapshot.is_err();
                if sender.send(snapshot).await.is_err() || failed {
                    return;
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(receiver).boxed()))
    }

    async fn set_node_state(
        &self,
        request: Request<pb::SetNodeStateRequest>,
    ) -> Result<Response<pb::NodeStatus>, Status> {
        let caller = self.caller(&request)?;
        caller.require_admin("changing the state of a node")?;
        let request = request.into_inner();
        if request.node.is_empty() {
            return Err(status(JobError::invalid_input("the node name is empty")));
        }
        let role = convert::worker_role(request.role).map_err(invalid)?;
        let action = request
            .action
            .ok_or(ConvertError::Missing("action"))
            .and_then(TryInto::try_into)
            .map_err(invalid)?;
        let worker = WorkerId::new(request.node, role);
        tracing::info!(%worker, ?action, by = %caller.principal, "changing node state");
        let node = self
            .services
            .scheduler
            .set_node_state(&worker, action)
            .await
            .map_err(status)?;
        Ok(Response::new(node.into()))
    }
}

/// Runs `f` on a blocking thread, as the store may wait for the disk. `f`
/// runs to completion even when the request is dropped, so a sequence of
/// store and scheduler calls in it is never cut short.
async fn blocking<T, F>(services: &Arc<Services>, f: F) -> Result<T, Status>
where
    T: Send + 'static,
    F: FnOnce(&Services) -> crate::Result<T> + Send + 'static,
{
    let services = services.clone();
    tokio::task::spawn_blocking(move || f(&services))
        .await
        .map_err(|err| status(JobError::internal(format!("request task failed: {err}"))))?
        .map_err(status)
}

/// Stores and queues a new job, or returns the caller's active job with the
/// same cache key, which then serves both requests.
fn create_job(
    services: &Services,
    owner: Principal,
    spec: JobSpec,
    key: Option<awm_core::CacheKey>,
    revision_of: Option<JobId>,
) -> crate::Result<JobRecord> {
    // Two equal requests must not both miss the lookup and run twice.
    let _guard = services
        .submit_lock
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(key) = &key
        && let Some(active) = services.store.find_active(key)?
        && active.owner == owner
    {
        tracing::info!(job = %active.id, %owner, "joined an equal active job");
        return Ok(active);
    }
    let record = JobRecord::new(owner, spec, key, revision_of, Timestamp::now());
    services.store.insert(&record)?;
    tracing::info!(job = %record.id, kind = %record.kind(), owner = %record.owner, "submitted");
    enqueue(services, record)
}

/// Hands a job that the store holds as queued to the scheduler. A job the
/// scheduler refuses fails instead of staying queued forever.
fn enqueue(services: &Services, record: JobRecord) -> crate::Result<JobRecord> {
    // Publish first: the scheduler may start the job and publish that
    // before `enqueue` returns.
    services.events.publish(record.clone());
    match services.scheduler.enqueue(&record) {
        Ok(()) => Ok(record),
        Err(error) => {
            tracing::warn!(job = %record.id, %error, "scheduler refused the job");
            let max_attempts = services.config.jobs.max_attempts;
            let failed = services.store.update(record.id, &mut |record| {
                record.apply(
                    Transition::Failed(error.clone()),
                    Timestamp::now(),
                    max_attempts,
                )
            })?;
            services.events.publish(failed.clone());
            Ok(failed)
        }
    }
}

/// Waits for the next change of job `id`. After missing changes it rereads
/// the job. `None` means no more changes will be reported.
async fn next_change(
    services: &Arc<Services>,
    changes: &mut broadcast::Receiver<Arc<JobRecord>>,
    id: JobId,
) -> Result<Option<JobRecord>, Status> {
    loop {
        match changes.recv().await {
            Ok(changed) if changed.id == id => return Ok(Some(JobRecord::clone(&changed))),
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::debug!(job = %id, missed, "job watcher fell behind");
                let record = blocking(services, move |s| s.store.get(id)).await?;
                return record.map(Some).ok_or_else(|| status(not_found(id)));
            }
            Err(broadcast::error::RecvError::Closed) => return Ok(None),
        }
    }
}

async fn snapshot(services: &Arc<Services>, caller: &Caller) -> Result<ClusterSnapshot, Status> {
    let filter = JobFilter {
        owner: (!caller.admin).then(|| caller.principal.clone()),
        active_only: false,
        limit: services.config.jobs.default_list_limit as usize,
    };
    let records = blocking(services, move |s| s.store.list(&filter)).await?;
    Ok(ClusterSnapshot {
        at: Timestamp::now(),
        nodes: services.scheduler.nodes(),
        queues: services.scheduler.queues(),
        jobs: records.iter().map(|r| r.view(false)).collect(),
        cache: services.cache.stats(),
        events: services.scheduler.events(),
    })
}

/// Whether a long poll may return: the job finished or needs answers.
fn settled(state: &JobState) -> bool {
    state.is_terminal() || matches!(state, JobState::AwaitingInput { .. })
}

fn check_text(spec: &JobSpec) -> Result<(), Status> {
    let text = match spec {
        JobSpec::Ste(spec) => &spec.text,
        JobSpec::Slop(spec) => &spec.text,
        JobSpec::Review(spec) => &spec.paper,
    };
    if text.trim().is_empty() {
        Err(status(JobError::invalid_input("the text is empty")))
    } else {
        Ok(())
    }
}

fn check_paper(spec: &ReviewSpec) -> Result<(), Status> {
    if spec.paper.trim().is_empty() {
        Err(status(JobError::invalid_input("the paper is empty")))
    } else {
        Ok(())
    }
}

/// Answers must name distinct questions of the job; questions may be left
/// unanswered.
fn check_answers(questions: &[Question], answers: &[Answer]) -> Result<(), Status> {
    if answers.is_empty() {
        return Err(status(JobError::invalid_input("no answers given")));
    }
    let known: HashSet<&str> = questions.iter().map(|q| q.id.as_str()).collect();
    let mut seen = HashSet::new();
    for answer in answers {
        if !known.contains(answer.id.as_str()) {
            return Err(status(JobError::invalid_input(format!(
                "the job has no question {:?}",
                answer.id
            ))));
        }
        if !seen.insert(answer.id.as_str()) {
            return Err(status(JobError::invalid_input(format!(
                "question {:?} is answered twice",
                answer.id
            ))));
        }
    }
    Ok(())
}

fn payload<T: DeserializeOwned>(
    payload: Option<pb::JsonPayload>,
    field: &'static str,
) -> Result<T, Status> {
    payload
        .ok_or(ConvertError::Missing(field))
        .and_then(|payload| payload.decode())
        .map_err(invalid)
}

fn parse_job_id(id: &str) -> Result<JobId, Status> {
    convert::job_id(id).map_err(invalid)
}

fn invalid(error: ConvertError) -> Status {
    status(JobError::invalid_input(error.to_string()))
}

fn not_found(id: JobId) -> JobError {
    JobError::new(ErrorCode::NotFound, format!("no job {id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(id: &str) -> Question {
        Question {
            id: id.into(),
            text: "Why?".into(),
        }
    }

    fn answer(id: &str) -> Answer {
        Answer {
            id: id.into(),
            text: "Because.".into(),
        }
    }

    #[test]
    fn answers_must_match_questions() {
        let questions = [question("q1"), question("q2")];
        assert!(check_answers(&questions, &[answer("q2")]).is_ok());
        assert!(check_answers(&questions, &[]).is_err());
        assert!(check_answers(&questions, &[answer("q3")]).is_err());
        assert!(check_answers(&questions, &[answer("q1"), answer("q1")]).is_err());
    }
}
