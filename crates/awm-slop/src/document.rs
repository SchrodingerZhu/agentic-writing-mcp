//! The parts of a paper that the measures read, whatever its markup.
//!
//! A front end ([`latex`](crate::latex), [`markup`](crate::markup)) finds
//! the sections, labels, references, citations, tables and exhibits of a
//! source text. Every position is a byte offset into the source, so findings
//! point at the original text.

use std::ops::Range;
use std::sync::LazyLock;

use awm_core::TextFormat;
use awm_ste::ProseView;
use regex::Regex;

/// The part a section plays in a paper, from its title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Abstract,
    Introduction,
    Related,
    Method,
    Experiments,
    Conclusion,
    /// Supplementary material, such as proofs or additional results.
    Appendix,
    Other,
}

/// Title patterns of each role, tried in order.
static ROLES: LazyLock<Vec<(Role, Regex)>> = LazyLock::new(|| {
    [
        (Role::Abstract, r"^abstract$"),
        (
            Role::Introduction,
            r"^(\d+\.?\s*)?(introduction|intro|overview and motivation|motivation)$",
        ),
        (
            Role::Related,
            r"related|prior work|background|preliminar|literature|previous work|problem setting|notation",
        ),
        (
            Role::Method,
            r"method|approach|framework|model|algorithm|proposed|architecture|formulation|design|technique|theory|theoretical|our system|system description|defense|attack",
        ),
        (
            Role::Experiments,
            r"experiment|evaluation|result|empirical|setup|implementation detail|benchmark|study|ablation|training dynamics|analysis|comparison|per-seed|rankings|findings",
        ),
        (
            Role::Conclusion,
            r"conclusion|discussion|limitation|future work|broader impact|ethic|summary",
        ),
        (
            Role::Appendix,
            r"appendix|supplement|proof|additional|hyperparameter|dataset detail|prompt",
        ),
    ]
    .into_iter()
    .map(|(role, pattern)| (role, Regex::new(&format!("(?i){pattern}")).unwrap()))
    .collect()
});

impl Role {
    /// The role of a section with the plain-text `title`.
    pub fn of(title: &str) -> Role {
        let title = title.trim().to_lowercase();
        ROLES
            .iter()
            .find(|(_, pattern)| pattern.is_match(&title))
            .map_or(Role::Other, |(role, _)| *role)
    }
}

/// A top-level section.
#[derive(Debug, Clone)]
pub struct Section {
    /// The title as plain text.
    pub title: String,
    pub role: Role,
    /// The printed number, such as "3" or "B"; none for an unnumbered
    /// section.
    pub number: Option<String>,
    /// The heading in the source.
    pub heading: Range<usize>,
    /// End of the section's content.
    pub end: usize,
    /// The section comes after the body: in the appendix, or after the
    /// acknowledgements or the references.
    pub appendix: bool,
}

impl Section {
    /// Body sections, which the measures read: before the appendix and not
    /// supplementary by their title.
    pub fn in_body(&self) -> bool {
        !self.appendix && self.role != Role::Appendix
    }

    /// "Section 3 (Method)", or "the section Method" when unnumbered.
    pub fn describe(&self) -> String {
        match &self.number {
            Some(number) if number.starts_with(|c: char| c.is_ascii_digit()) => {
                format!("Section {number} ({})", self.title)
            }
            Some(number) => format!("Appendix {number} ({})", self.title),
            None => format!("the section \"{}\"", self.title),
        }
    }
}

/// A heading of any level.
#[derive(Debug, Clone)]
pub struct Heading {
    /// 1 for a section, 2 for a subsection, 3 for a subsubsection.
    pub level: u8,
    pub range: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectKind {
    Section,
    Subsection,
    Figure,
    Table,
    Equation,
    Algorithm,
    Theorem,
    Other,
}

impl ObjectKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Section => "Section",
            Self::Subsection => "Subsection",
            Self::Figure => "Figure",
            Self::Table => "Table",
            Self::Equation => "Equation",
            Self::Algorithm => "Algorithm",
            Self::Theorem => "Statement",
            Self::Other => "Label",
        }
    }
}

/// A labelled object: `\label` in LaTeX, a caption such as "Figure 2:" in
/// other markup.
#[derive(Debug, Clone)]
pub struct Label {
    pub key: String,
    pub at: Range<usize>,
    pub kind: ObjectKind,
    /// How a writer knows the object, such as "Figure 3 (fig:arch)".
    pub name: String,
}

/// A reference to labels, such as `\ref{fig:a}` or "Figure 2".
#[derive(Debug, Clone)]
pub struct Reference {
    pub range: Range<usize>,
    pub keys: Vec<String>,
}

/// A citation of one or more works.
#[derive(Debug, Clone)]
pub struct Citation {
    pub range: Range<usize>,
    pub keys: Vec<String>,
}

/// A table with its counts of data rows and numeric cells.
#[derive(Debug, Clone)]
pub struct Table {
    pub range: Range<usize>,
    pub data_rows: usize,
    pub numeric_cells: usize,
}

impl Table {
    /// A table of results: at least two data rows and four numbers.
    pub fn is_result_table(&self) -> bool {
        self.data_rows >= 2 && self.numeric_cells >= 4
    }
}

/// Displayed material that the paper consumed or produced, or an announced
/// example.
#[derive(Debug, Clone)]
pub struct Exhibit {
    pub range: Range<usize>,
}

/// What the front ends found in a source text.
#[derive(Debug, Clone)]
pub struct Document<'a> {
    pub source: &'a str,
    pub format: TextFormat,
    /// Start of the document content.
    pub start: usize,
    /// End of the body: the start of the appendix, the acknowledgements or
    /// the references, whichever comes first.
    pub body_end: usize,
    /// End of the document content, the appendix included.
    pub end: usize,
    /// Top-level sections in text order.
    pub sections: Vec<Section>,
    /// Headings of every level in text order.
    pub headings: Vec<Heading>,
    pub abstract_range: Option<Range<usize>>,
    /// Labels in text order, each key once.
    pub labels: Vec<Label>,
    pub references: Vec<Reference>,
    pub citations: Vec<Citation>,
    /// Parts that are not running prose, such as floats and listings.
    pub excluded: Vec<Range<usize>>,
    pub tables: Vec<Table>,
    /// Exhibits anywhere in the document, the appendix included.
    pub exhibits: Vec<Exhibit>,
    pub prose: ProseView,
    /// The markup has tables; plain text has none.
    pub has_tables: bool,
}

impl Document<'_> {
    /// The index of the top-level section that holds `pos`.
    pub fn section_at(&self, pos: usize) -> Option<usize> {
        let i = self.sections.partition_point(|s| s.heading.start <= pos);
        let i = i.checked_sub(1)?;
        (pos < self.sections[i].end).then_some(i)
    }

    /// The index of the body section that holds `pos`.
    pub fn body_section_at(&self, pos: usize) -> Option<usize> {
        self.section_at(pos)
            .filter(|&i| self.sections[i].in_body() && pos < self.body_end)
    }

    pub fn is_excluded(&self, pos: usize) -> bool {
        self.excluded.iter().any(|r| r.contains(&pos))
    }
}

/// Section titles reduced to plain words: commands, labels, braces and math
/// delimiters removed.
pub fn clean_title(title: &str) -> String {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\label\s*\{[^{}]*\}").unwrap());
    static COMMAND: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\[A-Za-z]+\*?(\[[^\]]*\])?").unwrap());
    let title = LABEL.replace_all(title, " ");
    let title = COMMAND.replace_all(&title, " ");
    let title = title.replace(['{', '}', '$', '~'], " ");
    title.split_whitespace().collect::<Vec<_>>().join(" ")
}
