//! Paragraphs, sentences and words of the running prose.
//!
//! The prose comes from the ASD-STE100 front ends, with floats, listings and
//! quotations left out. Math, inline code, references and citations become
//! placeholder words: they keep their place in the sentence and count as
//! words, but they never match each other. Every character of a paragraph
//! maps back to a source offset.

use std::ops::Range;
use std::sync::LazyLock;

use awm_ste::BlockKind;
use regex::Regex;

use crate::document::Document;

/// Placeholder words. They are lower-case, so a sentence does not start at
/// one, except at a citation when splitting [`Split::Citations`].
const MATH: &str = "xxmathxx";
pub(crate) const CITATION: &str = "xxcitexx";
const REFERENCE: &str = "xxrefxx";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MarkKind {
    Math,
    Reference,
    Citation(usize),
}

/// A run of prose that sentences do not cross.
#[derive(Debug, Clone, Default)]
pub struct Paragraph {
    pub text: String,
    /// The source offset of each byte of `text`.
    origin: Vec<usize>,
    /// Text offsets of citation placeholders and their citation indices.
    citations: Vec<(usize, usize)>,
}

impl Paragraph {
    /// The source offset where the paragraph starts.
    pub fn start(&self) -> usize {
        self.origin.first().copied().unwrap_or(0)
    }

    /// The source range of `range` of the text.
    pub fn source_range(&self, range: Range<usize>) -> Range<usize> {
        if range.is_empty() || range.start >= self.origin.len() {
            let at = self.origin.get(range.start).copied().unwrap_or(0);
            return at..at;
        }
        let end = range.end.min(self.origin.len());
        self.origin[range.start]..self.origin[end - 1] + 1
    }

    /// Appends `other` after `separator`.
    pub fn append(&mut self, other: Paragraph, separator: &str) {
        let at = self.origin.last().copied().unwrap_or(other.start());
        self.push(separator, at);
        let base = self.text.len();
        self.text.push_str(&other.text);
        self.origin.extend(other.origin);
        self.citations
            .extend(other.citations.into_iter().map(|(at, i)| (base + at, i)));
    }

    fn push(&mut self, text: &str, at: usize) {
        self.text.push_str(text);
        self.origin.extend(std::iter::repeat_n(at, text.len()));
    }

    fn copy(&mut self, masked: &str, range: Range<usize>) {
        let range = masked.floor_char_boundary(range.start)..masked.floor_char_boundary(range.end);
        self.text.push_str(&masked[range.clone()]);
        self.origin.extend(range);
    }

    fn mark(&mut self, kind: MarkKind, at: usize) {
        let word = match kind {
            MarkKind::Math => MATH,
            MarkKind::Reference => REFERENCE,
            MarkKind::Citation(i) => {
                self.citations.push((self.text.len() + 1, i));
                CITATION
            }
        };
        self.push(" ", at);
        self.push(word, at);
        self.push(" ", at);
    }
}

/// The paragraphs of the document's running prose in text order. Headings,
/// table cells and excluded parts are left out; blocks of prose not
/// separated by a blank line or by a left-out block form one paragraph, so
/// that the items of a list read as lines of one paragraph.
pub fn paragraphs(doc: &Document<'_>) -> Vec<Paragraph> {
    let marks = marks(doc);
    let masked = doc.prose.masked.as_str();
    let mut out: Vec<Paragraph> = Vec::new();
    let mut open: Option<(Paragraph, usize)> = None;
    let mut next_mark = 0;
    for block in &doc.prose.blocks {
        let span = block.code.iter().fold(block.range.clone(), |span, code| {
            span.start.min(code.start)..span.end.max(code.end)
        });
        let skip = matches!(block.kind, BlockKind::Heading | BlockKind::TableCell)
            || span.start < doc.start
            || span.start >= doc.end
            || doc.is_excluded(span.start);
        if skip {
            out.extend(open.take().map(|(p, _)| p));
            continue;
        }
        let mut paragraph = match open.take() {
            Some((mut paragraph, end))
                if !has_blank_line(&doc.source[end.min(span.start)..span.start]) =>
            {
                paragraph.push("\n", end);
                paragraph
            }
            Some((paragraph, _)) => {
                out.push(paragraph);
                Paragraph::default()
            }
            None => Paragraph::default(),
        };
        while next_mark < marks.len() && marks[next_mark].0.end <= span.start {
            next_mark += 1;
        }
        let mut pos = span.start;
        let mut i = next_mark;
        while i < marks.len() && marks[i].0.start < span.end {
            let (range, kind) = &marks[i];
            if range.start >= pos {
                paragraph.copy(masked, pos..range.start);
                paragraph.mark(*kind, range.start);
                pos = range.end.min(span.end);
            }
            i += 1;
        }
        paragraph.copy(masked, pos..span.end);
        open = Some((paragraph, span.end));
    }
    out.extend(open.map(|(p, _)| p));
    out.retain(|p| !p.text.trim().is_empty());
    out
}

/// Math and code of the prose blocks, and the document's references and
/// citations, sorted and without overlaps.
fn marks(doc: &Document<'_>) -> Vec<(Range<usize>, MarkKind)> {
    let mut marks: Vec<(Range<usize>, MarkKind)> = doc
        .prose
        .blocks
        .iter()
        .flat_map(|b| b.code.iter().map(|r| (r.clone(), MarkKind::Math)))
        .chain(
            doc.references
                .iter()
                .map(|r| (r.range.clone(), MarkKind::Reference)),
        )
        .chain(
            doc.citations
                .iter()
                .enumerate()
                .map(|(i, c)| (c.range.clone(), MarkKind::Citation(i))),
        )
        .filter(|(r, _)| !r.is_empty())
        .collect();
    marks.sort_by_key(|(r, kind)| (r.start, std::cmp::Reverse(r.end), std::cmp::Reverse(*kind)));
    let mut merged: Vec<(Range<usize>, MarkKind)> = Vec::with_capacity(marks.len());
    for (range, kind) in marks {
        match merged.last_mut() {
            Some((last, last_kind)) if range.start < last.end => {
                last.end = last.end.max(range.end);
                *last_kind = (*last_kind).max(kind);
            }
            _ => merged.push((range, kind)),
        }
    }
    merged
}

/// Whether `gap` holds a line with nothing but white space.
fn has_blank_line(gap: &str) -> bool {
    gap.split('\n')
        .skip(1)
        .take(gap.matches('\n').count().saturating_sub(1))
        .any(|line| line.trim().is_empty())
}

/// How sentences are split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// At a sentence end before an upper-case letter, a digit, a bracket or
    /// a quotation mark.
    Prose,
    /// Also before a citation, as in "... below. \citet{x} show ...".
    Citations,
}

/// A sentence of a paragraph.
#[derive(Debug, Clone)]
pub struct Sentence {
    /// The range in the source.
    pub source: Range<usize>,
    pub text: String,
    /// Lower-case words; placeholders are `None`.
    pub words: Vec<Option<String>>,
    /// Indices of the document's citations in the sentence.
    pub citations: Vec<usize>,
}

static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Alphabetic}[\p{Alphabetic}\-']*|\d+(?:\.\d+)?").unwrap());
static ABBREVIATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:et al|e\.g|i\.e|cf|vs|Fig|Figs|Eq|Eqs|Sec|Secs|Tab|Tabs|resp|approx|no|etc|al|Dr|Prof|w\.r\.t|a\.k\.a|Alg|App)\.$",
    )
    .unwrap()
});

/// Splits `paragraph` into sentences.
pub fn sentences(paragraph: &Paragraph, split: Split) -> Vec<Sentence> {
    let text = paragraph.text.as_str();
    let mut pieces = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if !matches!(c, '.' | '!' | '?') {
            continue;
        }
        let after = i + 1;
        let next = after + text[after..].len() - text[after..].trim_start().len();
        if next == after || next >= text.len() || !starts_sentence(&text[next..], split) {
            continue;
        }
        if ABBREVIATION.is_match(&text[start..after]) {
            continue;
        }
        pieces.push(start..after);
        start = next;
    }
    pieces.push(start..text.len());
    pieces
        .into_iter()
        .filter_map(|range| sentence(paragraph, range))
        .collect()
}

fn starts_sentence(rest: &str, split: Split) -> bool {
    let c = rest.chars().next().unwrap_or(' ');
    c.is_ascii_uppercase()
        || c.is_ascii_digit()
        || matches!(c, '(' | '[' | '"' | '\'' | '\u{201c}')
        || (split == Split::Citations && rest.starts_with(CITATION))
}

fn sentence(paragraph: &Paragraph, range: Range<usize>) -> Option<Sentence> {
    let raw = &paragraph.text[range.clone()];
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let start = range.start + (raw.len() - raw.trim_start().len());
    let end = start + trimmed.len();
    let words = WORD
        .find_iter(trimmed)
        .map(|m| {
            let word = m.as_str();
            (![MATH, CITATION, REFERENCE].contains(&word)).then(|| word.to_lowercase())
        })
        .collect();
    let citations = paragraph
        .citations
        .iter()
        .filter(|(at, _)| (start..end).contains(at))
        .map(|&(_, i)| i)
        .collect();
    Some(Sentence {
        source: paragraph.source_range(start..end),
        text: trimmed.to_owned(),
        words,
        citations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paragraph(text: &str) -> Paragraph {
        let mut p = Paragraph::default();
        p.push(text, 0);
        p
    }

    fn texts(text: &str, split: Split) -> Vec<String> {
        sentences(&paragraph(text), split)
            .into_iter()
            .map(|s| s.text)
            .collect()
    }

    #[test]
    fn splits_at_sentence_ends_only() {
        assert_eq!(
            texts(
                "See Fig. 2 for the plot, e.g. here. Then 3 more. and on",
                Split::Prose
            ),
            ["See Fig. 2 for the plot, e.g. here.", "Then 3 more. and on"]
        );
        assert_eq!(
            texts("As shown. xxcitexx propose it.", Split::Prose).len(),
            1
        );
        assert_eq!(
            texts("As shown. xxcitexx propose it.", Split::Citations).len(),
            2
        );
    }

    #[test]
    fn placeholders_are_words_without_text() {
        let s = &sentences(&paragraph("We use xxmathxx in it."), Split::Prose)[0];
        assert_eq!(
            s.words,
            [
                Some("we".into()),
                Some("use".into()),
                None,
                Some("in".into()),
                Some("it".into())
            ]
        );
    }

    #[test]
    fn blank_lines() {
        assert!(has_blank_line("a\n\nb"));
        assert!(has_blank_line("a\n  \t\nb"));
        assert!(!has_blank_line("a\n% c\nb"));
        assert!(!has_blank_line("  \n"));
    }
}
