//! LaTeX to prose.
//!
//! Commands, comments, the preamble, and verbatim environments are not prose.
//! Section titles, list items, table cells, and captions are blocks of their
//! own. Math, citations, references, and inline code hold a place in the
//! sentence, as inline code does in Markdown.

use std::ops::Range;

use super::document::{Block, BlockKind, Prose, Side, reveal, substitute};

pub fn prose(source: &str) -> Prose {
    let (start, end) = body(source);
    let mut latex = Latex {
        src: source,
        masked: Prose::blank(source),
        blocks: Vec::new(),
        open: None,
        lists: Vec::new(),
        item: false,
        quote: 0,
        table: 0,
        groups: Vec::new(),
    };
    latex.run(start, end);
    latex.close();
    Prose {
        masked: latex.masked,
        blocks: latex.blocks,
    }
}

/// Whether the text looks like LaTeX.
pub fn detect(text: &str) -> bool {
    const MARKERS: [&str; 6] = [
        "\\documentclass",
        "\\begin{",
        "\\section",
        "\\subsection",
        "\\emph{",
        "\\cite",
    ];
    MARKERS.iter().any(|marker| text.contains(marker))
}

/// The byte range of the document body: the text between `\begin{document}`
/// and `\end{document}`, or the whole text for a fragment.
fn body(source: &str) -> (usize, usize) {
    const BEGIN: &str = "\\begin{document}";
    let start = source.find(BEGIN).map_or(0, |at| at + BEGIN.len());
    let end = source[start..]
        .find("\\end{document}")
        .map_or(source.len(), |at| start + at);
    (start, end)
}

/// Environments whose content is not prose at all.
const SKIPPED: &[&str] = &[
    "verbatim",
    "Verbatim",
    "lstlisting",
    "minted",
    "comment",
    "tikzpicture",
    "tikzcd",
    "picture",
    "forest",
    "mathpar",
    "mathpar*",
    "prooftree",
    "algorithmic",
    "thebibliography",
    "filecontents",
    "filecontents*",
];

/// Environments of display math, which hold a place in the sentence.
const MATH: &[&str] = &[
    "equation",
    "equation*",
    "align",
    "align*",
    "gather",
    "gather*",
    "multline",
    "multline*",
    "eqnarray",
    "eqnarray*",
    "displaymath",
    "math",
    "flalign",
    "flalign*",
    "alignat",
    "alignat*",
];

const LISTS: &[(&str, bool)] = &[
    ("itemize", false),
    ("enumerate", true),
    ("description", false),
    ("compactitem", false),
    ("compactenum", true),
];

const TABLES: &[&str] = &["tabular", "tabular*", "tabularx", "longtable", "tabulary"];

const QUOTES: &[&str] = &["quote", "quotation", "verse"];

const SECTIONS: &[&str] = &[
    "part",
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "subparagraph",
    "title",
];

/// Commands that stand for a name, a number, or code in the sentence.
const PLACEHOLDERS: &[&str] = &[
    "texttt",
    "lstinline",
    "mintinline",
    "path",
    "url",
    "nolinkurl",
    "cite",
    "citep",
    "citet",
    "citealp",
    "citealt",
    "citeauthor",
    "citeyear",
    "parencite",
    "textcite",
    "autocite",
    "footcite",
    "ref",
    "eqref",
    "autoref",
    "cref",
    "Cref",
    "pageref",
    "nameref",
    "vref",
    "SI",
    "si",
    "num",
    "ang",
];

/// Commands whose arguments are not prose.
const DROPPED: &[&str] = &[
    "label",
    "includegraphics",
    "input",
    "include",
    "usepackage",
    "documentclass",
    "bibliography",
    "bibliographystyle",
    "addbibresource",
    "newcommand",
    "renewcommand",
    "providecommand",
    "DeclareMathOperator",
    "DeclareRobustCommand",
    "definecolor",
    "colorlet",
    "tikz",
    "tikzset",
    "pgfplotsset",
    "inferrule",
    "inferrule*",
    "newtheorem",
    "newenvironment",
    "renewenvironment",
    "vspace",
    "hspace",
    "setlength",
    "addtolength",
    "setcounter",
    "addtocounter",
    "addcontentsline",
    "pagestyle",
    "thispagestyle",
    "hypersetup",
    "graphicspath",
    "footnote",
    "footnotetext",
    "thanks",
    "index",
    "glossary",
    "todo",
    "marginpar",
    "author",
    "date",
    "affiliation",
    "email",
    "keywords",
    "color",
    "colorbox",
    "definecolor",
    "captionsetup",
    "newtheorem",
    "bibitem",
    "phantomsection",
    "linewidth",
    "textwidth",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Plain,
    /// The title of a section or a caption: a block of its own.
    Block(BlockKind),
}

struct Open {
    kind: BlockKind,
    range: Option<Range<usize>>,
    code: Vec<Range<usize>>,
    lead: bool,
}

struct Latex<'a> {
    src: &'a str,
    masked: String,
    blocks: Vec<Block>,
    open: Option<Open>,
    /// Whether each open list is numbered.
    lists: Vec<bool>,
    /// An `\item` of the innermost list is open.
    item: bool,
    quote: usize,
    table: usize,
    groups: Vec<Group>,
}

impl Latex<'_> {
    fn run(&mut self, start: usize, end: usize) {
        let bytes = self.src.as_bytes();
        let mut pos = start;
        while pos < end {
            pos = match bytes[pos] {
                b'%' => self.src[pos..end].find('\n').map_or(end, |at| pos + at),
                b'\\' => self.command(pos, end),
                b'$' => self.dollar_math(pos, end),
                b'{' => {
                    self.groups.push(Group::Plain);
                    pos + 1
                }
                b'}' => {
                    if let Some(Group::Block(_)) = self.groups.pop() {
                        self.close();
                    }
                    pos + 1
                }
                b'&' if self.table > 0 => {
                    self.close();
                    pos + 1
                }
                b'~' => pos + 1,
                b'`' | b'\'' => self.quote_mark(pos, end),
                b'\n' => self.newline(pos, end),
                _ => self.text(pos, end),
            };
        }
    }

    /// Prose text up to the next character with a meaning in LaTeX.
    fn text(&mut self, pos: usize, end: usize) -> usize {
        let stop = self.src[pos..end]
            .find(['%', '\\', '$', '{', '}', '&', '~', '`', '\'', '\n'])
            .map_or(end, |at| pos + at)
            .max(pos + 1);
        let stop = self.src.ceil_char_boundary(stop);
        self.reveal(pos..stop);
        stop
    }

    fn newline(&mut self, pos: usize, end: usize) -> usize {
        let rest = &self.src[pos + 1..end];
        let blank = rest.trim_start_matches([' ', '\t', '\r']).starts_with('\n');
        if blank {
            self.close();
        }
        pos + 1
    }

    /// Typewriter quotation marks: two back quotes open, two quotes close.
    fn quote_mark(&mut self, pos: usize, end: usize) -> usize {
        let bytes = self.src.as_bytes();
        let pair = pos + 1 < end && bytes[pos + 1] == bytes[pos];
        let len = if pair { 2 } else { 1 };
        let (text, side) = match (bytes[pos], pair) {
            (b'`', true) => ("\"", Side::Right),
            (b'\'', true) => ("\"", Side::Left),
            _ => ("'", Side::Left),
        };
        substitute(&mut self.masked, pos..pos + len, text, side);
        self.extend(pos..pos + len);
        pos + len
    }

    fn command(&mut self, pos: usize, end: usize) -> usize {
        let bytes = self.src.as_bytes();
        let Some(&next) = bytes.get(pos + 1) else {
            return pos + 1;
        };
        if !next.is_ascii_alphabetic() {
            return self.symbol(pos, next, end);
        }
        let name_end = pos
            + 1
            + bytes[pos + 1..end]
                .iter()
                .take_while(|b| b.is_ascii_alphabetic())
                .count();
        let name = &self.src[pos + 1..name_end];
        let mut after = name_end;
        if bytes.get(after) == Some(&b'*') {
            after += 1;
        }
        match name {
            "begin" => self.begin(pos, after, end),
            "end" => self.end_environment(after, end),
            "item" => {
                self.close();
                self.item = !self.lists.is_empty();
                skip_spaces(self.src, after, end)
            }
            "par" => {
                self.close();
                after
            }
            "verb" => self.verb(pos, after, end),
            "href" => {
                let after = skip_group(self.src, skip_spaces(self.src, after, end), end);
                self.markup();
                after
            }
            "caption" => self.block_argument(after, end, BlockKind::Paragraph),
            _ if SECTIONS.contains(&name) => self.block_argument(after, end, BlockKind::Heading),
            _ if PLACEHOLDERS.contains(&name) => {
                let stop = skip_arguments(self.src, after, end);
                self.code(pos..stop);
                stop
            }
            _ if DROPPED.contains(&name) => {
                self.markup();
                skip_arguments(self.src, after, end)
            }
            _ => {
                self.markup();
                after
            }
        }
    }

    /// A backslash and a character that is not a letter.
    fn symbol(&mut self, pos: usize, next: u8, end: usize) -> usize {
        match next {
            b'%' | b'&' | b'$' | b'#' | b'_' | b'{' | b'}' => {
                let text = (next as char).to_string();
                substitute(&mut self.masked, pos..pos + 2, &text, Side::Right);
                self.extend(pos..pos + 2);
                pos + 2
            }
            b'(' => self.math_until(pos, "\\)", end),
            b'[' => self.math_until(pos, "\\]", end),
            b'\'' | b'`' | b'"' | b'^' | b'~' | b'=' | b'.' => self.accent(pos, next, end),
            b'\\' => {
                if self.table > 0 {
                    self.close();
                }
                pos + 2
            }
            _ => {
                let len = self.src[pos + 1..].chars().next().map_or(1, char::len_utf8);
                (pos + 1 + len).min(end)
            }
        }
    }

    /// An accent command such as `\'e`: the accented letter takes its place.
    fn accent(&mut self, pos: usize, accent: u8, end: usize) -> usize {
        let bytes = self.src.as_bytes();
        let braced = bytes.get(pos + 2) == Some(&b'{');
        let letter_at = if braced { pos + 3 } else { pos + 2 };
        let Some(&letter) = bytes.get(letter_at).filter(|b| b.is_ascii_alphabetic()) else {
            return (pos + 2).min(end);
        };
        let stop = if braced && bytes.get(letter_at + 1) == Some(&b'}') {
            letter_at + 2
        } else {
            letter_at + 1
        };
        let accented = accented(accent, letter)
            .unwrap_or(letter as char)
            .to_string();
        substitute(&mut self.masked, pos..stop, &accented, Side::Left);
        self.extend(pos..stop);
        stop
    }

    fn verb(&mut self, pos: usize, after: usize, end: usize) -> usize {
        let Some(&delimiter) = self.src.as_bytes().get(after) else {
            return after;
        };
        let stop = self.src[after + 1..end]
            .find(delimiter as char)
            .map_or(end, |at| after + 1 + at + 1);
        self.code(pos..stop);
        stop
    }

    fn dollar_math(&mut self, pos: usize, end: usize) -> usize {
        let delimiter = if self.src[pos..end].starts_with("$$") {
            "$$"
        } else {
            "$"
        };
        let from = pos + delimiter.len();
        let mut at = from;
        let stop = loop {
            match self.src[at..end].find(delimiter) {
                Some(found) if self.src.as_bytes()[at + found - 1] == b'\\' => at += found + 1,
                Some(found) => break at + found + delimiter.len(),
                None => break end,
            }
        };
        self.code(pos..stop);
        stop
    }

    fn math_until(&mut self, pos: usize, closing: &str, end: usize) -> usize {
        let stop = self.src[pos + 2..end]
            .find(closing)
            .map_or(end, |at| pos + 2 + at + closing.len());
        self.code(pos..stop);
        stop
    }

    fn begin(&mut self, pos: usize, after: usize, end: usize) -> usize {
        let Some((name, after)) = environment_name(self.src, after, end) else {
            return after;
        };
        if SKIPPED.contains(&name) {
            self.close();
            return environment_end(self.src, name, after, end);
        }
        if MATH.contains(&name) {
            let stop = environment_end(self.src, name, after, end);
            self.code(pos..stop);
            return stop;
        }
        self.close();
        if let Some(&(_, ordered)) = LISTS.iter().find(|(list, _)| *list == name) {
            self.lists.push(ordered);
            self.item = false;
            return skip_options(self.src, after, end);
        } else if TABLES.contains(&name) {
            self.table += 1;
        } else if QUOTES.contains(&name) {
            self.quote += 1;
        }
        // The arguments of an environment, such as the placement of a figure
        // or the columns of a table, are not prose.
        skip_arguments(self.src, after, end)
    }

    fn end_environment(&mut self, after: usize, end: usize) -> usize {
        let Some((name, after)) = environment_name(self.src, after, end) else {
            return after;
        };
        self.close();
        if LISTS.iter().any(|(list, _)| *list == name) {
            self.lists.pop();
            self.item = !self.lists.is_empty();
        } else if TABLES.contains(&name) {
            self.table = self.table.saturating_sub(1);
        } else if QUOTES.contains(&name) {
            self.quote = self.quote.saturating_sub(1);
        }
        after
    }

    /// A section title or a caption: its braced argument is a block.
    fn block_argument(&mut self, after: usize, end: usize, kind: BlockKind) -> usize {
        let start = skip_options(self.src, after, end);
        if self.src.as_bytes().get(start) != Some(&b'{') {
            return start;
        }
        self.close();
        self.groups.push(Group::Block(kind));
        start + 1
    }

    fn kind(&self) -> BlockKind {
        if let Some(Group::Block(kind)) = self
            .groups
            .iter()
            .rev()
            .find(|g| matches!(g, Group::Block(_)))
        {
            *kind
        } else if self.table > 0 {
            BlockKind::TableCell
        } else if self.item {
            BlockKind::ListItem
        } else {
            BlockKind::Paragraph
        }
    }

    fn open(&mut self) -> &mut Open {
        let kind = self.kind();
        self.open.get_or_insert_with(|| Open {
            kind,
            range: None,
            code: Vec::new(),
            lead: false,
        })
    }

    fn reveal(&mut self, range: Range<usize>) {
        if self.src[range.clone()].trim().is_empty() {
            return;
        }
        reveal(&mut self.masked, self.src, range.clone());
        self.extend(range);
    }

    fn extend(&mut self, range: Range<usize>) {
        let open = self.open();
        open.range = Some(match open.range.take() {
            Some(old) => old.start..range.end,
            None => range,
        });
    }

    fn code(&mut self, range: Range<usize>) {
        let open = self.open();
        open.lead |= open.range.is_none() && open.code.is_empty();
        open.code.push(range);
    }

    fn markup(&mut self) {
        if let Some(open) = &mut self.open {
            open.lead |= open.range.is_none();
        }
    }

    fn close(&mut self) {
        let Some(open) = self.open.take() else { return };
        let Some(range) = open.range else { return };
        self.blocks.push(Block {
            range,
            kind: open.kind,
            ordered: open.kind == BlockKind::ListItem && self.lists.iter().any(|&ordered| ordered),
            quoted: self.quote > 0,
            code: open.code,
            lead: open.lead,
        });
    }
}

fn accented(accent: u8, letter: u8) -> Option<char> {
    let table: &[(u8, &str, &str)] = &[
        (b'\'', "aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
        (b'`', "aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
        (b'"', "aeiouyAEIOU", "äëïöüÿÄËÏÖÜ"),
        (b'^', "aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
        (b'~', "anoANO", "ãñõÃÑÕ"),
    ];
    let (_, plain, marked) = table.iter().find(|(a, _, _)| *a == accent)?;
    let index = plain.bytes().position(|b| b == letter)?;
    marked.chars().nth(index)
}

fn skip_spaces(src: &str, pos: usize, end: usize) -> usize {
    pos + src[pos..end].len() - src[pos..end].trim_start_matches([' ', '\t']).len()
}

/// The end of the balanced group that starts at `pos` with `open`.
fn skip_balanced(src: &str, pos: usize, end: usize, open: u8, close: u8) -> usize {
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    let mut at = pos;
    while at < end {
        match bytes[at] {
            b'\\' => at += 1,
            b if b == open => depth += 1,
            b if b == close => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
        at += 1;
    }
    end
}

fn skip_group(src: &str, pos: usize, end: usize) -> usize {
    if src.as_bytes().get(pos) == Some(&b'{') {
        skip_balanced(src, pos, end, b'{', b'}')
    } else {
        pos
    }
}

/// Skips optional arguments in brackets.
fn skip_options(src: &str, mut pos: usize, end: usize) -> usize {
    loop {
        let at = skip_spaces(src, pos, end);
        if src.as_bytes().get(at) != Some(&b'[') {
            return pos;
        }
        pos = skip_balanced(src, at, end, b'[', b']');
    }
}

/// Skips the optional and the braced arguments of a command.
fn skip_arguments(src: &str, mut pos: usize, end: usize) -> usize {
    loop {
        let at = skip_spaces(src, pos, end);
        match src.as_bytes().get(at) {
            Some(b'[') => pos = skip_balanced(src, at, end, b'[', b']'),
            Some(b'{') => pos = skip_balanced(src, at, end, b'{', b'}'),
            _ => return pos,
        }
    }
}

fn environment_name(src: &str, pos: usize, end: usize) -> Option<(&str, usize)> {
    let at = skip_spaces(src, pos, end);
    if src.as_bytes().get(at) != Some(&b'{') {
        return None;
    }
    let close = src[at..end].find('}')? + at;
    Some((&src[at + 1..close], close + 1))
}

fn environment_end(src: &str, name: &str, pos: usize, end: usize) -> usize {
    let marker = format!("\\end{{{name}}}");
    src[pos..end]
        .find(&marker)
        .map_or(end, |at| pos + at + marker.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(source: &str) -> Vec<(BlockKind, String)> {
        let prose = prose(source);
        assert_eq!(prose.masked.len(), source.len());
        prose
            .blocks
            .iter()
            .map(|b| {
                (
                    b.kind,
                    prose.masked[b.range.clone()]
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            })
            .collect()
    }

    #[test]
    fn sections_lists_and_captions() {
        let source = "\\documentclass{article}\n\\begin{document}\n\\section{Pump test}\n\
            Open the \\emph{valve} as in~\\cite{x}. % a comment\n\n\
            \\begin{enumerate}\n\\item Start the pump.\n\\item Stop it.\n\\end{enumerate}\n\
            \\begin{figure}\\includegraphics{a.png}\\caption{The pump.}\\label{f}\\end{figure}\n\
            \\begin{verbatim}\nnot; prose\n\\end{verbatim}\n\\end{document}\n";
        assert_eq!(
            blocks(source),
            [
                (BlockKind::Heading, "Pump test".to_owned()),
                (BlockKind::Paragraph, "Open the valve as in .".to_owned()),
                (BlockKind::ListItem, "Start the pump.".to_owned()),
                (BlockKind::ListItem, "Stop it.".to_owned()),
                (BlockKind::Paragraph, "The pump.".to_owned()),
            ]
        );
    }

    #[test]
    fn math_and_quotes() {
        let source = "Set $x$ to ``high'' and caf\\'e is 50\\% here.";
        let prose = prose(source);
        assert_eq!(prose.blocks.len(), 1);
        assert_eq!(&source[prose.blocks[0].code[0].clone()], "$x$");
        assert!(prose.masked.contains("\"high\""));
        assert!(prose.masked.contains("café"));
        assert!(prose.masked.contains(" %"));
    }
}
