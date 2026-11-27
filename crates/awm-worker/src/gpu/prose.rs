//! Markdown and LaTeX reduced to prose for slop scoring, with a map back to
//! source offsets.
//!
//! Code, math, comments, citations, cross-references and URLs are left out;
//! the text of headings, captions, emphasis and link labels is kept. All
//! three slop signals run on the same prose, and their spans are mapped back
//! to the source.

use std::ops::Range;

use awm_core::TextFormat;
use awm_core::report::Span;

/// Prose built from a source text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prose {
    pub text: String,
    /// Runs of prose copied from the source, in prose order.
    segments: Vec<Segment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Segment {
    prose: usize,
    source: usize,
    len: usize,
}

impl Prose {
    /// Reduces `source` to prose.
    pub fn new(source: &str, format: TextFormat) -> Self {
        let format = match format {
            TextFormat::Auto => detect(source),
            other => other,
        };
        let mut prose = Self::default();
        match format {
            TextFormat::Latex => Latex::new(source, &mut prose).run(),
            TextFormat::Markdown => Markdown::new(source, &mut prose).run(),
            TextFormat::Plain | TextFormat::Auto => prose.copy(source, 0..source.len()),
        }
        prose
    }

    /// The source range of the prose range `range`.
    pub fn source_range(&self, range: Range<usize>) -> Range<usize> {
        let start = self.source_start(range.start);
        let end = if range.end > range.start {
            self.source_end(range.end).max(start)
        } else {
            start
        };
        start..end
    }

    /// Paragraphs of the prose, separated by blank lines, without the
    /// surrounding whitespace.
    pub fn paragraphs(&self) -> Vec<Range<usize>> {
        let text = self.text.as_str();
        let mut out = Vec::new();
        let mut start = 0;
        let mut push = |range: Range<usize>| {
            let slice = &text[range.clone()];
            let trimmed = slice.trim();
            if !trimmed.is_empty() {
                let lead = slice.len() - slice.trim_start().len();
                out.push(range.start + lead..range.start + lead + trimmed.len());
            }
        };
        let mut pos = 0;
        for line in text.split_inclusive('\n') {
            pos += line.len();
            if line.trim().is_empty() && pos > start {
                push(start..pos);
                start = pos;
            }
        }
        push(start..text.len());
        out
    }

    fn source_start(&self, prose: usize) -> usize {
        let i = self.segments.partition_point(|s| s.prose <= prose);
        let Some(segment) = i.checked_sub(1).map(|i| self.segments[i]) else {
            return self.segments.first().map_or(0, |s| s.source);
        };
        segment.source + (prose - segment.prose).min(segment.len)
    }

    fn source_end(&self, prose_end: usize) -> usize {
        let last = prose_end - 1;
        let i = self.segments.partition_point(|s| s.prose <= last);
        let Some(segment) = i.checked_sub(1).map(|i| self.segments[i]) else {
            return self.segments.first().map_or(0, |s| s.source);
        };
        if last < segment.prose + segment.len {
            segment.source + (last - segment.prose) + 1
        } else {
            segment.source + segment.len
        }
    }

    /// Appends `source[range]`, without leading whitespace at the start of
    /// a paragraph.
    fn copy(&mut self, source: &str, mut range: Range<usize>) {
        if self.text.is_empty() || self.text.ends_with("\n\n") {
            let slice = &source[range.clone()];
            range.start += slice.len() - slice.trim_start().len();
        }
        if range.is_empty() {
            return;
        }
        let prose = self.text.len();
        self.text.push_str(&source[range.clone()]);
        if let Some(last) = self.segments.last_mut()
            && last.prose + last.len == prose
            && last.source + last.len == range.start
        {
            last.len += range.len();
            return;
        }
        self.segments.push(Segment {
            prose,
            source: range.start,
            len: range.len(),
        });
    }

    fn truncate(&mut self, len: usize) {
        self.text.truncate(len);
        while let Some(last) = self.segments.last_mut() {
            if last.prose >= len {
                self.segments.pop();
            } else {
                last.len = last.len.min(len - last.prose);
                break;
            }
        }
    }

    /// Ends the current paragraph.
    fn paragraph_break(&mut self) {
        self.truncate(self.text.trim_end().len());
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
    }

    /// Separates words where something was left out.
    fn space(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
            self.text.push(' ');
        }
    }
}

/// Lines and columns of byte offsets in a text.
pub struct LineIndex<'a> {
    text: &'a str,
    line_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub fn new(text: &'a str) -> Self {
        let line_starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { text, line_starts }
    }

    pub fn span(&self, range: Range<usize>) -> Span {
        let line = self.line_starts.partition_point(|&s| s <= range.start) - 1;
        let col = self.text[self.line_starts[line]..range.start]
            .chars()
            .count()
            + 1;
        Span {
            start_byte: range.start,
            end_byte: range.end,
            line: u32::try_from(line + 1).unwrap_or(u32::MAX),
            col: u32::try_from(col).unwrap_or(u32::MAX),
        }
    }
}

fn detect(source: &str) -> TextFormat {
    if [
        "\\documentclass",
        "\\begin{",
        "\\section",
        "\\cite{",
        "\\emph{",
    ]
    .iter()
    .any(|marker| source.contains(marker))
    {
        return TextFormat::Latex;
    }
    let markdown_line = |line: &str| {
        let line = line.trim_start();
        line.starts_with("# ") || line.starts_with("## ") || line.starts_with("```")
    };
    if source.lines().any(markdown_line) || source.contains("](") {
        TextFormat::Markdown
    } else {
        TextFormat::Plain
    }
}

// ---------------------------------------------------------------------------
// LaTeX

/// Environments whose content is not prose.
const SKIPPED_ENVIRONMENTS: &[&str] = &[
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
    "verbatim",
    "Verbatim",
    "lstlisting",
    "minted",
    "comment",
    "tikzpicture",
    "tabular",
    "tabular*",
    "tabularx",
    "algorithmic",
    "thebibliography",
];

/// Commands whose argument is a heading or caption: kept as its own paragraph.
const HEADING_COMMANDS: &[&str] = &[
    "part",
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "subparagraph",
    "title",
    "caption",
];

/// Commands left out with their arguments, and how many arguments they take.
const DROPPED_COMMANDS: &[(&str, usize)] = &[
    ("cite", 1),
    ("citep", 1),
    ("citet", 1),
    ("citealp", 1),
    ("citeauthor", 1),
    ("citeyear", 1),
    ("nocite", 1),
    ("ref", 1),
    ("eqref", 1),
    ("pageref", 1),
    ("autoref", 1),
    ("cref", 1),
    ("Cref", 1),
    ("label", 1),
    ("url", 1),
    ("includegraphics", 1),
    ("input", 1),
    ("include", 1),
    ("bibliography", 1),
    ("bibliographystyle", 1),
    ("usepackage", 1),
    ("documentclass", 1),
    ("vspace", 1),
    ("hspace", 1),
    ("setlength", 2),
    ("newcommand", 2),
    ("renewcommand", 2),
    ("href", 1),
];

#[derive(Clone, Copy)]
enum Close {
    Nothing,
    ParagraphBreak,
}

struct Latex<'a> {
    source: &'a str,
    bytes: &'a [u8],
    prose: &'a mut Prose,
    pos: usize,
    end: usize,
    braces: Vec<Close>,
}

impl<'a> Latex<'a> {
    fn new(source: &'a str, prose: &'a mut Prose) -> Self {
        let start = source
            .find("\\begin{document}")
            .map_or(0, |i| i + "\\begin{document}".len());
        let end = source[start..]
            .find("\\end{document}")
            .map_or(source.len(), |i| start + i);
        Self {
            source,
            bytes: source.as_bytes(),
            prose,
            pos: start,
            end,
            braces: Vec::new(),
        }
    }

    fn run(mut self) {
        while self.pos < self.end {
            let run_end = self.bytes[self.pos..self.end]
                .iter()
                .position(|b| matches!(b, b'\\' | b'%' | b'$' | b'{' | b'}' | b'~'))
                .map_or(self.end, |i| self.pos + i);
            self.prose.copy(self.source, self.pos..run_end);
            self.pos = run_end;
            if self.pos >= self.end {
                break;
            }
            match self.bytes[self.pos] {
                b'%' => self.pos = self.line_end(self.pos) + 1,
                b'$' => self.math(),
                b'{' => {
                    self.braces.push(Close::Nothing);
                    self.pos += 1;
                }
                b'}' => {
                    if let Some(Close::ParagraphBreak) = self.braces.pop() {
                        self.prose.paragraph_break();
                    }
                    self.pos += 1;
                }
                b'~' => {
                    self.prose.space();
                    self.pos += 1;
                }
                _ => self.command(),
            }
        }
    }

    fn line_end(&self, from: usize) -> usize {
        self.bytes[from..self.end]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(self.end, |i| from + i)
    }

    /// Position after the first `needle` at or after `from`, or the end.
    fn skip_past(&self, from: usize, needle: &str) -> usize {
        self.source[from..self.end]
            .find(needle)
            .map_or(self.end, |i| from + i + needle.len())
    }

    fn math(&mut self) {
        let display = self.source[self.pos..].starts_with("$$");
        let open = if display { 2 } else { 1 };
        let mut i = self.pos + open;
        while i < self.end {
            match self.bytes[i] {
                b'\\' => i += 2,
                b'$' => break,
                _ => i += 1,
            }
        }
        self.pos = (i + open).min(self.end);
        self.prose.space();
    }

    fn command(&mut self) {
        let start = self.pos + 1;
        let name_len = self.bytes[start..self.end]
            .iter()
            .take_while(|b| b.is_ascii_alphabetic())
            .count();
        if name_len == 0 {
            self.symbol(start);
            return;
        }
        let name = &self.source[start..start + name_len];
        self.pos = start + name_len;
        match name {
            "begin" => self.begin(),
            "end" => {
                self.group();
                self.prose.paragraph_break();
            }
            "item" | "par" => {
                self.optional_args();
                self.prose.paragraph_break();
            }
            _ if HEADING_COMMANDS.contains(&name) => {
                self.star();
                self.optional_args();
                self.skip_spaces();
                self.prose.paragraph_break();
                if self.bytes.get(self.pos) == Some(&b'{') {
                    self.braces.push(Close::ParagraphBreak);
                    self.pos += 1;
                }
            }
            _ => {
                if let Some(&(_, args)) = DROPPED_COMMANDS.iter().find(|(n, _)| *n == name) {
                    self.star();
                    for _ in 0..args {
                        self.optional_args();
                        self.group();
                    }
                }
            }
        }
    }

    /// `\` followed by a non-letter.
    fn symbol(&mut self, at: usize) {
        let Some(&c) = self.bytes.get(at) else {
            self.pos = at;
            return;
        };
        self.pos = at + 1;
        match c {
            b'[' => self.pos = self.skip_past(self.pos, "\\]"),
            b'(' => self.pos = self.skip_past(self.pos, "\\)"),
            b'%' | b'&' | b'$' | b'#' | b'_' | b'{' | b'}' => {
                self.prose.copy(self.source, at..at + 1);
                return;
            }
            _ if !c.is_ascii() => {
                // Keep the whole character after a stray backslash.
                let len = self.source[at..].chars().next().map_or(1, char::len_utf8);
                self.pos = at + len;
            }
            _ => {}
        }
        self.prose.space();
    }

    fn begin(&mut self) {
        let Some(name) = self.group() else {
            return;
        };
        self.prose.paragraph_break();
        if SKIPPED_ENVIRONMENTS.contains(&name.as_str()) {
            self.pos = self.skip_past(self.pos, &format!("\\end{{{name}}}"));
        }
    }

    /// Skips a `{...}` group and returns its content.
    fn group(&mut self) -> Option<String> {
        self.skip_spaces();
        if self.bytes.get(self.pos) != Some(&b'{') {
            return None;
        }
        let close = self.matching(self.pos, b'{', b'}');
        let content = self.source[self.pos + 1..close.min(self.end)].to_owned();
        self.pos = (close + 1).min(self.end);
        Some(content)
    }

    fn optional_args(&mut self) {
        loop {
            let save = self.pos;
            self.skip_spaces();
            if self.bytes.get(self.pos) == Some(&b'[') {
                self.pos = (self.matching(self.pos, b'[', b']') + 1).min(self.end);
            } else {
                self.pos = save;
                return;
            }
        }
    }

    fn star(&mut self) {
        if self.bytes.get(self.pos) == Some(&b'*') {
            self.pos += 1;
        }
    }

    fn skip_spaces(&mut self) {
        while self.pos < self.end && matches!(self.bytes[self.pos], b' ' | b'\t') {
            self.pos += 1;
        }
    }

    /// Position of the delimiter that closes the one at `open_at`, or the end.
    fn matching(&self, open_at: usize, open: u8, close: u8) -> usize {
        let mut depth = 0_usize;
        let mut i = open_at;
        while i < self.end {
            match self.bytes[i] {
                b'\\' => i += 1,
                b if b == open => depth += 1,
                b if b == close => {
                    depth -= 1;
                    if depth == 0 {
                        return i;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        self.end
    }
}

// ---------------------------------------------------------------------------
// Markdown

struct Markdown<'a> {
    source: &'a str,
    bytes: &'a [u8],
    prose: &'a mut Prose,
    pos: usize,
}

impl<'a> Markdown<'a> {
    fn new(source: &'a str, prose: &'a mut Prose) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            prose,
            pos: 0,
        }
    }

    fn run(mut self) {
        let len = self.bytes.len();
        while self.pos < len {
            if self.at_line_start() && self.fence() {
                continue;
            }
            let run_end = self.bytes[self.pos..]
                .iter()
                .position(|b| {
                    matches!(
                        b,
                        b'`' | b'$' | b'<' | b'!' | b'[' | b'*' | b'_' | b'\\' | b'\n'
                    )
                })
                .map_or(len, |i| self.pos + i);
            self.prose.copy(self.source, self.pos..run_end);
            self.pos = run_end;
            if self.pos >= len {
                break;
            }
            self.special();
        }
    }

    fn at_line_start(&self) -> bool {
        self.pos == 0 || self.bytes[self.pos - 1] == b'\n'
    }

    /// Skips a fenced code block starting at this line.
    fn fence(&mut self) -> bool {
        let line = &self.source[self.pos..];
        let indent = line.len() - line.trim_start_matches(' ').len();
        let rest = &line[indent..];
        let marker = if rest.starts_with("```") {
            "```"
        } else if rest.starts_with("~~~") {
            "~~~"
        } else {
            return false;
        };
        if indent > 3 {
            return false;
        }
        let after_open = self.pos + self.line_len(self.pos);
        let mut i = after_open;
        while i < self.bytes.len() {
            let next = i + self.line_len(i);
            if self.source[i..next].trim_start().starts_with(marker) {
                i = next;
                break;
            }
            i = next;
        }
        self.pos = i.min(self.bytes.len());
        self.prose.paragraph_break();
        true
    }

    /// Length of the line at `from`, with its newline.
    fn line_len(&self, from: usize) -> usize {
        self.bytes[from..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(self.bytes.len() - from, |i| i + 1)
    }

    fn find(&self, from: usize, needle: &str) -> Option<usize> {
        self.source[from..].find(needle).map(|i| from + i)
    }

    fn special(&mut self) {
        let at = self.pos;
        let rest = &self.source[at..];
        match self.bytes[at] {
            b'\n' => {
                self.prose.copy(self.source, at..at + 1);
                self.pos += 1;
            }
            b'`' => {
                let ticks = rest.bytes().take_while(|&b| b == b'`').count();
                let fence = &rest[..ticks];
                self.pos = self
                    .find(at + ticks, fence)
                    .map_or(at + ticks, |close| close + ticks);
                self.prose.space();
            }
            b'$' => {
                let open = if rest.starts_with("$$") { "$$" } else { "$" };
                match self.find(at + open.len(), open) {
                    Some(close) if !self.source[at..close].contains("\n\n") => {
                        self.pos = close + open.len();
                        self.prose.space();
                    }
                    _ => {
                        self.prose.copy(self.source, at..at + 1);
                        self.pos += 1;
                    }
                }
            }
            b'<' => {
                let close = if rest.starts_with("<!--") {
                    self.find(at, "-->").map(|i| i + 3)
                } else {
                    let tag = rest
                        .as_bytes()
                        .get(1)
                        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'/');
                    rest.find(['>', '\n'])
                        .filter(|&i| tag && rest.as_bytes()[i] == b'>')
                        .map(|i| at + i + 1)
                };
                match close {
                    Some(close) => {
                        self.pos = close;
                        self.prose.space();
                    }
                    None => {
                        self.prose.copy(self.source, at..at + 1);
                        self.pos += 1;
                    }
                }
            }
            b'!' if rest.starts_with("![") => match self.link_end(at + 1) {
                Some((_, end)) => {
                    self.pos = end;
                    self.prose.space();
                }
                None => {
                    self.prose.copy(self.source, at..at + 1);
                    self.pos += 1;
                }
            },
            b'[' => match self.link_end(at) {
                Some((label_end, end)) => {
                    // The label is scanned again for markup.
                    self.pos = at + 1;
                    let label = self.pos..label_end;
                    self.inline(label);
                    self.pos = end;
                }
                None => {
                    self.prose.copy(self.source, at..at + 1);
                    self.pos += 1;
                }
            },
            b'*' => self.pos += 1,
            b'_' => {
                let word = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric());
                if word(self.bytes.get(at.wrapping_sub(1))) && word(self.bytes.get(at + 1)) {
                    self.prose.copy(self.source, at..at + 1);
                }
                self.pos += 1;
            }
            b'\\' => {
                let next = rest[1..].chars().next();
                match next {
                    Some(c) if c.is_ascii_punctuation() => {
                        self.prose.copy(self.source, at + 1..at + 2);
                        self.pos = at + 2;
                    }
                    _ => {
                        self.prose.copy(self.source, at..at + 1);
                        self.pos += 1;
                    }
                }
            }
            _ => {
                self.prose.copy(self.source, at..at + 1);
                self.pos += 1;
            }
        }
    }

    /// Processes `range` of the source as inline text.
    fn inline(&mut self, range: Range<usize>) {
        self.pos = range.start;
        while self.pos < range.end {
            let run_end = self.bytes[self.pos..range.end]
                .iter()
                .position(|b| matches!(b, b'`' | b'*' | b'_' | b'\\'))
                .map_or(range.end, |i| self.pos + i);
            self.prose.copy(self.source, self.pos..run_end);
            self.pos = run_end;
            if self.pos < range.end {
                self.special();
            }
        }
    }

    /// For `[label](target)` or `[label][ref]` at `open`: the end of the
    /// label and of the whole link.
    fn link_end(&self, open: usize) -> Option<(usize, usize)> {
        let rest = &self.source[open..];
        let label_len = rest.find([']', '\n'])?;
        if rest.as_bytes()[label_len] != b']' {
            return None;
        }
        let label_end = open + label_len;
        let after = &self.source[label_end + 1..];
        let closer = match after.as_bytes().first() {
            Some(b'(') => ')',
            Some(b'[') => ']',
            _ => return None,
        };
        let target_len = after.find([closer, '\n'])?;
        if after.as_bytes()[target_len] != closer as u8 {
            return None;
        }
        Some((label_end, label_end + 1 + target_len + 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The prose and the source text behind each prose word.
    fn check_words(source: &str, format: TextFormat) -> String {
        let prose = Prose::new(source, format);
        for (start, word) in prose.text.match_indices(|c: char| c.is_alphanumeric()) {
            let range = prose.source_range(start..start + word.len());
            assert_eq!(&source[range], word, "word at {start} of {:?}", prose.text);
        }
        prose.text
    }

    #[test]
    fn latex_keeps_prose_and_headings() {
        let source = "\\documentclass{article}\n\\begin{document}\n\
            \\section{Method}\\label{sec:m}\nWe use $x^2$ as in~\\cite{a} % note\n\
            and \\emph{really} 50\\% more.\n\\begin{equation}\ny = 1\n\\end{equation}\n\
            \\begin{figure}\\caption{A plot.}\\end{figure}\nDone.\n\\end{document}\n";
        let text = check_words(source, TextFormat::Auto);
        assert_eq!(
            text,
            "Method\n\nWe use  as in  and really 50% more.\n\nA plot.\n\nDone.\n"
        );
    }

    #[test]
    fn markdown_drops_code_links_and_markup() {
        let source = "# Title\n\nSome *bold* and `code`, see [the docs](http://x.y) \
                      and ![img](i.png).\n\n```rust\nfn main() {}\n```\nsnake_case <!-- c --> end\n";
        let text = check_words(source, TextFormat::Markdown);
        assert_eq!(
            text,
            "# Title\n\nSome bold and , see the docs and .\n\nsnake_case  end\n"
        );
    }

    #[test]
    fn plain_text_maps_to_itself() {
        let source = "One. Two.\n\n\nThree.";
        let prose = Prose::new(source, TextFormat::Plain);
        assert_eq!(prose.text, source);
        assert_eq!(prose.source_range(5..9), 5..9);
        let paragraphs: Vec<&str> = prose.paragraphs().into_iter().map(|r| &source[r]).collect();
        assert_eq!(paragraphs, ["One. Two.", "Three."]);
    }

    #[test]
    fn ranges_over_left_out_text_cover_it() {
        let source = "a $x$ b";
        let prose = Prose::new(source, TextFormat::Latex);
        assert_eq!(prose.text, "a  b");
        assert_eq!(prose.source_range(0..4), 0..7);
    }
}
