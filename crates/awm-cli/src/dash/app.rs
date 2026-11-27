//! Dashboard state and key handling.

use std::time::Instant;

use awm_core::{ClusterSnapshot, Job, JobId, JobKind, NodeAction, NodeStatus, WorkerRole};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::TableState;

/// News from the task that watches the cluster.
pub enum Feed {
    Snapshot(Box<ClusterSnapshot>),
    Lost(String),
}

/// Work that the dashboard hands to a background task.
pub enum Request {
    SetNode {
        node: String,
        role: WorkerRole,
        action: NodeAction,
    },
    Cancel(JobId),
    Submit {
        kind: JobKind,
        path: String,
    },
    Detail(JobId),
}

/// What a background task reports back.
pub enum Outcome {
    Message(String),
    Error(String),
    Detail { id: JobId, text: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Nodes,
    Jobs,
}

pub struct SubmitDialog {
    pub kind: JobKind,
    pub path: String,
}

pub struct Detail {
    pub id: JobId,
    /// The rendered job; `None` while it loads.
    pub text: Option<String>,
    pub scroll: u16,
}

pub enum Mode {
    Normal,
    /// Typing the job filter.
    Filter,
    Submit(SubmitDialog),
    Detail(Detail),
}

pub struct Status {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

pub struct App {
    pub snapshot: Option<ClusterSnapshot>,
    /// Why the cluster view is not live, if it is not.
    pub lost: Option<String>,
    pub focus: Focus,
    pub nodes: TableState,
    pub jobs: TableState,
    pub filter: String,
    pub mode: Mode,
    pub status: Option<Status>,
    pub quit: bool,
}

impl App {
    pub fn new() -> Self {
        Self {
            snapshot: None,
            lost: None,
            focus: Focus::Nodes,
            nodes: TableState::default().with_selected(Some(0)),
            jobs: TableState::default().with_selected(Some(0)),
            filter: String::new(),
            mode: Mode::Normal,
            status: None,
            quit: false,
        }
    }

    pub fn node_list(&self) -> &[NodeStatus] {
        self.snapshot.as_ref().map_or(&[], |s| &s.nodes)
    }

    /// Jobs that match the filter, in snapshot order.
    pub fn visible_jobs(&self) -> Vec<&Job> {
        let filter = self.filter.to_lowercase();
        self.snapshot
            .iter()
            .flat_map(|s| &s.jobs)
            .filter(|job| filter.is_empty() || job_matches(job, &filter))
            .collect()
    }

    fn selected_node(&self) -> Option<&NodeStatus> {
        self.node_list().get(self.nodes.selected()?)
    }

    fn selected_job(&self) -> Option<JobId> {
        Some(self.visible_jobs().get(self.jobs.selected()?)?.id)
    }

    pub fn on_feed(&mut self, feed: Feed) {
        match feed {
            Feed::Snapshot(snapshot) => {
                self.snapshot = Some(*snapshot);
                self.lost = None;
                self.clamp_selection();
            }
            Feed::Lost(reason) => self.lost = Some(reason),
        }
    }

    pub fn on_outcome(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Message(text) => self.set_status(text, false),
            Outcome::Error(text) => self.set_status(text, true),
            Outcome::Detail { id, text } => {
                if let Mode::Detail(detail) = &mut self.mode
                    && detail.id == id
                {
                    detail.text = Some(text);
                }
            }
        }
    }

    fn set_status(&mut self, text: String, error: bool) {
        self.status = Some(Status {
            text,
            error,
            at: Instant::now(),
        });
    }

    fn clamp_selection(&mut self) {
        let clamp = |state: &mut TableState, len: usize| {
            let selected = state.selected().unwrap_or(0).min(len.saturating_sub(1));
            state.select(Some(selected));
        };
        let nodes = self.node_list().len();
        let jobs = self.visible_jobs().len();
        clamp(&mut self.nodes, nodes);
        clamp(&mut self.jobs, jobs);
    }

    /// Handles a terminal event; returns work for a background task.
    pub fn on_event(&mut self, event: Event) -> Option<Request> {
        let Event::Key(key) = event else {
            return None;
        };
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return None;
        }
        match &mut self.mode {
            Mode::Normal => self.on_normal_key(key),
            Mode::Filter => {
                match key.code {
                    KeyCode::Enter => self.mode = Mode::Normal,
                    KeyCode::Esc => {
                        self.filter.clear();
                        self.mode = Mode::Normal;
                    }
                    KeyCode::Backspace => {
                        self.filter.pop();
                    }
                    KeyCode::Char(c) => self.filter.push(c),
                    _ => {}
                }
                self.clamp_selection();
                None
            }
            Mode::Submit(dialog) => match key.code {
                KeyCode::Esc => {
                    self.mode = Mode::Normal;
                    None
                }
                KeyCode::Tab | KeyCode::Right => {
                    dialog.kind = next_kind(dialog.kind, 1);
                    None
                }
                KeyCode::BackTab | KeyCode::Left => {
                    dialog.kind = next_kind(dialog.kind, JobKind::ALL.len() - 1);
                    None
                }
                KeyCode::Backspace => {
                    dialog.path.pop();
                    None
                }
                KeyCode::Char(c) => {
                    dialog.path.push(c);
                    None
                }
                KeyCode::Enter if !dialog.path.trim().is_empty() => {
                    let request = Request::Submit {
                        kind: dialog.kind,
                        path: dialog.path.trim().to_owned(),
                    };
                    self.mode = Mode::Normal;
                    Some(request)
                }
                _ => None,
            },
            Mode::Detail(detail) => {
                match key.code {
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.mode = Mode::Normal,
                    KeyCode::Down | KeyCode::Char('j') => {
                        detail.scroll = detail.scroll.saturating_add(1)
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        detail.scroll = detail.scroll.saturating_sub(1)
                    }
                    KeyCode::PageDown | KeyCode::Char(' ') => {
                        detail.scroll = detail.scroll.saturating_add(20);
                    }
                    KeyCode::PageUp => detail.scroll = detail.scroll.saturating_sub(20),
                    KeyCode::Home => detail.scroll = 0,
                    _ => {}
                }
                None
            }
        }
    }

    fn on_normal_key(&mut self, key: KeyEvent) -> Option<Request> {
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Nodes => Focus::Jobs,
                    Focus::Jobs => Focus::Nodes,
                };
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Char('/') => self.mode = Mode::Filter,
            KeyCode::Esc => self.filter.clear(),
            KeyCode::Char('s') => {
                self.mode = Mode::Submit(SubmitDialog {
                    kind: JobKind::Ste,
                    path: String::new(),
                });
            }
            KeyCode::Char('p') => {
                return self.node_request(NodeAction::Pause {
                    until: None,
                    now: false,
                });
            }
            KeyCode::Char('r') => return self.node_request(NodeAction::Resume),
            KeyCode::Char('d') => return self.node_request(NodeAction::Drain),
            KeyCode::Char('c') => match self.selected_job() {
                Some(id) => return Some(Request::Cancel(id)),
                None => self.set_status("No job selected.".into(), true),
            },
            KeyCode::Enter => match self.selected_job() {
                Some(id) => {
                    self.mode = Mode::Detail(Detail {
                        id,
                        text: None,
                        scroll: 0,
                    });
                    return Some(Request::Detail(id));
                }
                None => self.set_status("No job selected.".into(), true),
            },
            _ => {}
        }
        None
    }

    fn node_request(&mut self, action: NodeAction) -> Option<Request> {
        let Some(node) = self.selected_node() else {
            self.set_status("No worker selected.".into(), true);
            return None;
        };
        Some(Request::SetNode {
            node: node.node.clone(),
            role: node.role,
            action,
        })
    }

    fn move_selection(&mut self, delta: isize) {
        let (state, len) = match self.focus {
            Focus::Nodes => {
                let len = self.node_list().len();
                (&mut self.nodes, len)
            }
            Focus::Jobs => {
                let len = self.visible_jobs().len();
                (&mut self.jobs, len)
            }
        };
        if len == 0 {
            return;
        }
        let current = state.selected().unwrap_or(0) as isize;
        state.select(Some((current + delta).clamp(0, len as isize - 1) as usize));
    }
}

fn next_kind(kind: JobKind, step: usize) -> JobKind {
    let index = JobKind::ALL.iter().position(|&k| k == kind).unwrap_or(0);
    JobKind::ALL[(index + step) % JobKind::ALL.len()]
}

fn job_matches(job: &Job, filter: &str) -> bool {
    let node = match &job.state {
        awm_core::JobState::Running { node, .. } => node.as_str(),
        _ => "",
    };
    [
        job.id.to_string().as_str(),
        job.kind.as_str(),
        job.state.name(),
        &job.owner.to_string(),
        node,
    ]
    .iter()
    .any(|field| field.to_lowercase().contains(filter))
}
