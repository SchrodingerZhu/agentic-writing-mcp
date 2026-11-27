//! MCP server of agentic-writing-mcp for coding agents.
//!
//! `awm mcp` runs [`serve_stdio`]: an MCP server on standard input and output
//! that forwards tool calls to the local client socket. The reminders of
//! [`awm_core::REMINDERS`] are part of the server instructions and lead every
//! tool result.

pub mod install;
pub mod server;
pub mod tools;

use std::path::Path;

use awm_client::Client;
use rmcp::ServiceExt;

pub use install::{InstallOptions, InstallReport, install};
pub use server::AwmMcp;

/// Name under which agents list this server.
pub const SERVER_NAME: &str = "agentic-writing";

/// Serves MCP on standard input and output until the client disconnects.
/// `socket` overrides the default client socket.
pub async fn serve_stdio(socket: Option<&Path>) -> anyhow::Result<()> {
    let server = AwmMcp::new(Client::local_lazy(socket));
    let running = server.serve(rmcp::transport::stdio()).await?;
    running.waiting().await?;
    Ok(())
}
