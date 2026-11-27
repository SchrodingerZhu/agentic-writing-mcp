use std::path::PathBuf;

use awm_core::{WorkerConfig, WorkerRole};
use clap::Parser;
use tracing_subscriber::EnvFilter;

/// Worker of agentic-writing-mcp.
#[derive(Debug, Parser)]
#[command(version)]
struct Args {
    /// Which jobs to run: `cpu` for STE checks, `gpu` for slop scoring and
    /// paper reviews.
    #[arg(long)]
    role: WorkerRole,
    /// Configuration file.
    #[arg(long, env = "AWM_WORKER_CONFIG")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let args = Args::parse();
    let config: WorkerConfig = awm_core::config::load(&args.config)?;
    awm_worker::run(config, args.role).await
}
