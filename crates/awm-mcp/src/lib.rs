//! MCP server of agentic-writing-mcp for coding agents.
//!
//! `awm mcp` runs [`serve_stdio`]: an MCP server on standard input and output
//! that forwards tool calls to the local client socket. The reminders of
//! [`awm_core::REMINDERS`] are part of the server instructions and lead every
//! tool result.
//!
//! The tools that submit a check return a job id; `get_job` waits for the
//! result. Agents that support the MCP tasks extension get a task instead,
//! which ends with the job.

pub mod api;
pub mod install;
mod render;
pub mod server;
#[cfg(test)]
mod tests;
pub mod tools;
mod wait;

use std::path::Path;

use rmcp::ServiceExt;

pub use api::{JobApi, LocalApi};
pub use install::{Clients, InstallOptions, InstallReport, default_command, install};
pub use server::AwmMcp;

/// Name under which agents list this server.
pub const SERVER_NAME: &str = "agentic-writing";

/// Serves MCP on standard input and output until the client disconnects.
/// `socket` overrides the default client socket.
pub async fn serve_stdio(socket: Option<&Path>) -> anyhow::Result<()> {
    let running = AwmMcp::local(socket)
        .serve(rmcp::transport::stdio())
        .await?;
    running.waiting().await?;
    Ok(())
}
