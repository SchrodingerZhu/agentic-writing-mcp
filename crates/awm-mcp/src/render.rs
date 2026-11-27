//! Compact text renderings of tool results.
//!
//! The text is what an agent reads first. It summarizes the result: the most
//! important issues, spans or review sections. The full result is in the
//! structured content.

use std::fmt::Write;

use awm_core::report::{
    Decision, Ratings, ReviewPass, ReviewText, Severity, SlopReport, SteReport, TokenPage,
};
use awm_core::{ContextPlan, Job, JobError, JobResult, JobState, ReviewResult};

use crate::tools::{ANSWER_REVIEW_QUESTIONS, GET_JOB};

/// Issues listed in the text of an STE report.
const TOP_ISSUES: usize = 25;
/// Spans listed in the text of a slop report.
const TOP_SPANS: usize = 10;
/// Characters of quoted source text, such as a suspicious span.
const QUOTE_CHARS: usize = 240;
/// Characters of one review section.
const SECTION_CHARS: usize = 2000;

// `write!` to a `String` cannot fail, so its results are ignored throughout.

/// One line about the state of a job.
pub fn job_status(job: &Job) -> String {
    let mut text = format!("Job {} ({}): {}", job.id, job.kind, job.state.name());
    match &job.state {
        JobState::Running { node, progress } => {
            let _ = write!(text, " on {node}");
            if !progress.stage.is_empty() {
                let _ = write!(text, ", {}", progress.stage);
            }
            if progress.total > 0 {
                let _ = write!(text, " {}/{}", progress.done, progress.total);
            }
        }
        JobState::Completed { cached: true } => text.push_str(" (cached result)"),
        _ => {}
    }
    text
}

/// A job, its result if any, and what to do next.
pub fn job(job: &Job, tokens: Option<&TokenPage>) -> String {
    let mut text = job_status(job);
    text.push('\n');
    match &job.state {
        JobState::Queued | JobState::Running { .. } => {
            let _ = writeln!(
                text,
                "Call {GET_JOB} with job_id {} and wait_seconds to wait for the result.",
                job.id
            );
        }
        JobState::AwaitingInput { questions } => {
            if let Some(JobResult::Review(review)) = &job.result {
                text.push('\n');
                text.push_str(&self::review(review));
            }
            text.push_str("\nThe review asks these questions:\n");
            for question in questions {
                let _ = writeln!(text, "- [{}] {}", question.id, question.text);
            }
            let _ = writeln!(
                text,
                "\nAnswer them with {ANSWER_REVIEW_QUESTIONS} (one answer per question id), then \
                 call {GET_JOB} to wait for the final review."
            );
        }
        JobState::Failed(error) => text.push_str(&self::error(error)),
        JobState::Cancelled => {}
        JobState::Completed { .. } => match &job.result {
            Some(result) => {
                text.push('\n');
                text.push_str(&self::result(result, tokens));
            }
            None => text.push_str("The job has no result.\n"),
        },
    }
    text
}

pub fn result(result: &JobResult, tokens: Option<&TokenPage>) -> String {
    match result {
        JobResult::Ste(report) => ste(report),
        JobResult::Slop(report) => slop(report, tokens),
        JobResult::Review(review) => self::review(review),
    }
}

/// A failed job or request.
pub fn error(error: &JobError) -> String {
    let mut text = format!("Failed ({}): {}\n", error.code, error.message);
    if let Some(plan) = &error.context_plan {
        text.push('\n');
        text.push_str(&context_plan(plan));
    }
    text
}

pub fn ste(report: &SteReport) -> String {
    let mut text = String::new();
    let stats = &report.sentences;
    let _ = writeln!(
        text,
        "ASD-STE100 check: {} issues; {:.0}% of {} sentences have none.",
        report.issues.len(),
        report.compliant_share * 100.0,
        stats.count,
    );
    let _ = writeln!(
        text,
        "Sentences: {:.1} words on average, longest {}, {} over the length limit.",
        stats.mean_words, stats.max_words, stats.over_limit
    );
    if !report.rule_counts.is_empty() {
        text.push_str("Issues per rule:");
        for count in &report.rule_counts {
            let _ = write!(text, " {} ×{};", count.rule, count.count);
        }
        text.pop();
        text.push('\n');
    }

    let mut issues: Vec<_> = report.issues.iter().collect();
    // Errors first; the sort is stable, so text order is kept within a severity.
    issues.sort_by_key(|issue| match issue.severity {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Info => 2,
    });
    if !issues.is_empty() {
        text.push('\n');
    }
    for issue in issues.iter().take(TOP_ISSUES) {
        let _ = write!(
            text,
            "{}:{} [{} {}] {}",
            issue.span.line,
            issue.span.col,
            issue.rule,
            severity(issue.severity),
            issue.message
        );
        if !issue.alternatives.is_empty() {
            let _ = write!(text, " Use: {}.", issue.alternatives.join(", "));
        }
        if let Some(meaning) = &issue.meaning {
            let _ = write!(text, " Approved meaning: {meaning}.");
        }
        text.push('\n');
    }
    if issues.len() > TOP_ISSUES {
        let _ = writeln!(
            text,
            "… {} more issues in the structured result.",
            issues.len() - TOP_ISSUES
        );
    }
    text
}

fn severity(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

pub fn slop(report: &SlopReport, tokens: Option<&TokenPage>) -> String {
    let signals = &report.signals;
    let mut text = String::from(
        "Slop score (lower Binoculars, higher detector = more likely machine-generated):\n",
    );
    let binoculars = &signals.binoculars;
    let _ = writeln!(
        text,
        "- Binoculars {:.4} (thresholds: {:.4} low false-positive rate, {:.4} best accuracy{}): {}",
        binoculars.score,
        binoculars.thresholds.low_fpr,
        binoculars.thresholds.best_accuracy,
        if binoculars.thresholds.calibrated {
            ", calibrated"
        } else {
            ""
        },
        if binoculars.score < binoculars.thresholds.low_fpr {
            "likely machine-generated"
        } else if binoculars.score < binoculars.thresholds.best_accuracy {
            "possibly machine-generated"
        } else {
            "likely human-written"
        },
    );
    let detector = &signals.detector;
    let _ = writeln!(
        text,
        "- Detector {:.3} (threshold {:.3})",
        detector.probability, detector.threshold
    );
    let _ = writeln!(
        text,
        "- Marker phrases: {} ({:.1} per 1000 words)",
        signals.markers.count, signals.markers.per_thousand_words
    );

    if !report.top_spans.is_empty() {
        text.push_str("\nMost suspicious spans:\n");
    }
    for span in report.top_spans.iter().take(TOP_SPANS) {
        let _ = writeln!(
            text,
            "{}:{} score {:.2} “{}” — {}",
            span.span.line,
            span.span.col,
            span.score,
            quote(&span.text),
            span.reasons.join("; ")
        );
    }
    let _ = writeln!(
        text,
        "\n{} sentences are scored in the structured result.",
        report.sentences.len()
    );
    if let Some(page) = tokens {
        let end = page.offset + page.tokens.len();
        let _ = writeln!(
            text,
            "Per-token scores {}..{end} of {} are in the structured result.",
            page.offset, page.total
        );
        if end < page.total {
            let _ = writeln!(text, "Call {GET_JOB} with token_offset {end} for more.");
        }
    }
    text
}

pub fn review(review: &ReviewResult) -> String {
    let mut text = format!("{}\n", review.label);
    let _ = write!(text, "Mode: {}", mode(review));
    if let Some(decision) = review.decision {
        let _ = write!(
            text,
            "; decision: {}",
            match decision {
                Decision::Accept => "accept",
                Decision::Reject => "reject",
            }
        );
    }
    text.push('\n');
    if let Some(line) = ratings(&review.ratings) {
        let _ = writeln!(text, "Mean ratings: {line}");
    }
    if review.pass == ReviewPass::First {
        text.push_str("This is the first pass; the final review needs the answers.\n");
    }
    text.push_str("\nMeta review\n");
    review_text(&mut text, &review.meta_review);
    if !review.reviews.is_empty() {
        let _ = writeln!(
            text,
            "\n{} simulated reviews are in the structured result.",
            review.reviews.len()
        );
    }
    if !review.removed_sections.is_empty() {
        text.push_str("\nNot sent to the model:");
        for section in &review.removed_sections {
            let _ = write!(text, " {} ({} tokens);", section.title, section.tokens);
        }
        text.pop();
        text.push('\n');
    }
    text
}

fn mode(review: &ReviewResult) -> &'static str {
    match review.mode {
        awm_core::ReviewMode::Fast => "fast",
        awm_core::ReviewMode::Standard => "standard",
        awm_core::ReviewMode::Best => "best",
    }
}

fn review_text(text: &mut String, review: &ReviewText) {
    let sections = [
        ("Summary", &review.summary),
        ("Strengths", &review.strengths),
        ("Weaknesses", &review.weaknesses),
        ("Suggestions", &review.suggestions),
        ("Questions", &review.questions),
    ];
    for (heading, body) in sections {
        if let Some(body) = body {
            let _ = writeln!(
                text,
                "## {heading}\n{}",
                truncate(body.trim(), SECTION_CHARS)
            );
        }
    }
}

fn ratings(ratings: &Ratings) -> Option<String> {
    let fields = [
        ("soundness", ratings.soundness),
        ("presentation", ratings.presentation),
        ("contribution", ratings.contribution),
        ("rating", ratings.rating),
        ("confidence", ratings.confidence),
    ];
    let parts: Vec<_> = fields
        .into_iter()
        .filter_map(|(name, value)| value.map(|value| format!("{name} {value:.2}")))
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

pub fn context_plan(plan: &ContextPlan) -> String {
    let mut text = format!(
        "The paper needs {} tokens; the budget is {}.",
        plan.total, plan.budget
    );
    if plan.overflow > 0 {
        let _ = write!(text, " It is {} tokens over.", plan.overflow);
    }
    text.push_str("\n\nid | kind | tokens | title\n");
    for section in &plan.sections {
        let _ = writeln!(
            text,
            "{} | {} | {} | {}",
            section.id,
            kind(section.kind),
            section.tokens,
            section.title
        );
    }
    if !plan.suggested_cuts.is_empty() {
        let _ = writeln!(
            text,
            "\nSuggested cuts, most useful first: {}. Resubmit with these ids in \
             exclude_sections, or in replace_sections with condensed text.",
            plan.suggested_cuts.join(", ")
        );
    }
    text
}

fn kind(kind: awm_core::report::SectionKind) -> &'static str {
    use awm_core::report::SectionKind;
    match kind {
        SectionKind::Body => "body",
        SectionKind::Appendix => "appendix",
        SectionKind::References => "references",
        SectionKind::Acknowledgments => "acknowledgments",
        SectionKind::RelatedWork => "related work",
    }
}

pub fn job_list(jobs: &[Job]) -> String {
    if jobs.is_empty() {
        return "No jobs.\n".into();
    }
    let mut text = String::new();
    for job in jobs {
        let _ = writeln!(text, "{} (created {})", job_status(job), job.created_at);
    }
    text
}

fn quote(text: &str) -> String {
    truncate(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        QUOTE_CHARS,
    )
}

/// The first `max` characters of `text`, with an ellipsis when cut.
fn truncate(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_counts_characters() {
        assert_eq!(truncate("héllo", 2), "hé…");
        assert_eq!(truncate("héllo", 5), "héllo");
    }
}
