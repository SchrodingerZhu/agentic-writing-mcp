//! `awm dash`: a terminal dashboard driven by the server's cluster view.
//!
//! Three sources feed the event loop: a task that watches the cluster and
//! reconnects when the view drops, a thread that reads the terminal, and the
//! background tasks that carry out the user's actions, so the screen never
//! waits on the server.

mod app;
mod ui;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use awm_client::Client;
use awm_core::{JobKind, JobSpec, NodeAction, SlopSpec, SteSpec, WritingType};
use crossterm::event::Event;
use futures::StreamExt;
use jiff::Timestamp;
use tokio::sync::mpsc;

use app::{App, Feed, Outcome, Request};

pub async fn run(client: Client) -> anyhow::Result<()> {
    let (feed_tx, mut feed_rx) = mpsc::channel(4);
    let watcher = tokio::spawn(watch_cluster(client.clone(), feed_tx));
    let (event_tx, mut event_rx) = mpsc::channel(64);
    let input = InputThread::spawn(event_tx);
    let (outcome_tx, mut outcome_rx) = mpsc::channel(16);

    let mut terminal = ratatui::try_init()?;
    let mut app = App::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let result = loop {
        if let Err(error) = terminal.draw(|frame| ui::draw(frame, &mut app)) {
            break Err(error.into());
        }
        tokio::select! {
            Some(feed) = feed_rx.recv() => app.on_feed(feed),
            Some(event) = event_rx.recv() => {
                if let Some(request) = app.on_event(event) {
                    tokio::spawn(perform(client.clone(), request, outcome_tx.clone()));
                }
            }
            Some(outcome) = outcome_rx.recv() => app.on_outcome(outcome),
            _ = tick.tick() => {}
            else => break Ok(()),
        }
        if app.quit {
            break Ok(());
        }
    };
    ratatui::restore();
    watcher.abort();
    // Closing the channel first unblocks a thread waiting to send.
    drop(event_rx);
    input.stop();
    result
}

/// Streams cluster snapshots into `feed`, reconnecting with a growing delay
/// while the server is unreachable.
async fn watch_cluster(client: Client, feed: mpsc::Sender<Feed>) {
    let mut delay = Duration::from_secs(1);
    loop {
        let reason = match client.watch_cluster().await {
            Err(error) => error.to_string(),
            Ok(mut stream) => loop {
                match stream.next().await {
                    Some(Ok(snapshot)) => {
                        delay = Duration::from_secs(1);
                        if feed.send(Feed::Snapshot(Box::new(snapshot))).await.is_err() {
                            return;
                        }
                    }
                    Some(Err(error)) => break error.to_string(),
                    None => break "the server closed the cluster view".to_owned(),
                }
            },
        };
        if feed.send(Feed::Lost(reason)).await.is_err() {
            return;
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(10));
    }
}

/// Carries out one request and reports how it went.
async fn perform(client: Client, request: Request, outcome: mpsc::Sender<Outcome>) {
    let result = match request {
        Request::SetNode { node, role, action } => client
            .set_node_state(&node, role, action)
            .await
            .map(|status| {
                let verb = match action {
                    NodeAction::Pause { .. } => "Paused",
                    NodeAction::Resume => "Resumed",
                    NodeAction::Drain => "Draining",
                };
                Outcome::Message(format!("{verb} {}.", status.id()))
            })
            .map_err(|error| error.to_string()),
        Request::Cancel(id) => client
            .cancel_job(id)
            .await
            .map(|job| {
                Outcome::Message(format!(
                    "Job {id}: {}.",
                    crate::render::state_summary(&job.state)
                ))
            })
            .map_err(|error| error.to_string()),
        Request::Submit { kind, path } => submit(&client, kind, &path)
            .await
            .map(|id| Outcome::Message(format!("Submitted {kind} job {id}.")))
            .map_err(|error| format!("{error:#}")),
        Request::Detail(id) => client
            .get_job(id, Duration::ZERO)
            .await
            .map(|job| Outcome::Detail {
                id,
                text: crate::render::job(&job, None, false, Timestamp::now()),
            })
            .map_err(|error| error.to_string()),
    };
    let _ = outcome.send(result.unwrap_or_else(Outcome::Error)).await;
}

async fn submit(client: &Client, kind: JobKind, path: &str) -> anyhow::Result<awm_core::JobId> {
    let path = expand_home(path);
    let text = crate::input::read_text(&path)?;
    let format = crate::input::format_from_path(&path);
    let spec = match kind {
        JobKind::Ste => JobSpec::Ste(SteSpec {
            text,
            format,
            writing: WritingType::Auto,
            technical_nouns: vec![],
            technical_verbs: vec![],
        }),
        JobKind::Slop => JobSpec::Slop(SlopSpec {
            text,
            format,
            token_level: false,
        }),
        JobKind::Review => {
            let mut spec = crate::commands::default_review_spec(text)?;
            spec.format = format;
            JobSpec::Review(spec)
        }
    };
    Ok(client.submit(&spec, None).await?.id)
}

/// `~/rest` relative to the home directory; other paths unchanged.
fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

/// Reads terminal events on a thread, since the terminal library's reads
/// block.
struct InputThread {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl InputThread {
    fn spawn(events: mpsc::Sender<Event>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let handle = std::thread::spawn({
            let stop = stop.clone();
            move || {
                while !stop.load(Ordering::Relaxed) {
                    match crossterm::event::poll(Duration::from_millis(100)) {
                        Ok(false) => {}
                        Ok(true) => match crossterm::event::read() {
                            Ok(event) => {
                                if events.blocking_send(event).is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "cannot read the terminal");
                                break;
                            }
                        },
                        Err(error) => {
                            tracing::warn!(%error, "cannot read the terminal");
                            break;
                        }
                    }
                }
            }
        });
        Self { stop, handle }
    }

    fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.handle.join();
    }
}
