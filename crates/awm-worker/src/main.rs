use std::path::PathBuf;

use awm_core::{WorkerConfig, WorkerRole};
use clap::Parser;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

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
    init_logging();
    let args = Args::parse();
    let config: WorkerConfig = awm_core::config::load(&args.config)?;
    awm_worker::run(config, args.role).await
}

/// Logs to the journal with structured fields when systemd runs the worker,
/// else to standard error.
fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let registry = tracing_subscriber::registry().with(filter);
    let journald = std::env::var_os("JOURNAL_STREAM").and_then(|_| tracing_journald::layer().ok());
    match journald {
        Some(journald) => registry.with(journald).init(),
        None => registry
            .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
            .init(),
    }
}
