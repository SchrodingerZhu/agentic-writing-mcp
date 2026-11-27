//! `awm gpu`: GPU workers, through the server or the local control socket.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use awm_core::control::{ControlRequest, ControlResponse, LocalStatus};
use awm_core::{NodeAction, WorkerConfig, WorkerRole};
use jiff::{SignedDuration, Timestamp};

use crate::commands::{connect, snapshot};
use crate::{GpuCommand, GpuTarget, render};

pub async fn run(socket: Option<&Path>, command: GpuCommand) -> anyhow::Result<()> {
    let (target, action) = match command {
        GpuCommand::Status { target, json } => return status(socket, target, json).await,
        GpuCommand::Pause {
            target,
            duration,
            now,
        } => (
            target,
            NodeAction::Pause {
                until: duration.map(pause_end).transpose()?,
                now,
            },
        ),
        GpuCommand::Resume { target } => (target, NodeAction::Resume),
    };
    match target.node {
        Some(node) => {
            let client = connect(socket).await?;
            let status = client
                .set_node_state(&node, WorkerRole::Gpu, action)
                .await?;
            println!(
                "{}: {}",
                status.id(),
                render::node_state(status.state, Timestamp::now())
            );
        }
        None => {
            let path = local_control_socket(WorkerRole::Gpu, target.control_socket)?;
            let status = control(&path, ControlRequest::Apply { action }).await?;
            print!("{}", render::local_status(&status, Timestamp::now()));
        }
    }
    Ok(())
}

async fn status(socket: Option<&Path>, target: GpuTarget, json: bool) -> anyhow::Result<()> {
    let Some(node) = target.node else {
        let path = local_control_socket(WorkerRole::Gpu, target.control_socket)?;
        let status = control(&path, ControlRequest::Status).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&status)?);
        } else {
            print!("{}", render::local_status(&status, Timestamp::now()));
        }
        return Ok(());
    };
    let snapshot = snapshot(&connect(socket).await?).await?;
    let gpus: Vec<_> = snapshot
        .nodes
        .iter()
        .filter(|status| status.role == WorkerRole::Gpu)
        .collect();
    let Some(status) = gpus.iter().find(|status| status.node == node) else {
        let known: Vec<_> = gpus.iter().map(|status| status.node.as_str()).collect();
        if known.is_empty() {
            bail!("no GPU worker named {node:?}; no GPU workers have registered");
        }
        bail!(
            "no GPU worker named {node:?}; known GPU workers: {}",
            known.join(", ")
        );
    };
    if json {
        println!("{}", serde_json::to_string_pretty(status)?);
        return Ok(());
    }
    print!(
        "{}",
        render::nodes_table(std::slice::from_ref(*status), snapshot.at)
    );
    for model in &status.loaded_models {
        println!("  loaded: {model}");
    }
    for job in &status.running_jobs {
        println!("  running: {job}");
    }
    Ok(())
}

/// When a pause of `duration` from now ends.
fn pause_end(duration: SignedDuration) -> anyhow::Result<Timestamp> {
    if duration <= SignedDuration::ZERO {
        bail!("the pause duration must be positive");
    }
    Timestamp::now()
        .checked_add(duration)
        .context("the pause duration is too long")
}

/// Sends one request to a worker's control socket.
pub async fn control(path: &Path, request: ControlRequest) -> anyhow::Result<LocalStatus> {
    let response = awm_client::control::request(path, &request)
        .await
        .with_context(|| {
            format!(
                "cannot reach the worker's control socket {}; is the worker running?",
                path.display()
            )
        })?;
    match response {
        ControlResponse::Status(status) => Ok(status),
        ControlResponse::Error(error) => Err(error.into()),
    }
}

/// The control socket of this host's worker of `role`: `explicit` if given,
/// else the one in the user's worker configuration, else the default.
pub fn local_control_socket(
    role: WorkerRole,
    explicit: Option<PathBuf>,
) -> anyhow::Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path);
    }
    if let Some(config) = user_worker_config(role).filter(|path| path.exists()) {
        let config: WorkerConfig = awm_core::config::load(&config)?;
        return Ok(config.control_socket(role));
    }
    // The default of `WorkerConfig::control_socket`.
    Ok(PathBuf::from(format!(
        "/run/agentic-writing/worker-{role}.sock"
    )))
}

/// Where a worker run as a user service keeps its configuration:
/// `$XDG_CONFIG_HOME/agentic-writing/worker-<role>.toml`.
fn user_worker_config(role: WorkerRole) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(
        base.join("agentic-writing")
            .join(format!("worker-{role}.toml")),
    )
}
