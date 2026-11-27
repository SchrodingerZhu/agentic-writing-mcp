//! `awm`: the command-line interface of agentic-writing-mcp.

mod commands;

use std::path::PathBuf;

use awm_core::JobId;
use clap::{Args, Parser, Subcommand, ValueEnum};
use jiff::SignedDuration;
use tracing_subscriber::EnvFilter;

/// Asynchronous writing-quality checks: ASD-STE100, slop score and paper
/// review.
#[derive(Debug, Parser)]
#[command(name = "awm", version)]
struct Cli {
    /// Client socket of the server or gateway.
    #[arg(long, global = true, env = "AWM_SOCKET")]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the job server.
    Server {
        #[arg(long)]
        config: PathBuf,
    },
    /// Serve the client socket on a host without the server.
    Gateway {
        #[arg(long)]
        config: PathBuf,
    },
    /// Run the MCP server on standard input and output.
    Mcp {
        #[command(subcommand)]
        command: Option<McpCommand>,
    },
    /// Show nodes, queues and jobs, and pause, resume, drain or cancel.
    Dash,
    /// Submit a check.
    Submit {
        #[command(subcommand)]
        check: SubmitCommand,
    },
    /// List jobs, newest first.
    Jobs {
        /// Include other users' jobs (admins only).
        #[arg(long)]
        all: bool,
        /// Only queued, running and awaiting-input jobs.
        #[arg(long)]
        active: bool,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Show, wait for or cancel a job.
    Job {
        #[command(subcommand)]
        command: JobCommand,
    },
    /// List the workers.
    Nodes,
    /// Show, pause or resume GPU workers.
    Gpu {
        #[command(subcommand)]
        command: GpuCommand,
    },
    /// Check the local setup and the cluster.
    Doctor,
    /// Calibrate thresholds on human-written text.
    Calibrate {
        #[command(subcommand)]
        command: CalibrateCommand,
    },
}

#[derive(Debug, Subcommand)]
enum McpCommand {
    /// Register `awm mcp` with Claude Code and Codex for the current user.
    Install {
        /// Skip Claude Code.
        #[arg(long)]
        no_claude: bool,
        /// Skip Codex.
        #[arg(long)]
        no_codex: bool,
        /// Show the changes without making them.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Args)]
struct SubmitOptions {
    /// The text to check; `-` reads standard input.
    file: PathBuf,
    /// Markup of the text; detected from the file name and content by default.
    #[arg(long, value_enum)]
    format: Option<Format>,
    /// Wait for the result and print it.
    #[arg(long)]
    wait: bool,
}

#[derive(Debug, Subcommand)]
enum SubmitCommand {
    /// Check ASD-STE100 compliance.
    Ste {
        #[command(flatten)]
        options: SubmitOptions,
        #[arg(long, value_enum, default_value_t = Writing::Auto)]
        writing: Writing,
        /// A technical noun of the document's field; repeatable.
        #[arg(long = "noun")]
        nouns: Vec<String>,
        /// A technical verb of the document's field; repeatable.
        #[arg(long = "verb")]
        verbs: Vec<String>,
    },
    /// Score how likely the text is machine-generated, and where.
    Slop {
        #[command(flatten)]
        options: SubmitOptions,
        /// Also return per-token scores.
        #[arg(long)]
        tokens: bool,
    },
    /// Review a paper with DeepReviewer.
    Review {
        #[command(flatten)]
        options: SubmitOptions,
        #[arg(long, value_enum, default_value_t = Mode::Standard)]
        mode: Mode,
        /// Number of simulated reviewers.
        #[arg(long)]
        reviewers: Option<u32>,
        /// A section id, from the context plan, to leave out; repeatable.
        #[arg(long = "exclude")]
        exclude: Vec<String>,
        /// Keep the reference list.
        #[arg(long)]
        keep_references: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    Plain,
    Markdown,
    Latex,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Writing {
    Procedural,
    Descriptive,
    Auto,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Mode {
    Fast,
    Standard,
    Best,
}

#[derive(Debug, Subcommand)]
enum JobCommand {
    Show { id: JobId },
    Wait { id: JobId },
    Cancel { id: JobId },
}

#[derive(Debug, Args)]
struct GpuTarget {
    /// The node; the local GPU worker by default.
    node: Option<String>,
}

#[derive(Debug, Subcommand)]
enum GpuCommand {
    Status {
        #[command(flatten)]
        target: GpuTarget,
    },
    Pause {
        #[command(flatten)]
        target: GpuTarget,
        /// End the pause after this long, for example `2h`.
        #[arg(long = "for")]
        duration: Option<SignedDuration>,
        /// Requeue running jobs instead of letting them finish.
        #[arg(long)]
        now: bool,
    },
    Resume {
        #[command(flatten)]
        target: GpuTarget,
    },
}

#[derive(Debug, Subcommand)]
enum CalibrateCommand {
    /// Set slop thresholds from a directory of human-written documents.
    Slop { dir: PathBuf },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Standard output carries the MCP protocol, so logs go to standard error.
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    commands::run(cli).await
}
