//! The subcommands.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail};
use awm_client::Client;
use awm_core::{
    Answer, ClusterSnapshot, Job, JobId, JobSpec, JobState, ListJobsQuery, ReviewMode, ReviewSpec,
    SlopSpec, SteSpec, TextFormat, WritingType,
};
use futures::StreamExt;
use jiff::Timestamp;

use crate::wait::{ProgressLine, wait_for_job};
use crate::{
    Cli, Command, Format, JobCommand, McpClient, McpCommand, Mode, ShowOptions, SubmitCommand,
    SubmitOptions, Writing, input, render,
};

pub async fn run(cli: Cli) -> anyhow::Result<()> {
    let socket = cli.socket.as_deref();
    let color = cli.color.enabled();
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
                    client,
                    command,
                    check,
                }),
        } => {
            let report = awm_mcp::install(&awm_mcp::InstallOptions {
                command: match command {
                    Some(command) => command,
                    None => awm_mcp::default_command()?,
                },
                clients: match client {
                    McpClient::Claude => awm_mcp::Clients::Claude,
                    McpClient::Codex => awm_mcp::Clients::Codex,
                    McpClient::All => awm_mcp::Clients::All,
                },
                codex_config: None,
                dry_run: check,
            })?;
            for line in report.changes.iter().chain(&report.notes) {
                println!("{line}");
            }
            if check && !report.is_current() {
                anyhow::bail!("the MCP registration is not up to date");
            }
            Ok(())
        }
        Command::Dash => crate::dash::run(connect(socket).await?).await,
        Command::Submit { check } => submit(&connect(socket).await?, check, color).await,
        Command::Jobs {
            all,
            active,
            limit,
            json,
        } => {
            let query = ListJobsQuery {
                all_users: all,
                active_only: active,
                limit,
            };
            let jobs = connect(socket).await?.list_jobs(&query).await?;
            if json {
                print_json(&jobs)
            } else if jobs.is_empty() {
                println!("No jobs.");
                Ok(())
            } else {
                print!("{}", render::jobs_table(&jobs, Timestamp::now(), all));
                Ok(())
            }
        }
        Command::Job { command } => job(&connect(socket).await?, command, color).await,
        Command::Nodes { json } => {
            let snapshot = snapshot(&connect(socket).await?).await?;
            if json {
                print_json(&snapshot.nodes)
            } else if snapshot.nodes.is_empty() {
                println!("No workers have registered.");
                Ok(())
            } else {
                print!("{}", render::nodes_table(&snapshot.nodes, snapshot.at));
                Ok(())
            }
        }
        Command::Gpu { command } => crate::gpu::run(socket, command).await,
        Command::Doctor { wg_interface } => {
            crate::doctor::run(socket, wg_interface.as_deref(), color).await
        }
        Command::Calibrate { command } => crate::calibrate::run(socket, command).await,
    }
}

/// Connects to the client socket of the server or gateway.
pub async fn connect(socket: Option<&Path>) -> anyhow::Result<Client> {
    Client::connect_local(socket).await.with_context(|| {
        format!(
            "no server or gateway answers on {}",
            socket
                .unwrap_or(Path::new(awm_client::DEFAULT_CLIENT_SOCKET))
                .display()
        )
    })
}

/// The first cluster snapshot that the server sends.
pub async fn snapshot(client: &Client) -> anyhow::Result<ClusterSnapshot> {
    let first = async { client.watch_cluster().await?.next().await.transpose() };
    match tokio::time::timeout(Duration::from_secs(10), first).await {
        Ok(Ok(Some(snapshot))) => Ok(snapshot),
        Ok(Ok(None)) => bail!("the server closed the cluster view without a snapshot"),
        Ok(Err(error)) => Err(error.into()),
        Err(_) => bail!("the server sent no cluster snapshot within 10 s"),
    }
}

fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn text_format(format: Option<Format>, path: &Path) -> TextFormat {
    match format {
        Some(Format::Plain) => TextFormat::Plain,
        Some(Format::Markdown) => TextFormat::Markdown,
        Some(Format::Latex) => TextFormat::Latex,
        None => input::format_from_path(path),
    }
}

/// A review spec with the defaults of the job schema for unset fields.
pub fn default_review_spec(paper: String) -> anyhow::Result<ReviewSpec> {
    Ok(serde_json::from_value(
        serde_json::json!({ "paper": paper }),
    )?)
}

async fn submit(client: &Client, check: SubmitCommand, color: bool) -> anyhow::Result<()> {
    let (options, spec) = match check {
        SubmitCommand::Ste {
            options,
            writing,
            nouns,
            verbs,
        } => {
            let spec = JobSpec::Ste(SteSpec {
                text: input::read_text(&options.file)?,
                format: text_format(options.format, &options.file),
                writing: match writing {
                    Writing::Procedural => WritingType::Procedural,
                    Writing::Descriptive => WritingType::Descriptive,
                    Writing::Auto => WritingType::Auto,
                },
                technical_nouns: nouns,
                technical_verbs: verbs,
            });
            (options, spec)
        }
        SubmitCommand::Slop { options, tokens } => {
            let spec = JobSpec::Slop(SlopSpec {
                text: input::read_text(&options.file)?,
                format: text_format(options.format, &options.file),
                token_level: tokens,
            });
            (options, spec)
        }
        SubmitCommand::Review {
            options,
            mode,
            reviewers,
            exclude,
            replace,
            keep_references,
        } => {
            let mut spec = default_review_spec(input::read_text(&options.file)?)?;
            spec.format = text_format(options.format, &options.file);
            spec.mode = match mode {
                Mode::Fast => ReviewMode::Fast,
                Mode::Standard => ReviewMode::Standard,
                Mode::Best => ReviewMode::Best,
            };
            if let Some(reviewers) = reviewers {
                spec.reviewer_num = reviewers;
            }
            spec.exclude_sections = exclude;
            for (section, path) in replace {
                spec.replace_sections
                    .insert(section, input::read_text(&path)?);
            }
            spec.strip_references = !keep_references;
            (options, JobSpec::Review(spec))
        }
    };
    let source = match &spec {
        JobSpec::Ste(spec) => spec.text.clone(),
        JobSpec::Slop(spec) => spec.text.clone(),
        JobSpec::Review(spec) => spec.paper.clone(),
    };

    let SubmitOptions {
        wait,
        json,
        revision_of,
        ..
    } = options;
    let job = client.submit(&spec, revision_of).await?;
    if wait {
        let job = wait_with_progress(client, job.id).await?;
        show(&job, Some(&source), json, color)
    } else if json {
        print_json(&crate::wait::with_result(client, job).await?)
    } else {
        println!(
            "Submitted {} job {}: {}",
            job.kind,
            job.id,
            render::state_summary(&job.state)
        );
        if !job.state.is_terminal() {
            println!("Wait for it with `awm job wait {}`.", job.id);
            Ok(())
        } else {
            let job = crate::wait::with_result(client, job).await?;
            show(&job, Some(&source), false, color)
        }
    }
}

async fn job(client: &Client, command: JobCommand, color: bool) -> anyhow::Result<()> {
    match command {
        JobCommand::Show { id, options } => {
            let job = client.get_job(id, Duration::ZERO).await?;
            show_with_options(&job, &options, color)
        }
        JobCommand::Wait { id, options } => {
            let job = wait_with_progress(client, id).await?;
            show_with_options(&job, &options, color)
        }
        JobCommand::Answer { id, answers } => {
            let answers = answers
                .into_iter()
                .map(|(id, text)| Answer { id, text })
                .collect();
            let job = client.answer_questions(id, answers).await?;
            println!(
                "{} job {}: {}",
                job.kind,
                job.id,
                render::state_summary(&job.state)
            );
            Ok(())
        }
        JobCommand::Cancel { id } => {
            let job = client.cancel_job(id).await?;
            println!(
                "{} job {}: {}",
                job.kind,
                job.id,
                render::state_summary(&job.state)
            );
            Ok(())
        }
    }
}

/// Waits for the job, showing its progress, until it settles or the user
/// presses Ctrl-C.
async fn wait_with_progress(client: &Client, id: JobId) -> anyhow::Result<Job> {
    let mut progress = ProgressLine::new();
    let job = tokio::select! {
        job = wait_for_job(client, id, |job| progress.update(job)) => job,
        _ = tokio::signal::ctrl_c() => {
            progress.finish();
            bail!("stopped waiting; the job goes on. Wait again with `awm job wait {id}`.");
        }
    };
    progress.finish();
    job
}

fn show_with_options(job: &Job, options: &ShowOptions, color: bool) -> anyhow::Result<()> {
    let source = options.file.as_deref().map(input::read_text).transpose()?;
    show(job, source.as_deref(), options.json, color)
}

/// Prints the job and fails when it did not succeed, so scripts can rely on
/// the exit status.
fn show(job: &Job, source: Option<&str>, json: bool, color: bool) -> anyhow::Result<()> {
    if json {
        print_json(job)?;
    } else {
        print!("{}", render::job(job, source, color, Timestamp::now()));
        if let JobState::AwaitingInput { questions } = &job.state {
            let example = questions.first().map_or("ID", |q| q.id.as_str());
            println!(
                "\nAnswer with `awm job answer {} --answer {example}=TEXT ...`.",
                job.id
            );
        }
    }
    match &job.state {
        JobState::Failed(error) => bail!("job {} failed: {error}", job.id),
        JobState::Cancelled => bail!("job {} was cancelled", job.id),
        _ => Ok(()),
    }
}
