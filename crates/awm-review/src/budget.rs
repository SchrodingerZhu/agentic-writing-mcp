//! Token counts and the context budget.

use std::path::Path;

use awm_core::report::{PlannedSection, ReviewPass, SectionKind};
use awm_core::{ContextPlan, ReviewMode};

use crate::sections::{self, Section};
use crate::{Result, ReviewError};

/// Counts tokens with the model's `tokenizer.json`.
pub struct TokenCounter {
    tokenizer: tokenizers::Tokenizer,
}

impl TokenCounter {
    pub fn from_file(path: &Path) -> Result<Self> {
        let tokenizer = tokenizers::Tokenizer::from_file(path)
            .map_err(|error| ReviewError::Tokenizer(format!("{}: {error}", path.display())))?;
        Ok(Self::new(tokenizer))
    }

    pub fn new(tokenizer: tokenizers::Tokenizer) -> Self {
        Self { tokenizer }
    }

    /// Tokens of `text`, with special tokens in the text recognized and none
    /// added around it.
    pub fn count(&self, text: &str) -> Result<u32> {
        let encoding = self
            .tokenizer
            .encode_fast(text, false)
            .map_err(|error| ReviewError::Tokenizer(error.to_string()))?;
        u32::try_from(encoding.len()).map_err(|_| ReviewError::InvalidInput("text too long".into()))
    }
}

/// Maximum generated tokens per mode and pass. The budget reserves them, so
/// a paper that fits never runs out of room for its review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputLimits {
    pub fast: u32,
    pub standard: u32,
    /// First Best-mode pass: analysis and questions.
    pub best_first: u32,
    /// The caller's answers, as added to the second Best-mode pass.
    pub best_answers: u32,
    /// Second Best-mode pass: the complete review.
    pub best_final: u32,
}

impl Default for OutputLimits {
    fn default() -> Self {
        Self {
            fast: 8_192,
            standard: 20_480,
            best_first: 20_480,
            best_answers: 4_096,
            best_final: 20_480,
        }
    }
}

impl OutputLimits {
    /// Tokens that one generation of `pass` may produce.
    pub fn max_tokens(&self, mode: ReviewMode, pass: ReviewPass) -> u32 {
        match (mode, pass) {
            (ReviewMode::Fast, _) => self.fast,
            (ReviewMode::Standard, _) => self.standard,
            (ReviewMode::Best, ReviewPass::First) => self.best_first,
            (ReviewMode::Best, ReviewPass::Final) => self.best_final,
        }
    }

    /// Context that a review in `mode` needs besides the paper and the
    /// template: every generation and, in Best mode, the answers.
    pub fn reserve(&self, mode: ReviewMode) -> u32 {
        match mode {
            ReviewMode::Fast => self.fast,
            ReviewMode::Standard => self.standard,
            ReviewMode::Best => self.best_first + self.best_answers + self.best_final,
        }
    }
}

/// Tokens left for the paper in a slot of `slot_context` tokens, after the
/// prompt around it and the generated review.
pub fn paper_budget(slot_context: u32, prompt_tokens: u32, max_output_tokens: u32) -> u32 {
    slot_context
        .saturating_sub(prompt_tokens)
        .saturating_sub(max_output_tokens)
}

/// The context plan of `sections`, with cuts to suggest when they exceed
/// `budget`. The total is counted on the joined text, so it is exact even
/// where tokens span section boundaries.
pub fn plan(sections: &[Section], counter: &TokenCounter, budget: u32) -> Result<ContextPlan> {
    let planned = sections
        .iter()
        .map(|section| {
            Ok(PlannedSection {
                id: section.id.clone(),
                title: section.title.clone(),
                kind: section.kind,
                tokens: counter.count(&section.text)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let text: String = sections.iter().map(|s| s.text.as_str()).collect();
    let total = counter.count(&text)?;
    let overflow = total.saturating_sub(budget);
    Ok(ContextPlan {
        suggested_cuts: suggest_cuts(&planned, overflow),
        sections: planned,
        budget,
        total,
        overflow,
    })
}

/// `plan` for a prompt found to be `overflow` tokens too long, for example by
/// the server's exact count.
pub fn with_overflow(plan: &ContextPlan, overflow: u32) -> ContextPlan {
    ContextPlan {
        total: plan.budget.saturating_add(overflow),
        overflow,
        suggested_cuts: suggest_cuts(&plan.sections, overflow),
        ..plan.clone()
    }
}

/// Leading cut candidates that together free at least `overflow` tokens.
///
/// Candidates, most useful first: references, acknowledgments, appendices
/// and related work, each as a whole subtree and larger ones first; then the
/// largest top-level body sections, which the caller may condense. The front
/// matter is never suggested.
fn suggest_cuts(sections: &[PlannedSection], overflow: u32) -> Vec<String> {
    if overflow == 0 {
        return Vec::new();
    }
    let priority = |kind: SectionKind| match kind {
        SectionKind::References => 0,
        SectionKind::Acknowledgments => 1,
        SectionKind::Appendix => 2,
        SectionKind::RelatedWork => 3,
        SectionKind::Body => 4,
    };
    let parent_kind = |section: &PlannedSection| {
        let (parent, _) = section.id.rsplit_once('/')?;
        sections.iter().find(|s| s.id == parent).map(|s| s.kind)
    };
    let mut candidates: Vec<(u8, u32, &str)> = sections
        .iter()
        .filter(|s| s.id != sections::FRONT_MATTER_ID && s.id != sections::WHOLE_PAPER_ID)
        .filter(|s| match s.kind {
            SectionKind::Body => !s.id.contains('/'),
            kind => parent_kind(s) != Some(kind),
        })
        .map(|s| {
            let subtree: u32 = sections
                .iter()
                .filter(|t| sections::is_within(&t.id, &s.id))
                .map(|t| t.tokens)
                .sum();
            (priority(s.kind), subtree, s.id.as_str())
        })
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));

    let mut freed = 0u32;
    let mut cuts = Vec::new();
    for (_, tokens, id) in candidates {
        if freed >= overflow {
            break;
        }
        freed = freed.saturating_add(tokens);
        cuts.push(id.to_owned());
    }
    cuts
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use awm_core::{ReviewSpec, TextFormat};
    use std::str::FromStr;

    /// A tokenizer with one token per whitespace-separated word.
    pub(crate) fn counter() -> TokenCounter {
        let json = serde_json::json!({
            "version": "1.0", "truncation": null, "padding": null, "added_tokens": [],
            "normalizer": null, "pre_tokenizer": { "type": "WhitespaceSplit" },
            "post_processor": null, "decoder": null,
            "model": { "type": "WordLevel", "vocab": { "[UNK]": 0 }, "unk_token": "[UNK]" }
        });
        TokenCounter::new(tokenizers::Tokenizer::from_str(&json.to_string()).unwrap())
    }

    pub(crate) const PAPER: &str = "# Widgets\n\nWe study widgets.\n\n## Introduction\n\
        one two three four five six seven eight nine ten\n\
        ## Related Work\nalpha beta gamma delta epsilon zeta\n\
        ### Older work\neta theta iota\n\
        ## Method\nm1 m2 m3 m4 m5 m6 m7 m8 m9 m10 m11 m12\n\
        ## Acknowledgments\nthanks to all\n\
        ## References\n[1] r1 r2 r3 r4\n\
        ## Appendix\na1 a2 a3 a4 a5 a6 a7 a8\n";

    pub(crate) fn spec(paper: &str) -> ReviewSpec {
        let mut spec: ReviewSpec =
            serde_json::from_value(serde_json::json!({ "paper": paper, "mode": "fast" })).unwrap();
        spec.format = TextFormat::Markdown;
        spec
    }

    #[test]
    fn plan_suggests_cuts_until_the_paper_fits() {
        let counter = counter();
        let sections = sections::split(PAPER, TextFormat::Markdown).unwrap();
        // Per section: 5 front matter, 12 introduction, 9 related work,
        // 6 older work, 14 method, 5 acknowledgments, 7 references, 10 appendix.
        let fitting = plan(&sections, &counter, 100).unwrap();
        assert_eq!((fitting.total, fitting.overflow), (68, 0));
        assert!(fitting.suggested_cuts.is_empty());

        let over = plan(&sections, &counter, 50).unwrap();
        assert_eq!(over.overflow, 18);
        assert_eq!(
            over.suggested_cuts,
            ["references", "acknowledgments", "appendix"]
        );
        // Related work counts with its subsection.
        assert_eq!(
            with_overflow(&over, 30).suggested_cuts,
            ["references", "acknowledgments", "appendix", "related-work"]
        );
        assert_eq!(with_overflow(&over, 30).total, 80);
        assert_eq!(with_overflow(&over, 1000).suggested_cuts.len(), 6);
    }

    #[test]
    fn budget_reserves_template_and_output() {
        let limits = OutputLimits::default();
        assert_eq!(paper_budget(65_536, 100, limits.fast), 65_536 - 100 - 8_192);
        assert_eq!(paper_budget(1_000, 100, limits.fast), 0);
        assert_eq!(limits.reserve(ReviewMode::Best), 45_056);
    }

    /// Runs when `AWM_DEEPREVIEWER_TOKENIZER` names the model's `tokenizer.json`.
    #[test]
    fn model_tokenizer() {
        let Ok(path) = std::env::var("AWM_DEEPREVIEWER_TOKENIZER") else {
            return;
        };
        let counter = TokenCounter::from_file(Path::new(&path)).unwrap();
        let tokens = counter.count("The cache halves the latency.").unwrap();
        assert!((4..10).contains(&tokens), "{tokens} tokens");
    }
}
