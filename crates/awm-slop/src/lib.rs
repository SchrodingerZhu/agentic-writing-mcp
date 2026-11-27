//! Measures of how much a paper looks like AI-written papers.
//!
//! The measures follow Oh et al., "Science or Slop?" (2026), which compares
//! papers written by AI research agents with human-written papers on the
//! same topics:
//!
//! - [cross-section references](measures::cross_refs) and
//!   [macro redundancy](measures::redundancy) look at the structure,
//! - [citation isolation](measures::citations) at how the paper relates
//!   prior work,
//! - the [evidence gap](measures::evidence) at whether it shows concrete
//!   examples.
//!
//! Each score is the share of the measure's units that show the pattern.
//! The aggregate averages the measures of each plane and then the planes
//! that apply. [`reference`] holds where the papers of the authors'
//! benchmark score. The [nDMD](measures::ndmd) of the words, after Wang,
//! Ding and He (2026), is shown for information and is not part of the
//! score.

pub mod document;
pub mod latex;
pub mod markup;
pub mod measures;
pub mod reference;
pub mod tables;
pub mod text;

use std::ops::Range;

use awm_core::report::{SlopFinding, SlopMeasure, SlopMeasureKind, SlopPlane, SlopReport, Span};
use awm_core::{SlopSpec, TextFormat};

use crate::document::Document;
use crate::measures::{Measured, citations, cross_refs, evidence, ndmd, redundancy};
use crate::text::Split;

/// Version of the analysis. It goes into the cache keys of slop results,
/// so a change here keeps older results from being reused.
pub const ANALYSIS_VERSION: &str = "slop-analysis-3";

/// A paper and its measures, in the order of [`SlopMeasureKind`].
pub struct Analysis<'a> {
    pub document: Document<'a>,
    pub measures: Vec<Measured>,
}

impl Analysis<'_> {
    pub fn get(&self, kind: SlopMeasureKind) -> &Measured {
        self.measures
            .iter()
            .find(|m| m.kind == kind)
            .expect("every measure is computed")
    }

    /// The aggregate score; see [`aggregate`].
    pub fn aggregate(&self) -> Option<f64> {
        aggregate(&self.measures)
    }
}

/// Reads `text` and computes every measure.
pub fn analyze(text: &str, format: TextFormat) -> Analysis<'_> {
    let document = match awm_ste::resolve_format(format, text) {
        TextFormat::Latex => latex::parse(text),
        TextFormat::Plain => markup::parse(text, markup::Flavor::Plain),
        _ => markup::parse(text, markup::Flavor::Markdown),
    };
    let paragraphs = text::paragraphs(&document);
    let sentences: Vec<text::Sentence> = paragraphs
        .iter()
        .filter(|p| p.start() < document.body_end)
        .flat_map(|p| text::sentences(p, Split::Prose))
        .collect();
    let doc = &document;
    let ((cross, redundant), (cited, (gap, wording))) = rayon::join(
        || {
            rayon::join(
                || cross_refs::measure(doc, &sentences),
                || redundancy::measure(doc, &sentences),
            )
        },
        || {
            rayon::join(
                || citations::measure(doc, &paragraphs),
                || {
                    rayon::join(
                        || evidence::measure(doc),
                        || ndmd::measure(&body_words(doc, &sentences)),
                    )
                },
            )
        },
    );
    Analysis {
        measures: vec![cross, redundant, cited, gap, wording],
        document,
    }
}

/// The words of the abstract and the body sections, without placeholders.
fn body_words<'s>(doc: &Document<'_>, sentences: &'s [text::Sentence]) -> Vec<&'s str> {
    sentences
        .iter()
        .filter(|s| {
            let at = s.source.start;
            doc.abstract_range.as_ref().is_some_and(|r| r.contains(&at))
                || doc.body_section_at(at).is_some()
        })
        .flat_map(|s| s.words.iter().flatten().map(String::as_str))
        .collect()
}

/// The plane of a measure in the aggregate; none for nDMD, which is shown
/// for information only.
pub fn plane(kind: SlopMeasureKind) -> Option<SlopPlane> {
    match kind {
        SlopMeasureKind::CrossSectionReferences | SlopMeasureKind::MacroRedundancy => {
            Some(SlopPlane::Structure)
        }
        SlopMeasureKind::CitationIsolation => Some(SlopPlane::Argument),
        SlopMeasureKind::EvidenceGap => Some(SlopPlane::Artifacts),
        SlopMeasureKind::Ndmd => None,
    }
}

/// How to read a measure shown for information.
fn note(kind: SlopMeasureKind) -> Option<&'static str> {
    (kind == SlopMeasureKind::Ndmd).then_some(
        "Not part of the score. Its direction is unsettled: its authors found human text to \
         score higher, but on the benchmark the AI-written papers do.",
    )
}

pub fn name(kind: SlopMeasureKind) -> &'static str {
    match kind {
        SlopMeasureKind::CrossSectionReferences => "Cross-section references",
        SlopMeasureKind::MacroRedundancy => "Macro redundancy",
        SlopMeasureKind::CitationIsolation => "Citation isolation",
        SlopMeasureKind::EvidenceGap => "Evidence gap",
        SlopMeasureKind::Ndmd => "Word reuse distance (nDMD)",
    }
}

fn unit(kind: SlopMeasureKind) -> &'static str {
    match kind {
        SlopMeasureKind::CrossSectionReferences => "sections and labelled objects",
        SlopMeasureKind::MacroRedundancy => "sentences",
        SlopMeasureKind::CitationIsolation => "citing sentences",
        SlopMeasureKind::EvidenceGap => "paper",
        SlopMeasureKind::Ndmd => "windows of 500 words",
    }
}

/// The mean over the planes of the mean of each plane's scores, over the
/// measures that apply; measures without a plane do not count.
pub fn aggregate<'m>(measures: impl IntoIterator<Item = &'m Measured>) -> Option<f64> {
    let mut planes: Vec<(SlopPlane, f64, usize)> = Vec::new();
    for measure in measures {
        let Some(score) = measure.score() else {
            continue;
        };
        let Some(plane) = plane(measure.kind) else {
            continue;
        };
        match planes.iter_mut().find(|(p, _, _)| *p == plane) {
            Some((_, sum, count)) => {
                *sum += score;
                *count += 1;
            }
            None => planes.push((plane, score, 1)),
        }
    }
    if planes.is_empty() {
        return None;
    }
    let total: f64 = planes
        .iter()
        .map(|(_, sum, count)| sum / *count as f64)
        .sum();
    Some(total / planes.len() as f64)
}

/// Scores the paper of `spec`.
pub fn score(spec: &SlopSpec) -> SlopReport {
    let analysis = analyze(&spec.text, spec.format);
    let lines = LineIndex::new(&spec.text);
    let mut findings: Vec<(bool, SlopFinding)> = analysis
        .measures
        .iter()
        .flat_map(|m| {
            m.findings.iter().map(|f| {
                let finding = SlopFinding {
                    measure: m.kind,
                    span: lines.span(f.range.clone()),
                    message: f.message.clone(),
                };
                (f.secondary, finding)
            })
        })
        .collect();
    findings.sort_by_key(|(secondary, f)| (*secondary, f.span.start_byte, f.span.end_byte));
    let findings = findings.into_iter().map(|(_, f)| f).collect();
    let measures = analysis
        .measures
        .iter()
        .map(|m| {
            let (score, not_applicable, units, flagged, weak) = match &m.result {
                Ok(c) => (Some(c.score), None, c.units, c.flagged, c.weak),
                Err(reason) => (None, Some(reason.clone()), 0, 0, false),
            };
            SlopMeasure {
                kind: m.kind,
                name: name(m.kind).to_owned(),
                plane: plane(m.kind),
                score,
                not_applicable,
                unit: unit(m.kind).to_owned(),
                units: u32::try_from(units).unwrap_or(u32::MAX),
                flagged: u32::try_from(flagged).unwrap_or(u32::MAX),
                weak,
                reference: reference::measure(m.kind),
                note: note(m.kind).map(str::to_owned),
            }
        })
        .collect();
    SlopReport {
        score: analysis.aggregate(),
        reference: reference::AGGREGATE,
        measures,
        findings,
    }
}

/// Lines and columns of byte offsets in a text.
struct LineIndex<'a> {
    text: &'a str,
    line_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    fn new(text: &'a str) -> Self {
        let line_starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { text, line_starts }
    }

    fn span(&self, range: Range<usize>) -> Span {
        let start = self
            .text
            .floor_char_boundary(range.start.min(self.text.len()));
        let line = self.line_starts.partition_point(|&s| s <= start) - 1;
        let col = self.text[self.line_starts[line]..start].chars().count() + 1;
        Span {
            start_byte: start,
            end_byte: range.end.max(start).min(self.text.len()),
            line: u32::try_from(line + 1).unwrap_or(u32::MAX),
            col: u32::try_from(col).unwrap_or(u32::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn findings_point_at_the_source() {
        let text = "\\begin{document}\n\\section{Introduction}\\label{sec:intro}\n\
            We build on the method of \\citet{a}; see Section~\\ref{sec:method} for ours.\n\
            \\section{Method}\\label{sec:method}\n\
            As Section~\\ref{sec:intro} says, Figure~\\ref{fig:a} shows it.\n\
            \\begin{figure}\\caption{The model.}\\label{fig:a}\\end{figure}\n\\end{document}\n";
        let report = score(&SlopSpec {
            text: text.into(),
            format: TextFormat::Auto,
        });
        let cross = &report.measures[0];
        assert_eq!(
            (cross.units, cross.flagged, cross.score),
            (3, 1, Some(1.0 / 3.0))
        );
        let citations = &report.measures[2];
        assert_eq!(
            (citations.units, citations.flagged, citations.weak),
            (1, 1, true)
        );
        assert!(report.measures[3].not_applicable.is_some());
        let figure = report
            .findings
            .iter()
            .find(|f| f.measure == SlopMeasureKind::CrossSectionReferences)
            .unwrap();
        assert_eq!(
            figure.message,
            "Figure 1 (fig:a) is referred to only inside Section 2 (Method); refer to it where \
             another section relies on it."
        );
        assert_eq!((figure.span.line, figure.span.col), (6, 35));
        assert!(report.score.is_some());
    }
}
