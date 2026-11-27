//! Evidence gap.
//!
//! The unit is the paper. It applies when the body has a result table, with
//! at least two data rows and four numbers. The paper is flagged when it
//! shows no exhibit anywhere, the appendix included: no listing or boxed
//! input or output, no caption that announces an example, a case or a
//! failure, and no long quotation outside the related work.

use awm_core::report::SlopMeasureKind;

use super::{Counts, Finding, Measured};
use crate::document::Document;

const KIND: SlopMeasureKind = SlopMeasureKind::EvidenceGap;

pub fn measure(doc: &Document<'_>) -> Measured {
    if !doc.has_tables {
        return Measured::not_applicable(KIND, "the format has no tables to find results in");
    }
    let Some(table) = doc.tables.iter().find(|t| {
        t.is_result_table()
            && (doc.start..doc.body_end).contains(&t.range.start)
            && doc
                .section_at(t.range.start)
                .is_none_or(|s| !doc.sections[s].appendix)
    }) else {
        return Measured::not_applicable(KIND, "no result table in the body");
    };
    let shown = doc
        .exhibits
        .iter()
        .any(|e| (doc.start..doc.end).contains(&e.range.start));
    let findings = if shown {
        Vec::new()
    } else {
        vec![Finding {
            range: table.range.clone(),
            message: "The paper reports results in tables but shows no concrete example \
                      anywhere, not even in the appendix. Show an input, an output or a \
                      failure case, for example in a listing or a figure captioned as an \
                      example."
                .to_owned(),
            secondary: false,
        }]
    };
    Measured {
        kind: KIND,
        result: Ok(Counts::share(usize::from(!shown), 1, 1)),
        findings,
    }
}
