//! Jobs: one-line states, the job list, and a job with its result.

use std::fmt::Write;

use awm_core::{ContextPlan, Job, JobError, JobResult, JobState};
use crossterm::style::Color;
use jiff::Timestamp;

use super::{Table, age, bold, paint, percent};

/// The state in a few words, such as `running on n1: scoring 3/10 (30%)`.
pub fn state_summary(state: &JobState) -> String {
    match state {
        JobState::Queued => "queued".into(),
        JobState::Running { node, progress } => {
            let mut text = format!("running on {node}");
            if !progress.stage.is_empty() {
                let _ = write!(text, ": {}", progress.stage);
            }
            if let Some(fraction) = progress.fraction() {
                let _ = write!(
                    text,
                    " {}/{} ({})",
                    progress.done,
                    progress.total,
                    percent(fraction)
                );
            }
            text
        }
        JobState::AwaitingInput { questions } => {
            format!("awaiting answers to {} questions", questions.len())
        }
        JobState::Completed { cached: true } => "completed (cached)".into(),
        JobState::Completed { cached: false } => "completed".into(),
        JobState::Failed(error) => format!("failed: {error}"),
        JobState::Cancelled => "cancelled".into(),
    }
}

fn state_color(state: &JobState) -> Color {
    match state {
        JobState::Queued => Color::Grey,
        JobState::Running { .. } => Color::Blue,
        JobState::AwaitingInput { .. } => Color::Magenta,
        JobState::Completed { .. } => Color::Green,
        JobState::Failed(_) => Color::Red,
        JobState::Cancelled => Color::DarkYellow,
    }
}

pub fn jobs_table(jobs: &[Job], now: Timestamp, show_owner: bool) -> String {
    let mut header = vec!["ID", "KIND", "STATE", "CREATED"];
    if show_owner {
        header.push("OWNER");
    }
    let mut table = Table::new(header);
    for job in jobs {
        let mut row = vec![
            job.id.to_string(),
            job.kind.to_string(),
            state_summary(&job.state),
            age(now, job.created_at),
        ];
        if show_owner {
            row.push(job.owner.to_string());
        }
        table.row(row);
    }
    table.render()
}

/// A job with its result. `source` is the submitted text, when known, to show
/// results in their source lines.
pub fn job(job: &Job, source: Option<&str>, color: bool, now: Timestamp) -> String {
    let mut out = format!(
        "{} {}  {}\n",
        bold(&format!("{} job", job.kind), color),
        job.id,
        paint(&state_summary(&job.state), state_color(&job.state), color),
    );
    let _ = writeln!(
        out,
        "Owner {}, created {}, updated {}.",
        job.owner,
        age(now, job.created_at),
        age(now, job.updated_at)
    );
    if let JobState::Failed(error) = &job.state {
        out.push_str(&failure(error));
    }
    if let Some(result) = &job.result {
        out.push('\n');
        out.push_str(&match result {
            JobResult::Ste(report) => super::ste_report(report, source, color),
            JobResult::Slop(report) => super::slop_report(report, source, color),
            JobResult::Review(review) => super::review(review, color),
        });
    }
    out
}

fn failure(error: &JobError) -> String {
    let mut out = String::new();
    if error.is_retryable() {
        out.push_str("The error is temporary; submitting again may succeed.\n");
    }
    if let Some(plan) = &error.context_plan {
        let _ = write!(out, "\n{}", context_plan(plan));
    }
    out
}

/// A paper's sections with their token counts, and the cuts that would make
/// it fit.
fn context_plan(plan: &ContextPlan) -> String {
    let mut out = format!(
        "The paper needs {} tokens; the budget is {}",
        plan.total, plan.budget
    );
    if plan.overflow > 0 {
        let _ = write!(out, ", {} over.\n\n", plan.overflow);
    } else {
        out.push_str(".\n\n");
    }
    let mut table = Table::new(["SECTION", "KIND", "TOKENS", "TITLE"]);
    for section in &plan.sections {
        let kind = serde_json::to_value(section.kind)
            .ok()
            .and_then(|value| value.as_str().map(|s| s.replace('_', " ")))
            .unwrap_or_default();
        table.row([
            section.id.clone(),
            kind,
            section.tokens.to_string(),
            section.title.clone(),
        ]);
    }
    out.push_str(&table.render());
    if !plan.suggested_cuts.is_empty() {
        let _ = writeln!(
            out,
            "\nSuggested cuts, most useful first: {}.\nLeave a section out with --exclude SECTION, or condense it with --replace SECTION=FILE.",
            plan.suggested_cuts.join(", ")
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use awm_core::report::{PlannedSection, SectionKind};
    use awm_core::{ErrorCode, JobId, JobKind, Principal, Progress};

    #[test]
    fn states() {
        let running = JobState::Running {
            node: "n1".into(),
            progress: Progress::new("scoring", 3, 10),
        };
        assert_eq!(state_summary(&running), "running on n1: scoring 3/10 (30%)");
        let failed = JobState::Failed(JobError::new(ErrorCode::Timeout, "took too long"));
        assert_eq!(state_summary(&failed), "failed: timeout: took too long");
    }

    #[test]
    fn failed_review_shows_plan() {
        let plan = ContextPlan {
            sections: vec![PlannedSection {
                id: "s3".into(),
                title: "Related Work".into(),
                kind: SectionKind::RelatedWork,
                tokens: 900,
            }],
            budget: 500,
            total: 900,
            overflow: 400,
            suggested_cuts: vec!["s3".into()],
        };
        let now = Timestamp::from_second(1_000).unwrap();
        let job = Job {
            id: JobId::new(),
            kind: JobKind::Review,
            owner: Principal::new("u", "h"),
            created_at: Timestamp::from_second(880).unwrap(),
            updated_at: now,
            state: JobState::Failed(JobError::context_too_long(plan)),
            result: None,
        };
        let out = super::job(&job, None, false, now);
        assert!(out.contains("Owner u@h, created 2m ago, updated 0s ago.\n"));
        assert!(out.contains("The paper needs 900 tokens; the budget is 500, 400 over."));
        assert!(out.contains("s3       related work  900     Related Work\n"));
        assert!(out.contains("Suggested cuts, most useful first: s3."));
    }
}
