//! Conversions between protobuf messages and `awm-core` types.
//!
//! Conversions to protobuf cannot fail. Conversions from protobuf check
//! required fields, enum values, ids and JSON payloads.

use awm_core as core;
use jiff::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::pb;

#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    #[error("missing field {0}")]
    Missing(&'static str),
    #[error("invalid value {value} for {field}")]
    InvalidEnum { field: &'static str, value: i32 },
    #[error("invalid {field}: {message}")]
    Invalid {
        field: &'static str,
        message: String,
    },
    #[error("payload has schema version {found}, expected {expected}")]
    SchemaVersion { found: u32, expected: u32 },
    #[error("invalid JSON payload: {0}")]
    Json(#[from] serde_json::Error),
}

fn invalid(field: &'static str, err: impl std::fmt::Display) -> ConvertError {
    ConvertError::Invalid {
        field,
        message: err.to_string(),
    }
}

pub fn to_unix_ms(t: Timestamp) -> i64 {
    t.as_millisecond()
}

pub fn from_unix_ms(ms: i64) -> Result<Timestamp, ConvertError> {
    Timestamp::from_millisecond(ms).map_err(|err| invalid("timestamp", err))
}

fn required<T>(value: Option<T>, field: &'static str) -> Result<T, ConvertError> {
    value.ok_or(ConvertError::Missing(field))
}

// ---------------------------------------------------------------------------
// JSON payloads

impl pb::JsonPayload {
    /// Encodes `value` as JSON tagged with [`core::SCHEMA_VERSION`].
    pub fn encode<T: Serialize + ?Sized>(value: &T) -> Self {
        Self {
            schema_version: core::SCHEMA_VERSION,
            json: serde_json::to_vec(value).expect("awm-core types serialize to JSON"),
        }
    }

    /// Decodes the JSON, rejecting other schema versions.
    pub fn decode<T: DeserializeOwned>(&self) -> Result<T, ConvertError> {
        if self.schema_version != core::SCHEMA_VERSION {
            return Err(ConvertError::SchemaVersion {
                found: self.schema_version,
                expected: core::SCHEMA_VERSION,
            });
        }
        Ok(serde_json::from_slice(&self.json)?)
    }
}

fn decode_required<T: DeserializeOwned>(
    payload: Option<pb::JsonPayload>,
    field: &'static str,
) -> Result<T, ConvertError> {
    required(payload, field)?.decode()
}

// ---------------------------------------------------------------------------
// Enums

impl From<core::JobKind> for pb::JobKind {
    fn from(kind: core::JobKind) -> Self {
        match kind {
            core::JobKind::Ste => Self::Ste,
            core::JobKind::Slop => Self::Slop,
            core::JobKind::Review => Self::Review,
        }
    }
}

/// Converts the `i32` of a `JobKind` field.
pub fn job_kind(value: i32) -> Result<core::JobKind, ConvertError> {
    match pb::JobKind::try_from(value) {
        Ok(pb::JobKind::Ste) => Ok(core::JobKind::Ste),
        Ok(pb::JobKind::Slop) => Ok(core::JobKind::Slop),
        Ok(pb::JobKind::Review) => Ok(core::JobKind::Review),
        Ok(pb::JobKind::Unspecified) | Err(_) => Err(ConvertError::InvalidEnum {
            field: "job kind",
            value,
        }),
    }
}

impl From<core::WorkerRole> for pb::WorkerRole {
    fn from(role: core::WorkerRole) -> Self {
        match role {
            core::WorkerRole::Cpu => Self::Cpu,
            core::WorkerRole::Gpu => Self::Gpu,
        }
    }
}

/// Converts the `i32` of a `WorkerRole` field.
pub fn worker_role(value: i32) -> Result<core::WorkerRole, ConvertError> {
    match pb::WorkerRole::try_from(value) {
        Ok(pb::WorkerRole::Cpu) => Ok(core::WorkerRole::Cpu),
        Ok(pb::WorkerRole::Gpu) => Ok(core::WorkerRole::Gpu),
        Ok(pb::WorkerRole::Unspecified) | Err(_) => Err(ConvertError::InvalidEnum {
            field: "worker role",
            value,
        }),
    }
}

impl From<core::ErrorCode> for pb::ErrorCode {
    fn from(code: core::ErrorCode) -> Self {
        use core::ErrorCode as C;
        match code {
            C::InvalidInput => Self::InvalidInput,
            C::ContextTooLong => Self::ContextTooLong,
            C::Unsupported => Self::Unsupported,
            C::NotFound => Self::NotFound,
            C::PermissionDenied => Self::PermissionDenied,
            C::Unimplemented => Self::Unimplemented,
            C::Internal => Self::Internal,
            C::WorkerLost => Self::WorkerLost,
            C::Timeout => Self::Timeout,
            C::Unavailable => Self::Unavailable,
            C::ResourceExhausted => Self::ResourceExhausted,
        }
    }
}

/// Converts the `i32` of an `ErrorCode` field.
pub fn error_code(value: i32) -> Result<core::ErrorCode, ConvertError> {
    use core::ErrorCode as C;
    Ok(match pb::ErrorCode::try_from(value) {
        Ok(pb::ErrorCode::InvalidInput) => C::InvalidInput,
        Ok(pb::ErrorCode::ContextTooLong) => C::ContextTooLong,
        Ok(pb::ErrorCode::Unsupported) => C::Unsupported,
        Ok(pb::ErrorCode::NotFound) => C::NotFound,
        Ok(pb::ErrorCode::PermissionDenied) => C::PermissionDenied,
        Ok(pb::ErrorCode::Unimplemented) => C::Unimplemented,
        Ok(pb::ErrorCode::Internal) => C::Internal,
        Ok(pb::ErrorCode::WorkerLost) => C::WorkerLost,
        Ok(pb::ErrorCode::Timeout) => C::Timeout,
        Ok(pb::ErrorCode::Unavailable) => C::Unavailable,
        Ok(pb::ErrorCode::ResourceExhausted) => C::ResourceExhausted,
        Ok(pb::ErrorCode::Unspecified) | Err(_) => {
            return Err(ConvertError::InvalidEnum {
                field: "error code",
                value,
            });
        }
    })
}

/// Parses a job id field.
pub fn job_id(value: &str) -> Result<core::JobId, ConvertError> {
    value.parse().map_err(|err| invalid("job id", err))
}

/// gRPC metadata entry that carries the exact [`core::ErrorCode`] of a failed call.
pub const ERROR_CODE_METADATA: &str = "x-awm-error-code";

/// Converts a job error into a gRPC status that [`status_to_job_error`] reverses.
pub fn job_error_to_status(error: &core::JobError) -> tonic::Status {
    use core::ErrorCode as C;
    use tonic::Code;
    let code = match error.code {
        C::InvalidInput | C::ContextTooLong => Code::InvalidArgument,
        C::Unsupported | C::Unimplemented => Code::Unimplemented,
        C::NotFound => Code::NotFound,
        C::PermissionDenied => Code::PermissionDenied,
        C::Internal => Code::Internal,
        C::WorkerLost | C::Unavailable => Code::Unavailable,
        C::Timeout => Code::DeadlineExceeded,
        C::ResourceExhausted => Code::ResourceExhausted,
    };
    let mut status = tonic::Status::new(code, error.message.clone());
    status.metadata_mut().insert(
        ERROR_CODE_METADATA,
        tonic::metadata::MetadataValue::from_static(error.code.as_str()),
    );
    status
}

/// Recovers the job error of a failed call, guessing the code from the gRPC
/// status code when the server did not send [`ERROR_CODE_METADATA`].
pub fn status_to_job_error(status: &tonic::Status) -> core::JobError {
    use core::ErrorCode as C;
    use tonic::Code;
    let exact = status
        .metadata()
        .get(ERROR_CODE_METADATA)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| serde_json::from_value(serde_json::Value::from(value)).ok());
    let code = exact.unwrap_or(match status.code() {
        Code::InvalidArgument | Code::OutOfRange => C::InvalidInput,
        Code::NotFound => C::NotFound,
        Code::PermissionDenied | Code::Unauthenticated => C::PermissionDenied,
        Code::Unimplemented => C::Unimplemented,
        Code::Unavailable => C::Unavailable,
        Code::DeadlineExceeded => C::Timeout,
        Code::ResourceExhausted => C::ResourceExhausted,
        _ => C::Internal,
    });
    core::JobError::new(code, status.message())
}

// ---------------------------------------------------------------------------
// Small messages

impl From<core::Progress> for pb::Progress {
    fn from(p: core::Progress) -> Self {
        Self {
            stage: p.stage,
            done: p.done,
            total: p.total,
        }
    }
}

impl From<pb::Progress> for core::Progress {
    fn from(p: pb::Progress) -> Self {
        Self {
            stage: p.stage,
            done: p.done,
            total: p.total,
        }
    }
}

impl From<core::Question> for pb::Question {
    fn from(q: core::Question) -> Self {
        Self {
            id: q.id,
            text: q.text,
        }
    }
}

impl From<pb::Question> for core::Question {
    fn from(q: pb::Question) -> Self {
        Self {
            id: q.id,
            text: q.text,
        }
    }
}

impl From<core::Answer> for pb::Answer {
    fn from(a: core::Answer) -> Self {
        Self {
            id: a.id,
            text: a.text,
        }
    }
}

impl From<pb::Answer> for core::Answer {
    fn from(a: pb::Answer) -> Self {
        Self {
            id: a.id,
            text: a.text,
        }
    }
}

impl From<core::JobError> for pb::JobError {
    fn from(e: core::JobError) -> Self {
        Self {
            code: pb::ErrorCode::from(e.code).into(),
            message: e.message,
            context_plan: e.context_plan.as_ref().map(pb::JsonPayload::encode),
        }
    }
}

impl TryFrom<pb::JobError> for core::JobError {
    type Error = ConvertError;

    fn try_from(e: pb::JobError) -> Result<Self, ConvertError> {
        Ok(Self {
            code: error_code(e.code)?,
            message: e.message,
            context_plan: e.context_plan.map(|p| p.decode()).transpose()?,
        })
    }
}

impl From<core::Capability> for pb::Capability {
    fn from(c: core::Capability) -> Self {
        Self {
            kind: pb::JobKind::from(c.kind).into(),
            slots: c.slots,
            model_ids: c.model_ids,
        }
    }
}

impl TryFrom<pb::Capability> for core::Capability {
    type Error = ConvertError;

    fn try_from(c: pb::Capability) -> Result<Self, ConvertError> {
        Ok(Self {
            kind: job_kind(c.kind)?,
            slots: c.slots,
            model_ids: c.model_ids,
        })
    }
}

// ---------------------------------------------------------------------------
// States and actions

impl From<core::JobState> for pb::JobState {
    fn from(state: core::JobState) -> Self {
        use pb::job_state as s;
        let state = match state {
            core::JobState::Queued => s::State::Queued(s::Queued {}),
            core::JobState::Running { node, progress } => s::State::Running(s::Running {
                node,
                progress: Some(progress.into()),
            }),
            core::JobState::AwaitingInput { questions } => {
                s::State::AwaitingInput(s::AwaitingInput {
                    questions: questions.into_iter().map(Into::into).collect(),
                })
            }
            core::JobState::Completed { cached } => s::State::Completed(s::Completed { cached }),
            core::JobState::Failed(error) => s::State::Failed(error.into()),
            core::JobState::Cancelled => s::State::Cancelled(s::Cancelled {}),
        };
        Self { state: Some(state) }
    }
}

impl TryFrom<pb::JobState> for core::JobState {
    type Error = ConvertError;

    fn try_from(state: pb::JobState) -> Result<Self, ConvertError> {
        use pb::job_state::State;
        Ok(match required(state.state, "job state")? {
            State::Queued(_) => Self::Queued,
            State::Running(r) => Self::Running {
                node: r.node,
                progress: r.progress.map(Into::into).unwrap_or_default(),
            },
            State::AwaitingInput(a) => Self::AwaitingInput {
                questions: a.questions.into_iter().map(Into::into).collect(),
            },
            State::Completed(c) => Self::Completed { cached: c.cached },
            State::Failed(e) => Self::Failed(e.try_into()?),
            State::Cancelled(_) => Self::Cancelled,
        })
    }
}

impl From<core::NodeState> for pb::NodeState {
    fn from(state: core::NodeState) -> Self {
        let (kind, until) = match state {
            core::NodeState::Online => (pb::NodeStateKind::Online, None),
            core::NodeState::Paused { until } => (pb::NodeStateKind::Paused, until),
            core::NodeState::Draining => (pb::NodeStateKind::Draining, None),
            core::NodeState::Offline => (pb::NodeStateKind::Offline, None),
        };
        Self {
            kind: kind.into(),
            paused_until_unix_ms: until.map(to_unix_ms),
        }
    }
}

impl TryFrom<pb::NodeState> for core::NodeState {
    type Error = ConvertError;

    fn try_from(state: pb::NodeState) -> Result<Self, ConvertError> {
        Ok(match pb::NodeStateKind::try_from(state.kind) {
            Ok(pb::NodeStateKind::Online) => Self::Online,
            Ok(pb::NodeStateKind::Paused) => Self::Paused {
                until: state.paused_until_unix_ms.map(from_unix_ms).transpose()?,
            },
            Ok(pb::NodeStateKind::Draining) => Self::Draining,
            Ok(pb::NodeStateKind::Offline) => Self::Offline,
            Ok(pb::NodeStateKind::Unspecified) | Err(_) => {
                return Err(ConvertError::InvalidEnum {
                    field: "node state",
                    value: state.kind,
                });
            }
        })
    }
}

impl From<core::NodeAction> for pb::NodeAction {
    fn from(action: core::NodeAction) -> Self {
        use pb::node_action as a;
        let action = match action {
            core::NodeAction::Pause { until, now } => a::Action::Pause(a::Pause {
                until_unix_ms: until.map(to_unix_ms),
                now,
            }),
            core::NodeAction::Resume => a::Action::Resume(a::Resume {}),
            core::NodeAction::Drain => a::Action::Drain(a::Drain {}),
        };
        Self {
            action: Some(action),
        }
    }
}

impl TryFrom<pb::NodeAction> for core::NodeAction {
    type Error = ConvertError;

    fn try_from(action: pb::NodeAction) -> Result<Self, ConvertError> {
        use pb::node_action::Action;
        Ok(match required(action.action, "node action")? {
            Action::Pause(p) => p.try_into()?,
            Action::Resume(_) => Self::Resume,
            Action::Drain(_) => Self::Drain,
        })
    }
}

impl TryFrom<pb::node_action::Pause> for core::NodeAction {
    type Error = ConvertError;

    fn try_from(p: pb::node_action::Pause) -> Result<Self, ConvertError> {
        Ok(Self::Pause {
            until: p.until_unix_ms.map(from_unix_ms).transpose()?,
            now: p.now,
        })
    }
}

// ---------------------------------------------------------------------------
// Jobs

impl From<core::Job> for pb::Job {
    fn from(job: core::Job) -> Self {
        Self {
            id: job.id.to_string(),
            kind: pb::JobKind::from(job.kind).into(),
            owner: job.owner.to_string(),
            created_unix_ms: to_unix_ms(job.created_at),
            updated_unix_ms: to_unix_ms(job.updated_at),
            state: Some(job.state.into()),
            result: job.result.as_ref().map(pb::JsonPayload::encode),
        }
    }
}

impl TryFrom<pb::Job> for core::Job {
    type Error = ConvertError;

    fn try_from(job: pb::Job) -> Result<Self, ConvertError> {
        Ok(Self {
            id: job_id(&job.id)?,
            kind: job_kind(job.kind)?,
            owner: job.owner.parse().map_err(|err| invalid("owner", err))?,
            created_at: from_unix_ms(job.created_unix_ms)?,
            updated_at: from_unix_ms(job.updated_unix_ms)?,
            state: required(job.state, "state")?.try_into()?,
            result: job.result.map(|p| p.decode()).transpose()?,
        })
    }
}

impl From<core::Assignment> for pb::Assign {
    fn from(a: core::Assignment) -> Self {
        Self {
            job_id: a.job_id.to_string(),
            attempt: a.attempt,
            spec: Some(pb::JsonPayload::encode(&a.spec)),
            follow_up: a.follow_up.as_ref().map(pb::JsonPayload::encode),
        }
    }
}

impl TryFrom<pb::Assign> for core::Assignment {
    type Error = ConvertError;

    fn try_from(a: pb::Assign) -> Result<Self, ConvertError> {
        Ok(Self {
            job_id: job_id(&a.job_id)?,
            attempt: a.attempt,
            spec: decode_required(a.spec, "spec")?,
            follow_up: a.follow_up.map(|p| p.decode()).transpose()?,
        })
    }
}

// ---------------------------------------------------------------------------
// Cluster view

impl From<core::SlotUsage> for pb::SlotUsage {
    fn from(s: core::SlotUsage) -> Self {
        Self {
            kind: pb::JobKind::from(s.kind).into(),
            total: s.total,
            busy: s.busy,
        }
    }
}

impl TryFrom<pb::SlotUsage> for core::SlotUsage {
    type Error = ConvertError;

    fn try_from(s: pb::SlotUsage) -> Result<Self, ConvertError> {
        Ok(Self {
            kind: job_kind(s.kind)?,
            total: s.total,
            busy: s.busy,
        })
    }
}

impl From<core::NodeStatus> for pb::NodeStatus {
    fn from(n: core::NodeStatus) -> Self {
        Self {
            node: n.node,
            role: pb::WorkerRole::from(n.role).into(),
            backend: n.backend,
            state: Some(n.state.into()),
            capabilities: n.capabilities.into_iter().map(Into::into).collect(),
            slots: n.slots.into_iter().map(Into::into).collect(),
            load: n.load,
            memory_used_bytes: n.memory_used_bytes,
            memory_budget_bytes: n.memory_budget_bytes,
            loaded_models: n.loaded_models,
            running_job_ids: n.running_jobs.iter().map(ToString::to_string).collect(),
            last_heartbeat_unix_ms: n.last_heartbeat.map(to_unix_ms),
            version: n.version,
        }
    }
}

impl TryFrom<pb::NodeStatus> for core::NodeStatus {
    type Error = ConvertError;

    fn try_from(n: pb::NodeStatus) -> Result<Self, ConvertError> {
        Ok(Self {
            node: n.node,
            role: worker_role(n.role)?,
            backend: n.backend,
            state: required(n.state, "node state")?.try_into()?,
            capabilities: n
                .capabilities
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_, _>>()?,
            slots: n
                .slots
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_, _>>()?,
            load: n.load,
            memory_used_bytes: n.memory_used_bytes,
            memory_budget_bytes: n.memory_budget_bytes,
            loaded_models: n.loaded_models,
            running_jobs: n
                .running_job_ids
                .iter()
                .map(|id| job_id(id))
                .collect::<Result<_, _>>()?,
            last_heartbeat: n.last_heartbeat_unix_ms.map(from_unix_ms).transpose()?,
            version: n.version,
        })
    }
}

impl From<core::QueueStats> for pb::QueueStats {
    fn from(q: core::QueueStats) -> Self {
        Self {
            kind: pb::JobKind::from(q.kind).into(),
            queued: q.queued,
            running: q.running,
            awaiting_input: q.awaiting_input,
        }
    }
}

impl TryFrom<pb::QueueStats> for core::QueueStats {
    type Error = ConvertError;

    fn try_from(q: pb::QueueStats) -> Result<Self, ConvertError> {
        Ok(Self {
            kind: job_kind(q.kind)?,
            queued: q.queued,
            running: q.running,
            awaiting_input: q.awaiting_input,
        })
    }
}

impl From<core::CacheStats> for pb::CacheStats {
    fn from(c: core::CacheStats) -> Self {
        Self {
            hits: c.hits,
            misses: c.misses,
        }
    }
}

impl From<pb::CacheStats> for core::CacheStats {
    fn from(c: pb::CacheStats) -> Self {
        Self {
            hits: c.hits,
            misses: c.misses,
        }
    }
}

impl From<core::ClusterEvent> for pb::ClusterEvent {
    fn from(e: core::ClusterEvent) -> Self {
        Self {
            at_unix_ms: to_unix_ms(e.at),
            message: e.message,
        }
    }
}

impl TryFrom<pb::ClusterEvent> for core::ClusterEvent {
    type Error = ConvertError;

    fn try_from(e: pb::ClusterEvent) -> Result<Self, ConvertError> {
        Ok(Self {
            at: from_unix_ms(e.at_unix_ms)?,
            message: e.message,
        })
    }
}

impl From<core::ClusterSnapshot> for pb::ClusterSnapshot {
    fn from(s: core::ClusterSnapshot) -> Self {
        Self {
            at_unix_ms: to_unix_ms(s.at),
            nodes: s.nodes.into_iter().map(Into::into).collect(),
            queues: s.queues.into_iter().map(Into::into).collect(),
            jobs: s.jobs.into_iter().map(Into::into).collect(),
            cache: Some(s.cache.into()),
            events: s.events.into_iter().map(Into::into).collect(),
        }
    }
}

impl TryFrom<pb::ClusterSnapshot> for core::ClusterSnapshot {
    type Error = ConvertError;

    fn try_from(s: pb::ClusterSnapshot) -> Result<Self, ConvertError> {
        fn all<T, U: TryFrom<T, Error = ConvertError>>(
            items: Vec<T>,
        ) -> Result<Vec<U>, ConvertError> {
            items.into_iter().map(U::try_from).collect()
        }
        Ok(Self {
            at: from_unix_ms(s.at_unix_ms)?,
            nodes: all(s.nodes)?,
            queues: all(s.queues)?,
            jobs: all(s.jobs)?,
            cache: s.cache.map(Into::into).unwrap_or_default(),
            events: all(s.events)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<C, P>(value: C)
    where
        C: Clone + PartialEq + std::fmt::Debug + Into<P>,
        P: TryInto<C>,
        <P as TryInto<C>>::Error: std::fmt::Debug,
    {
        let back: C = value.clone().into().try_into().unwrap();
        assert_eq!(back, value);
    }

    fn at(ms: i64) -> Timestamp {
        Timestamp::from_millisecond(ms).unwrap()
    }

    #[test]
    fn job_states() {
        let plan = core::ContextPlan {
            sections: vec![],
            budget: 10,
            total: 20,
            overflow: 10,
            suggested_cuts: vec!["s1".into()],
        };
        let states = [
            core::JobState::Queued,
            core::JobState::Running {
                node: "n1".into(),
                progress: core::Progress::new("scoring", 3, 7),
            },
            core::JobState::AwaitingInput {
                questions: vec![core::Question {
                    id: "q1".into(),
                    text: "Why?".into(),
                }],
            },
            core::JobState::Completed { cached: true },
            core::JobState::Failed(core::JobError::context_too_long(plan)),
            core::JobState::Cancelled,
        ];
        for state in states {
            round_trip::<_, pb::JobState>(state);
        }
    }

    #[test]
    fn job() {
        round_trip::<_, pb::Job>(core::Job {
            id: core::JobId::new(),
            kind: core::JobKind::Slop,
            owner: core::Principal::new("alice", "h1"),
            created_at: at(1_700_000_000_000),
            updated_at: at(1_700_000_001_000),
            state: core::JobState::Queued,
            result: None,
        });
    }

    #[test]
    fn node_states_and_actions() {
        for state in [
            core::NodeState::Online,
            core::NodeState::Paused { until: None },
            core::NodeState::Paused {
                until: Some(at(5_000)),
            },
            core::NodeState::Draining,
            core::NodeState::Offline,
        ] {
            round_trip::<_, pb::NodeState>(state);
        }
        for action in [
            core::NodeAction::Pause {
                until: Some(at(5_000)),
                now: true,
            },
            core::NodeAction::Resume,
            core::NodeAction::Drain,
        ] {
            round_trip::<_, pb::NodeAction>(action);
        }
    }

    #[test]
    fn assignment() {
        round_trip::<_, pb::Assign>(core::Assignment {
            job_id: core::JobId::new(),
            attempt: 2,
            spec: core::JobSpec::Slop(core::SlopSpec {
                text: "text".into(),
                format: core::TextFormat::Plain,
                token_level: true,
            }),
            follow_up: None,
        });
    }

    #[test]
    fn rejects_other_schema_versions() {
        let mut payload = pb::JsonPayload::encode(&core::Progress::default());
        payload.schema_version += 1;
        assert!(matches!(
            payload.decode::<core::Progress>(),
            Err(ConvertError::SchemaVersion { .. })
        ));
    }

    #[test]
    fn status_round_trip() {
        let error = core::JobError::new(core::ErrorCode::WorkerLost, "gone");
        let status = job_error_to_status(&error);
        assert_eq!(status.code(), tonic::Code::Unavailable);
        assert_eq!(status_to_job_error(&status), error);
        let plain = tonic::Status::not_found("no such job");
        assert_eq!(status_to_job_error(&plain).code, core::ErrorCode::NotFound);
    }

    #[test]
    fn rejects_unspecified_enums() {
        assert!(job_kind(0).is_err());
        assert!(worker_role(42).is_err());
    }
}
