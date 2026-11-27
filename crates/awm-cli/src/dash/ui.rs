//! Dashboard drawing.

use std::time::Duration;

use awm_core::{Job, JobState, NodeState, NodeStatus};
use jiff::Timestamp;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Cell, Clear, Paragraph, Row, Table, Wrap};

use super::app::{App, Focus, Mode};
use crate::render;

/// Status messages disappear after this long.
const STATUS_TTL: Duration = Duration::from_secs(8);

pub fn draw(frame: &mut Frame, app: &mut App) {
    let now = Timestamp::now();
    let node_rows = app.node_list().len().clamp(1, 10) as u16;
    let [header, nodes, middle, jobs, events, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(node_rows + 3),
        Constraint::Length(6),
        Constraint::Min(6),
        Constraint::Length(8),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    draw_header(frame, app, header, now);
    draw_nodes(frame, app, nodes, now);
    let [queues, cache] =
        Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)]).areas(middle);
    draw_queues(frame, app, queues);
    draw_cache(frame, app, cache);
    draw_jobs(frame, app, jobs, now);
    draw_events(frame, app, events);
    draw_footer(frame, app, footer);

    match &app.mode {
        Mode::Submit(dialog) => {
            let area = frame
                .area()
                .centered(Constraint::Percentage(70), Constraint::Length(6));
            let kinds: Vec<Span> = awm_core::JobKind::ALL
                .iter()
                .map(|&kind| {
                    let label = format!(" {kind} ");
                    if kind == dialog.kind {
                        label.reversed()
                    } else {
                        Span::raw(label)
                    }
                })
                .collect();
            let text = vec![
                Line::from([vec![Span::raw("Check: ")], kinds].concat()),
                Line::from(vec![
                    Span::raw("File:  "),
                    Span::raw(&dialog.path),
                    "█".into(),
                ]),
                Line::from("Tab: change check   Enter: submit   Esc: cancel".dim()),
            ];
            frame.render_widget(Clear, area);
            frame.render_widget(
                Paragraph::new(text).block(Block::bordered().title(" Submit a file ")),
                area,
            );
        }
        Mode::Detail(detail) => {
            let area = frame
                .area()
                .centered(Constraint::Percentage(90), Constraint::Percentage(90));
            let text = detail.text.as_deref().unwrap_or("Loading…");
            frame.render_widget(Clear, area);
            frame.render_widget(
                Paragraph::new(text)
                    .wrap(Wrap { trim: false })
                    .scroll((detail.scroll, 0))
                    .block(
                        Block::bordered()
                            .title(format!(" Job {} ", detail.id))
                            .title_bottom(" ↑↓ PgUp PgDn: scroll   Esc: close "),
                    ),
                area,
            );
        }
        Mode::Normal | Mode::Filter => {}
    }
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect, now: Timestamp) {
    let mut spans = vec![Span::styled(
        " agentic-writing ",
        Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED),
    )];
    match (&app.lost, &app.snapshot) {
        (Some(reason), _) => spans.push(format!("  connection lost: {reason}; retrying").red()),
        (None, None) => spans.push("  connecting…".dim()),
        (None, Some(snapshot)) => {
            spans.push(format!("  updated {}", render::age(now, snapshot.at)).dim());
        }
    }
    frame.render_widget(Line::from(spans), area);
}

fn block(title: &str, focused: bool) -> Block<'_> {
    let block = Block::bordered().title(format!(" {title} "));
    if focused {
        block.border_style(Style::new().fg(Color::Cyan))
    } else {
        block
    }
}

fn node_state_style(state: NodeState) -> Style {
    match state {
        NodeState::Online => Style::new().fg(Color::Green),
        NodeState::Paused { .. } => Style::new().fg(Color::Yellow),
        NodeState::Draining => Style::new().fg(Color::Magenta),
        NodeState::Offline => Style::new().fg(Color::Red),
    }
}

fn job_state_style(state: &JobState) -> Style {
    match state {
        JobState::Queued => Style::new().fg(Color::Gray),
        JobState::Running { .. } => Style::new().fg(Color::Cyan),
        JobState::AwaitingInput { .. } => Style::new().fg(Color::Magenta),
        JobState::Completed { .. } => Style::new().fg(Color::Green),
        JobState::Failed(_) => Style::new().fg(Color::Red),
        JobState::Cancelled => Style::new().fg(Color::Yellow),
    }
}

fn draw_nodes(frame: &mut Frame, app: &mut App, area: Rect, now: Timestamp) {
    let rows = app.node_list().iter().map(|node| node_row(node, now));
    let table = Table::new(
        rows,
        [
            Constraint::Fill(1),
            Constraint::Length(4),
            Constraint::Length(7),
            Constraint::Length(34),
            Constraint::Fill(1),
            Constraint::Length(20),
            Constraint::Length(10),
            Constraint::Fill(1),
        ],
    )
    .header(
        Row::new([
            "Node",
            "Role",
            "Backend",
            "State",
            "Slots",
            "Memory",
            "Heartbeat",
            "Models",
        ])
        .bold(),
    )
    .block(block("Workers", app.focus == Focus::Nodes))
    .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
    .highlight_symbol("> ");
    frame.render_stateful_widget(table, area, &mut app.nodes);
}

fn node_row(node: &NodeStatus, now: Timestamp) -> Row<'static> {
    let memory = if node.memory_budget_bytes > 0 {
        format!(
            "{} / {}",
            render::bytes(node.memory_used_bytes),
            render::bytes(node.memory_budget_bytes)
        )
    } else {
        "-".into()
    };
    let state = node.state.at(now);
    Row::new([
        Cell::from(node.node.clone()),
        Cell::from(node.role.to_string()),
        Cell::from(node.backend.clone()),
        Cell::from(render::node_state(state, now)).style(node_state_style(state)),
        Cell::from(render::slots(&node.slots)),
        Cell::from(memory),
        Cell::from(
            node.last_heartbeat
                .map_or_else(|| "never".into(), |at| render::age(now, at)),
        ),
        Cell::from(node.loaded_models.join(", ")),
    ])
}

fn draw_queues(frame: &mut Frame, app: &App, area: Rect) {
    let rows = app.snapshot.iter().flat_map(|s| &s.queues).map(|queue| {
        Row::new([
            queue.kind.to_string(),
            queue.queued.to_string(),
            queue.running.to_string(),
            queue.awaiting_input.to_string(),
        ])
    });
    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(16),
        ],
    )
    .header(Row::new(["Kind", "Queued", "Running", "Awaiting input"]).bold())
    .block(block("Queues", false));
    frame.render_widget(table, area);
}

fn draw_cache(frame: &mut Frame, app: &App, area: Rect) {
    let lines = match &app.snapshot {
        None => vec![Line::from("-")],
        Some(snapshot) => {
            let cache = snapshot.cache;
            let rate = cache
                .hit_rate()
                .map_or_else(|| "no lookups yet".into(), render::percent);
            vec![
                Line::from(vec!["Hit rate  ".bold(), Span::raw(rate)]),
                Line::from(format!("{} hits, {} misses", cache.hits, cache.misses)),
            ]
        }
    };
    frame.render_widget(
        Paragraph::new(lines).block(block("Result cache", false)),
        area,
    );
}

fn draw_jobs(frame: &mut Frame, app: &mut App, area: Rect, now: Timestamp) {
    let jobs = app.visible_jobs();
    let rows: Vec<Row> = jobs.iter().map(|job| job_row(job, now)).collect();
    let title = if app.filter.is_empty() {
        format!("Jobs ({})", jobs.len())
    } else {
        format!("Jobs ({}) matching \"{}\"", jobs.len(), app.filter)
    };
    let table = Table::new(
        rows,
        [
            Constraint::Length(36),
            Constraint::Length(6),
            Constraint::Min(12),
            Constraint::Min(16),
            Constraint::Length(30),
            Constraint::Length(9),
        ],
    )
    .header(Row::new(["Id", "Kind", "Owner", "State", "Progress", "Created"]).bold())
    .block(block(&title, app.focus == Focus::Jobs))
    .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
    .highlight_symbol("> ");
    frame.render_stateful_widget(table, area, &mut app.jobs);
}

fn job_row(job: &Job, now: Timestamp) -> Row<'static> {
    let (state, progress) = match &job.state {
        JobState::Running { node, progress } => {
            let gauge = match progress.fraction() {
                Some(fraction) => format!(
                    "{} {:>4} {}",
                    render::progress_bar(fraction, 12),
                    render::percent(fraction),
                    progress.stage
                ),
                None => progress.stage.clone(),
            };
            (format!("running on {node}"), gauge)
        }
        state => (render::state_summary(state), String::new()),
    };
    Row::new([
        Cell::from(job.id.to_string()),
        Cell::from(job.kind.to_string()),
        Cell::from(job.owner.to_string()),
        Cell::from(state).style(job_state_style(&job.state)),
        Cell::from(progress),
        Cell::from(render::age(now, job.created_at)),
    ])
}

fn draw_events(frame: &mut Frame, app: &App, area: Rect) {
    let visible = area.height.saturating_sub(2) as usize;
    let events = app.snapshot.iter().flat_map(|s| &s.events);
    let lines: Vec<Line> = events
        .map(|event| {
            let time = event
                .at
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%H:%M:%S")
                .to_string();
            Line::from(vec![
                time.dim(),
                Span::raw("  "),
                Span::raw(event.message.clone()),
            ])
        })
        .collect();
    let skip = lines.len().saturating_sub(visible);
    frame.render_widget(
        Paragraph::new(Text::from(lines.into_iter().skip(skip).collect::<Vec<_>>()))
            .block(block("Events", false)),
        area,
    );
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let line = match (&app.mode, &app.status) {
        (Mode::Filter, _) => Line::from(vec![
            "Filter jobs: ".bold(),
            Span::raw(app.filter.clone()),
            "█".into(),
            "   Enter: keep   Esc: clear".dim(),
        ]),
        (_, Some(status)) if status.at.elapsed() < STATUS_TTL => {
            let style = if status.error {
                Style::new().fg(Color::Red)
            } else {
                Style::new().fg(Color::Green)
            };
            Line::from(Span::styled(status.text.clone(), style))
        }
        _ => Line::from(
            "q quit  Tab switch table  ↑↓ select  p pause  r resume  d drain  c cancel  s submit  Enter details  / filter"
                .dim(),
        ),
    };
    frame.render_widget(line, area);
}
