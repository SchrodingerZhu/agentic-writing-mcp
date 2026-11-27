//! Workers as the server and as their control socket report them.

use awm_core::control::LocalStatus;
use awm_core::{NodeState, NodeStatus, SlotUsage};
use jiff::Timestamp;

use super::{Table, age, bytes, duration, local_time};

/// The state in words, such as `paused until 2026-01-02 14:00 (1h 5m left)`.
pub fn node_state(state: NodeState, now: Timestamp) -> String {
    match state.at(now) {
        NodeState::Online => "online".into(),
        NodeState::Paused { until: None } => "paused".into(),
        NodeState::Paused { until: Some(until) } => format!(
            "paused until {} ({} left)",
            local_time(until),
            duration(until.duration_since(now).as_secs())
        ),
        NodeState::Draining => "draining".into(),
        NodeState::Offline => "offline".into(),
    }
}

/// Busy and total slots per kind, such as `slop 0/1, review 1/1`.
pub fn slots(slots: &[SlotUsage]) -> String {
    slots
        .iter()
        .map(|slot| format!("{} {}/{}", slot.kind, slot.busy, slot.total))
        .collect::<Vec<_>>()
        .join(", ")
}

fn memory(used: u64, budget: u64) -> String {
    match (used, budget) {
        (0, 0) => "-".into(),
        (used, 0) => bytes(used),
        (used, budget) => format!("{} / {}", bytes(used), bytes(budget)),
    }
}

pub fn nodes_table(nodes: &[NodeStatus], now: Timestamp) -> String {
    let mut table = Table::new([
        "NODE",
        "ROLE",
        "BACKEND",
        "STATE",
        "SLOTS",
        "MEMORY",
        "HEARTBEAT",
        "MODELS",
    ]);
    for node in nodes {
        table.row([
            node.node.clone(),
            node.role.to_string(),
            node.backend.clone(),
            node_state(node.state, now),
            slots(&node.slots),
            memory(node.memory_used_bytes, node.memory_budget_bytes),
            node.last_heartbeat
                .map_or_else(|| "never".into(), |at| age(now, at)),
            node.loaded_models.len().to_string(),
        ]);
    }
    table.render()
}

pub fn local_status(status: &LocalStatus, now: Timestamp) -> String {
    let mut out = format!(
        "{} ({}): {}\n",
        status.worker,
        status.backend,
        node_state(status.state, now)
    );
    out.push_str(if status.connected {
        "Connected to the server.\n"
    } else {
        "Not connected to the server.\n"
    });
    out.push_str(&format!(
        "Memory: {}\n",
        memory(status.memory_used_bytes, status.memory_budget_bytes)
    ));
    if status.loaded_models.is_empty() {
        out.push_str("No models loaded.\n");
    } else {
        out.push_str("Loaded models:\n");
        for model in &status.loaded_models {
            out.push_str(&format!("  {model}\n"));
        }
    }
    if !status.running_jobs.is_empty() {
        out.push_str("Running jobs:\n");
        for job in &status.running_jobs {
            out.push_str(&format!("  {job}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use awm_core::JobKind;

    #[test]
    fn states_and_slots() {
        let now = Timestamp::from_second(10_000).unwrap();
        let until = Timestamp::from_second(10_000 + 3900).unwrap();
        assert!(
            node_state(NodeState::Paused { until: Some(until) }, now).ends_with("(1h 5m left)")
        );
        let expired = Timestamp::from_second(9_000).unwrap();
        assert_eq!(
            node_state(
                NodeState::Paused {
                    until: Some(expired)
                },
                now
            ),
            "online"
        );
        let usage = [
            SlotUsage {
                kind: JobKind::Slop,
                total: 1,
                busy: 0,
            },
            SlotUsage {
                kind: JobKind::Review,
                total: 2,
                busy: 1,
            },
        ];
        assert_eq!(slots(&usage), "slop 0/1, review 1/2");
        assert_eq!(memory(0, 0), "-");
    }
}
