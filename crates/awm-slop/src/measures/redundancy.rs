//! Macro redundancy.
//!
//! The units are the sentences of at least eight words in the abstract and
//! the body sections; statements such as an ethics or impact statement are
//! left out. A word of a sentence is covered when it lies in a run of eight
//! words that first appeared in an earlier sentence of a different section.
//! A sentence is flagged when at least half of its words are covered.

use std::collections::HashMap;
use std::sync::LazyLock;

use awm_core::report::SlopMeasureKind;
use regex::Regex;

use super::{Counts, Finding, Measured};
use crate::document::Document;
use crate::text::Sentence;

const KIND: SlopMeasureKind = SlopMeasureKind::MacroRedundancy;
/// Length of the repeated word runs.
const N: usize = 8;
/// Share of covered words that flags a sentence.
const SHARE: f64 = 0.5;

static STATEMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)ethic|impact statement|broader impact|societal|reproducibility statement|checklist|acknowledg",
    )
    .unwrap()
});

/// Where a sentence is: the abstract or a body section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Abstract,
    Section(usize),
}

/// `sentences` are the sentences of the prose before the body ends.
pub fn measure(doc: &Document<'_>, sentences: &[Sentence]) -> Measured {
    let units: Vec<(Part, &Sentence)> = sentences
        .iter()
        .filter_map(|s| {
            let at = s.source.start;
            if doc.abstract_range.as_ref().is_some_and(|r| r.contains(&at)) {
                return Some((Part::Abstract, s));
            }
            let section = doc.body_section_at(at)?;
            (!STATEMENT.is_match(&doc.sections[section].title))
                .then_some((Part::Section(section), s))
        })
        .collect();

    let mut first: HashMap<&[Option<String>], usize> = HashMap::new();
    for (u, (_, sentence)) in units.iter().enumerate() {
        for gram in grams(sentence) {
            first.entry(gram).or_insert(u);
        }
    }

    let mut eligible = 0;
    let mut findings = Vec::new();
    for (u, &(part, sentence)) in units.iter().enumerate() {
        let n = sentence.words.len();
        if n < N {
            continue;
        }
        eligible += 1;
        let mut covered = vec![false; n];
        let mut sources: HashMap<usize, usize> = HashMap::new();
        for (i, gram) in sentence.words.windows(N).enumerate() {
            if gram.iter().any(Option::is_none) {
                continue;
            }
            if let Some(&f) = first.get(gram)
                && f < u
                && units[f].0 != part
            {
                covered[i..i + N].fill(true);
                *sources.entry(f).or_default() += 1;
            }
        }
        let share = covered.iter().filter(|&&c| c).count() as f64 / n as f64;
        if share >= SHARE {
            let source = sources
                .iter()
                .max_by_key(|&(&f, &count)| (count, std::cmp::Reverse(f)))
                .map(|(&f, _)| units[f].0);
            let place = match source {
                Some(Part::Section(s)) => doc.sections[s].describe(),
                _ => "the abstract".to_owned(),
            };
            findings.push(Finding {
                range: sentence.source.clone(),
                message: format!(
                    "Most of this sentence repeats text from {place}. Refer back to it or say what is new here."
                ),
                secondary: false,
            });
        }
    }
    if eligible == 0 {
        return Measured::not_applicable(KIND, "no sentence of eight or more words in the body");
    }
    Measured {
        kind: KIND,
        result: Ok(Counts::share(findings.len(), eligible, 3)),
        findings,
    }
}

/// Runs of `N` words without placeholders.
fn grams(sentence: &Sentence) -> impl Iterator<Item = &[Option<String>]> {
    sentence
        .words
        .windows(N)
        .filter(|gram| gram.iter().all(Option::is_some))
}
