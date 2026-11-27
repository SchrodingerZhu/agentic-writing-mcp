//! The structure of a LaTeX paper: sections, labels, references, citations,
//! floats, tables and exhibits.
//!
//! The source is expected to be one file, with `\input` and `\include`
//! already inlined. The body ends at the appendix, the acknowledgements or
//! the bibliography, whichever comes first.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use awm_core::TextFormat;
use regex::Regex;

use crate::document::{
    Citation, Document, Exhibit, Heading, Label, ObjectKind, Reference, Role, Section, clean_title,
};
use crate::tables;

/// Environments whose content is not running prose.
const NOT_PROSE: &[&str] = &[
    "figure",
    "table",
    "algorithm",
    "algorithmic",
    "wrapfigure",
    "wraptable",
    "sidewaystable",
    "tabular",
    "tabularx",
    "longtable",
    "minipage",
    "tcolorbox",
    "tcblisting",
    "lstlisting",
    "lstinputlisting",
    "verbatim",
    "Verbatim",
    "boxedverbatim",
    "alltt",
    "minted",
    "framed",
    "mdframed",
    "shaded",
    "promptbox",
    "prompt",
    "tikzpicture",
    "listing",
    "boxedminipage",
    "comment",
    "tabbing",
    "exampleblock",
    "chat",
    "dialogue",
    "quote",
    "quotation",
    "verse",
];

/// Environments whose content is not LaTeX.
const RAW: &[&str] = &[
    "verbatim",
    "Verbatim",
    "lstlisting",
    "minted",
    "comment",
    "filecontents",
    "filecontents*",
];

/// Display environments that hold material the work consumed or produced.
const EXHIBITS: &[&str] = &[
    "verbatim",
    "lstlisting",
    "minted",
    "quoting",
    "quote",
    "tcolorbox",
    "mdframed",
    "exampleblock",
    "promptbox",
    "examplebox",
];

const MATH: &[&str] = &[
    "equation",
    "align",
    "gather",
    "multline",
    "eqnarray",
    "displaymath",
    "flalign",
    "alignat",
    "subequations",
];

const THEOREMS: &[&str] = &[
    "theorem",
    "lemma",
    "proposition",
    "corollary",
    "definition",
    "assumption",
    "remark",
    "claim",
    "conjecture",
];

const TABULARS: &[&str] = &["tabular", "tabular*", "tabularx", "longtable", "tabulary"];

const ACKNOWLEDGEMENTS: &[&str] = &["ack", "acks", "acknowledgments", "acknowledgements"];

/// Citation commands of natbib and biblatex beyond `\cite...`.
const CITE_COMMANDS: &[&str] = &[
    "parencite",
    "Parencite",
    "textcite",
    "Textcite",
    "autocite",
    "Autocite",
    "footcite",
    "smartcite",
    "Smartcite",
    "supercite",
    "fullcite",
    "footfullcite",
];

/// Commands with "ref" in their name that are not references.
static NOT_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)href|name$|format|stepcounter|fraction|hyperref|refstyle|prefix|url|newref|labelref|reftitle")
        .unwrap()
});

/// Titles that start the appendix.
static APPENDIX_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:appendix|appendices|supplementary|acknowledg)").unwrap()
});

/// Titles of a section after the conclusion that starts the appendix of a
/// paper without `\appendix`.
static APPENDIX_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)appendix|supplement|acknowledg|implementation details?|additional (?:results?|experiments?|details?|analys)|further (?:results?|details?|analys)|proofs?|derivations?|extended|broader impact|checklist|ethic",
    )
    .unwrap()
});

static REFERENCES_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:references|bibliography)\s*$").unwrap());

/// Captions that announce an example, a case or a failure.
static EXAMPLE_CAPTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:an example|example of|examples? (?:of|from|where)|case stud\w*|failure case|qualitative (?:example|result|analysis)|sample (?:output|response|generation))\b",
    )
    .unwrap()
});

#[derive(Debug)]
struct RawHeading {
    level: u8,
    starred: bool,
    range: Range<usize>,
    title: Range<usize>,
}

#[derive(Debug)]
struct Env {
    name: String,
    range: Range<usize>,
    /// Just after `\begin{name}`.
    content: usize,
}

#[derive(Debug, Default)]
struct Scan {
    headings: Vec<RawHeading>,
    labels: Vec<(String, Range<usize>)>,
    references: Vec<Reference>,
    citations: Vec<Citation>,
    captions: Vec<Range<usize>>,
    envs: Vec<Env>,
    quotes: Vec<Range<usize>>,
    appendix: Option<usize>,
    bibliography: Option<usize>,
    theorems: Vec<String>,
}

/// Reads the structure of a LaTeX source.
pub fn parse(source: &str) -> Document<'_> {
    let scan = Scanner::new(source).run();
    let start = source
        .find("\\begin{document}")
        .map_or(0, |at| at + "\\begin{document}".len());
    let end = source[start..]
        .find("\\end{document}")
        .map_or(source.len(), |at| start + at);
    let inside = |r: &Range<usize>| start <= r.start && r.start < end;

    let headings: Vec<&RawHeading> = scan.headings.iter().filter(|h| inside(&h.range)).collect();
    let tops: Vec<&RawHeading> = headings.iter().copied().filter(|h| h.level == 1).collect();
    let titles: Vec<String> = tops
        .iter()
        .map(|h| clean_title(&source[h.title.clone()]))
        .collect();
    let roles: Vec<Role> = titles.iter().map(|t| Role::of(t)).collect();

    // The appendix starts at `\appendix` or at a section named as one; a
    // paper without either may name its first section after the conclusion
    // as supplementary material.
    let named = tops
        .iter()
        .find(|h| APPENDIX_HEADING.is_match(&source[h.title.clone()]))
        .map(|h| h.range.start);
    let mut appendix = [scan.appendix.filter(|&at| start <= at && at < end), named]
        .into_iter()
        .flatten()
        .min();
    if appendix.is_none()
        && let Some(conclusion) = roles.iter().rposition(|&r| r == Role::Conclusion)
    {
        appendix = (conclusion + 1..tops.len())
            .find(|&i| APPENDIX_TITLE.is_match(&titles[i]))
            .map(|i| tops[i].range.start);
    }
    let references_heading = tops
        .iter()
        .find(|h| REFERENCES_TITLE.is_match(&source[h.title.clone()]))
        .map(|h| h.range.start);
    let acknowledgements = scan
        .envs
        .iter()
        .filter(|e| ACKNOWLEDGEMENTS.contains(&e.name.as_str()) || e.name == "thebibliography")
        .map(|e| e.range.start)
        .min();
    let body_end = [
        appendix,
        scan.bibliography.filter(|&at| start <= at && at < end),
        acknowledgements.filter(|&at| start <= at && at < end),
        references_heading,
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(end);

    let mut sections: Vec<Section> = Vec::with_capacity(tops.len());
    let (mut number, mut letter) = (0, b'A');
    for (i, heading) in tops.iter().enumerate() {
        let appendix = heading.range.start >= body_end;
        let mut section_end = tops.get(i + 1).map_or(end, |next| next.range.start);
        if !appendix {
            section_end = section_end.min(body_end);
        }
        let printed = if heading.starred {
            None
        } else if appendix || roles[i] == Role::Appendix {
            let printed = (letter as char).to_string();
            letter = letter.saturating_add(1);
            Some(printed)
        } else {
            number += 1;
            Some(number.to_string())
        };
        sections.push(Section {
            title: titles[i].clone(),
            role: roles[i],
            number: printed,
            heading: heading.range.clone(),
            end: section_end,
            appendix,
        });
    }

    let theorems: HashSet<&str> = THEOREMS
        .iter()
        .copied()
        .chain(scan.theorems.iter().map(String::as_str))
        .collect();
    let figures = numbered_floats(&scan, &["figure", "figure*", "wrapfigure"]);
    let floats = numbered_floats(&scan, &["table", "table*", "wraptable", "sidewaystable"]);
    let mut seen = HashSet::new();
    let labels = scan
        .labels
        .iter()
        .filter(|(key, at)| inside(at) && seen.insert(key.clone()))
        .map(|(key, at)| {
            let kind = label_kind(&scan.envs, at.start, &theorems);
            let number = match kind {
                ObjectKind::Figure => float_number(&figures, at.start),
                ObjectKind::Table => float_number(&floats, at.start),
                _ => None,
            };
            let name = match (kind, number) {
                (_, Some(number)) => format!("{} {number} ({key})", kind.name()),
                (ObjectKind::Other, None) => format!("the object labelled {key}"),
                (_, None) => format!("{} {key}", kind.name()),
            };
            Label {
                key: key.clone(),
                at: at.clone(),
                kind,
                name,
            }
        })
        .collect();

    let excluded = scan
        .envs
        .iter()
        .filter(|e| NOT_PROSE.contains(&e.name.trim_end_matches('*')))
        .map(|e| e.range.clone())
        .collect();
    let abstract_range = scan
        .envs
        .iter()
        .find(|e| e.name == "abstract")
        .map(|e| e.content..e.range.end);

    let tables = scan
        .envs
        .iter()
        .filter(|e| inside(&e.range) && TABULARS.contains(&e.name.as_str()))
        .map(|e| tables::latex(source, e.content, e.range.clone()))
        .collect();

    let related = sections
        .iter()
        .find(|s| s.title.to_lowercase().contains("related"))
        .map(|s| s.heading.start..s.end);
    let mut exhibits: Vec<Exhibit> = scan
        .envs
        .iter()
        .filter(|e| inside(&e.range) && EXHIBITS.iter().any(|x| x.eq_ignore_ascii_case(&e.name)))
        .map(|e| Exhibit {
            range: e.range.clone(),
        })
        .collect();
    exhibits.extend(
        scan.captions
            .iter()
            .filter(|c| inside(c) && announces_example(&source[(*c).clone()]))
            .map(|c| Exhibit { range: c.clone() }),
    );
    exhibits.extend(
        scan.quotes
            .iter()
            .filter(|q| inside(q) && !related.as_ref().is_some_and(|r| r.contains(&q.start)))
            .map(|q| Exhibit { range: q.clone() }),
    );
    exhibits.sort_by_key(|e| e.range.start);

    Document {
        source,
        format: TextFormat::Latex,
        start,
        body_end,
        end,
        has_tables: true,
        sections,
        headings: headings
            .iter()
            .map(|h| Heading {
                level: h.level,
                range: h.range.clone(),
            })
            .collect(),
        abstract_range,
        labels,
        references: scan
            .references
            .into_iter()
            .filter(|r| inside(&r.range))
            .collect(),
        citations: scan
            .citations
            .into_iter()
            .filter(|c| inside(&c.range))
            .collect(),
        excluded,
        tables,
        exhibits,
        prose: awm_ste::prose_view(source, TextFormat::Latex),
    }
}

/// Whether a caption announces an example in its first words.
fn announces_example(caption: &str) -> bool {
    let lead = caption
        .find(['{', '}'])
        .map_or(caption, |at| &caption[..at]);
    EXAMPLE_CAPTION
        .find(lead)
        .is_some_and(|m| lead[..m.start()].chars().count() <= 160)
}

/// Floats of the environments `names` that have a caption, with their
/// printed numbers.
fn numbered_floats(scan: &Scan, names: &[&str]) -> Vec<(Range<usize>, u32)> {
    let mut number = 0;
    scan.envs
        .iter()
        .filter(|e| names.contains(&e.name.as_str()))
        .filter(|e| scan.captions.iter().any(|c| e.range.contains(&c.start)))
        .map(|e| {
            number += 1;
            (e.range.clone(), number)
        })
        .collect()
}

/// The number of the innermost float around `pos`.
fn float_number(floats: &[(Range<usize>, u32)], pos: usize) -> Option<u32> {
    floats
        .iter()
        .filter(|(range, _)| range.contains(&pos))
        .max_by_key(|(range, _)| range.start)
        .map(|&(_, number)| number)
}

/// The kind of the object labelled at `pos`, from the environments around it.
fn label_kind(envs: &[Env], pos: usize, theorems: &HashSet<&str>) -> ObjectKind {
    let mut around: Vec<&Env> = envs.iter().filter(|e| e.range.contains(&pos)).collect();
    around.sort_by_key(|e| std::cmp::Reverse(e.range.start));
    for env in around {
        let name = env.name.trim_end_matches('*');
        let kind = match name {
            "figure" | "wrapfigure" | "subfigure" => ObjectKind::Figure,
            "table" | "wraptable" | "sidewaystable" | "subtable" => ObjectKind::Table,
            "algorithm" => ObjectKind::Algorithm,
            _ if MATH.contains(&name) => ObjectKind::Equation,
            _ if theorems.contains(name) => ObjectKind::Theorem,
            _ => continue,
        };
        return kind;
    }
    ObjectKind::Other
}

struct Scanner<'a> {
    src: &'a str,
    scan: Scan,
    stack: Vec<(String, usize, usize)>,
}

impl<'a> Scanner<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            scan: Scan::default(),
            stack: Vec::new(),
        }
    }

    fn run(mut self) -> Scan {
        let bytes = self.src.as_bytes();
        let mut pos = 0;
        while pos < bytes.len() {
            pos = match bytes[pos] {
                b'%' => self.src[pos..]
                    .find('\n')
                    .map_or(bytes.len(), |at| pos + at),
                b'\\' => self.command(pos),
                b'`' if bytes.get(pos + 1) == Some(&b'`') => {
                    self.quote(pos);
                    pos + 2
                }
                _ => pos + 1,
            };
        }
        let end = self.src.len();
        while let Some((name, start, content)) = self.stack.pop() {
            self.scan.envs.push(Env {
                name,
                range: start..end,
                content,
            });
        }
        self.scan.envs.sort_by_key(|e| e.range.start);
        self.scan
    }

    /// A quotation in typewriter quotes, ``like this'', of 40 to 600
    /// characters without other quotation marks.
    fn quote(&mut self, pos: usize) {
        let inner = pos + 2;
        let Some(stop) = self.src[inner..].find(['`', '\'']).map(|at| inner + at) else {
            return;
        };
        if !self.src[stop..].starts_with("''") {
            return;
        }
        let len = self.src[inner..stop].chars().count();
        if (40..=600).contains(&len) {
            self.scan.quotes.push(pos..stop + 2);
        }
    }

    fn command(&mut self, pos: usize) -> usize {
        let src = self.src;
        let bytes = src.as_bytes();
        let name_len = bytes[pos + 1..]
            .iter()
            .take_while(|b| b.is_ascii_alphabetic())
            .count();
        if name_len == 0 {
            let next = src[pos + 1..].chars().next().map_or(0, char::len_utf8);
            return pos + 1 + next;
        }
        let name_end = pos + 1 + name_len;
        let name = &src[pos + 1..name_end];
        let starred = bytes.get(name_end) == Some(&b'*');
        let after = name_end + usize::from(starred);
        match name {
            "begin" => self.begin(pos, after),
            "end" => self.end(after),
            "section" | "subsection" | "subsubsection" | "paragraph" => {
                let level = match name {
                    "section" => 1,
                    "subsection" => 2,
                    "subsubsection" => 3,
                    _ => 4,
                };
                let open = skip_options(src, after);
                let Some(title) = group(src, open) else {
                    return after;
                };
                self.scan.headings.push(RawHeading {
                    level,
                    starred,
                    range: pos..title.end + 1,
                    title: title.clone(),
                });
                // The title is read again for labels and references in it.
                title.start
            }
            "label" => match group(src, skip_spaces(src, after)) {
                Some(key) => {
                    let text = src[key.clone()].trim().to_owned();
                    if !text.is_empty() {
                        self.scan.labels.push((text, pos..key.end + 1));
                    }
                    key.end + 1
                }
                None => after,
            },
            "caption" => match group(src, skip_options(src, after)) {
                Some(arg) => {
                    self.scan.captions.push(arg.clone());
                    arg.start
                }
                None => after,
            },
            "appendix" => {
                self.scan.appendix.get_or_insert(pos);
                after
            }
            "bibliography" | "printbibliography" => {
                self.scan.bibliography.get_or_insert(pos);
                after
            }
            "newtheorem" => {
                if let Some(arg) = group(src, skip_spaces(src, after)) {
                    self.scan.theorems.push(src[arg].trim().to_owned());
                }
                after
            }
            "verb" | "lstinline" if !matches!(bytes.get(after), Some(b'{' | b'[') | None) => {
                let delimiter = bytes[after] as char;
                src[after + 1..]
                    .find(delimiter)
                    .map_or(src.len(), |at| after + 1 + at + 1)
            }
            _ if is_citation(name) => self.citation(pos, after),
            _ if (name.contains("ref") || name.contains("Ref"))
                && !starred
                && !NOT_REFERENCE.is_match(name) =>
            {
                self.reference(pos, after)
            }
            _ => after,
        }
    }

    fn begin(&mut self, pos: usize, after: usize) -> usize {
        let Some(arg) = group(self.src, skip_spaces(self.src, after)) else {
            return after;
        };
        let name = self.src[arg.clone()].trim().to_owned();
        let content = arg.end + 1;
        if RAW.contains(&name.as_str()) {
            let marker = format!("\\end{{{name}}}");
            let stop = self.src[content..]
                .find(&marker)
                .map_or(self.src.len(), |at| content + at + marker.len());
            self.scan.envs.push(Env {
                name,
                range: pos..stop,
                content,
            });
            return stop;
        }
        self.stack.push((name, pos, content));
        content
    }

    fn end(&mut self, after: usize) -> usize {
        let Some(arg) = group(self.src, skip_spaces(self.src, after)) else {
            return after;
        };
        let name = self.src[arg.clone()].trim();
        let stop = arg.end + 1;
        if let Some(depth) = self.stack.iter().rposition(|(open, _, _)| open == name) {
            while self.stack.len() > depth {
                let (name, start, content) = self.stack.pop().expect("the stack is deeper");
                self.scan.envs.push(Env {
                    name,
                    range: start..stop,
                    content,
                });
            }
        }
        stop
    }

    /// `\cite[...][...]{a, b}`.
    fn citation(&mut self, pos: usize, after: usize) -> usize {
        let src = self.src;
        let mut at = after;
        while src.as_bytes().get(at) == Some(&b'*') {
            at += 1;
        }
        let open = skip_options(src, at);
        let Some(arg) = group(src, open) else {
            return after;
        };
        let keys: Vec<String> = src[arg.clone()]
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|k| !k.is_empty())
            .map(str::to_owned)
            .collect();
        if !keys.is_empty() {
            self.scan.citations.push(Citation {
                range: pos..arg.end + 1,
                keys,
            });
        }
        arg.end + 1
    }

    /// `\ref{a}`, `\cref{a,b}` or a macro such as `\twosecrefs{a}{b}`.
    fn reference(&mut self, pos: usize, after: usize) -> usize {
        let src = self.src;
        let mut keys = Vec::new();
        let mut at = skip_spaces(src, after);
        let mut stop = after;
        while let Some(arg) = flat_group(src, at) {
            keys.extend(
                src[arg.clone()]
                    .split(',')
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .map(str::to_owned),
            );
            stop = arg.end + 1;
            at = skip_spaces(src, stop);
        }
        if !keys.is_empty() {
            self.scan.references.push(Reference {
                range: pos..stop,
                keys,
            });
        }
        stop
    }
}

fn is_citation(name: &str) -> bool {
    ((name.starts_with("cite") || name.starts_with("Cite")) && name != "citestyle")
        || CITE_COMMANDS.contains(&name)
}

fn skip_spaces(src: &str, pos: usize) -> usize {
    pos + src[pos..].len() - src[pos..].trim_start().len()
}

/// Skips white space and optional arguments in brackets.
fn skip_options(src: &str, mut pos: usize) -> usize {
    loop {
        let at = skip_spaces(src, pos);
        if src.as_bytes().get(at) != Some(&b'[') {
            return at;
        }
        match src[at..].find(']') {
            Some(close) => pos = at + close + 1,
            None => return at,
        }
    }
}

/// The content of the balanced group that opens at `pos`.
fn group(src: &str, pos: usize) -> Option<Range<usize>> {
    let bytes = src.as_bytes();
    if bytes.get(pos) != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut at = pos;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(pos + 1..at);
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// The content of a group without nested braces that opens at `pos`.
fn flat_group(src: &str, pos: usize) -> Option<Range<usize>> {
    if src.as_bytes().get(pos) != Some(&b'{') {
        return None;
    }
    let close = src[pos + 1..].find(['{', '}'])? + pos + 1;
    (src.as_bytes()[close] == b'}').then_some(pos + 1..close)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAPER: &str = "\\documentclass{article}\n\\newtheorem{thm}{Theorem}\n\\begin{document}\n\
        \\begin{abstract}We study things.\\end{abstract}\n\
        \\section{Introduction}\\label{sec:intro}\nAs \\citet{a} and \\citep[see][]{b,c} show, \
        see Section~\\ref{sec:method} and \\cref{fig:x,tab:y}. % \\ref{ignored}\n\
        \\section{Method}\\label{sec:method}\n\\begin{figure}\\caption{An example of output.}\\label{fig:x}\\end{figure}\n\
        \\begin{thm}\\label{thm:main}True.\\end{thm}\n\
        \\begin{table}\\begin{tabular}{lr}\nModel & Acc \\\\\nA & 1.0 \\\\\nB & 2.0 \\\\\nC & 3.0 \\\\\nD & 4.0 \\\\\n\\end{tabular}\\label{tab:y}\\end{table}\n\
        \\section*{Acknowledgments}\nThanks.\n\\appendix\n\\section{Proofs}\\label{sec:proofs}\n\\end{document}\n";

    #[test]
    fn reads_structure() {
        let doc = parse(PAPER);
        let titles: Vec<_> = doc
            .sections
            .iter()
            .map(|s| (s.title.as_str(), s.number.as_deref(), s.appendix))
            .collect();
        assert_eq!(
            titles,
            [
                ("Introduction", Some("1"), false),
                ("Method", Some("2"), false),
                ("Acknowledgments", None, true),
                ("Proofs", Some("A"), true),
            ]
        );
        assert_eq!(doc.body_end, PAPER.find("\\section*{Ack").unwrap());
        let keys: Vec<_> = doc.citations.iter().map(|c| c.keys.join(",")).collect();
        assert_eq!(keys, ["a", "b,c"]);
        let refs: Vec<_> = doc.references.iter().map(|r| r.keys.join(",")).collect();
        assert_eq!(refs, ["sec:method", "fig:x,tab:y"]);
        let kinds: Vec<_> = doc
            .labels
            .iter()
            .map(|l| (l.key.as_str(), l.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("sec:intro", ObjectKind::Other),
                ("sec:method", ObjectKind::Other),
                ("fig:x", ObjectKind::Figure),
                ("thm:main", ObjectKind::Theorem),
                ("tab:y", ObjectKind::Table),
                ("sec:proofs", ObjectKind::Other),
            ]
        );
        assert!(doc.tables[0].is_result_table());
        assert_eq!(doc.exhibits.len(), 1);
        assert!(doc.abstract_range.is_some());
    }
}
