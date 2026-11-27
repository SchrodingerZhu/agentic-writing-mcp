//! Slop reports: the aggregate score and each measure next to where the
//! human-written and the AI-written papers of the benchmark score, and the
//! flagged units at their source lines.

use std::fmt::Write;

use awm_core::SlopReport;
use awm_core::report::{SlopFinding, SlopMeasure, SlopPlane, SlopReference};
use crossterm::style::Color;

use super::{Table, bold, excerpt, paint};

pub fn slop_report(report: &SlopReport, source: Option<&str>, color: bool) -> String {
    let mut out = String::new();
    match report.score {
        Some(score) => {
            let _ = writeln!(
                out,
                "{}: {score:.2} ({}; higher is more like AI-written papers)",
                bold("Slop score", color),
                medians(&report.reference)
            );
        }
        None => {
            let _ = writeln!(out, "{}: no measure applies", bold("Slop score", color));
        }
    }
    let mut table = Table::new([
        "MEASURE",
        "PLANE",
        "SCORE",
        "FLAGGED",
        "HUMAN MEDIAN",
        "AI MEDIAN",
    ]);
    for measure in &report.measures {
        table.row(measure_row(measure));
    }
    let _ = write!(out, "\n{}", table.render());
    for measure in &report.measures {
        if let Some(note) = &measure.note {
            let _ = writeln!(out, "{}: {note}", measure.name);
        }
    }
    for measure in report
        .measures
        .iter()
        .filter(|m| m.not_applicable.is_some())
    {
        let _ = writeln!(
            out,
            "{} does not apply: {}.",
            measure.name,
            measure.not_applicable.as_deref().unwrap_or_default()
        );
    }

    if !report.findings.is_empty() {
        let _ = writeln!(out, "\n{}", bold("Findings", color));
    }
    for finding in &report.findings {
        out.push_str(&render_finding(report, finding, source, color));
    }
    out
}

fn measure_row(measure: &SlopMeasure) -> [String; 6] {
    let score = match measure.score {
        Some(score) if measure.weak => format!("{score:.2} (weak)"),
        Some(score) => format!("{score:.2}"),
        None => "n/a".to_owned(),
    };
    let count = match (measure.score, measure.plane) {
        (None, _) => "-".to_owned(),
        (Some(_), None) => format!("{} {}", measure.units, measure.unit),
        (Some(_), Some(_)) => {
            format!("{} of {} {}", measure.flagged, measure.units, measure.unit)
        }
    };
    let plane = match measure.plane {
        Some(SlopPlane::Structure) => "structure",
        Some(SlopPlane::Argument) => "argument",
        Some(SlopPlane::Artifacts) => "artifacts",
        None => "not scored",
    };
    [
        measure.name.clone(),
        plane.to_owned(),
        score,
        count,
        format!("{:.2}", measure.reference.human.p50),
        format!("{:.2}", measure.reference.ai.p50),
    ]
}

fn medians(reference: &SlopReference) -> String {
    format!(
        "human median {:.2}, AI median {:.2}",
        reference.human.p50, reference.ai.p50
    )
}

fn render_finding(
    report: &SlopReport,
    finding: &SlopFinding,
    source: Option<&str>,
    color: bool,
) -> String {
    let name = report
        .measures
        .iter()
        .find(|m| m.kind == finding.measure)
        .map_or("", |m| m.name.as_str());
    let location = format!("{}:{}", finding.span.line, finding.span.col);
    let mut out = format!(
        "{}  {}  {}\n",
        bold(&location, color),
        paint(name, Color::Yellow, color),
        finding.message
    );
    if let Some(text) = source.and_then(|s| s.get(finding.span.start_byte..finding.span.end_byte)) {
        let _ = writeln!(out, "    \"{}\"", excerpt(text, 100));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use awm_core::SlopSpec;
    use awm_core::TextFormat;

    #[test]
    fn report_lists_measures_and_findings() {
        let source = "\\section{Introduction}\nAs \\citet{a} show, it works well here.\n\
            \\section{Method}\nWe do it.\n";
        let report = awm_slop::score(&SlopSpec {
            text: source.into(),
            format: TextFormat::Latex,
        });
        let out = slop_report(&report, Some(source), false);
        assert!(out.starts_with("Slop score: "));
        assert!(out.contains("Cross-section references"));
        assert!(out.contains("Word reuse distance (nDMD): Not part of the score."));
        assert!(out.contains("Evidence gap does not apply: no result table in the body."));
        assert!(out.contains(
            "1:1  Cross-section references  No other section refers to Section 1 (Introduction)."
        ));
        assert!(out.contains("    \"\\section{Introduction}\""));
        assert!(!out.contains('\u{1b}'));
    }
}
