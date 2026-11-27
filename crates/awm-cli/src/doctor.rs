//! `awm doctor`: checks the local workers, the WireGuard peers, the server
//! and the workers it knows.

use std::path::Path;
use std::time::Duration;

use anyhow::bail;
use awm_core::{ClusterSnapshot, JobKind, NodeState, WorkerRole};
use crossterm::style::Color;
use jiff::Timestamp;
use tokio::process::Command;

use crate::commands::{connect, snapshot};
use crate::gpu::{control, local_control_socket};
use crate::render::{self, duration};

/// WireGuard renews sessions every two minutes while traffic flows, and
/// keepalives keep traffic flowing; an older handshake means a lost peer.
const STALE_HANDSHAKE_SECS: i64 = 180;

/// Workers send heartbeats every few seconds.
const STALE_HEARTBEAT_SECS: i64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Skip,
    Warn,
    Fail,
}

struct Report {
    color: bool,
    failed: bool,
}

impl Report {
    fn add(&mut self, level: Level, text: impl AsRef<str>) {
        let (label, tint) = match level {
            Level::Ok => ("ok", Color::Green),
            Level::Skip => ("skip", Color::Grey),
            Level::Warn => ("warn", Color::Yellow),
            Level::Fail => ("FAIL", Color::Red),
        };
        self.failed |= level == Level::Fail;
        let label = format!("{label:<4}");
        let label = if self.color {
            crossterm::style::Stylize::with(label.as_str(), tint).to_string()
        } else {
            label
        };
        println!("{label}  {}", text.as_ref());
    }
}

pub async fn run(
    socket: Option<&Path>,
    interface: Option<&str>,
    color: bool,
) -> anyhow::Result<()> {
    let mut report = Report {
        color,
        failed: false,
    };
    wireguard(&mut report, interface).await;
    local_workers(&mut report).await;
    match connect(socket).await {
        Err(error) => report.add(Level::Fail, format!("{error:#}")),
        Ok(client) => match snapshot(&client).await {
            Err(error) => report.add(Level::Fail, format!("server: {error:#}")),
            Ok(snapshot) => {
                report.add(Level::Ok, "the server answers on the client socket");
                cluster(&mut report, &snapshot);
            }
        },
    }
    if report.failed {
        bail!("some checks failed");
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct Handshake {
    interface: String,
    peer: String,
    /// Unix time of the latest handshake; `None` before the first.
    at: Option<i64>,
}

/// Parses the output of `wg show all latest-handshakes`: one line per peer
/// with the interface, the peer's public key and a Unix time, 0 for never.
fn parse_handshakes(output: &str) -> Vec<Handshake> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (interface, peer, at) = (fields.next()?, fields.next()?, fields.next()?);
            let at: i64 = at.parse().ok()?;
            Some(Handshake {
                interface: interface.to_owned(),
                peer: peer.to_owned(),
                at: (at > 0).then_some(at),
            })
        })
        .collect()
}

async fn wireguard(report: &mut Report, interface: Option<&str>) {
    let run = Command::new("wg")
        .args(["show", "all", "latest-handshakes"])
        .kill_on_drop(true)
        .output();
    let output = match tokio::time::timeout(Duration::from_secs(5), run).await {
        Err(_) => {
            return report.add(
                Level::Warn,
                "wireguard: `wg show` did not finish within 5 s",
            );
        }
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return report.add(Level::Skip, "wireguard: the `wg` tool is not installed");
        }
        Ok(Err(error)) => {
            return report.add(Level::Warn, format!("wireguard: cannot run `wg`: {error}"));
        }
        Ok(Ok(output)) => output,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let denied = stderr.contains("not permitted") || stderr.contains("ermission denied");
        return if denied {
            report.add(Level::Skip, "wireguard: reading handshakes needs root")
        } else {
            report.add(
                Level::Warn,
                format!("wireguard: `wg show` failed: {}", stderr.trim()),
            )
        };
    }
    let handshakes: Vec<_> = parse_handshakes(&String::from_utf8_lossy(&output.stdout))
        .into_iter()
        .filter(|h| interface.is_none_or(|name| h.interface == name))
        .collect();
    if handshakes.is_empty() {
        let what = interface.map_or("no WireGuard peers".to_owned(), |name| {
            format!("no WireGuard peers on {name}")
        });
        return report.add(Level::Warn, format!("wireguard: {what}"));
    }
    let now = Timestamp::now().as_second();
    for handshake in handshakes {
        // A key prefix names the peer well enough for a person to match it.
        let peer: String = handshake.peer.chars().take(8).collect();
        let name = format!("wireguard: {} peer {peer}…", handshake.interface);
        match handshake.at {
            None => report.add(Level::Warn, format!("{name}: no handshake yet")),
            Some(at) => {
                let age = now - at;
                let level = if age > STALE_HANDSHAKE_SECS {
                    Level::Warn
                } else {
                    Level::Ok
                };
                report.add(
                    level,
                    format!("{name}: last handshake {} ago", duration(age)),
                );
            }
        }
    }
}

async fn local_workers(report: &mut Report) {
    for role in [WorkerRole::Cpu, WorkerRole::Gpu] {
        let path = match local_control_socket(role, None) {
            Ok(path) => path,
            Err(error) => {
                report.add(Level::Fail, format!("local {role} worker: {error:#}"));
                continue;
            }
        };
        if !path.exists() {
            report.add(
                Level::Skip,
                format!(
                    "local {role} worker: no control socket at {}",
                    path.display()
                ),
            );
            continue;
        }
        match control(&path, awm_core::control::ControlRequest::Status).await {
            Err(error) => report.add(Level::Fail, format!("local {role} worker: {error:#}")),
            Ok(status) => {
                let state = render::node_state(status.state, Timestamp::now());
                let (level, connection) = if status.connected {
                    (Level::Ok, "connected to the server")
                } else {
                    (Level::Warn, "not connected to the server")
                };
                report.add(
                    level,
                    format!("local worker {}: {state}, {connection}", status.worker),
                );
            }
        }
    }
}

fn cluster(report: &mut Report, snapshot: &ClusterSnapshot) {
    let now = snapshot.at;
    let online = snapshot
        .nodes
        .iter()
        .filter(|node| node.state.at(now) == NodeState::Online)
        .count();
    let level = if online == 0 { Level::Fail } else { Level::Ok };
    report.add(
        level,
        format!("{online} of {} workers online", snapshot.nodes.len()),
    );

    for node in &snapshot.nodes {
        let state = node.state.at(now);
        if state != NodeState::Online {
            report.add(
                Level::Warn,
                format!("{}: {}", node.id(), render::node_state(state, now)),
            );
            continue;
        }
        match node.last_heartbeat {
            Some(at) if now.duration_since(at).as_secs() > STALE_HEARTBEAT_SECS => report.add(
                Level::Warn,
                format!("{}: last heartbeat {}", node.id(), render::age(now, at)),
            ),
            _ => {}
        }
        for &kind in node.role.kinds() {
            match node
                .capabilities
                .iter()
                .find(|c| c.kind == kind && c.slots > 0)
            {
                Some(capability) if capability.model_ids.is_empty() => {
                    report.add(Level::Ok, format!("{}: runs {kind} jobs", node.id()));
                }
                Some(capability) => report.add(
                    Level::Ok,
                    format!(
                        "{}: runs {kind} jobs with {}",
                        node.id(),
                        capability.model_ids.join(", ")
                    ),
                ),
                None => report.add(
                    Level::Warn,
                    format!(
                        "{}: offers no {kind} jobs; its models or data may be missing",
                        node.id()
                    ),
                ),
            }
        }
    }

    for kind in JobKind::ALL {
        let served = snapshot.nodes.iter().any(|node| {
            node.state.at(now) == NodeState::Online
                && node
                    .capabilities
                    .iter()
                    .any(|c| c.kind == kind && c.slots > 0)
        });
        if !served {
            let queued = snapshot
                .queues
                .iter()
                .find(|queue| queue.kind == kind)
                .map_or(0, |queue| queue.queued);
            report.add(
                Level::Warn,
                format!("no online worker runs {kind} jobs ({queued} queued)"),
            );
        }
    }

    if let Some(rate) = snapshot.cache.hit_rate() {
        report.add(
            Level::Ok,
            format!("result cache hit rate {}", render::percent(rate)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshakes() {
        let output = "wg0\tAAAAkey=\t1700000000\nwg0\tBBBBkey=\t0\ngarbage\n";
        assert_eq!(
            parse_handshakes(output),
            [
                Handshake {
                    interface: "wg0".into(),
                    peer: "AAAAkey=".into(),
                    at: Some(1_700_000_000),
                },
                Handshake {
                    interface: "wg0".into(),
                    peer: "BBBBkey=".into(),
                    at: None,
                },
            ]
        );
    }
}
