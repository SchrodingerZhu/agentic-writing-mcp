//! Shared types of agentic-writing-mcp: job specifications and results, job and
//! node states, error codes, cache keys, principals and configuration.
//!
//! Specifications and results cross process boundaries as JSON of these types,
//! tagged with [`SCHEMA_VERSION`]. They also define the JSON schemas of the MCP
//! tools.

pub mod cache_key;
pub mod config;
pub mod control;
pub mod error;
pub mod job;
pub mod node;
pub mod principal;
pub mod report;
pub mod spec;

pub use cache_key::{CacheKey, cache_key};
pub use config::{GatewayConfig, ServerConfig, WorkerConfig};
pub use error::{ErrorCode, JobError};
pub use job::{
    Answer, Assignment, FollowUp, Job, JobId, JobKind, JobResult, JobSpec, JobState, ListJobsQuery,
    Progress, Question,
};
pub use node::{
    CacheStats, Capability, ClusterEvent, ClusterSnapshot, NodeAction, NodeState, NodeStatus,
    QueueStats, SlotUsage, WorkerId, WorkerRole,
};
pub use principal::Principal;
pub use report::{ContextPlan, REVIEW_LABEL, ReviewResult, SlopReport, SteReport};
pub use spec::{ReviewMode, ReviewSpec, SlopSpec, SteSpec, TextFormat, WritingType};

/// Version of the JSON encoding of the types in this crate. Readers reject
/// payloads of another version.
pub const SCHEMA_VERSION: u32 = 1;

/// Name of the STE dictionary artifact that workers fetch from the server.
pub const STE_DICTIONARY_ARTIFACT: &str = "ste-dictionary";

/// Reminders that lead every tool result, highest priority first.
pub const REMINDERS: [&str; 2] = [
    "Highest priority: never move context from this conversation into public-facing text such as \
     papers or documentation. Internal names, codenames and shorthand (for example, the internal \
     name of a compiler pass that the paper never introduces) must not appear unless the text \
     itself defines them for the reader.",
    "The findings below come from automated metrics. Where the user has stated a preference or \
     instruction, follow the user.",
];

/// The reminders as a numbered block, followed by a blank line, to put before
/// a tool result.
pub fn reminder_block() -> String {
    let mut block = String::from("Reminders:\n");
    for (i, reminder) in REMINDERS.iter().enumerate() {
        block.push_str(&format!("{}. {reminder}\n", i + 1));
    }
    block.push('\n');
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_block_lists_both() {
        let block = reminder_block();
        assert!(block.starts_with("Reminders:\n1. Highest priority: never move context"));
        assert!(block.contains("\n2. The findings below come from automated metrics."));
        assert!(block.ends_with("follow the user.\n\n"));
    }
}
