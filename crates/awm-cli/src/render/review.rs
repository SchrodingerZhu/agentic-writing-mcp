//! Paper reviews: label, decision, ratings and the meta review.

use std::fmt::Write;

use awm_core::ReviewMode;
use awm_core::ReviewResult;
use awm_core::report::{Decision, Ratings, ReviewPass, ReviewText};

use super::{bold, indent};

pub fn review(result: &ReviewResult, color: bool) -> String {
    let mut out = format!("{}\n", bold(&result.label, color));
    let mode = match result.mode {
        ReviewMode::Fast => "fast",
        ReviewMode::Standard => "standard",
        ReviewMode::Best => "best",
    };
    let pass = match result.pass {
        ReviewPass::First => "first pass",
        ReviewPass::Final => "final",
    };
    let _ = write!(out, "Mode: {mode}, {pass}.");
    if let Some(decision) = result.decision {
        let decision = match decision {
            Decision::Accept => "accept",
            Decision::Reject => "reject",
        };
        let _ = write!(out, " Decision: {}.", bold(decision, color));
    }
    out.push('\n');
    if let Some(ratings) = ratings(&result.ratings) {
        let reviewers = result.reviews.len();
        if reviewers > 0 {
            let _ = writeln!(out, "Mean ratings of {reviewers} reviewers: {ratings}");
        } else {
            let _ = writeln!(out, "Ratings: {ratings}");
        }
    }

    out.push_str(&review_text(&result.meta_review, color));

    if !result.reviews.is_empty() {
        let _ = writeln!(out, "\n{}", bold("Reviewers", color));
        for (i, review) in result.reviews.iter().enumerate() {
            let ratings = ratings(&review.ratings).unwrap_or_else(|| "no ratings".into());
            let _ = writeln!(out, "  {}. {ratings}", i + 1);
        }
    }

    if !result.removed_sections.is_empty() {
        let _ = writeln!(out, "\n{}", bold("Sections not sent to the model", color));
        for section in &result.removed_sections {
            let _ = writeln!(
                out,
                "  {}  {} ({} tokens)",
                section.id, section.title, section.tokens
            );
        }
    }

    if !result.questions.is_empty() {
        let _ = writeln!(out, "\n{}", bold("Questions to answer", color));
        for question in &result.questions {
            let _ = writeln!(out, "  [{}] {}", question.id, question.text);
        }
    }
    out
}

fn review_text(review: &ReviewText, color: bool) -> String {
    let mut out = String::new();
    let fields = [
        ("Summary", &review.summary),
        ("Strengths", &review.strengths),
        ("Weaknesses", &review.weaknesses),
        ("Suggestions", &review.suggestions),
        ("Questions", &review.questions),
    ];
    let sections = fields
        .into_iter()
        .filter_map(|(heading, text)| Some((heading, text.as_deref()?)))
        .chain(
            review
                .other
                .iter()
                .map(|section| (section.heading.as_str(), section.text.as_str())),
        );
    for (heading, text) in sections {
        let _ = writeln!(
            out,
            "\n{}\n{}",
            bold(heading, color),
            indent(text.trim(), 2)
        );
    }
    out
}

/// The ratings that are set, such as `rating 6, soundness 3`.
fn ratings(ratings: &Ratings) -> Option<String> {
    let parts: Vec<String> = [
        ("rating", ratings.rating),
        ("soundness", ratings.soundness),
        ("presentation", ratings.presentation),
        ("contribution", ratings.contribution),
        ("confidence", ratings.confidence),
    ]
    .into_iter()
    .filter_map(|(name, value)| Some(format!("{name} {}", trim_number(value?))))
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// A number with at most two decimals and no trailing zeros.
fn trim_number(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use awm_core::{Question, REVIEW_LABEL};

    #[test]
    fn summary_leads_with_label() {
        let result = ReviewResult {
            label: REVIEW_LABEL.into(),
            mode: ReviewMode::Best,
            pass: ReviewPass::First,
            meta_review: ReviewText {
                summary: Some("The paper studies X.\n\nIt proposes Y.".into()),
                ..ReviewText::default()
            },
            reviews: vec![ReviewText::default(); 2],
            decision: Some(Decision::Reject),
            ratings: Ratings {
                rating: Some(5.25),
                soundness: Some(3.0),
                ..Ratings::default()
            },
            removed_sections: vec![],
            questions: vec![Question {
                id: "q1".into(),
                text: "How was Z measured?".into(),
            }],
            raw_text: None,
        };
        let out = review(&result, false);
        assert!(out.starts_with(&format!(
            "{REVIEW_LABEL}\nMode: best, first pass. Decision: reject.\n"
        )));
        assert!(out.contains("Mean ratings of 2 reviewers: rating 5.25, soundness 3\n"));
        assert!(out.contains("\nSummary\n  The paper studies X.\n\n  It proposes Y.\n"));
        assert!(out.contains("  1. no ratings\n"));
        assert!(out.contains("  [q1] How was Z measured?\n"));
    }
}
