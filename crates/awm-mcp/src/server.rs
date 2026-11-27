//! The MCP server handler.

use awm_client::Client;
use rmcp::ServerHandler;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};

use crate::SERVER_NAME;

#[derive(Debug, Clone)]
pub struct AwmMcp {
    client: Client,
}

impl AwmMcp {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }
}

/// The server instructions: the reminders, then how to use the tools.
pub fn instructions() -> String {
    let mut text = awm_core::reminder_block();
    text.push_str(
        "The tools check writing quality: ASD-STE100 compliance, a slop score with a heat map, \
         and a paper review. Checks run as jobs; submitting returns a job id, and `get_job` \
         waits for the result.",
    );
    text
}

impl ServerHandler for AwmMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
            .with_instructions(instructions())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_lead_with_reminders() {
        assert!(instructions().starts_with(&awm_core::reminder_block()));
    }
}
