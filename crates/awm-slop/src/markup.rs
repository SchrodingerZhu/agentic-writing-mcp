//! The structure of a Markdown or plain-text paper.
//!
//! Headings are the sections; in plain text a heading is a short line of its
//! own, numbered ("3 Method", "3.2 Data") or with a usual title such as
//! "Introduction". Without labels, the objects are the figures, tables and
//! equations that captions ("Figure 2: ...", "Table 1.") and equation
//! numbers declare, and the references are printed ones: "Figure 2",
//! "Table 1", "Eq. (4)". Citations are numeric ("[12]", "[3, 5-7]"),
//! Pandoc ("[@key]") or author-year ("(Smith et al., 2020)",
//! "Smith and Doe (2019)").

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use awm_core::TextFormat;
use awm_ste::{BlockKind, ProseView};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use regex::Regex;

use crate::document::{
    Citation, Document, Exhibit, Heading, Label, ObjectKind, Reference, Role, Section,
};
use crate::tables::{self, Cell};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Markdown,
    Plain,
}

/// A heading with its title split from its printed number.
struct RawHeading {
    level: u8,
    range: Range<usize>,
    title: String,
    number: Option<String>,
}

/// Headings with more words are not headings.
const MAX_HEADING_WORDS: usize = 20;

/// What the markup itself shows, before the shared steps.
#[derive(Default)]
struct Found {
    headings: Vec<RawHeading>,
    tables: Vec<crate::document::Table>,
    exhibits: Vec<Exhibit>,
    excluded: Vec<Range<usize>>,
    labels: Vec<Label>,
    /// Paragraphs that are captions, as source ranges.
    captions: Vec<Range<usize>>,
}

/// Printed numbers of headings: "3 Method", "3.2. Data", "Appendix B:
/// Proofs", "B.1 Setup", "C. Prompts". A bare capital, as in "A Study", is
/// a word.
static NUMBERED_TITLE: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
        r"^Appendix\s+([A-Z](?:\.\d+)*)\.?(?:\s*[:.\-–—]\s*|\s+)(\S.*)$",
        r"^(?:Section\s+)?(\d+(?:\.\d+)*)\.?(?:\s*[:.\-–—]\s*|\s+)(\S.*)$",
        r"^([A-Z]\.\d+(?:\.\d+)*\.?|[A-Z][.:])\s*(\S.*)$",
    ]
    .map(|pattern| Regex::new(pattern).unwrap())
});
static APPENDIX_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:appendix|appendices|supplementary|acknowledg|references$|bibliography$|works cited$)")
        .unwrap()
});
static AFTER_CONCLUSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)appendix|supplement|acknowledg|implementation details?|additional (?:results?|experiments?|details?|analys)|further (?:results?|details?|analys)|proofs?|derivations?|extended|broader impact|checklist|ethic",
    )
    .unwrap()
});
static CAPTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[*_\s]*(figure|fig\.|table|tab\.)\s*(\d+)[*_]*\s*[:.|]").unwrap()
});
static EXAMPLE_CAPTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:an example|example of|examples? (?:of|from|where)|case stud\w*|failure case|qualitative (?:example|result|analysis)|sample (?:output|response|generation))\b",
    )
    .unwrap()
});
static EQUATION_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\tag\{(\d+)\}|\((\d+)\)\s*$").unwrap());
static PRINTED_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(Figures?|Figs?\.|Tables?|Tabs?\.|Equations?|Eqs?\.)\s*\(?(\d+)\)?(?:\s*(?:,|and|&|-|–|to)\s*\(?(\d+)\)?)?",
    )
    .unwrap()
});
static QUOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"“[^“”]{40,600}”|"[^"\n]{40,600}""#).unwrap());

static NUMERIC_CITATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(\d+(?:\s*[-–,]\s*\d+)*)\]").unwrap());
static PANDOC_CITATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[[^\[\]]*@[^\[\]]*\]|(?:^|[\s(])-?@\w[\w:.#$%&+?<>~/-]*").unwrap()
});
static PANDOC_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@(\w[\w:.#$%&+?<>~/-]*\w|\w)").unwrap());
static PARENTHETICAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(([^()]*?\d{4}[a-z]?)\)").unwrap());
static AUTHOR_YEAR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:see|e\.g\.|cf\.|i\.e\.)\s*,?\s*)?(\p{Lu}[\p{L}'’\-]+)(?:\s+et\s+al\.?|\s*(?:,|and|&)\s*\p{Lu}[\p{L}'’\-]+)*,?\s+(\d{4}[a-z]?(?:\s*,\s*\d{4}[a-z]?)*)$",
    )
    .unwrap()
});
static NARRATIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(\p{Lu}[\p{L}'’\-]+)(?:\s+et\s+al\.?|\s+(?:and|&)\s+\p{Lu}[\p{L}'’\-]+)?\s+\((\d{4}[a-z]?)\)",
    )
    .unwrap()
});
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{4}[a-z]?").unwrap());

/// Reads the structure of a Markdown or plain-text source.
pub fn parse(source: &str, flavor: Flavor) -> Document<'_> {
    let format = match flavor {
        Flavor::Markdown => TextFormat::Markdown,
        Flavor::Plain => TextFormat::Plain,
    };
    let prose = awm_ste::prose_view(source, format);
    let mut found = match flavor {
        Flavor::Markdown => markdown(source),
        Flavor::Plain => plain(source, &prose),
    };
    captions(source, &prose, &mut found);

    let (sections, abstract_range, body_end) = sections(source, &found.headings);
    let related = sections
        .iter()
        .find(|s| s.role == Role::Related)
        .map(|s| s.heading.start..s.end);
    for m in QUOTE.find_iter(source) {
        if !related.as_ref().is_some_and(|r| r.contains(&m.start())) {
            found.exhibits.push(Exhibit { range: m.range() });
        }
    }
    found.exhibits.sort_by_key(|e| e.range.start);

    let declared: HashSet<usize> = found.captions.iter().map(|c| c.start).collect();
    let (references, citations) = inline(source, &prose, &declared);
    found.labels.sort_by_key(|l| l.at.start);
    let mut keys = HashSet::new();
    found.labels.retain(|l| keys.insert(l.key.clone()));

    Document {
        source,
        format,
        start: 0,
        body_end,
        end: source.len(),
        has_tables: flavor == Flavor::Markdown,
        sections,
        headings: found
            .headings
            .iter()
            .map(|h| Heading {
                level: h.level,
                range: h.range.clone(),
            })
            .collect(),
        abstract_range,
        labels: found.labels,
        references,
        citations,
        excluded: found.excluded,
        tables: found.tables,
        exhibits: found.exhibits,
        prose,
    }
}

fn heading(level: u8, range: Range<usize>, text: &str) -> RawHeading {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (number, title) = match NUMBERED_TITLE.iter().find_map(|p| p.captures(&text)) {
        Some(m) => (
            Some(m[1].trim_end_matches(['.', ':']).to_owned()),
            m[2].to_owned(),
        ),
        None => (None, text),
    };
    RawHeading {
        level,
        range,
        title,
        number,
    }
}

fn markdown(source: &str) -> Found {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_MATH
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
    let mut found = Found::default();
    let mut heading_text: Option<(u8, usize, String)> = None;
    let mut table: Option<(usize, Vec<Vec<Cell>>, usize)> = None;
    let mut cell: Option<String> = None;
    let mut image: Option<(usize, String)> = None;
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                heading_text = Some((level as u8, range.start, String::new()));
            }
            Event::End(TagEnd::Heading(_)) => {
                // A long "heading" is a paragraph above a stray rule.
                if let Some((level, start, text)) = heading_text.take()
                    && text.split_whitespace().count() <= MAX_HEADING_WORDS
                {
                    found.headings.push(heading(level, start..range.end, &text));
                }
            }
            Event::Start(Tag::Table(_)) => table = Some((range.start, Vec::new(), 0)),
            Event::End(TagEnd::Table) => {
                if let Some((start, rows, headers)) = table.take() {
                    found
                        .tables
                        .push(tables::table(start..range.end, &rows, Some(headers)));
                    found.excluded.push(start..range.end);
                }
            }
            Event::Start(Tag::TableHead | Tag::TableRow) => {
                if let Some((_, rows, _)) = &mut table {
                    rows.push(Vec::new());
                }
            }
            Event::End(TagEnd::TableHead) => {
                if let Some((_, _, headers)) = &mut table {
                    *headers += 1;
                }
            }
            Event::Start(Tag::TableCell) => cell = Some(String::new()),
            Event::End(TagEnd::TableCell) => {
                if let (Some(text), Some((_, rows, _))) = (cell.take(), &mut table)
                    && let Some(row) = rows.last_mut()
                {
                    row.push(Cell {
                        text,
                        span: 1,
                        covered: false,
                    });
                }
            }
            Event::Start(Tag::CodeBlock(_)) | Event::Start(Tag::BlockQuote(_)) => {
                found.exhibits.push(Exhibit {
                    range: range.clone(),
                });
                found.excluded.push(range);
            }
            Event::Start(Tag::HtmlBlock) => found.excluded.push(range),
            Event::Start(Tag::Image { .. }) => image = Some((range.start, String::new())),
            Event::End(TagEnd::Image) => {
                if let Some((start, alt)) = image.take()
                    && let Some(label) = caption_label(&alt, start..range.end)
                {
                    found.labels.push(label);
                }
            }
            Event::DisplayMath(math) => {
                if let Some(m) = EQUATION_TAG.captures(&math) {
                    let number = m.get(1).or(m.get(2)).map_or("", |g| g.as_str());
                    found.labels.push(Label {
                        key: format!("Equation {number}"),
                        at: range,
                        kind: ObjectKind::Equation,
                        name: format!("Equation {number}"),
                    });
                }
            }
            Event::Text(text) | Event::Code(text) | Event::InlineMath(text) => {
                for buffer in [
                    heading_text.as_mut().map(|(_, _, t)| t),
                    cell.as_mut(),
                    image.as_mut().map(|(_, t)| t),
                ]
                .into_iter()
                .flatten()
                {
                    buffer.push_str(&text);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, _, text)) = &mut heading_text {
                    text.push(' ');
                }
            }
            _ => {}
        }
    }
    found
}

/// Plain text: headings are lines of their own, numbered or with a usual
/// section title, of at most twelve words and without a final stop.
fn plain(source: &str, prose: &ProseView) -> Found {
    let mut found = Found::default();
    for block in &prose.blocks {
        let text = source[block.range.clone()].trim();
        if text.contains('\n')
            || text.split_whitespace().count() > 12
            || text.ends_with(['.', ',', ';', '?', '!'])
        {
            continue;
        }
        let candidate = heading(0, block.range.clone(), text);
        let level = match &candidate.number {
            Some(number) if candidate.title.starts_with(|c: char| c.is_uppercase()) => {
                1 + number.matches('.').count() as u8
            }
            None if Role::of(&candidate.title) != Role::Other
                && candidate.title.split_whitespace().count() <= 4 =>
            {
                1
            }
            _ => continue,
        };
        found.excluded.push(block.range.clone());
        found.headings.push(RawHeading { level, ..candidate });
    }
    found
}

/// Paragraphs that start with "Figure 2:" or "Table 1." declare an object.
/// They are captions, not running prose; one that announces an example is
/// an exhibit.
fn captions(source: &str, prose: &ProseView, found: &mut Found) {
    for block in prose
        .blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Paragraph)
    {
        let text = &source[block.range.clone()];
        let Some(label) = caption_label(text, block.range.clone()) else {
            continue;
        };
        if EXAMPLE_CAPTION
            .find(text)
            .is_some_and(|m| text[..m.start()].chars().count() <= 160)
        {
            found.exhibits.push(Exhibit {
                range: block.range.clone(),
            });
        }
        found.captions.push(block.range.clone());
        found.excluded.push(block.range.clone());
        found.labels.push(label);
    }
}

fn caption_label(text: &str, at: Range<usize>) -> Option<Label> {
    let m = CAPTION.captures(text)?;
    let kind = if m[1].to_lowercase().starts_with("fig") {
        ObjectKind::Figure
    } else {
        ObjectKind::Table
    };
    let key = format!("{} {}", kind.name(), &m[2]);
    Some(Label {
        name: key.clone(),
        key,
        at,
        kind,
    })
}

/// Sections from the headings: the top level is that of the introduction,
/// or else the highest one below a lone title. A heading "Abstract" holds
/// the abstract. The body ends at the
/// first section named as an appendix, acknowledgements or references, or
/// at a supplementary section after the conclusion.
fn sections(source: &str, headings: &[RawHeading]) -> (Vec<Section>, Option<Range<usize>>, usize) {
    let is_abstract = |h: &RawHeading| Role::of(&h.title) == Role::Abstract;
    let next_at_or_above = |i: usize| {
        headings[i + 1..]
            .iter()
            .find(|h| h.level <= headings[i].level)
            .map_or(source.len(), |h| h.range.start)
    };
    let abstract_range = headings
        .iter()
        .position(is_abstract)
        .map(|i| headings[i].range.end..next_at_or_above(i));
    let levels: Vec<u8> = headings
        .iter()
        .filter(|h| !is_abstract(h))
        .map(|h| h.level)
        .collect();
    let Some(&highest) = levels.iter().min() else {
        return (Vec::new(), abstract_range, source.len());
    };
    let lone_title = levels.iter().filter(|&&l| l == highest).count() == 1 && levels[0] == highest;
    let introduction = headings
        .iter()
        .find(|h| Role::of(&h.title) == Role::Introduction)
        .map(|h| h.level);
    let top = if introduction.is_some() {
        introduction
    } else if lone_title {
        levels.iter().copied().filter(|&l| l > highest).min()
    } else {
        Some(highest)
    };
    let Some(top) = top else {
        return (Vec::new(), abstract_range, source.len());
    };
    // Top-level headings before the introduction belong to the title.
    let first = headings
        .iter()
        .find(|h| h.level == top && Role::of(&h.title) == Role::Introduction)
        .map_or(0, |h| h.range.start);
    let tops: Vec<&RawHeading> = headings
        .iter()
        .filter(|h| h.level == top && !is_abstract(h) && h.range.start >= first)
        .collect();
    let roles: Vec<Role> = tops.iter().map(|h| Role::of(&h.title)).collect();

    let mut appendix = tops.iter().position(|h| {
        APPENDIX_TITLE.is_match(&h.title)
            || h.number
                .as_deref()
                .is_some_and(|n| n.starts_with(|c: char| c.is_ascii_uppercase()))
    });
    if appendix.is_none()
        && let Some(conclusion) = roles.iter().rposition(|&r| r == Role::Conclusion)
    {
        appendix =
            (conclusion + 1..tops.len()).find(|&i| AFTER_CONCLUSION.is_match(&tops[i].title));
    }
    let body_end = appendix.map_or(source.len(), |i| tops[i].range.start);
    let explicit = tops.iter().any(|h| h.number.is_some());
    let (mut number, mut letter) = (0, b'A');
    let sections = tops
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let in_appendix = h.range.start >= body_end;
            let printed = if explicit {
                h.number.clone()
            } else if in_appendix || roles[i] == Role::Appendix {
                let printed = (letter as char).to_string();
                letter = letter.saturating_add(1);
                Some(printed)
            } else {
                number += 1;
                Some(number.to_string())
            };
            let mut end = tops
                .get(i + 1)
                .map_or(source.len(), |next| next.range.start);
            if !in_appendix {
                end = end.min(body_end);
            }
            Section {
                title: h.title.clone(),
                role: roles[i],
                number: printed,
                heading: h.range.clone(),
                end,
                appendix: in_appendix,
            }
        })
        .collect();
    (sections, abstract_range, body_end)
}

/// Printed references and citations in the prose, outside inline code and
/// math. A caption's own number is not a reference.
fn inline(
    source: &str,
    prose: &ProseView,
    captions: &HashSet<usize>,
) -> (Vec<Reference>, Vec<Citation>) {
    let mut references = Vec::new();
    let mut citations = Vec::new();
    for block in &prose.blocks {
        let range = block.range.clone();
        let text = &source[range.clone()];
        let in_code = |at: Range<usize>| {
            block
                .code
                .iter()
                .any(|c| c.start < at.end && at.start < c.end)
        };
        for m in PRINTED_REFERENCE.captures_iter(text) {
            let whole = m.get(0).expect("the match");
            if captions.contains(&range.start)
                && text[..whole.start()]
                    .trim_start_matches(['*', '_', ' '])
                    .is_empty()
            {
                continue;
            }
            let kind = match m[1].chars().next() {
                Some('F') => ObjectKind::Figure,
                Some('T') => ObjectKind::Table,
                _ => ObjectKind::Equation,
            };
            let numbers: Vec<_> = [m.get(2), m.get(3)].into_iter().flatten().collect();
            let at =
                range.start + numbers[0].start()..range.start + numbers[numbers.len() - 1].end();
            if in_code(at.clone()) {
                continue;
            }
            references.push(Reference {
                range: at,
                keys: numbers
                    .iter()
                    .map(|n| format!("{} {}", kind.name(), n.as_str()))
                    .collect(),
            });
        }
        let mut found: Vec<Citation> = Vec::new();
        for m in NUMERIC_CITATION.captures_iter(text) {
            found.push(Citation {
                range: shift(m.get(0).expect("the match").range(), range.start),
                keys: numeric_keys(&m[1]),
            });
        }
        for m in PANDOC_CITATION.find_iter(text) {
            let keys: Vec<String> = PANDOC_KEY
                .captures_iter(m.as_str())
                .map(|k| k[1].to_owned())
                .collect();
            let start = m.start()
                + (m.as_str().len() - m.as_str().trim_start_matches([' ', '\t', '\n', '(']).len());
            if !keys.is_empty() {
                found.push(Citation {
                    range: shift(start..m.end(), range.start),
                    keys,
                });
            }
        }
        for m in PARENTHETICAL.captures_iter(text) {
            let mut keys = Vec::new();
            for item in m[1].split(';') {
                let Some(work) = AUTHOR_YEAR.captures(item.trim()) else {
                    keys.clear();
                    break;
                };
                for year in YEAR.find_iter(&work[2]) {
                    keys.push(format!("{} {}", work[1].to_lowercase(), year.as_str()));
                }
            }
            if !keys.is_empty() {
                found.push(Citation {
                    range: shift(m.get(0).expect("the match").range(), range.start),
                    keys,
                });
            }
        }
        for m in NARRATIVE.captures_iter(text) {
            found.push(Citation {
                range: shift(m.get(0).expect("the match").range(), range.start),
                keys: vec![format!("{} {}", m[1].to_lowercase(), &m[2])],
            });
        }
        found.retain(|c| !in_code(c.range.clone()));
        found.sort_by_key(|c| (c.range.start, std::cmp::Reverse(c.range.end)));
        let mut end = 0;
        for citation in found {
            if citation.range.start >= end {
                end = citation.range.end;
                citations.push(citation);
            }
        }
    }
    (references, citations)
}

fn shift(range: Range<usize>, by: usize) -> Range<usize> {
    range.start + by..range.end + by
}

/// "3, 5-7" as the keys 3, 5, 6 and 7.
fn numeric_keys(list: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for item in list.split(',') {
        let bounds: Vec<u32> = item
            .split(['-', '–'])
            .filter_map(|n| n.trim().parse().ok())
            .collect();
        match bounds.as_slice() {
            [first, last] if first <= last && last - first < 100 => {
                keys.extend((*first..=*last).map(|n| n.to_string()));
            }
            _ => keys.extend(bounds.iter().map(u32::to_string)),
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_structure() {
        let source = "# A Title\n\n## Abstract\n\nWe study it.\n\n## 1 Introduction\n\n\
            Prior work [3, 5-6] and (Smith et al., 2020; Doe, 2019) differ, as Lee (2021) notes. \
            See Figure 2 and Section 2.\n\n## 2 Method\n\n![Figure 2: The model.](m.png)\n\n\
            Table 1: An example of output.\n\n| Model | Acc |\n|---|---|\n| A | 1.0 |\n| B | 2.0 |\n| C | 3.0 |\n| D | 4.0 |\n\n\
            ## References\n\n[1] A. Paper.\n";
        let doc = parse(source, Flavor::Markdown);
        let sections: Vec<_> = doc
            .sections
            .iter()
            .map(|s| (s.title.as_str(), s.number.as_deref(), s.appendix))
            .collect();
        assert_eq!(
            sections,
            [
                ("Introduction", Some("1"), false),
                ("Method", Some("2"), false),
                ("References", None, true),
            ]
        );
        assert!(doc.abstract_range.is_some());
        let keys: Vec<_> = doc.citations.iter().map(|c| c.keys.join(",")).collect();
        assert_eq!(keys, ["3,5,6", "smith 2020,doe 2019", "lee 2021", "1"]);
        let labels: Vec<_> = doc.labels.iter().map(|l| l.key.as_str()).collect();
        assert_eq!(labels, ["Figure 2", "Table 1"]);
        assert_eq!(doc.references[0].keys, ["Figure 2"]);
        assert!(doc.tables[0].is_result_table());
        assert_eq!(doc.exhibits.len(), 1);
    }

    #[test]
    fn plain_headings() {
        let source = "Abstract\n\nWe study it.\n\n1 Introduction\n\nIt starts here.\n\n\
            2.1 Data\n\nThe data.\n\nAppendix A Proofs\n\nThe proofs.\n";
        let doc = parse(source, Flavor::Plain);
        let titles: Vec<_> = doc
            .sections
            .iter()
            .map(|s| (s.title.as_str(), s.appendix))
            .collect();
        assert_eq!(titles, [("Introduction", false), ("Proofs", true)]);
        assert!(doc.abstract_range.is_some());
        assert!(!doc.has_tables);
    }
}
