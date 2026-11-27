//! Protocol of a worker's local control socket.
//!
//! The socket lets local tools pause, resume and inspect a worker even while
//! the server is unreachable. A client sends one [`ControlRequest`] as a line
//! of JSON; the worker answers with one [`ControlResponse`] line and closes the
//! connection.

use serde::{Deserialize, Serialize};

use crate::error::JobError;
use crate::job::JobId;
use crate::node::{NodeAction, NodeState, WorkerId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "snake_case")]
pub enum ControlRequest {
    /// Report the worker's status.
    Status,
    /// Change the worker's state, then report its status.
    Apply { action: NodeAction },
}

/// A worker's status as it sees itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalStatus {
    pub worker: WorkerId,
    pub backend: String,
    pub state: NodeState,
    /// Whether the session with the server is up.
    pub connected: bool,
    pub running_jobs: Vec<JobId>,
    pub loaded_models: Vec<String>,
    pub memory_used_bytes: u64,
    pub memory_budget_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlResponse {
    Status(LocalStatus),
    Error(JobError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_json() {
        let request = ControlRequest::Apply {
            action: NodeAction::Pause {
                until: None,
                now: true,
            },
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            json,
            r#"{"request":"apply","action":{"action":"pause","until":null,"now":true}}"#
        );
        assert_eq!(
            serde_json::from_str::<ControlRequest>(&json).unwrap(),
            request
        );
    }
}
