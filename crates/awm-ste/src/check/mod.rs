//! Rule checks on prose.
//!
//! The text is reduced to prose (Markdown and LaTeX markup removed, offsets
//! kept), split into units (a paragraph, a list, a heading, a table), and
//! each unit is split into sentences, tagged, and checked. Unit results are
//! cached by the hash of the unit, the dictionary, and the options, so a
//! revised document only checks the units that changed.

mod cache;
mod data;
mod document;
mod grammar;
mod latex;
mod lexicon;
mod markdown;
mod rules;

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use awm_core::report::{RuleCount, SentenceStats, Span, SteIssue, SteReport};
use awm_core::spec::{SteSpec, TextFormat, WritingType};

use self::cache::{SentenceSummary, UnitCache, UnitResult};
pub use self::document::BlockKind;
use self::document::{Block, Prose, Splitter, admonition, count_words};
use self::grammar::Tagger;
use self::lexicon::Lexicon;
pub use self::rules::PreferredName;
use self::rules::{Doc, Finding, Rule, Sent, Settings};
use crate::extract::Dictionary;

/// Changes when the checks change, so that cached unit results of an older
/// version are not used.
/// Version of the checker; part of every cache key, so results computed by
/// an older checker are not reused.
pub const ENGINE_VERSION: &str = "awm-ste-check-2";

/// Units that the shared checker keeps.
const DEFAULT_CACHE_UNITS: usize = 16 * 1024;

/// Settings of a check that the request does not carry.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckOptions {
    /// Preferred names of items, for rule 1.11.
    pub preferred_names: Vec<PreferredName>,
    /// The largest number of words of a technical noun (rule 1.9); zero
    /// turns the check off.
    pub max_noun_words: usize,
    /// Findings below this confidence, from 0 to 1, are left out.
    pub min_confidence: f32,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            preferred_names: Vec::new(),
            max_noun_words: 0,
            min_confidence: 0.6,
        }
    }
}

/// Checks text against the rules, and keeps the results of document units.
pub struct Checker {
    tagger: Tagger,
    cache: UnitCache,
}

static SHARED: LazyLock<Checker> = LazyLock::new(|| Checker::new(DEFAULT_CACHE_UNITS));

/// Checks `spec.text` against the rules, with the words of `dictionary` and
/// the technical nouns and verbs of the spec.
///
/// LaTeX and Markdown are reduced to prose first; every issue's span points
/// into the original text.
pub fn check(dictionary: &Dictionary, spec: &SteSpec) -> SteReport {
    SHARED.check(dictionary, spec, &CheckOptions::default())
}

impl Checker {
    /// A checker that keeps the results of up to `cache_units` units.
    pub fn new(cache_units: usize) -> Self {
        Self {
            tagger: Tagger::default(),
            cache: UnitCache::new(cache_units),
        }
    }

    pub fn check(
        &self,
        dictionary: &Dictionary,
        spec: &SteSpec,
        options: &CheckOptions,
    ) -> SteReport {
        let source = spec.text.as_str();
        let prose = match resolve_format(spec.format, source) {
            TextFormat::Latex => latex::prose(source),
            TextFormat::Plain => plain(source),
            _ => markdown::prose(source),
        };
        let lexicon = Lexicon::new(dictionary, &spec.technical_nouns, &spec.technical_verbs);
        let settings = Settings {
            lexicon,
            writing: spec.writing,
            preferred: &options.preferred_names,
            max_noun_words: options.max_noun_words,
        };
        let options_key = options_key(dictionary, spec, options);
        let view = view(&prose);
        let units = units(&prose.blocks);
        let span = tracing::debug_span!("ste_check", bytes = source.len(), units = units.len());
        let _entered = span.enter();

        let mut findings = Vec::new();
        let mut sentences = Vec::new();
        let mut cached = 0usize;
        for unit in &units {
            let range = unit_range(&prose.blocks[unit.clone()]);
            let key = unit_key(&options_key, source, &prose, &view, unit.clone(), &range);
            let result = match self.cache.get(&key) {
                Some(result) => {
                    cached += 1;
                    result
                }
                None => {
                    let result = Arc::new(self.check_unit(
                        source,
                        &prose,
                        &view,
                        unit.clone(),
                        &range,
                        &settings,
                    ));
                    self.cache.insert(key, Arc::clone(&result));
                    result
                }
            };
            findings.extend(result.findings.iter().map(|f| Finding {
                start: f.start + range.start,
                end: f.end + range.start,
                ..f.clone()
            }));
            sentences.extend(result.sentences.iter().map(|s| SentenceSummary {
                start: s.start + range.start,
                end: s.end + range.start,
                ..s.clone()
            }));
        }
        tracing::debug!(cached, "units checked");
        findings.retain(|f| f.confidence >= options.min_confidence);
        first_uses(source, &mut findings);
        findings.sort_by_key(|f| (f.start, f.end, f.rule));
        report(source, dictionary, spec.writing, findings, &sentences)
    }

    fn check_unit(
        &self,
        source: &str,
        prose: &Prose,
        view: &str,
        unit: Range<usize>,
        range: &Range<usize>,
        settings: &Settings<'_>,
    ) -> UnitResult {
        let offset = range.start;
        let rebase = |r: &Range<usize>| r.start - offset..r.end - offset;
        let blocks: Vec<Block> = prose.blocks[unit]
            .iter()
            .map(|b| Block {
                range: rebase(&b.range),
                code: b.code.iter().map(rebase).collect(),
                ..b.clone()
            })
            .collect();
        let masked = &prose.masked[range.clone()];
        let view = &view[range.clone()];
        let admonitions: Vec<Option<&'static str>> =
            blocks.iter().map(|b| block_admonition(masked, b)).collect();
        let splitter = Splitter {
            masked,
            blocks: &blocks,
            admonitions: &admonitions,
        };
        let sentences: Vec<Sent> = splitter
            .sentences()
            .into_iter()
            .map(|sentence| {
                let block = &blocks[sentence.block];
                let body = match admonitions[sentence.block] {
                    Some(label) if sentence.first => {
                        label_end(&view[sentence.start..sentence.end], label)
                            .map_or(0, |end| sentence.start + end)
                    }
                    _ => 0,
                };
                let analysis =
                    self.tagger
                        .analyze(view, &sentence, &block.code, body, &settings.lexicon);
                Sent {
                    sentence,
                    tags: analysis.tags,
                    syntax: analysis.syntax,
                }
            })
            .collect();
        let doc = Doc {
            source: &source[range.clone()],
            masked,
            view,
            blocks: &blocks,
            admonitions: &admonitions,
            sentences,
        };
        let summaries = doc
            .sentences
            .iter()
            .map(|s| {
                let names = rules::names(doc.view, s);
                SentenceSummary {
                    start: s.start(),
                    end: s.end(),
                    words: if names.is_empty() {
                        s.sentence.count
                    } else {
                        count_words(masked, s.start(), s.end(), &names)
                    },
                    limit: doc.limit(s, settings.writing),
                }
            })
            .collect();
        UnitResult {
            findings: rules::run(&doc, settings),
            sentences: summaries,
        }
    }
}

/// The prose of a source text as the checker reads it: `masked` has the
/// length of `source`, with everything that is not prose (markup, code, math,
/// comments, citations, pictures) replaced by spaces, and `blocks` are the
/// paragraphs, headings, list items and table cells that sentences cannot
/// cross. Offsets in `masked` are source offsets.
#[derive(Debug, Clone)]
pub struct ProseView {
    pub masked: String,
    pub blocks: Vec<ProseBlock>,
}

/// One block of a [`ProseView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProseBlock {
    /// Bytes from the first to the last prose byte.
    pub range: Range<usize>,
    pub kind: BlockKind,
    /// Inline code, math, citations and references, which hold a place in
    /// the sentence but are not prose.
    pub code: Vec<Range<usize>>,
}

/// Reduces `source` to prose with the same front ends that the checker uses.
pub fn prose_view(source: &str, format: TextFormat) -> ProseView {
    let prose = match resolve_format(format, source) {
        TextFormat::Latex => latex::prose(source),
        TextFormat::Plain => plain(source),
        _ => markdown::prose(source),
    };
    ProseView {
        masked: prose.masked,
        blocks: prose
            .blocks
            .into_iter()
            .map(|block| ProseBlock {
                range: block.range,
                kind: block.kind,
                code: block.code,
            })
            .collect(),
    }
}

/// The format of the text: the requested one, or LaTeX or Markdown by its
/// markup.
pub fn resolve_format(format: TextFormat, text: &str) -> TextFormat {
    match format {
        TextFormat::Auto if latex::detect(text) => TextFormat::Latex,
        TextFormat::Auto => TextFormat::Markdown,
        other => other,
    }
}

/// Plain text: each run of lines between blank lines is a paragraph.
fn plain(source: &str) -> Prose {
    let mut blocks = Vec::new();
    let mut start = None;
    let mut pos = 0;
    for line in source.split_inclusive('\n') {
        let blank = line.trim().is_empty();
        match (blank, start) {
            (false, None) => start = Some(pos + (line.len() - line.trim_start().len())),
            (true, Some(first)) => {
                blocks.push(paragraph(source, first, pos));
                start = None;
            }
            _ => {}
        }
        pos += line.len();
    }
    if let Some(first) = start {
        blocks.push(paragraph(source, first, pos));
    }
    Prose {
        masked: source.to_owned(),
        blocks,
    }
}

fn paragraph(source: &str, start: usize, end: usize) -> Block {
    Block {
        range: start..start + source[start..end].trim_end().len(),
        kind: BlockKind::Paragraph,
        ordered: false,
        quoted: false,
        code: Vec::new(),
        lead: false,
    }
}

/// The analysis text: the masked view with each code span as letters, so
/// that the tagger reads it as a name.
fn view(prose: &Prose) -> String {
    let mut view = prose.masked.clone().into_bytes();
    for range in prose.blocks.iter().flat_map(|b| &b.code) {
        view[range.clone()].fill(b'X');
    }
    // Code spans start and end on character boundaries and are now ASCII.
    String::from_utf8(view).unwrap_or_else(|_| prose.masked.clone())
}

/// Groups blocks into units: the items of a list and the cells of a table
/// are read together, each other block alone.
fn units(blocks: &[Block]) -> Vec<Range<usize>> {
    let mut units: Vec<Range<usize>> = Vec::new();
    for (i, block) in blocks.iter().enumerate() {
        let joins = matches!(block.kind, BlockKind::ListItem | BlockKind::TableCell)
            && units
                .last()
                .is_some_and(|u| u.end == i && blocks[i - 1].kind == block.kind);
        match units.last_mut() {
            Some(unit) if joins => unit.end = i + 1,
            _ => units.push(i..i + 1),
        }
    }
    units
}

/// The bytes of the source that the blocks of a unit cover, code included.
fn unit_range(blocks: &[Block]) -> Range<usize> {
    let spans = blocks
        .iter()
        .flat_map(|b| std::iter::once(&b.range).chain(&b.code));
    let start = spans.clone().map(|r| r.start).min().unwrap_or(0);
    let end = spans.map(|r| r.end).max().unwrap_or(0);
    start..end
}

fn block_admonition(masked: &str, block: &Block) -> Option<&'static str> {
    let start = block.range.start;
    let end = masked.floor_char_boundary((start + 48).min(block.range.end));
    admonition(&masked[start..end])
}

/// The end of the admonition label at the start of a sentence, such as
/// "**NOTE:** ", when text follows it.
fn label_end(text: &str, label: &str) -> Option<usize> {
    let marks = |c: char, set: &str| c.is_whitespace() || set.contains(c);
    let lead = text.len() - text.trim_start_matches(|c| marks(c, "*_>:!-[")).len();
    let rest = &text[lead..];
    if !rest
        .get(..label.len())
        .is_some_and(|word| word.eq_ignore_ascii_case(label))
    {
        return None;
    }
    let after = &rest[label.len()..];
    if after.starts_with(|c: char| c.is_alphabetic()) {
        return None;
    }
    let tail = after.len() - after.trim_start_matches(|c| marks(c, "*_]:!>")).len();
    let end = lead + label.len() + tail;
    (end < text.len()).then_some(end)
}

/// The part of a unit key that is the same for each unit of a request.
fn options_key(dictionary: &Dictionary, spec: &SteSpec, options: &CheckOptions) -> Vec<u8> {
    let fold = |terms: &[String]| {
        let mut terms: Vec<String> = terms.iter().map(|t| t.trim().to_lowercase()).collect();
        terms.sort_unstable();
        terms.dedup();
        terms
    };
    let mut preferred: Vec<(String, Vec<String>)> = options
        .preferred_names
        .iter()
        .map(|p| {
            (
                p.name.clone(),
                p.instead.iter().map(|n| n.to_lowercase()).collect(),
            )
        })
        .collect();
    preferred.sort_unstable();
    serde_json::to_vec(&(
        ENGINE_VERSION,
        dictionary.id(),
        spec.writing,
        fold(&spec.technical_nouns),
        fold(&spec.technical_verbs),
        preferred,
        options.max_noun_words,
    ))
    .unwrap_or_default()
}

/// The key of one unit: everything its result depends on.
fn unit_key(
    options: &[u8],
    source: &str,
    prose: &Prose,
    view: &str,
    unit: Range<usize>,
    range: &Range<usize>,
) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(options);
    for part in [
        &source[range.clone()],
        &prose.masked[range.clone()],
        &view[range.clone()],
    ] {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    for block in &prose.blocks[unit] {
        let shape = format!(
            "{:?}|{}|{}|{}|{}|{}|{:?}",
            block.kind,
            block.ordered,
            block.quoted,
            block.lead,
            block.range.start - range.start,
            block.range.end - range.start,
            block
                .code
                .iter()
                .map(|c| (c.start - range.start, c.end - range.start))
                .collect::<Vec<_>>()
        );
        hasher.update(shape.as_bytes());
    }
    hasher.finalize()
}

/// Keeps only the first use in the document of each technical noun that is
/// too long (rule 1.9): each unit reports its own first use.
fn first_uses(source: &str, findings: &mut Vec<Finding>) {
    findings.sort_by_key(|f| f.start);
    let mut seen = HashSet::new();
    findings.retain(|f| {
        f.rule != Rule::R1_9
            || seen.insert(
                source[f.start..f.end]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase(),
            )
    });
}

/// Line and column of byte offsets.
struct Lines {
    starts: Vec<usize>,
}

impl Lines {
    fn new(source: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(source.match_indices('\n').map(|(at, _)| at + 1));
        Self { starts }
    }

    fn span(&self, source: &str, start: usize, end: usize) -> Span {
        let line = self.starts.partition_point(|&s| s <= start);
        let line_start = self.starts[line - 1];
        Span {
            start_byte: start,
            end_byte: end,
            line: u32::try_from(line).unwrap_or(u32::MAX),
            col: u32::try_from(source[line_start..start].chars().count() + 1).unwrap_or(u32::MAX),
        }
    }
}

fn report(
    source: &str,
    dictionary: &Dictionary,
    writing: WritingType,
    findings: Vec<Finding>,
    sentences: &[SentenceSummary],
) -> SteReport {
    let lines = Lines::new(source);
    let mut counts: BTreeMap<Rule, u32> = BTreeMap::new();
    for finding in &findings {
        *counts.entry(finding.rule).or_default() += 1;
    }
    // A sentence is compliant when no issue touches it. The approved meaning
    // of a word is a reminder to verify, not an issue.
    let compliant = sentences
        .iter()
        .filter(|s| {
            !findings.iter().any(|f| {
                f.rule != Rule::R1_3 && f.start < s.end.max(s.start + 1) && f.end > s.start
            })
        })
        .count();
    let words: Vec<usize> = sentences.iter().map(|s| s.words).collect();
    let stats = SentenceStats {
        count: u32::try_from(sentences.len()).unwrap_or(u32::MAX),
        mean_words: if words.is_empty() {
            0.0
        } else {
            words.iter().sum::<usize>() as f64 / words.len() as f64
        },
        max_words: u32::try_from(words.iter().copied().max().unwrap_or(0)).unwrap_or(u32::MAX),
        over_limit: u32::try_from(sentences.iter().filter(|s| s.words > s.limit).count())
            .unwrap_or(u32::MAX),
    };
    let issues = findings
        .into_iter()
        .map(|f| SteIssue {
            rule: f.rule.id().to_owned(),
            severity: f.severity,
            span: lines.span(source, f.start, f.end),
            message: if f.suggestion.is_empty() {
                f.message
            } else {
                format!("{} {}", f.message, f.suggestion)
            },
            alternatives: f.alternatives,
            meaning: f.meaning,
        })
        .collect();
    SteReport {
        writing,
        issues,
        rule_counts: counts
            .into_iter()
            .map(|(rule, count)| RuleCount {
                rule: rule.id().to_owned(),
                title: dictionary.rule(rule.id()).map(|r| r.title.clone()),
                count,
            })
            .collect(),
        sentences: stats,
        compliant_share: if sentences.is_empty() {
            1.0
        } else {
            compliant as f64 / sentences.len() as f64
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::fixture::specification_pdf;

    fn spec(text: &str, format: TextFormat) -> SteSpec {
        SteSpec {
            text: text.to_owned(),
            format,
            writing: WritingType::Auto,
            technical_nouns: Vec::new(),
            technical_verbs: Vec::new(),
        }
    }

    fn empty() -> Dictionary {
        Dictionary::from_parts("00".into(), Vec::new(), Vec::new())
    }

    #[test]
    fn latex_issues_point_into_the_source() {
        let text = "\\section{Pump test}\n% isn't a comment\nThe \\emph{valve} isn't open.\n";
        let report = Checker::new(8).check(
            &empty(),
            &spec(text, TextFormat::Auto),
            &CheckOptions::default(),
        );
        let issue = &report.issues[0];
        assert_eq!(
            (
                issue.rule.as_str(),
                &text[issue.span.start_byte..issue.span.end_byte]
            ),
            ("4.2", "isn't")
        );
        assert_eq!((issue.span.line, issue.span.col), (3, 18));
        assert_eq!(report.issues.len(), 1);
    }

    #[test]
    fn only_changed_paragraphs_are_checked_again() {
        let checker = Checker::new(64);
        let first = "Open the valve.\n\nThe pump isn't on.\n";
        let report = checker.check(
            &empty(),
            &spec(first, TextFormat::Markdown),
            &CheckOptions::default(),
        );
        assert_eq!(checker.cache.len(), 2);
        let revised = "Open the valve.\n\nThe pump is not on. Start it.\n";
        let again = checker.check(
            &empty(),
            &spec(revised, TextFormat::Markdown),
            &CheckOptions::default(),
        );
        assert_eq!(checker.cache.len(), 3);
        assert_eq!(report.issues.len(), 1);
        assert!(again.issues.is_empty());
        assert_eq!(again.sentences.count, 3);
    }

    #[test]
    fn approved_meaning_and_rule_titles() {
        let dictionary = Dictionary::from_pdf(&specification_pdf()).unwrap();
        let text = "Flurb the zorch. The glim is glimmerous.\n";
        let report = Checker::new(8).check(
            &dictionary,
            &spec(text, TextFormat::Plain),
            &CheckOptions::default(),
        );
        let rules: Vec<(&str, &str)> = report
            .issues
            .iter()
            .map(|i| (i.rule.as_str(), &text[i.span.start_byte..i.span.end_byte]))
            .collect();
        assert!(rules.contains(&("1.3", "zorch")), "{rules:?}");
        assert!(rules.contains(&("1.1", "glimmerous")), "{rules:?}");
        let meaning = report.issues.iter().find(|i| i.rule == "1.3").unwrap();
        assert_eq!(meaning.meaning.as_deref(), Some("A thing that you flurb"));
        let count = report.rule_counts.iter().find(|c| c.rule == "1.1").unwrap();
        assert!(
            count
                .title
                .as_deref()
                .is_some_and(|t| t.starts_with("Flurb each zorch")),
            "{count:?}"
        );
    }

    #[test]
    fn sentence_statistics() {
        let text = "1. Open the valve and remove the cap.\n2. Close the valve.\n\nThe pump keeps the pressure.\n";
        let report = Checker::new(8).check(
            &empty(),
            &spec(text, TextFormat::Markdown),
            &CheckOptions::default(),
        );
        assert_eq!(report.sentences.count, 3);
        assert_eq!(report.sentences.max_words, 7);
        assert_eq!(report.sentences.over_limit, 0);
        assert!(
            (report.compliant_share - 2.0 / 3.0).abs() < 1e-9,
            "{report:?}"
        );
    }
}
