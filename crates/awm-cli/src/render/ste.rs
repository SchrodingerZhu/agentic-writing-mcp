//! ASD-STE100 reports: a summary, counts per rule, and the issues shown in
//! their source lines.

use std::fmt::Write;

use awm_core::SteReport;
use awm_core::WritingType;
use awm_core::report::{Severity, SteIssue};
use crossterm::style::Color;

use super::{Table, bold, paint, percent};

pub fn ste_report(report: &SteReport, source: Option<&str>, color: bool) -> String {
    let mut out = String::new();
    let stats = &report.sentences;
    let _ = writeln!(
        out,
        "{}: {} issues in {} sentences; {} of the sentences comply.",
        bold("ASD-STE100 check", color),
        report.issues.len(),
        stats.count,
        percent(report.compliant_share),
    );
    let writing = match report.writing {
        WritingType::Procedural => "procedural",
        WritingType::Descriptive => "descriptive",
        WritingType::Auto => "decided per sentence",
    };
    let _ = writeln!(
        out,
        "Writing type: {writing}. Sentence length: mean {:.1} words, longest {}, {} over the limit.",
        stats.mean_words, stats.max_words, stats.over_limit,
    );

    if !report.rule_counts.is_empty() {
        let mut table = Table::new(["RULE", "ISSUES", "TITLE"]);
        for count in &report.rule_counts {
            table.row([
                count.rule.clone(),
                count.count.to_string(),
                count.title.clone().unwrap_or_default(),
            ]);
        }
        let _ = write!(out, "\n{}", table.render());
    }

    for issue in &report.issues {
        out.push('\n');
        out.push_str(&render_issue(issue, source, color));
    }
    out
}

fn render_issue(issue: &SteIssue, source: Option<&str>, color: bool) -> String {
    let (label, tint) = match issue.severity {
        Severity::Error => ("error", Color::Red),
        Severity::Warning => ("warning", Color::Yellow),
        Severity::Info => ("info", Color::Cyan),
    };
    let location = format!("{}:{}", issue.span.line, issue.span.col);
    let mut out = format!(
        "{}  {}  {}  {}\n",
        bold(&location, color),
        paint(label, tint, color),
        issue.rule,
        issue.message
    );
    if !issue.alternatives.is_empty() {
        let _ = writeln!(out, "    use instead: {}", issue.alternatives.join(", "));
    }
    if let Some(meaning) = &issue.meaning {
        let _ = writeln!(out, "    approved meaning: {meaning}");
    }
    if let Some((line, column, width)) =
        source.and_then(|text| source_line(text, issue.span.start_byte, issue.span.end_byte))
    {
        let number = issue.span.line.to_string();
        let gutter = " ".repeat(number.len());
        let carets = "^".repeat(width);
        let _ = writeln!(out, "  {number} | {line}");
        let _ = writeln!(
            out,
            "  {gutter} | {}{}",
            " ".repeat(column),
            paint(&carets, tint, color)
        );
    }
    out
}

/// The source line holding byte `start`, with tabs shown as spaces, the
/// column of `start` in characters, and the width in characters of the part
/// of `start..end` on that line (at least 1). `None` when the offsets do not
/// fall on character boundaries of `text`.
fn source_line(text: &str, start: usize, end: usize) -> Option<(String, usize, usize)> {
    let before = text.get(..start)?;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
    let line = text[line_start..line_end].trim_end_matches('\r');
    let column = text[line_start..start].chars().count();
    let width = text
        .get(start..end.clamp(start, line_end))?
        .chars()
        .count()
        .max(1);
    Some((line.replace('\t', " "), column, width))
}

#[cfg(test)]
mod tests {
    use super::*;
    use awm_core::report::{RuleCount, SentenceStats, Span};

    #[test]
    fn issue_points_at_its_source_line() {
        let text = "Open the valve.\nWe\tutilize the pump.\n";
        let start = text.find("utilize").unwrap();
        let report = SteReport {
            writing: WritingType::Procedural,
            issues: vec![SteIssue {
                rule: "1.1".into(),
                severity: Severity::Error,
                span: Span {
                    start_byte: start,
                    end_byte: start + "utilize".len(),
                    line: 2,
                    col: 4,
                },
                message: "\"utilize\" is not approved".into(),
                alternatives: vec!["use".into()],
                meaning: None,
            }],
            rule_counts: vec![RuleCount {
                rule: "1.1".into(),
                title: None,
                count: 1,
            }],
            sentences: SentenceStats {
                count: 2,
                mean_words: 3.5,
                max_words: 4,
                over_limit: 0,
            },
            compliant_share: 0.5,
        };
        let out = ste_report(&report, Some(text), false);
        assert!(out.starts_with("ASD-STE100 check: 1 issues in 2 sentences; 50% of"));
        assert!(out.contains("2:4  error  1.1  \"utilize\" is not approved\n"));
        assert!(out.contains("    use instead: use\n"));
        assert!(out.contains("  2 | We utilize the pump.\n    |    ^^^^^^^\n"));

        let without_source = ste_report(&report, None, false);
        assert!(!without_source.contains(" | "));
    }

    #[test]
    fn source_line_rejects_bad_offsets() {
        assert_eq!(source_line("é", 1, 2), None);
        assert_eq!(source_line("ab\ncd", 3, 3), Some(("cd".into(), 0, 1)));
    }
}
