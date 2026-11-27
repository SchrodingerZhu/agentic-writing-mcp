//! Rows and numeric cells of tables.
//!
//! A table counts as a result table by its data rows and numeric cells.
//! Header rows (up to three leading rows that are mostly text) and group
//! rows (a spanning label alone) are not data rows. A cell is numeric when it
//! holds one number, possibly with a spread ("12.3 ± 0.4", "12.3 (0.4)"),
//! a percent sign, a unit or a mark.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::document::Table;

/// A cell before parsing: its source text and the number of columns it spans.
#[derive(Debug, Clone)]
pub struct Cell {
    pub text: String,
    pub span: usize,
    /// A column covered by the cell to its left.
    pub covered: bool,
}

/// Counts the data rows and numeric cells of `rows`, the first of which may
/// be headers unless `header_rows` says how many are.
pub fn table(range: Range<usize>, rows: &[Vec<Cell>], header_rows: Option<usize>) -> Table {
    let rows: Vec<&Vec<Cell>> = rows
        .iter()
        .filter(|r| r.iter().any(|c| !c.text.trim().is_empty()))
        .collect();
    if rows.len() < 2 && header_rows.is_none() {
        return Table {
            range,
            data_rows: 0,
            numeric_cells: 0,
        };
    }
    let headers = header_rows.unwrap_or_else(|| {
        let leading = rows.iter().take(3).take_while(|r| is_header(r)).count();
        leading.max(1)
    });
    let mut data_rows = 0;
    let mut numeric_cells = 0;
    for row in rows.iter().skip(headers) {
        let first = &row[0];
        let rest: Vec<&Cell> = row[1..]
            .iter()
            .filter(|c| !c.covered && !c.text.trim().is_empty())
            .collect();
        let group_row = first.span > 1
            && (rest.is_empty() || (rest.len() <= 1 && rest.iter().all(|c| !is_number(&c.text))));
        if group_row && !first.text.trim().is_empty() {
            continue;
        }
        data_rows += 1;
        numeric_cells += row
            .iter()
            .filter(|c| !c.covered && !c.text.trim().is_empty() && is_number(&c.text))
            .count();
    }
    Table {
        range,
        data_rows,
        numeric_cells,
    }
}

fn is_header(row: &[Cell]) -> bool {
    let cells: Vec<&Cell> = row
        .iter()
        .filter(|c| !c.covered && !c.text.trim().is_empty())
        .collect();
    let numbers = cells.iter().filter(|c| is_number(&c.text)).count();
    !cells.is_empty() && numbers <= cells.len() / 4
}

/// A LaTeX tabular whose content starts at `content` (just after
/// `\begin{tabular}`) and that ends at `range.end`.
pub fn latex(src: &str, content: usize, range: Range<usize>) -> Table {
    let name_end = src[range.start..content]
        .rfind('}')
        .map_or(content, |at| range.start + at);
    let name = &src[range.start..name_end];
    // The column specification, and the width of tabular* and tabularx.
    let groups =
        if name.ends_with("tabular*") || name.ends_with("tabularx") || name.ends_with("tabulary") {
            2
        } else {
            1
        };
    let mut body = skip_options(src, content);
    for _ in 0..groups {
        body = skip_spaces(src, body);
        if src.as_bytes().get(body) == Some(&b'{') {
            body = skip_group(src, body);
        }
    }
    let body_end = src[body.min(range.end)..range.end]
        .rfind("\\end")
        .map_or(range.end, |at| body + at);
    let rows: Vec<Vec<Cell>> = split_rows(&src[body.min(body_end)..body_end])
        .into_iter()
        .map(|row| expand_row(&row))
        .collect();
    table(range, &rows, None)
}

static RULES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\\(?:toprule|midrule|bottomrule|hline|cline\{[^}]*\}|cmidrule(?:\([^)]*\))?\{[^}]*\}|addlinespace(?:\[[^\]]*\])?|specialrule\{[^}]*\}\{[^}]*\}\{[^}]*\}|arrayrulecolor\{[^}]*\}|noalign\{[^}]*\}|rowcolor\{[^}]*\}|morecmidrules)",
    )
    .unwrap()
});

/// Rows split at `\\` outside braces.
fn split_rows(body: &str) -> Vec<String> {
    let body = RULES.replace_all(body, " ");
    let bytes = body.as_bytes();
    let mut rows = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b'\\' if bytes.get(at + 1) == Some(&b'\\') && depth == 0 => {
                rows.push(body[start..at].to_owned());
                at += 2;
                if bytes.get(at) == Some(&b'[')
                    && let Some(close) = body[at..].find(']')
                {
                    at += close + 1;
                }
                start = at;
                continue;
            }
            b'\\' => at += 1,
            _ => {}
        }
        at += 1;
    }
    rows.push(body[start.min(body.len())..].to_owned());
    rows.retain(|r| r.contains('&') || !r.trim().is_empty());
    rows
}

static MULTICOLUMN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\\multicolumn\s*\{(\d+)\}\s*\{[^{}]*\}\s*\{((?:[^{}]|\{[^{}]*\})*)\}").unwrap()
});
static MULTIROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\\multirow\s*(?:\[[^\]]*\])?\{(?:-?\d+|\*)\}\s*(?:\{[^{}]*\}|\*|\[[^\]]*\])?\s*(?:\[[^\]]*\])?\s*\{((?:[^{}]|\{(?:[^{}]|\{[^{}]*\})*\})*)\}",
    )
    .unwrap()
});

/// The cells of a row split at `&` outside braces, with `\multicolumn`
/// spans expanded.
fn expand_row(row: &str) -> Vec<Cell> {
    let mut cells = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let bytes = row.as_bytes();
    let mut pieces = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b'\\' => at += 1,
            b'&' if depth == 0 => {
                pieces.push(&row[start..at]);
                start = at + 1;
            }
            _ => {}
        }
        at += 1;
    }
    pieces.push(&row[start.min(row.len())..]);
    for piece in pieces {
        if let Some(m) = MULTICOLUMN.captures(piece) {
            let span: usize = m[1].parse().unwrap_or(1).max(1);
            cells.push(Cell {
                text: m[2].to_owned(),
                span,
                covered: false,
            });
            cells.extend((1..span).map(|_| Cell {
                text: String::new(),
                span: 0,
                covered: true,
            }));
        } else if let Some(m) = MULTIROW.captures(piece) {
            cells.push(Cell {
                text: m[1].to_owned(),
                span: 1,
                covered: false,
            });
        } else {
            cells.push(Cell {
                text: piece.to_owned(),
                span: 1,
                covered: false,
            });
        }
    }
    cells
}

static SPREAD_PM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[-+]?\d+(?:\.\d+)?\s*(?:\\pm|±|\$\\pm\$|\\textpm|\+/-|\+-)\s*\{?\s*[-+]?\d+(?:\.\d+)?",
    )
    .unwrap()
});
static SPREAD_SUB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[-+]?\d+(?:\.\d+)?\s*_\{\s*\\pm\s*[-+]?\d+(?:\.\d+)?\s*\}").unwrap()
});
static SPREAD_PAREN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[-+]?\d+(?:\.\d+)?\s*\(\s*[-+]?\d+(?:\.\d+)?\s*\)").unwrap());
static FORMAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\\(?:textbf|mathbf|bm|textit|emph|underline|textsc|texttt|text|mathrm|textcolor\{[^}]*\})\s*\{((?:[^{}]|\{[^{}]*\})*)\}",
    )
    .unwrap()
});
static COLOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\\(?:cellcolor|rowcolor|color)\s*(?:\[[^\]]*\])?\{[^}]*\}|\\(?:phantom|hphantom)\{[^}]*\}")
        .unwrap()
});
static COMMAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\[a-zA-Z]+\*?").unwrap());
static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]*\]").unwrap());
static UNITS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:k|M|B|ms|s|x|X|pp|std|avg)\b").unwrap());
static WORD3: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]{3,}").unwrap());
static MARKS_ONLY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\s\d.\-+/%()xX×↑↓*†‡]*$").unwrap());

/// Whether a cell holds a number.
pub fn is_number(raw: &str) -> bool {
    if SPREAD_PM.is_match(raw) || SPREAD_SUB.is_match(raw) {
        return true;
    }
    let clean = clean_cell(raw);
    if SPREAD_PAREN.is_match(&clean) {
        return true;
    }
    let text = BRACKETS.replace_all(&clean, " ");
    let numbers = count_numbers(&text.replace(',', ""));
    let residue = UNITS.replace_all(&text, "");
    (numbers == 1 && !WORD3.is_match(&residue)) || (numbers >= 1 && MARKS_ONLY.is_match(&text))
}

/// The text of a cell without formatting commands.
fn clean_cell(raw: &str) -> String {
    let text = FORMAT.replace_all(raw, "$1");
    let text = COLOR.replace_all(&text, " ");
    let text = text
        .replace("\\%", "%")
        .replace("\\&", "&")
        .replace('~', " ");
    let text = COMMAND.replace_all(&text, " ");
    let text = text.replace(['{', '}', '$'], " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Numbers such as "12", "-3.5" or "1,234" that are not part of a word.
fn count_numbers(text: &str) -> usize {
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b >= 0x80;
    let mut count = 0;
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let mut i = at;
        if matches!(bytes[i], b'-' | b'+') {
            i += 1;
        }
        let digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || (start > 0 && word(bytes[start - 1])) {
            at += 1;
            continue;
        }
        i += digits;
        if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            i += bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        }
        if bytes.get(i).is_some_and(|&b| word(b)) {
            at += 1;
            continue;
        }
        count += 1;
        at = i;
    }
    count
}

fn skip_spaces(src: &str, pos: usize) -> usize {
    pos + src[pos..].len() - src[pos..].trim_start().len()
}

fn skip_options(src: &str, mut pos: usize) -> usize {
    loop {
        let at = skip_spaces(src, pos);
        if src.as_bytes().get(at) != Some(&b'[') {
            return pos;
        }
        match src[at..].find(']') {
            Some(close) => pos = at + close + 1,
            None => return pos,
        }
    }
}

fn skip_group(src: &str, pos: usize) -> usize {
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    let mut at = pos;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
        at += 1;
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_cells() {
        for cell in [
            "12.3",
            "\\textbf{91.2}",
            "12.3 $\\pm$ 0.4",
            "5\\%",
            "1,234",
            "-0.5",
        ] {
            assert!(is_number(cell), "{cell}");
        }
        for cell in ["GPT-4", "ResNet50", "Model A", "", "n/a"] {
            assert!(!is_number(cell), "{cell}");
        }
    }

    #[test]
    fn results_table() {
        let src = "\\begin{tabular}{lcc}\n\\toprule\nMethod & Acc & F1 \\\\\n\\midrule\n\
            \\multicolumn{3}{l}{Baselines} \\\\\nA & 1.0 & 2.0 \\\\\nB & 3.0 & 4.0 \\\\\n\\bottomrule\n\\end{tabular}";
        let content = src.find('}').unwrap() + 1;
        let table = latex(src, content, 0..src.len());
        assert_eq!((table.data_rows, table.numeric_cells), (2, 4));
    }
}
