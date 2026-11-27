//! Workers and the cluster view.

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::job::{Job, JobId, JobKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerRole {
    Cpu,
    Gpu,
}

impl WorkerRole {
    /// Job kinds that workers of this role run.
    pub fn kinds(self) -> &'static [JobKind] {
        match self {
            Self::Cpu => &[JobKind::Ste, JobKind::Slop],
            Self::Gpu => &[JobKind::Review],
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
        }
    }
}

impl fmt::Display for WorkerRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown worker role {0:?}: expected cpu or gpu")]
pub struct ParseWorkerRoleError(String);

impl FromStr for WorkerRole {
    type Err = ParseWorkerRoleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "cpu" => Ok(Self::Cpu),
            "gpu" => Ok(Self::Gpu),
            _ => Err(ParseWorkerRoleError(s.to_owned())),
        }
    }
}

/// A worker process. A node runs at most one worker per role.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WorkerId {
    pub node: String,
    pub role: WorkerRole,
}

impl WorkerId {
    pub fn new(node: impl Into<String>, role: WorkerRole) -> Self {
        Self {
            node: node.into(),
            role,
        }
    }
}

impl fmt::Display for WorkerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.node, self.role)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum NodeState {
    /// Accepts jobs.
    #[default]
    Online,
    /// Accepts no jobs and holds no models in memory.
    Paused {
        /// When the pause ends; `None` means until resumed.
        until: Option<Timestamp>,
    },
    /// Finishes its running jobs but accepts no new ones.
    Draining,
    /// Not connected.
    Offline,
}

impl NodeState {
    /// Whether the scheduler may assign new jobs.
    pub fn accepts_jobs(&self) -> bool {
        matches!(self, Self::Online)
    }

    /// The state after `now`: an expired pause becomes [`NodeState::Online`].
    pub fn at(self, now: Timestamp) -> Self {
        match self {
            Self::Paused { until: Some(until) } if until <= now => Self::Online,
            state => state,
        }
    }
}

/// A state change requested for a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum NodeAction {
    Pause {
        /// When the pause ends; `None` means until resumed.
        until: Option<Timestamp>,
        /// Requeue running jobs instead of letting them finish.
        now: bool,
    },
    Resume,
    Drain,
}

/// What a worker can run for one job kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capability {
    pub kind: JobKind,
    pub slots: u32,
    /// Models and data files that results of this kind depend on.
    pub model_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotUsage {
    pub kind: JobKind,
    pub total: u32,
    pub busy: u32,
}

/// A worker as the server sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeStatus {
    pub node: String,
    pub role: WorkerRole,
    pub backend: String,
    pub state: NodeState,
    pub capabilities: Vec<Capability>,
    pub slots: Vec<SlotUsage>,
    pub load: f64,
    pub memory_used_bytes: u64,
    pub memory_budget_bytes: u64,
    pub loaded_models: Vec<String>,
    pub running_jobs: Vec<JobId>,
    pub last_heartbeat: Option<Timestamp>,
    pub version: String,
}

impl NodeStatus {
    pub fn id(&self) -> WorkerId {
        WorkerId::new(self.node.clone(), self.role)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueStats {
    pub kind: JobKind,
    pub queued: u32,
    pub running: u32,
    pub awaiting_input: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
}

impl CacheStats {
    /// Share of lookups that hit, if there were any.
    pub fn hit_rate(&self) -> Option<f64> {
        let total = self.hits + self.misses;
        (total > 0).then(|| self.hits as f64 / total as f64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterEvent {
    pub at: Timestamp,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterSnapshot {
    pub at: Timestamp,
    pub nodes: Vec<NodeStatus>,
    pub queues: Vec<QueueStats>,
    /// Active and recently finished jobs the caller may see; without results.
    pub jobs: Vec<Job>,
    pub cache: CacheStats,
    /// Recent events, oldest first.
    pub events: Vec<ClusterEvent>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_pause_is_online() {
        let now = Timestamp::from_second(1_000).unwrap();
        let earlier = Timestamp::from_second(999).unwrap();
        let later = Timestamp::from_second(1_001).unwrap();
        let paused = |until| NodeState::Paused { until };
        assert_eq!(paused(Some(earlier)).at(now), NodeState::Online);
        assert_eq!(paused(Some(later)).at(now), paused(Some(later)));
        assert_eq!(paused(None).at(now), paused(None));
    }
}
