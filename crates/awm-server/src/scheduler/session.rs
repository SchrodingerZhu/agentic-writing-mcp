//! One worker session: registration, then worker messages in and server
//! messages out until either side goes away.

use std::sync::Arc;

use awm_core::{ErrorCode, JobError, JobId, JobResult, NodeState, WorkerId};
use awm_proto::convert::{self, ConvertError};
use awm_proto::pb;
use awm_proto::pb::worker_msg::Msg;
use futures::StreamExt;
use tokio::time::{Instant, sleep_until};
use tracing::Instrument;

use super::state::{Heartbeat, Registration};
use super::{Inbound, Outbound, Shared};
use crate::Result;

pub(super) async fn run(
    shared: Arc<Shared>,
    mut inbound: Inbound,
    outbound: Outbound,
) -> Result<()> {
    let lease = shared.env.timing.lease;
    let first = match tokio::time::timeout(lease, inbound.next()).await {
        Err(_) => {
            return Err(JobError::new(
                ErrorCode::Timeout,
                "the worker did not register in time",
            ));
        }
        Ok(None) => return Ok(()),
        Ok(Some(Err(status))) => {
            tracing::debug!(%status, "worker stream failed before registration");
            return Ok(());
        }
        Ok(Some(Ok(msg))) => msg,
    };
    let registration = match first.msg {
        Some(Msg::Register(register)) => {
            registration(register).map_err(|err| JobError::invalid_input(err.to_string()))?
        }
        _ => {
            return Err(JobError::invalid_input(
                "the first worker message must be a registration",
            ));
        }
    };
    let worker = registration.id.clone();
    let (session, mut messages) =
        shared.with_state(|state, env| state.register(env, registration, Instant::now()));
    let _guard = SessionGuard {
        shared: shared.clone(),
        worker: worker.clone(),
        session,
    };

    let span = tracing::info_span!("worker_session", %worker, session);
    async move {
        let mut idle_deadline = Instant::now() + lease;
        loop {
            tokio::select! {
                message = messages.recv() => match message {
                    Some(message) => {
                        if outbound.send(Ok(message)).await.is_err() {
                            return Ok(());
                        }
                    }
                    // A newer session of the same worker took over.
                    None => return Ok(()),
                },
                next = inbound.next() => match next {
                    Some(Ok(msg)) => {
                        idle_deadline = Instant::now() + lease;
                        handle(&shared, &worker, session, msg);
                    }
                    Some(Err(status)) => {
                        tracing::info!(%status, "worker stream failed");
                        return Ok(());
                    }
                    None => return Ok(()),
                },
                () = sleep_until(idle_deadline) => {
                    return Err(JobError::new(
                        ErrorCode::Timeout,
                        "the worker sent nothing within the lease time",
                    ));
                }
            }
        }
    }
    .instrument(span)
    .await
}

/// Marks the session closed however its future ends, including when it is
/// dropped.
struct SessionGuard {
    shared: Arc<Shared>,
    worker: WorkerId,
    session: u64,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.shared.with_state(|state, env| {
            state.session_closed(env, &self.worker, self.session, Instant::now())
        });
    }
}

fn handle(shared: &Shared, worker: &WorkerId, session: u64, msg: pb::WorkerMsg) {
    let Some(msg) = msg.msg else {
        tracing::warn!("empty worker message");
        return;
    };
    shared.with_state(|state, env| {
        if !state.is_current(worker, session) {
            return;
        }
        let now = Instant::now();
        match msg {
            Msg::Register(_) => tracing::warn!("ignoring a second registration"),
            Msg::Heartbeat(heartbeat) => match parse_heartbeat(heartbeat) {
                Ok(heartbeat) => state.heartbeat(env, worker, heartbeat, now),
                Err(err) => tracing::warn!(%err, "invalid heartbeat"),
            },
            Msg::Progress(progress) => {
                let Some(job) = parse_job_id(&progress.job_id) else {
                    return;
                };
                let report = progress.progress.unwrap_or_default().into();
                state.progress(env, worker, job, progress.attempt, report, now);
            }
            Msg::Result(result) => {
                let Some(job) = parse_job_id(&result.job_id) else {
                    return;
                };
                match decode_result(result.result) {
                    Ok(output) => state.finished(env, worker, job, result.attempt, output, now),
                    Err(error) => state.failed(env, worker, job, result.attempt, error, now),
                }
            }
            Msg::AwaitingInput(awaiting) => {
                let Some(job) = parse_job_id(&awaiting.job_id) else {
                    return;
                };
                match decode_result(awaiting.result) {
                    Ok(output) => state.finished(env, worker, job, awaiting.attempt, output, now),
                    Err(error) => state.failed(env, worker, job, awaiting.attempt, error, now),
                }
            }
            Msg::Failed(failed) => {
                let Some(job) = parse_job_id(&failed.job_id) else {
                    return;
                };
                let error = match failed.error.map(JobError::try_from) {
                    Some(Ok(error)) => error,
                    Some(Err(err)) => {
                        JobError::internal(format!("the worker sent an unreadable error: {err}"))
                    }
                    None => JobError::internal("the worker sent no error"),
                };
                state.failed(env, worker, job, failed.attempt, error, now);
            }
            Msg::StateChange(change) => match change.state.map(NodeState::try_from).transpose() {
                Ok(Some(new_state)) => state.state_changed(env, worker, new_state, now),
                Ok(None) => tracing::warn!("state change without a state"),
                Err(err) => tracing::warn!(%err, "invalid state change"),
            },
            Msg::ContextPlanned(planned) => {
                use pb::context_planned::Outcome;
                let outcome = match planned.outcome {
                    Some(Outcome::Plan(plan)) => plan.decode().map_err(|err| {
                        JobError::internal(format!("the worker sent an unreadable plan: {err}"))
                    }),
                    Some(Outcome::Error(error)) => {
                        Err(JobError::try_from(error).unwrap_or_else(|err| {
                            JobError::internal(format!(
                                "the worker sent an unreadable error: {err}"
                            ))
                        }))
                    }
                    None => Err(JobError::internal("the worker sent an empty context plan")),
                };
                state.context_planned(worker, &planned.request_id, outcome);
            }
        }
    });
}

fn registration(register: pb::Register) -> Result<Registration, ConvertError> {
    if register.node.is_empty() {
        return Err(ConvertError::Missing("node"));
    }
    let role = convert::worker_role(register.role)?;
    let capabilities = register
        .capabilities
        .into_iter()
        .map(TryInto::try_into)
        .collect::<Result<_, _>>()?;
    let state = match register.state {
        Some(state) => state.try_into()?,
        None => NodeState::Online,
    };
    Ok(Registration {
        id: WorkerId::new(register.node, role),
        backend: register.backend,
        version: register.version,
        capabilities,
        in_flight: in_flight(register.in_flight)?,
        state,
    })
}

fn parse_heartbeat(heartbeat: pb::Heartbeat) -> Result<Heartbeat, ConvertError> {
    Ok(Heartbeat {
        load: heartbeat.load,
        memory_used_bytes: heartbeat.memory_used_bytes,
        memory_budget_bytes: heartbeat.memory_budget_bytes,
        loaded_models: heartbeat.loaded_models,
        running: in_flight(heartbeat.running)?,
    })
}

fn in_flight(jobs: Vec<pb::InFlight>) -> Result<Vec<(JobId, u32)>, ConvertError> {
    jobs.into_iter()
        .map(|job| Ok((convert::job_id(&job.job_id)?, job.attempt)))
        .collect()
}

fn parse_job_id(id: &str) -> Option<JobId> {
    convert::job_id(id)
        .inspect_err(|err| tracing::warn!(%err, "invalid job id from the worker"))
        .ok()
}

/// A result the worker sent; one that cannot be read fails the job, since
/// running it again on the same worker build would not help.
fn decode_result(payload: Option<pb::JsonPayload>) -> Result<JobResult> {
    payload
        .ok_or(ConvertError::Missing("result"))
        .and_then(|payload| payload.decode())
        .map_err(|err| JobError::internal(format!("the worker sent an unreadable result: {err}")))
}
