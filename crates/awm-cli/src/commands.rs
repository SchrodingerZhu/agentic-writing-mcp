//! The subcommands.

use anyhow::bail;

use crate::{Cli, Command, McpCommand};

pub async fn run(cli: Cli) -> anyhow::Result<()> {
    let socket = cli.socket.as_deref();
    match cli.command {
        Command::Server { config } => {
            awm_server::run_server(awm_core::config::load(&config)?).await
        }
        Command::Gateway { config } => {
            awm_server::run_gateway(awm_core::config::load(&config)?).await
        }
        Command::Mcp { command: None } => awm_mcp::serve_stdio(socket).await,
        Command::Mcp {
            command:
                Some(McpCommand::Install {
                    no_claude,
                    no_codex,
                    dry_run,
                }),
        } => {
            let report = awm_mcp::install(&awm_mcp::InstallOptions {
                command: std::env::current_exe()?,
                claude: !no_claude,
                codex: !no_codex,
                codex_config: None,
                dry_run,
            })?;
            for change in report.changes {
                println!("{change}");
            }
            Ok(())
        }
        Command::Dash => not_implemented("dash"),
        Command::Submit { .. } => not_implemented("submit"),
        Command::Jobs { .. } => not_implemented("jobs"),
        Command::Job { .. } => not_implemented("job"),
        Command::Nodes => not_implemented("nodes"),
        Command::Gpu { .. } => not_implemented("gpu"),
        Command::Doctor => not_implemented("doctor"),
        Command::Calibrate { .. } => not_implemented("calibrate"),
    }
}

fn not_implemented(command: &str) -> anyhow::Result<()> {
    bail!("`awm {command}` is not implemented")
}
