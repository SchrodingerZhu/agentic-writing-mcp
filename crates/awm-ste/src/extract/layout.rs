//! Text with positions, grouped into table cells.
//!
//! `pdf-extract` reports each glyph with its text matrix. The glyphs are
//! collected into words and the words into lines (by baseline). A word
//! processor that writes a table into a PDF draws the text of each cell
//! inside a clipping rectangle that is the cell. A separate pass over the
//! page content streams collects these rectangles, so each glyph can be put
//! in its cell. Thus the table structure comes from the geometry of the
//! cells and not from the gaps between lines.
//!
//! All coordinates are in points, with y increasing down the page.

use std::panic::{AssertUnwindSafe, catch_unwind};

use lopdf::{Document, Object, ObjectId};
use pdf_extract::{MediaBox, OutputDev, OutputError, Transform, output_doc};

use super::ExtractError;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    fn contains(&self, x: f64, y: f64) -> bool {
        (self.x0..=self.x1).contains(&x) && (self.y0..=self.y1).contains(&y)
    }

    fn area(&self) -> f64 {
        (self.x1 - self.x0) * (self.y1 - self.y0)
    }

    fn intersect(&self, other: &Rect) -> Rect {
        Rect {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }

    fn union(&self, other: &Rect) -> Rect {
        Rect {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Word {
    pub x0: f64,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Line {
    /// Baseline.
    pub y: f64,
    pub words: Vec<Word>,
}

impl Line {
    pub fn text(&self) -> String {
        join(&self.words)
    }

    pub fn x0(&self) -> f64 {
        self.words.first().map_or(0.0, |w| w.x0)
    }
}

/// Join the words with one space between them.
pub(crate) fn join(words: &[Word]) -> String {
    let mut s = String::new();
    for w in words {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(&w.text);
    }
    s
}

/// The text drawn inside one clipping rectangle.
#[derive(Debug, Clone)]
pub(crate) struct Cell {
    pub rect: Rect,
    pub lines: Vec<Line>,
}

impl Cell {
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(Line::text)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Page {
    /// One-based page number.
    pub number: u32,
    /// Cells in reading order: top to bottom, then left to right.
    pub cells: Vec<Cell>,
    /// Text outside any cell, for example running headers.
    pub lines: Vec<Line>,
}

impl Page {
    /// All lines of the page, cell text included, top to bottom.
    pub fn all_lines(&self) -> Vec<Line> {
        let mut lines: Vec<Line> = self
            .cells
            .iter()
            .flat_map(|c| c.lines.iter().cloned())
            .chain(self.lines.iter().cloned())
            .collect();
        lines.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x0().total_cmp(&b.x0())));
        // Merge lines of different cells that share a baseline.
        let mut merged: Vec<Line> = Vec::new();
        for line in lines {
            match merged.last_mut() {
                Some(last) if (last.y - line.y).abs() < 1.0 => {
                    last.words.extend(line.words);
                    last.words.sort_by(|a, b| a.x0.total_cmp(&b.x0));
                }
                _ => merged.push(line),
            }
        }
        merged
    }
}

#[derive(Debug, Clone)]
struct Glyph {
    x: f64,
    y: f64,
    advance: f64,
    size: f64,
    text: String,
}

/// The glyphs of one page, with y down from the top of the media box.
struct RawPage {
    number: u32,
    area: f64,
    /// The top of the media box, to flip y.
    top: f64,
    glyphs: Vec<Glyph>,
}

#[derive(Default)]
struct Collector {
    current: Option<RawPage>,
    pages: Vec<RawPage>,
}

impl OutputDev for Collector {
    fn begin_page(
        &mut self,
        page_num: u32,
        media_box: &MediaBox,
        _: Option<(f64, f64, f64, f64)>,
    ) -> Result<(), OutputError> {
        self.current = Some(RawPage {
            number: page_num,
            area: (media_box.urx - media_box.llx) * (media_box.ury - media_box.lly),
            top: media_box.ury,
            glyphs: Vec::new(),
        });
        Ok(())
    }

    fn end_page(&mut self) -> Result<(), OutputError> {
        self.pages.extend(self.current.take());
        Ok(())
    }

    fn output_character(
        &mut self,
        trm: &Transform,
        width: f64,
        _spacing: f64,
        font_size: f64,
        text: &str,
    ) -> Result<(), OutputError> {
        // The font size after the text matrix, calculated as `PlainTextOutput`
        // does: the geometric mean of the x scale and the y scale.
        let sx = (trm.m11 * trm.m11 + trm.m12 * trm.m12).sqrt();
        let sy = (trm.m21 * trm.m21 + trm.m22 * trm.m22).sqrt();
        let size = font_size * (sx * sy).sqrt();
        if let Some(page) = &mut self.current {
            page.glyphs.push(Glyph {
                x: trm.m31,
                y: page.top - trm.m32,
                advance: width * size,
                size,
                text: text.to_string(),
            });
        }
        Ok(())
    }

    fn begin_word(&mut self) -> Result<(), OutputError> {
        Ok(())
    }

    fn end_word(&mut self) -> Result<(), OutputError> {
        Ok(())
    }

    fn end_line(&mut self) -> Result<(), OutputError> {
        Ok(())
    }
}

/// Load a PDF and give its pages as cells and lines of words with positions.
pub(crate) fn extract_pages(bytes: &[u8]) -> Result<Vec<Page>, ExtractError> {
    let doc = Document::load_mem(bytes).map_err(|e| ExtractError::Pdf(e.to_string()))?;
    let mut collector = Collector::default();
    // `pdf-extract` panics on some malformed input; report that as an error.
    catch_unwind(AssertUnwindSafe(|| output_doc(&doc, &mut collector)))
        .map_err(|_| ExtractError::Pdf("text extraction failed".to_string()))?
        .map_err(|e| ExtractError::Pdf(e.to_string()))?;

    let page_ids = doc.get_pages();
    let pages = collector
        .pages
        .into_iter()
        .map(|page| {
            let clips = page_ids
                .get(&page.number)
                .map_or_else(Vec::new, |&id| text_clips(&doc, id));
            build_page(page, &clips)
        })
        .collect();
    Ok(pages)
}

/// Put the glyphs of one page into cells and lines.
fn build_page(page: RawPage, clips: &[Rect]) -> Page {
    // Flip the clipping rectangles into page coordinates with y down. A
    // rectangle that covers half of the page or more is not a cell.
    let cells: Vec<Rect> = clips
        .iter()
        .filter(|r| r.area() < page.area / 2.0)
        .map(|r| Rect {
            x0: r.x0,
            y0: page.top - r.y1,
            x1: r.x1,
            y1: page.top - r.y0,
        })
        .collect();

    let mut per_cell: Vec<Vec<Glyph>> = vec![Vec::new(); cells.len()];
    let mut loose = Vec::new();
    for g in page.glyphs {
        // A point inside the glyph box, above the baseline.
        let (px, py) = (g.x + g.advance / 2.0, g.y - g.size * 0.3);
        let cell = cells
            .iter()
            .enumerate()
            .filter(|(_, r)| r.contains(px, py))
            .min_by(|(_, a), (_, b)| a.area().total_cmp(&b.area()))
            .map(|(i, _)| i);
        match cell {
            Some(i) => per_cell[i].push(g),
            None => loose.push(g),
        }
    }

    let mut out: Vec<Cell> = cells
        .into_iter()
        .zip(per_cell)
        .filter(|(_, g)| !g.is_empty())
        .map(|(rect, glyphs)| Cell {
            rect,
            lines: lines_from(glyphs),
        })
        .filter(|c| !c.lines.is_empty())
        .collect();
    out.sort_by(|a, b| {
        a.rect
            .y0
            .total_cmp(&b.rect.y0)
            .then(a.rect.x0.total_cmp(&b.rect.x0))
    });
    Page {
        number: page.number,
        cells: out,
        lines: lines_from(loose),
    }
}

/// Group glyphs into lines by baseline, top to bottom.
fn lines_from(mut glyphs: Vec<Glyph>) -> Vec<Line> {
    glyphs.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    let mut lines: Vec<Line> = Vec::new();
    let mut current: Vec<Glyph> = Vec::new();
    let mut current_y = 0.0;
    for g in glyphs {
        if !current.is_empty() && (g.y - current_y).abs() > g.size * 0.4 {
            lines.push(words_from(current_y, std::mem::take(&mut current)));
        }
        if current.is_empty() {
            current_y = g.y;
        }
        current.push(g);
    }
    if !current.is_empty() {
        lines.push(words_from(current_y, current));
    }
    lines.retain(|l| !l.words.is_empty());
    lines
}

/// Split the glyphs of one line into words at whitespace or at horizontal
/// gaps.
fn words_from(y: f64, mut glyphs: Vec<Glyph>) -> Line {
    glyphs.sort_by(|a, b| a.x.total_cmp(&b.x));
    let mut words: Vec<Word> = Vec::new();
    let mut text = String::new();
    let mut x0 = 0.0;
    let mut last_end = f64::NEG_INFINITY;
    let mut last_size: f64 = 0.0;

    let flush = |text: &mut String, words: &mut Vec<Word>, x0: f64| {
        let t = text.trim();
        if !t.is_empty() {
            words.push(Word {
                x0,
                text: t.to_string(),
            });
        }
        text.clear();
    };

    for g in glyphs {
        let gap = g.x - last_end;
        if g.text.chars().all(char::is_whitespace) {
            flush(&mut text, &mut words, x0);
        } else {
            if text.is_empty() || gap > last_size.max(g.size) * 0.22 {
                flush(&mut text, &mut words, x0);
                x0 = g.x;
            }
            text.push_str(&g.text);
        }
        last_end = g.x + g.advance;
        last_size = g.size;
    }
    flush(&mut text, &mut words, x0);
    Line { y, words }
}

// ---------------------------------------------------------------------------
// Clipping rectangles

fn num(o: &Object) -> f64 {
    match o {
        Object::Integer(i) => *i as f64,
        Object::Real(r) => f64::from(*r),
        _ => 0.0,
    }
}

/// An affine matrix `[a b c d e f]` as in the PDF specification.
type Matrix = [f64; 6];

const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn concat(m: &Matrix, ctm: &Matrix) -> Matrix {
    [
        m[0] * ctm[0] + m[1] * ctm[2],
        m[0] * ctm[1] + m[1] * ctm[3],
        m[2] * ctm[0] + m[3] * ctm[2],
        m[2] * ctm[1] + m[3] * ctm[3],
        m[4] * ctm[0] + m[5] * ctm[2] + ctm[4],
        m[4] * ctm[1] + m[5] * ctm[3] + ctm[5],
    ]
}

fn apply(m: &Matrix, x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// The clipping rectangles in effect when text is shown on a page, in PDF
/// user space (y up). A rectangle that covers the full page is not a cell
/// and is left out by the caller through the area comparison.
fn text_clips(doc: &Document, page: ObjectId) -> Vec<Rect> {
    let Ok(content) = doc.get_and_decode_page_content(page) else {
        return Vec::new();
    };
    let mut stack: Vec<(Matrix, Option<Rect>)> = Vec::new();
    let mut ctm = IDENTITY;
    let mut clip: Option<Rect> = None;
    let mut path: Option<Rect> = None;
    let mut clip_pending = false;
    let mut clips: Vec<Rect> = Vec::new();

    for op in &content.operations {
        let a = &op.operands;
        match op.operator.as_str() {
            "q" => stack.push((ctm, clip)),
            "Q" => {
                if let Some((m, c)) = stack.pop() {
                    ctm = m;
                    clip = c;
                }
            }
            "cm" if a.len() == 6 => {
                let m = [
                    num(&a[0]),
                    num(&a[1]),
                    num(&a[2]),
                    num(&a[3]),
                    num(&a[4]),
                    num(&a[5]),
                ];
                ctm = concat(&m, &ctm);
            }
            "re" if a.len() == 4 => {
                let (x, y, w, h) = (num(&a[0]), num(&a[1]), num(&a[2]), num(&a[3]));
                let (ax, ay) = apply(&ctm, x, y);
                let (bx, by) = apply(&ctm, x + w, y + h);
                let r = Rect {
                    x0: ax.min(bx),
                    y0: ay.min(by),
                    x1: ax.max(bx),
                    y1: ay.max(by),
                };
                path = Some(path.map_or(r, |p| p.union(&r)));
            }
            "W" | "W*" => clip_pending = true,
            "n" | "f" | "F" | "f*" | "S" | "s" | "B" | "B*" | "b" | "b*" => {
                if clip_pending && let Some(p) = path {
                    clip = Some(clip.map_or(p, |c| c.intersect(&p)));
                }
                clip_pending = false;
                path = None;
            }
            "Tj" | "TJ" | "'" | "\"" => {
                if let Some(c) = clip
                    && !clips.contains(&c)
                {
                    clips.push(c);
                }
            }
            _ => {}
        }
    }
    clips
}
