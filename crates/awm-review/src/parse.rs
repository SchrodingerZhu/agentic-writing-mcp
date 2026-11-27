//! Parses DeepReviewer output.
//!
//! The model writes its meta review inside `\boxed_review{ ... \n}` and the
//! simulated reviewers inside `\boxed_simreviewers{ ... \n}`, one
//! `## Reviewer N` part each. Inside a review, every field starts with a
//! `## Name:` heading line. Best mode's first pass asks its questions inside
//! `\boxed_questions{...}`.

use std::sync::LazyLock;

use awm_core::report::{Decision, Ratings, ReviewPass, ReviewResult, ReviewSection, ReviewText};
use awm_core::{REVIEW_LABEL, ReviewMode};
use regex::Regex;

use crate::{Result, ReviewError};

/// Parses the `\boxed_review{}` and `\boxed_simreviewers{}` blocks, the
/// `## Section:` headings and the decision of `raw` into a labelled result.
/// A final pass must have one of the two blocks. The result has no removed
/// sections and no questions; the caller adds them.
pub fn parse(raw: &str, mode: ReviewMode, pass: ReviewPass) -> Result<ReviewResult> {
    let parsed = parse_review(raw);
    if pass == ReviewPass::Final
        && !parsed.has_review_block
        && parsed.reviews.is_empty()
        && parsed.meta_review.summary.is_none()
    {
        return Err(ReviewError::Parse(
            "the output has neither a review nor simulated reviewers".into(),
        ));
    }
    Ok(ReviewResult {
        label: REVIEW_LABEL.to_owned(),
        mode,
        pass,
        ratings: mean_ratings(&parsed.reviews),
        meta_review: parsed.meta_review,
        reviews: parsed.reviews,
        decision: parsed.decision,
        removed_sections: Vec::new(),
        questions: Vec::new(),
        raw_text: Some(raw.to_owned()),
    })
}

/// The structured content of one model output.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedReview {
    pub meta_review: ReviewText,
    pub reviews: Vec<ReviewText>,
    pub decision: Option<Decision>,
    /// Whether the output has a `\boxed_review{...}` block.
    pub has_review_block: bool,
}

impl ParsedReview {
    /// Parts of a complete review that the output lacks; empty when the
    /// output parsed cleanly.
    pub fn missing_parts(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if !self.has_review_block {
            missing.push("review block");
        }
        if self.meta_review.summary.is_none() {
            missing.push("summary");
        }
        if self.meta_review.ratings.rating.is_none() {
            missing.push("rating");
        }
        if self.decision.is_none() {
            missing.push("decision");
        }
        missing
    }
}

/// Parses a review from model output. Missing parts stay empty.
pub fn parse_review(output: &str) -> ParsedReview {
    let normalized = normalize_headings(output);
    let output: &str = &normalized;
    let meta_block = boxed_block(output, "boxed_review");
    let mut parsed = ParsedReview {
        has_review_block: meta_block.is_some(),
        ..ParsedReview::default()
    };
    if let Some(block) = meta_block {
        let (review, decision) = parse_fields(block);
        parsed.meta_review = review;
        parsed.decision = decision;
    }
    if parsed.decision.is_none() {
        // The decision may also follow the review block.
        parsed.decision = (2..=4)
            .flat_map(|level| fields_at(output, level))
            .filter(|(name, _)| name.eq_ignore_ascii_case("decision"))
            .filter_map(|(_, text)| parse_decision(text))
            .last();
    }
    let sim_block = boxed_block(output, "boxed_simreviewers");
    let mut parts = sim_block.map(reviewer_sections).unwrap_or_default();
    if parts.is_empty() {
        // The model sometimes writes the reviewers before the blocks and puts
        // its self-verification into `\boxed_simreviewers{}`.
        let first_block = ["\\boxed_simreviewers{", "\\boxed_review{"]
            .iter()
            .filter_map(|marker| output.find(marker))
            .min()
            .unwrap_or(output.len());
        parts = reviewer_sections(&output[..first_block]);
    }
    if parts.is_empty()
        && let Some(block) = sim_block.filter(|block| !block.trim().is_empty())
    {
        parts.push(block);
    }
    parsed.reviews = parts.into_iter().map(|part| parse_fields(part).0).collect();
    if !parsed.has_review_block && parsed.reviews.is_empty() {
        // The model sometimes leaves out the opening `\boxed_review{` (it
        // still writes the closing brace) and writes the fields directly.
        let (review, decision) = parse_fields(output.trim_end().trim_end_matches('}'));
        if review.summary.is_some() {
            parsed.meta_review = review;
            parsed.decision = parsed.decision.or(decision);
        }
    }
    parsed
}

/// The content of the last `\name{...}` block. The block ends at the first
/// line that starts with `}`, as in the reference implementation, or at the
/// end of the output when generation stopped inside the block.
pub(crate) fn boxed_block<'a>(output: &'a str, name: &str) -> Option<&'a str> {
    let marker = format!("\\{name}{{");
    let start = output.rfind(&marker)? + marker.len();
    let rest = &output[start..];
    let end = rest
        .find("\n}")
        .or_else(|| (!rest.contains('\n')).then(|| rest.find('}')).flatten())
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Names of the fields that the model writes.
const FIELD_NAMES: [&str; 11] = [
    "summary",
    "soundness",
    "presentation",
    "contribution",
    "strengths",
    "weaknesses",
    "suggestions",
    "questions",
    "rating",
    "confidence",
    "decision",
];

/// A heading line `#…# Name`, with an optional colon and text after it.
static FIELD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^(#{2,4})[ \t]+([A-Za-z][A-Za-z ]{0,40}?)[ \t]*(?::[ \t]*(.*))?$").unwrap()
});

/// Fields of a review: each heading line with the text up to the next
/// heading of the same or a higher level. The meta review writes
/// `## Name:`, the simulated reviewers `### Name`; the level of the first
/// heading with a known field name is taken as the level of all fields, so
/// deeper headings stay part of the text.
pub(crate) fn fields(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let level = FIELD
        .captures_iter(text)
        .find(|c| FIELD_NAMES.iter().any(|n| c[2].eq_ignore_ascii_case(n)))
        .map_or(2, |c| c[1].len());
    fields_at(text, level)
}

/// Fields whose headings have exactly `level` hashes.
fn fields_at(text: &str, level: usize) -> impl Iterator<Item = (&str, &str)> {
    static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(#+)[ \t]").unwrap());
    FIELD
        .captures_iter(text)
        .filter(move |c| c[1].len() == level)
        .map(move |captures| {
            let name = captures.get(2).expect("group 2 always matches").as_str();
            let start = captures
                .get(3)
                .map_or_else(|| captures.get(0).expect("group 0").end(), |m| m.start());
            let rest = &text[start..];
            let end = HEADING
                .captures_iter(rest)
                .find(|c| c[1].len() <= level)
                .map_or(rest.len(), |c| c.get(0).expect("group 0").start());
            (name, strip_separator(rest[..end].trim()))
        })
}

/// Drops the `**********` line that the model puts between reviewers.
fn strip_separator(text: &str) -> &str {
    match text.rsplit_once('\n') {
        Some((head, last)) if last.trim().len() >= 3 && last.trim().chars().all(|c| c == '*') => {
            head.trim_end()
        }
        None if text.len() >= 3 && text.chars().all(|c| c == '*') => "",
        _ => text,
    }
}

fn parse_fields(text: &str) -> (ReviewText, Option<Decision>) {
    let mut review = ReviewText::default();
    let mut decision = None;
    for (name, body) in fields(text) {
        let slot = match name.to_ascii_lowercase().as_str() {
            "summary" => Some(&mut review.summary),
            "strengths" => Some(&mut review.strengths),
            "weaknesses" => Some(&mut review.weaknesses),
            "suggestions" => Some(&mut review.suggestions),
            "questions" => Some(&mut review.questions),
            _ => None,
        };
        if let Some(slot) = slot {
            *slot = Some(body.to_owned());
            continue;
        }
        let rating = rating_slot(&mut review.ratings, name);
        if let Some(rating) = rating
            && let Some(value) = first_number(body)
        {
            *rating = Some(value);
            continue;
        }
        if name.eq_ignore_ascii_case("decision")
            && let Some(value) = parse_decision(body)
        {
            decision = Some(value);
            continue;
        }
        review.other.push(ReviewSection {
            heading: name.to_owned(),
            text: body.to_owned(),
        });
    }
    (review, decision)
}

fn rating_slot<'a>(ratings: &'a mut Ratings, name: &str) -> Option<&'a mut Option<f64>> {
    match name.to_ascii_lowercase().as_str() {
        "soundness" => Some(&mut ratings.soundness),
        "presentation" => Some(&mut ratings.presentation),
        "contribution" => Some(&mut ratings.contribution),
        "rating" => Some(&mut ratings.rating),
        "confidence" => Some(&mut ratings.confidence),
        _ => None,
    }
}

fn first_number(text: &str) -> Option<f64> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)?").unwrap());
    NUMBER.find(text)?.as_str().parse().ok()
}

/// Whichever of "accept" and "reject" comes first in the text.
fn parse_decision(text: &str) -> Option<Decision> {
    let lower = text.to_lowercase();
    match (lower.find("accept"), lower.find("reject")) {
        (Some(a), Some(r)) if r < a => Some(Decision::Reject),
        (Some(_), _) => Some(Decision::Accept),
        (None, Some(_)) => Some(Decision::Reject),
        (None, None) => None,
    }
}

/// Splits the simulated reviewers' block at its `## Reviewer N` lines. Text
/// before the first such line is not part of any review.
/// The sections of `text` under `Reviewer N` headings; empty when there are
/// none.
fn reviewer_sections(text: &str) -> Vec<&str> {
    static REVIEWER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^#{1,4}[ \t]+\**Reviewer[ \t]+\d+\**[^\n]*$").unwrap());
    let starts: Vec<_> = REVIEWER.find_iter(text).collect();
    starts
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let end = starts.get(i + 1).map_or(text.len(), |next| next.start());
            &text[m.end()..end]
        })
        .collect()
}

/// The model sometimes writes headings with `%%` instead of `##`; read them
/// as `##`.
fn normalize_headings(output: &str) -> std::borrow::Cow<'_, str> {
    static PERCENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^%%([ \t])").unwrap());
    PERCENT.replace_all(output, "##$1")
}

/// Mean ratings of the simulated reviewers; each mean skips reviewers
/// without that rating.
fn mean_ratings(reviews: &[ReviewText]) -> Ratings {
    let mean = |field: fn(&Ratings) -> Option<f64>| {
        let values: Vec<f64> = reviews.iter().filter_map(|r| field(&r.ratings)).collect();
        (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
    };
    Ratings {
        soundness: mean(|r| r.soundness),
        presentation: mean(|r| r.presentation),
        contribution: mean(|r| r.contribution),
        rating: mean(|r| r.rating),
        confidence: mean(|r| r.confidence),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic output in the model's format, about a made-up paper.
    const STANDARD: &str = r"Let me read the paper carefully. The method claims a 2x speedup.

\boxed_simreviewers{
## Reviewer 1

### Summary

The paper proposes a cache for widgets.

### Soundness

3.0

### Presentation

2.5

### Contribution

2.0

### Strengths

- Simple idea.
#### Detail
- Clear figures.

### Weaknesses

- Small benchmark.

### Suggestions

Add a larger benchmark.

### Questions

1. Why only one dataset?

### Rating

5.0

### Confidence

4.0

**********

## Reviewer 2

## Summary:

A widget cache.

## Soundness:

2.0

## Rating:

3

## Confidence:

3.0
}

Now I verify each weakness.

\boxed_review{
## Summary:

A widget cache with a 2x speedup on one benchmark.

## Strengths:

Simple.

## Weaknesses:

Narrow evaluation.

## Soundness:

2.5

## Rating:

4.0

## Ethics Review:

None needed.

## Decision:

Reject
}";

    #[test]
    fn parses_reviewers_and_meta_review() {
        let parsed = parse_review(STANDARD);
        assert!(parsed.missing_parts().is_empty());
        assert_eq!(parsed.decision, Some(Decision::Reject));

        let meta = &parsed.meta_review;
        assert_eq!(
            meta.summary.as_deref(),
            Some("A widget cache with a 2x speedup on one benchmark.")
        );
        assert_eq!(meta.ratings.rating, Some(4.0));
        assert_eq!(meta.ratings.soundness, Some(2.5));
        assert_eq!(
            meta.other,
            [ReviewSection {
                heading: "Ethics Review".into(),
                text: "None needed.".into()
            }]
        );

        assert_eq!(parsed.reviews.len(), 2);
        let first = &parsed.reviews[0];
        assert_eq!(
            first.strengths.as_deref(),
            Some("- Simple idea.\n#### Detail\n- Clear figures.")
        );
        assert_eq!(first.questions.as_deref(), Some("1. Why only one dataset?"));
        assert_eq!(
            first.ratings,
            Ratings {
                soundness: Some(3.0),
                presentation: Some(2.5),
                contribution: Some(2.0),
                rating: Some(5.0),
                confidence: Some(4.0),
            }
        );
        assert_eq!(parsed.reviews[1].ratings.rating, Some(3.0));
        assert_eq!(parsed.reviews[1].weaknesses, None);
    }

    #[test]
    fn fast_mode_and_truncated_output() {
        let fast = "\\boxed_review{\n## Summary:\n\nShort.\n\n## Rating:\n\n6: above threshold\n\n\
                    ## Decision:\n\nAccept (poster)\n}\n";
        let parsed = parse_review(fast);
        assert!(parsed.reviews.is_empty());
        assert_eq!(parsed.meta_review.ratings.rating, Some(6.0));
        assert_eq!(parsed.decision, Some(Decision::Accept));

        let truncated = "\\boxed_review{\n## Summary:\n\nCut off mid";
        let parsed = parse_review(truncated);
        assert_eq!(parsed.meta_review.summary.as_deref(), Some("Cut off mid"));
        assert_eq!(parsed.missing_parts(), ["rating", "decision"]);

        assert_eq!(
            parse_review("no structure").missing_parts(),
            ["review block", "summary", "rating", "decision"]
        );
    }

    #[test]
    fn decision_after_the_review_block() {
        let output = "\\boxed_review{\n## Summary:\n\nS.\n}\n\n## Decision:\n\nReject\n";
        assert_eq!(parse_review(output).decision, Some(Decision::Reject));
    }

    #[test]
    fn labelled_result_with_mean_ratings() {
        let result = parse(STANDARD, ReviewMode::Standard, ReviewPass::Final).unwrap();
        assert_eq!(result.label, REVIEW_LABEL);
        assert_eq!(result.ratings.rating, Some(4.0));
        assert_eq!(result.ratings.presentation, Some(2.5));
        assert_eq!(result.raw_text.as_deref(), Some(STANDARD));
        assert!(parse("no review", ReviewMode::Fast, ReviewPass::Final).is_err());
        assert!(parse("questions only", ReviewMode::Best, ReviewPass::First).is_ok());
    }

    #[test]
    fn fields_without_the_review_block_still_parse() {
        let output = "I will write the review now.\n\n## Summary:\n\nA short summary.\n\n\
                      ## Rating:\n\n3: reject\n\n## Decision:\n\nReject\n}";
        let result = parse(output, ReviewMode::Fast, ReviewPass::Final).unwrap();
        assert_eq!(
            result.meta_review.summary.as_deref(),
            Some("A short summary.")
        );
        assert_eq!(result.meta_review.ratings.rating, Some(3.0));
        assert_eq!(result.decision, Some(Decision::Reject));
    }

    #[test]
    fn reviewers_before_the_blocks_are_found() {
        let output = "Thinking first.\n\n%% Reviewer 1\n\n%% Summary\n\nFirst view.\n\n\
                      %% Rating\n\n6\n\n%% Reviewer 2\n\n## Summary\n\nSecond view.\n\n\
                      ## Rating\n\n4\n\n## Reviewer 3\n\n### Summary\n\nThird view.\n\n\
                      ### Rating\n\n5\n\n\\boxed_simreviewers{\n## Checking the weaknesses\n\nAll hold.\n}\n\n\
                      \\boxed_review{\n## Summary:\n\nMeta.\n\n## Rating:\n\n5\n\n## Decision:\n\nAccept\n}";
        let result = parse(output, ReviewMode::Standard, ReviewPass::Final).unwrap();
        let summaries: Vec<_> = result
            .reviews
            .iter()
            .map(|r| r.summary.as_deref())
            .collect();
        assert_eq!(
            summaries,
            [
                Some("First view."),
                Some("Second view."),
                Some("Third view.")
            ]
        );
        assert_eq!(result.ratings.rating, Some(5.0));
        assert_eq!(result.meta_review.summary.as_deref(), Some("Meta."));
        assert_eq!(result.decision, Some(Decision::Accept));
    }
}
