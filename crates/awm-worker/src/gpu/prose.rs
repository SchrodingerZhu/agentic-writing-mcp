//! Markdown and LaTeX reduced to prose for slop scoring, with a map back to
//! source offsets.
//!
//! The prose comes from the same front ends as the ASD-STE100 check, so code,
//! math, comments, citations, pictures and layout commands are left out the
//! same way. Each block (paragraph, heading, list item, table cell) becomes
//! one paragraph, with runs of left-out text reduced to a single space. All
//! three slop signals run on this prose, and their spans are mapped back to
//! the source.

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
        let view = awm_ste::prose_view(source, format);
        let mut prose = Self::default();
        for block in view.blocks {
            if !is_prose(&view.masked[block.clone()]) {
                continue;
            }
            if !prose.text.is_empty() {
                prose.text.push_str("\n\n");
            }
            let masked = &view.masked[block];
            let base = masked.as_ptr() as usize - view.masked.as_ptr() as usize;
            let mut gap = false;
            for (offset, word) in masked
                .split(|c: char| c.is_whitespace())
                .scan(0, |pos, piece| {
                    let start = *pos;
                    *pos += piece.len() + 1;
                    Some((start, piece))
                })
                .filter(|(_, piece)| !piece.is_empty())
            {
                if gap || prose.text.ends_with(|c: char| !c.is_whitespace()) {
                    prose.text.push(' ');
                }
                gap = false;
                prose.copy(&view.masked, base + offset..base + offset + word.len());
            }
        }
        if !prose.text.is_empty() {
            prose.text.push('\n');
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

    /// Appends `source[range]`, extending the last segment when the two
    /// runs are adjacent in both texts.
    fn copy(&mut self, source: &str, range: Range<usize>) {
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
}

/// Whether a block reads as prose: at least three words of letters, and
/// mostly letters. Table cells of numbers and leftovers of markup the front
/// end does not know carry no signal for the slop scores.
fn is_prose(block: &str) -> bool {
    let words = block
        .split_whitespace()
        .filter(|word| word.chars().filter(|c| c.is_alphabetic()).count() >= 2)
        .count();
    let (letters, visible) = block
        .chars()
        .filter(|c| !c.is_whitespace())
        .fold((0, 0), |(letters, visible), c| {
            (letters + usize::from(c.is_alphabetic()), visible + 1)
        });
    words >= 3 && letters * 10 >= visible * 6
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
            \\section{Method and setup}\\label{sec:m}\nWe use $x^2$ as in~\\cite{a} % note\n\
            and \\emph{really} 50\\% more.\n\\begin{equation}\ny = 1\n\\end{equation}\n\
            \\begin{figure}\\caption{A plot of the results.}\\end{figure}\nThat is all here.\n\
            \\end{document}\n";
        let text = check_words(source, TextFormat::Auto);
        assert_eq!(
            text,
            "Method and setup\n\nWe use as in and really 50 % more.\n\n\
             A plot of the results.\n\nThat is all here.\n"
        );
    }

    #[test]
    fn markdown_drops_code_links_and_markup() {
        let source = "# The first title\n\nSome *bold* and `code`, see [the docs](http://x.y) \
                      and ![img](i.png).\n\n```rust\nfn main() {}\n```\nsnake_case <!-- c --> words end here\n";
        let text = check_words(source, TextFormat::Markdown);
        assert_eq!(
            text,
            "The first title\n\nSome bold and , see the docs and .\n\nsnake_case words end here\n"
        );
    }

    #[test]
    fn latex_leaves_out_pictures_rules_and_tables_of_numbers() {
        let source = "\\begin{document}\nThe text comes before.\n\\begin{tikzpicture}\n\\draw (0.8, -4.2) .. \
            controls (2.3, -4.4) and (4.3, -2.6) .. (0, 3.2) -- cycle;\n\\end{tikzpicture}\n\n\
            \\begin{mathpar}\n\\inferrule*[right=Keep]{a}{b}\n\\end{mathpar}\n\n\
            \\begin{tabular}{rr}\n1.04 & 1.00 \\\\\n\\end{tabular}\n\n\
            \\setlength{\\tabcolsep}{2pt}\\begin{minipage}[b]{0.43\\textwidth}The text inside it.\\end{minipage}\n\
            \\end{document}\n";
        let text = check_words(source, TextFormat::Latex);
        assert_eq!(text, "The text comes before.\n\nThe text inside it.\n");
    }

    #[test]
    fn plain_text_maps_to_itself() {
        let source = "One two three.\n\n\nFour five six.";
        let prose = Prose::new(source, TextFormat::Plain);
        assert_eq!(prose.text, "One two three.\n\nFour five six.\n");
        let paragraphs: Vec<&str> = prose
            .paragraphs()
            .into_iter()
            .map(|r| &source[prose.source_range(r)])
            .collect();
        assert_eq!(paragraphs, ["One two three.", "Four five six."]);
    }

    #[test]
    fn ranges_over_left_out_text_cover_it() {
        let source = "a long $x$ word list";
        let prose = Prose::new(source, TextFormat::Latex);
        assert_eq!(prose.text, "a long word list\n");
        assert_eq!(prose.source_range(2..11), 2..15);
    }
}
