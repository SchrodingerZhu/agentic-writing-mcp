//! `awm`: the command-line interface of agentic-writing-mcp.

mod calibrate;
mod commands;
mod dash;
mod doctor;
mod gpu;
mod input;
mod render;
mod wait;

use std::io::IsTerminal;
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
    /// When to color the output.
    #[arg(long, global = true, value_enum, default_value_t = ColorChoice::Auto)]
    color: ColorChoice,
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
        /// Print the jobs as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show, wait for, answer or cancel a job.
    Job {
        #[command(subcommand)]
        command: JobCommand,
    },
    /// List the workers.
    Nodes {
        /// Print the workers as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show, pause or resume GPU workers.
    Gpu {
        #[command(subcommand)]
        command: GpuCommand,
    },
    /// Check the local setup and the cluster.
    Doctor {
        /// Only check this WireGuard interface; all interfaces by default.
        #[arg(long)]
        wg_interface: Option<String>,
    },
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
        /// Which agent to register with. `all` skips agents that are not
        /// installed; a named agent is registered even if Codex is not
        /// installed yet, and fails if `claude` is not on PATH.
        #[arg(long, value_enum, default_value_t = McpClient::All)]
        client: McpClient,
        /// The `awm` executable to register; by default this one, or the
        /// same file found on PATH.
        #[arg(long, value_name = "PATH")]
        command: Option<PathBuf>,
        /// Report what would change and exit non-zero if anything would.
        #[arg(long)]
        check: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum McpClient {
    Claude,
    Codex,
    All,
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
    /// Print the job as JSON.
    #[arg(long)]
    json: bool,
    /// An earlier job on a previous version of the same text, so the new job
    /// runs where the earlier one ran and reuses its cached state.
    #[arg(long, value_name = "JOB")]
    revision_of: Option<JobId>,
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
        #[arg(long = "exclude", value_name = "SECTION")]
        exclude: Vec<String>,
        /// Replace a section, by id from the context plan, with the text of a
        /// file; repeatable.
        #[arg(long = "replace", value_name = "SECTION=FILE", value_parser = parse_key_value::<PathBuf>)]
        replace: Vec<(String, PathBuf)>,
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

#[derive(Debug, Args)]
struct ShowOptions {
    /// The submitted file, to show issues and the heat map in their source
    /// lines.
    #[arg(long)]
    file: Option<PathBuf>,
    /// Print the job as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum JobCommand {
    /// Show a job and its result.
    Show {
        id: JobId,
        #[command(flatten)]
        options: ShowOptions,
    },
    /// Wait until a job finishes or awaits answers, then show it.
    Wait {
        id: JobId,
        #[command(flatten)]
        options: ShowOptions,
    },
    /// Answer the questions of a Best-mode review.
    Answer {
        id: JobId,
        /// An answer to the question with this id; repeatable.
        #[arg(long = "answer", value_name = "QUESTION=TEXT", value_parser = parse_key_value::<String>, required = true)]
        answers: Vec<(String, String)>,
    },
    Cancel {
        id: JobId,
    },
}

#[derive(Debug, Args)]
struct GpuTarget {
    /// The node, changed through the server; without it, the GPU worker on
    /// this host, reached through its control socket.
    node: Option<String>,
    /// Control socket of the local GPU worker; by default the one in the
    /// worker configuration.
    #[arg(long, env = "AWM_CONTROL_SOCKET", conflicts_with = "node")]
    control_socket: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum GpuCommand {
    Status {
        #[command(flatten)]
        target: GpuTarget,
        /// Print the status as JSON.
        #[arg(long)]
        json: bool,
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
    ///
    /// Every text file under the directory is scored through the cluster. The
    /// thresholds are printed as a table for the GPU worker configuration.
    Slop {
        dir: PathBuf,
        /// Share of the human-written documents that the thresholds may flag.
        #[arg(long, default_value_t = awm_slop::calibrate::TARGET_FPR)]
        fpr: f64,
        /// Write the table to this file instead of standard output.
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ColorChoice {
    Auto,
    Always,
    Never,
}

impl ColorChoice {
    /// Whether to color standard output.
    fn enabled(self) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Auto => std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        }
    }
}

fn parse_key_value<V: From<String>>(arg: &str) -> Result<(String, V), String> {
    match arg.split_once('=') {
        Some((key, value)) if !key.is_empty() => Ok((key.to_owned(), V::from(value.to_owned()))),
        _ => Err(format!("expected KEY=VALUE, got {arg:?}")),
    }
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
