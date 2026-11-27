//! Splitting a paper into sections.
//!
//! Every section covers its heading and the text up to the next heading of
//! any level, so the sections of a paper partition it. Section ids are paths
//! of heading slugs, such as `experiments/ablations`, so an id names a section
//! together with its subsections; excluding or replacing a section acts on
//! all of them.

use std::sync::LazyLock;

use awm_core::report::{RemovedSection, SectionKind};
use awm_core::{ReviewSpec, TextFormat};
use regex::Regex;

use crate::budget::TokenCounter;
use crate::{Result, ReviewError};

/// Id of the text before the first heading: the title, authors and abstract.
pub const FRONT_MATTER_ID: &str = "front-matter";

/// Id of a paper without headings.
pub const WHOLE_PAPER_ID: &str = "paper";

/// One section of the paper source, with its heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Stable id for `exclude_sections` and `replace_sections`: the path of
    /// heading slugs from the top-level section down to this one.
    pub id: String,
    pub title: String,
    /// Nesting depth; top-level sections have depth 0.
    pub depth: usize,
    pub kind: SectionKind,
    /// The heading line followed by the section's own text, up to the next
    /// heading of any level.
    pub text: String,
    /// Bytes of `text` that belong to the heading line; zero for sections
    /// without a heading.
    pub heading_len: usize,
}

impl Section {
    /// Whether `other` is this section or one of its subsections.
    pub fn contains(&self, other: &Section) -> bool {
        is_within(&other.id, &self.id)
    }

    pub fn heading(&self) -> &str {
        &self.text[..self.heading_len]
    }
}

/// Whether the section `id` is `ancestor` or lies inside it.
pub(crate) fn is_within(id: &str, ancestor: &str) -> bool {
    id == ancestor || (id.starts_with(ancestor) && id.as_bytes()[ancestor.len()] == b'/')
}

/// Resolves [`TextFormat::Auto`] from the text; other formats are returned
/// unchanged.
pub fn detect_format(text: &str, format: TextFormat) -> TextFormat {
    static LATEX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\(?:documentclass|begin\{document\}|(?:sub)*section\*?\s*[\[{])").unwrap()
    });
    match format {
        TextFormat::Auto if LATEX.is_match(text) => TextFormat::Latex,
        TextFormat::Auto if !markdown_headings(text).is_empty() => TextFormat::Markdown,
        TextFormat::Auto => TextFormat::Plain,
        other => other,
    }
}

/// Splits `paper` at its section headings. Text before the first heading is
/// a section of its own.
pub fn split(paper: &str, format: TextFormat) -> Result<Vec<Section>> {
    let (headings, appendix_start) = match detect_format(paper, format) {
        TextFormat::Markdown => (markdown_headings(paper), None),
        TextFormat::Latex => latex_headings(paper),
        TextFormat::Plain | TextFormat::Auto => (Vec::new(), None),
    };
    Ok(build_sections(paper, &headings, appendix_start))
}

/// The sections to send, and those left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub sections: Vec<Section>,
    pub removed: Vec<RemovedSection>,
}

impl Prepared {
    /// The paper as sent to the model.
    pub fn text(&self) -> String {
        self.sections.iter().map(|s| s.text.as_str()).collect()
    }
}

/// Applies the spec's exclusions and replacements, and strips references
/// unless the spec keeps them. Never cuts within a section. Fails on section
/// ids that the paper does not have and on edits that overlap. A replacement
/// keeps the section's heading and takes the place of its text and of its
/// subsections. `counter` measures the removed sections.
pub fn prepare(
    sections: Vec<Section>,
    spec: &ReviewSpec,
    counter: &TokenCounter,
) -> Result<Prepared> {
    check_edits(&sections, spec)?;
    let mut kept = Vec::with_capacity(sections.len());
    let mut removed = Vec::new();
    let mut i = 0;
    while i < sections.len() {
        let section = &sections[i];
        let subtree_end = i + sections[i..]
            .iter()
            .take_while(|s| section.contains(s))
            .count();
        if let Some(replacement) = spec.replace_sections.get(&section.id) {
            kept.push(replaced(section, replacement));
        } else if spec.exclude_sections.contains(&section.id)
            || (spec.strip_references && section.kind == SectionKind::References)
        {
            let text: String = sections[i..subtree_end]
                .iter()
                .map(|s| s.text.as_str())
                .collect();
            removed.push(RemovedSection {
                id: section.id.clone(),
                title: section.title.clone(),
                kind: section.kind,
                tokens: counter.count(&text)?,
            });
        } else {
            kept.push(section.clone());
            i += 1;
            continue;
        }
        i = subtree_end;
    }
    Ok(Prepared {
        sections: kept,
        removed,
    })
}

fn check_edits(sections: &[Section], spec: &ReviewSpec) -> Result<()> {
    let edited: Vec<&str> = spec
        .exclude_sections
        .iter()
        .chain(spec.replace_sections.keys())
        .map(String::as_str)
        .collect();
    let unknown: Vec<&str> = edited
        .iter()
        .copied()
        .filter(|id| !sections.iter().any(|s| s.id == *id))
        .collect();
    if !unknown.is_empty() {
        let known: Vec<&str> = sections.iter().map(|s| s.id.as_str()).collect();
        return Err(ReviewError::InvalidInput(format!(
            "unknown section ids {unknown:?}; the paper's sections are {known:?}"
        )));
    }
    for (i, a) in edited.iter().enumerate() {
        if let Some(b) = edited[i + 1..]
            .iter()
            .find(|b| is_within(a, b) || is_within(b, a))
        {
            return Err(ReviewError::InvalidInput(format!(
                "sections {a:?} and {b:?} overlap; exclude or replace only one of them"
            )));
        }
    }
    Ok(())
}

fn replaced(section: &Section, replacement: &str) -> Section {
    let heading = section.heading();
    let mut text = String::with_capacity(heading.len() + replacement.len() + 3);
    text.push_str(heading);
    if !heading.is_empty() && !heading.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(replacement.trim_end());
    text.push_str("\n\n");
    Section {
        text,
        ..section.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Heading {
    /// Smaller is more important.
    level: i32,
    title: String,
    /// Byte range of the heading line.
    start: usize,
    end: usize,
    /// Kind forced by the markup, such as a LaTeX bibliography environment.
    kind: Option<SectionKind>,
}

fn build_sections(
    paper: &str,
    headings: &[Heading],
    appendix_start: Option<usize>,
) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let first_start = headings.first().map_or(paper.len(), |h| h.start);
    if !paper[..first_start].trim().is_empty() {
        let (id, title) = if headings.is_empty() {
            (WHOLE_PAPER_ID, "Paper")
        } else {
            (FRONT_MATTER_ID, "Front matter")
        };
        sections.push(Section {
            id: id.to_owned(),
            title: title.to_owned(),
            depth: 0,
            kind: SectionKind::Body,
            text: paper[..first_start].to_owned(),
            heading_len: 0,
        });
    }

    // Open ancestors: (level, index into `sections`).
    let mut stack: Vec<(i32, usize)> = Vec::new();
    let mut appendix_mode = false;
    for (i, heading) in headings.iter().enumerate() {
        let end = headings.get(i + 1).map_or(paper.len(), |h| h.start);
        while stack
            .last()
            .is_some_and(|&(level, _)| level >= heading.level)
        {
            stack.pop();
        }
        let parent = stack.last().map(|&(_, index)| &sections[index]);

        let own_kind = heading.kind.or_else(|| classify_title(&heading.title));
        if own_kind == Some(SectionKind::Appendix)
            || appendix_start.is_some_and(|start| heading.start >= start)
        {
            appendix_mode = true;
        }
        let kind = own_kind
            .or_else(|| parent.map(|p| p.kind).filter(|&k| k != SectionKind::Body))
            .unwrap_or(if appendix_mode {
                SectionKind::Appendix
            } else {
                SectionKind::Body
            });

        let slug = slugify(&heading.title);
        let base = match parent {
            Some(parent) => format!("{}/{slug}", parent.id),
            None => slug,
        };
        let depth = parent.map_or(0, |p| p.depth + 1);
        let id = unique_id(&sections, base);
        stack.push((heading.level, sections.len()));
        sections.push(Section {
            id,
            title: heading.title.clone(),
            depth,
            kind,
            text: paper[heading.start..end].to_owned(),
            heading_len: heading.end - heading.start,
        });
    }
    sections
}

fn unique_id(sections: &[Section], base: String) -> String {
    let taken = |id: &str| sections.iter().any(|s| s.id == id);
    if !taken(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !taken(id))
        .expect("an unused suffix exists")
}

/// Lowercase words of the title joined by `-`, at most about 48 bytes long.
fn slugify(title: &str) -> String {
    let mut slug = String::new();
    for word in title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if !slug.is_empty() && slug.len() + word.len() > 48 {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.extend(word.chars().flat_map(char::to_lowercase));
    }
    if slug.is_empty() {
        slug.push_str("section");
    }
    slug
}

/// The kind that a heading's title alone implies, if any.
fn classify_title(title: &str) -> Option<SectionKind> {
    static NUMBERING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[0-9]+|[ivxlc]+\.|[a-z]\.|[a-z](?:\.[0-9]+)+)(?:\.[0-9a-z]+)*[.:)]?\s+")
            .unwrap()
    });
    let lower = title.trim().to_lowercase();
    let stripped = NUMBERING.replace(&lower, "");
    let t = stripped.trim();
    // Whole titles only: "Reference-counted runtimes" is a section of the
    // paper, not its reference list.
    let bare = t.trim_end_matches(|c: char| c.is_ascii_punctuation() || c.is_whitespace());
    if matches!(
        bare,
        "references"
            | "reference"
            | "reference list"
            | "references cited"
            | "references and notes"
            | "bibliography"
            | "works cited"
            | "literature cited"
    ) {
        Some(SectionKind::References)
    } else if t.starts_with("acknowledg") {
        Some(SectionKind::Acknowledgments)
    } else if t.starts_with("appendix")
        || t.starts_with("appendices")
        || t.starts_with("supplementary")
        || t.starts_with("supplemental")
    {
        Some(SectionKind::Appendix)
    } else if [
        "related work",
        "prior work",
        "previous work",
        "literature review",
        "related literature",
    ]
    .iter()
    .any(|phrase| t.contains(phrase))
    {
        Some(SectionKind::RelatedWork)
    } else {
        None
    }
}

/// ATX headings outside fenced code blocks.
fn markdown_headings(text: &str) -> Vec<Heading> {
    static ATX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*$").unwrap());
    static CLOSING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:[ \t]+#+|[ \t]*\{[^{}]*\})+[ \t]*$").unwrap());

    let mut headings = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let line_start = start;
        start += line.len();
        let content = line.trim_end_matches(['\n', '\r']);
        let trimmed = content.trim_start();
        if let Some(c) = trimmed.chars().next().filter(|c| *c == '`' || *c == '~') {
            let run = trimmed.chars().take_while(|&x| x == c).count();
            if run >= 3 {
                match fence {
                    None => fence = Some((c, run)),
                    Some((open, len)) if open == c && run >= len => fence = None,
                    Some(_) => {}
                }
                continue;
            }
        }
        if fence.is_some() {
            continue;
        }
        let Some(captures) = ATX.captures(content) else {
            continue;
        };
        let raw = captures.get(2).map_or("", |m| m.as_str());
        headings.push(Heading {
            level: captures[1].len() as i32,
            title: CLOSING.replace(raw, "").trim().to_owned(),
            start: line_start,
            end: start,
            kind: None,
        });
    }
    demote_title_heading(&mut headings);
    headings
}

/// A Markdown paper often starts with its title as the only top-level
/// heading. That heading belongs to the front matter, not to a section that
/// contains the whole paper.
fn demote_title_heading(headings: &mut Vec<Heading>) {
    let Some(top) = headings.iter().map(|h| h.level).min() else {
        return;
    };
    let top_count = headings.iter().filter(|h| h.level == top).count();
    if top_count == 1 && headings.len() > 1 && headings[0].level == top {
        headings.remove(0);
    }
}

/// Sectioning commands, bibliographies and the start of the appendix.
fn latex_headings(text: &str) -> (Vec<Heading>, Option<usize>) {
    static COMMAND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\\(?:(part|chapter|section|subsection|subsubsection)\b\*?|(appendix)\b|begin\{(appendices|thebibliography)\}|(bibliography)\{|(printbibliography)\b)",
        )
        .unwrap()
    });

    let mut headings: Vec<Heading> = Vec::new();
    let mut appendix_start = None;
    for captures in COMMAND.captures_iter(text) {
        let whole = captures.get(0).expect("group 0 always matches");
        if in_comment(text, whole.start()) {
            continue;
        }
        let line_start = text[..whole.start()].rfind('\n').map_or(0, |i| i + 1);
        let line_end = text[whole.start()..]
            .find('\n')
            .map_or(text.len(), |i| whole.start() + i + 1);
        if let Some(name) = captures.get(1) {
            let level = match name.as_str() {
                "part" => -1,
                "chapter" => 0,
                "section" => 1,
                "subsection" => 2,
                _ => 3,
            };
            let Some(title) = latex_argument(&text[whole.end()..]) else {
                continue;
            };
            headings.push(Heading {
                level,
                title: latex_to_plain(title),
                start: line_start,
                end: line_end,
                kind: None,
            });
        } else if captures.get(2).is_some()
            || captures.get(3).is_some_and(|m| m.as_str() == "appendices")
        {
            appendix_start.get_or_insert(whole.start());
        } else {
            // A bibliography: a section of its own unless a references
            // heading already introduced it.
            let introduced = headings.last().is_some_and(|h| {
                h.kind == Some(SectionKind::References)
                    || classify_title(&h.title) == Some(SectionKind::References)
            });
            if !introduced {
                let level = headings.iter().map(|h| h.level).filter(|&l| l >= 0).min();
                headings.push(Heading {
                    level: level.unwrap_or(1),
                    title: "References".to_owned(),
                    start: line_start,
                    end: line_start,
                    kind: Some(SectionKind::References),
                });
            }
        }
    }
    (headings, appendix_start)
}

/// Whether `pos` follows an unescaped `%` on its line.
fn in_comment(text: &str, pos: usize) -> bool {
    let start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
    let mut escaped = false;
    for c in text[start..pos].chars() {
        match c {
            '\\' => escaped = !escaped,
            '%' if !escaped => return true,
            _ => escaped = false,
        }
    }
    false
}

/// The mandatory argument after a command, skipping one optional `[...]`
/// argument: the text inside the braces.
fn latex_argument(rest: &str) -> Option<&str> {
    let mut s = rest.trim_start();
    if s.starts_with('[') {
        let close = balanced_end(s, '[', ']')?;
        s = s[close..].trim_start();
    }
    if !s.starts_with('{') {
        return None;
    }
    let close = balanced_end(s, '{', '}')?;
    Some(&s[1..close - 1])
}

/// Byte index past the bracket that closes the one at the start of `s`.
fn balanced_end(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + c.len_utf8());
            }
        }
    }
    None
}

/// Readable text of a LaTeX heading: labels and footnotes dropped, other
/// commands replaced by their arguments.
fn latex_to_plain(title: &str) -> String {
    static DROP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\(?:label|footnote|thanks|cite\w*|ref)\{[^{}]*\}").unwrap());
    static COMMAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\[A-Za-z]+\*?").unwrap());
    let text = DROP.replace_all(title, "");
    let text = COMMAND.replace_all(&text, "");
    let text: String = text
        .chars()
        .map(|c| if c == '~' { ' ' } else { c })
        .filter(|c| !matches!(c, '{' | '}' | '$'))
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::tests::{PAPER, counter, spec};

    fn ids(sections: &[Section]) -> Vec<(&str, SectionKind)> {
        sections.iter().map(|s| (s.id.as_str(), s.kind)).collect()
    }

    #[test]
    fn markdown_sections_partition_the_paper() {
        let paper = "# A Study of Things\n\nAbstract text.\n\n## 1 Introduction\nIntro.\n\
                     ```\n## not a heading\n```\n## 2 Related Work\nOthers.\n### 2.1 Older work\nOld.\n\
                     ## 3 Method {#sec:method}\nOurs.\n## Acknowledgments\nThanks.\n\
                     ## References\n[1] X.\n## Appendix A: Proofs\nProof.\n## B Extra results\nMore.\n";
        let sections = split(paper, TextFormat::Auto).unwrap();
        assert_eq!(
            ids(&sections),
            [
                (FRONT_MATTER_ID, SectionKind::Body),
                ("1-introduction", SectionKind::Body),
                ("2-related-work", SectionKind::RelatedWork),
                ("2-related-work/2-1-older-work", SectionKind::RelatedWork),
                ("3-method", SectionKind::Body),
                ("acknowledgments", SectionKind::Acknowledgments),
                ("references", SectionKind::References),
                ("appendix-a-proofs", SectionKind::Appendix),
                ("b-extra-results", SectionKind::Appendix),
            ]
        );
        let rebuilt: String = sections.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(rebuilt, paper);
        assert!(sections[1].text.contains("## not a heading"));
        assert_eq!(sections[4].title, "3 Method");
        assert_eq!(sections[4].heading(), "## 3 Method {#sec:method}\n");
    }

    #[test]
    fn latex_sections() {
        let paper = "\\documentclass{article}\n\\begin{document}\n\\begin{abstract}Hi.\\end{abstract}\n\
                     \\section{Introduction}\\label{sec:intro}\nText.\n\
                     % \\section{Commented out}\n\
                     \\section[Short]{Results on \\emph{Things}}\nMore.\n\\subsection*{Details}\nD.\n\
                     \\section*{Acknowledgements}\nThanks.\n\
                     \\begin{thebibliography}{9}\n\\bibitem{a} A.\n\\end{thebibliography}\n\
                     \\appendix\n\\section{Proofs}\nP.\n\\section{Introduction}\nAgain.\n\\end{document}\n";
        assert_eq!(detect_format(paper, TextFormat::Auto), TextFormat::Latex);
        let sections = split(paper, TextFormat::Auto).unwrap();
        assert_eq!(
            ids(&sections),
            [
                (FRONT_MATTER_ID, SectionKind::Body),
                ("introduction", SectionKind::Body),
                ("results-on-things", SectionKind::Body),
                ("results-on-things/details", SectionKind::Body),
                ("acknowledgements", SectionKind::Acknowledgments),
                ("references", SectionKind::References),
                ("proofs", SectionKind::Appendix),
                ("introduction-2", SectionKind::Appendix),
            ]
        );
        assert!(sections[5].text.starts_with("\\begin{thebibliography}"));
        assert_eq!(sections[5].heading_len, 0);
    }

    #[test]
    fn only_whole_titles_name_the_references() {
        assert_eq!(classify_title("References"), Some(SectionKind::References));
        assert_eq!(
            classify_title("7 Bibliography."),
            Some(SectionKind::References)
        );
        assert_eq!(
            classify_title("Reference-counted functional runtimes."),
            None
        );
        assert_eq!(classify_title("References to prior designs"), None);
    }

    #[test]
    fn plain_text_is_one_section() {
        let sections = split("Just some text.\nMore text.\n", TextFormat::Auto).unwrap();
        assert_eq!(ids(&sections), [(WHOLE_PAPER_ID, SectionKind::Body)]);
    }

    #[test]
    fn containment_follows_id_paths() {
        let sections = split("## A\nx\n### B\ny\n## AB\nz\n", TextFormat::Markdown).unwrap();
        let [a, b, ab] = &sections[..] else {
            panic!("three sections expected");
        };
        assert!(a.contains(b));
        assert!(!a.contains(ab));
        assert!(!b.contains(a));
    }

    #[test]
    fn strips_references_by_default() {
        let spec = spec(PAPER);
        let counter = counter();
        let sections = split(PAPER, TextFormat::Markdown).unwrap();
        let references = sections.iter().find(|s| s.id == "references").unwrap();
        let reference_tokens = counter.count(&references.text).unwrap();

        let prepared = prepare(sections, &spec, &counter).unwrap();
        let text = prepared.text();
        assert!(!text.contains("[1] r1"));
        assert!(text.contains("## Appendix\na1"));
        assert_eq!(prepared.removed.len(), 1);
        assert_eq!(prepared.removed[0].id, "references");
        assert_eq!(prepared.removed[0].tokens, reference_tokens);
    }

    #[test]
    fn excludes_and_replaces_subtrees() {
        let mut spec = spec(PAPER);
        spec.strip_references = false;
        spec.exclude_sections = vec!["appendix".into()];
        spec.replace_sections
            .insert("related-work".into(), "Condensed.".into());
        let sections = split(PAPER, TextFormat::Markdown).unwrap();
        let prepared = prepare(sections, &spec, &counter()).unwrap();
        let text = prepared.text();
        assert!(text.contains("## Related Work\nCondensed.\n\n## Method\n"));
        assert!(!text.contains("Older work"));
        assert!(text.contains("[1] r1"));
        assert!(!text.contains("a1"));
        assert_eq!(prepared.removed[0].id, "appendix");
    }

    #[test]
    fn rejects_unknown_and_overlapping_ids() {
        let mut spec = spec(PAPER);
        spec.exclude_sections = vec!["nope".into()];
        let sections = split(PAPER, TextFormat::Markdown).unwrap();
        let error = prepare(sections.clone(), &spec, &counter()).unwrap_err();
        assert!(error.to_string().contains("\"nope\""), "{error}");

        spec.exclude_sections = vec!["related-work/older-work".into()];
        spec.replace_sections
            .insert("related-work".into(), "x".into());
        let error = prepare(sections, &spec, &counter()).unwrap_err();
        assert!(error.to_string().contains("overlap"), "{error}");
    }
}
