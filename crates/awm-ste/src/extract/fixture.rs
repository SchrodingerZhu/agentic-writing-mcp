//! A small synthetic PDF in the layout of the specification, for tests.
//!
//! It has the parts that the extractor reads: rule summaries, the stated
//! totals, and dictionary pages with the four-column table, whose cells are
//! clipped text as a word processor writes them. The words are made up, and
//! no text comes from the specification.

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};

const PAGE_WIDTH: f64 = 612.0;
const PAGE_HEIGHT: f64 = 792.0;
const FONT_SIZE: f64 = 10.0;
const LINE_HEIGHT: f64 = 12.0;
/// The left edges of the four table columns.
const COLUMNS: [f64; 4] = [47.0, 155.0, 285.0, 414.0];
const TABLE_RIGHT: f64 = 547.0;
/// Text starts this far to the right of the cell edge.
const PADDING: f64 = 3.6;
/// The indent of help text in a cell.
const HELP: f64 = 37.0;

/// One cell of a dictionary row: lines of text, each with its indent from
/// the normal text position.
type CellLines<'a> = &'a [(f64, &'a str)];

/// One table row: the four cells.
type Row<'a> = [CellLines<'a>; 4];

const NONE: CellLines = &[];

/// Builds the synthetic specification PDF.
pub fn specification_pdf() -> Vec<u8> {
    let mut pages = Vec::new();

    let mut rules = PageBuilder::new();
    rules.text(
        54.0,
        90.0,
        "The writing rules have 2 sections that contain 3 rules.",
    );
    rules.text(230.0, 130.0, "Section 1 - Flurbing");
    rules.text(250.0, 150.0, "Summary of the rules");
    rules.text(81.0, 175.0, "Flurbing");
    rules.text(81.0, 195.0, "Rule 1.1");
    rules.text(146.0, 195.0, "Flurb each zorch that is:");
    rules.text(153.0, 207.0, "- Glimmerous");
    rules.text(153.0, 219.0, "- Not wibbled.");
    rules.text(81.0, 239.0, "Rule 1.2");
    rules.text(
        146.0,
        239.0,
        "Do not frob a zorch when you can flurb it, and do not",
    );
    rules.text(146.0, 251.0, "wibble it.");
    rules.text(81.0, 280.0, "Flurbing");
    rules.text(81.0, 300.0, "Rule 1.1");
    rules.text(146.0, 300.0, "Flurb each zorch again.");
    pages.push(rules);

    let mut rules = PageBuilder::new();
    rules.text(230.0, 130.0, "Section 2 - Frobbing");
    rules.text(250.0, 150.0, "Summary of the rules");
    rules.text(81.0, 175.0, "Rule 2.1");
    rules.text(146.0, 175.0, "Frob only on a word-");
    rules.text(146.0, 187.0, "for-word basis.");
    pages.push(rules);

    let mut intro = PageBuilder::new();
    intro.text(
        54.0,
        90.0,
        "The list gives the words that you can use (3 approved words).",
    );
    intro.text(
        54.0,
        102.0,
        "It also gives words that are not approved (2 words).",
    );
    intro.footer("Page 2-0-1");
    pages.push(intro);

    pages.push(dictionary_page(
        "Page 2-1-A1",
        &[
            [
                &[
                    (0.0, "FLURB (v),"),
                    (0.0, "FLURBS,"),
                    (0.0, "FLURBED"),
                    (HELP, "No forms."),
                ],
                &[(0.0, "1. To move a zorch"), (11.12, "with a glim")],
                &[(0.0, "FLURB THE ZORCH.")],
                NONE,
            ],
            [
                NONE,
                &[(0.0, "2. To be a flurb")],
                &[(0.0, "THE GLIM FLURBS.")],
                NONE,
            ],
            [NONE, NONE, &[(0.0, "THE ZORCH FLURBED")], NONE],
            [
                &[(0.0, "glimmerous"), (0.0, "(adj)")],
                &[(0.0, "BRIGHT (adj)")],
                &[(0.0, "THE GLIM IS BRIGHT.")],
                &[(0.0, "The glim is glimmerous.")],
            ],
            [
                NONE,
                &[(0.0, "ZORCH (TN)")],
                &[(0.0, "THE ZORCH SHINES.")],
                &[(0.0, "The glimmerous one")],
            ],
            [
                NONE,
                &[(HELP, "Be accurate.")],
                &[(0.0, "GIVE THE VALUE.")],
                &[(0.0, "It is glimmerous.")],
            ],
        ],
    ));
    pages.push(blank_dictionary_page("Page 2-1-A2"));
    pages.push(dictionary_page(
        "Page 2-1-A3",
        &[
            [
                &[(0.0, "ZORCH (n)")],
                &[
                    (0.0, "A thing that you flurb"),
                    (HELP, "For other"),
                    (HELP, "meanings, use:"),
                ],
                &[(0.0, "FLURB THE ZORCH.")],
                NONE,
            ],
            [
                NONE,
                &[(0.0, "GLIM (n)")],
                &[(0.0, "THE GLIM IS ON.")],
                &[(0.0, "The zorch is on.")],
            ],
            [
                &[(0.0, "WIBBLE"), (0.0, "OF (prep)")],
                &[(0.0, "Near to")],
                &[(0.0, "WIBBLE OF THE GLIM")],
                NONE,
            ],
            [
                &[(0.0, "frob as")],
                &[(0.0, "FOR FROB")],
                &[(0.0, "FOR FROB, A ZORCH.")],
                &[(0.0, "Frob as a zorch.")],
            ],
        ],
    ));
    build(pages)
}

fn dictionary_page(label: &str, rows: &[Row<'_>]) -> PageBuilder {
    let mut page = PageBuilder::new();
    page.dictionary_header();
    let mut top = 95.0;
    for row in rows {
        let lines = row.iter().map(|c| c.len()).max().unwrap_or(0);
        let bottom = top + lines as f64 * LINE_HEIGHT + 6.0;
        for (i, cell) in row.iter().enumerate() {
            let right = COLUMNS.get(i + 1).copied().unwrap_or(TABLE_RIGHT);
            page.cell(COLUMNS[i], top, right, bottom, cell);
        }
        top = bottom + 0.5;
    }
    page.footer(label);
    page
}

fn blank_dictionary_page(label: &str) -> PageBuilder {
    let mut page = PageBuilder::new();
    page.dictionary_header();
    page.cell(269.0, 391.0, 343.0, 401.0, &[(0.0, "Blank Page")]);
    page.footer(label);
    page
}

#[derive(Default)]
struct PageBuilder {
    operations: Vec<Operation>,
}

impl PageBuilder {
    fn new() -> Self {
        Self::default()
    }

    /// Show `text` with its baseline at `top` points from the top of the page.
    fn text(&mut self, x: f64, top: f64, text: &str) {
        let y = PAGE_HEIGHT - top;
        self.operations.extend([
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), FONT_SIZE.into()]),
            Operation::new("Td", vec![x.into(), y.into()]),
            Operation::new("Tj", vec![Object::string_literal(text)]),
            Operation::new("ET", vec![]),
        ]);
    }

    /// Text clipped to a table cell.
    fn cell(&mut self, x0: f64, top: f64, x1: f64, bottom: f64, lines: CellLines<'_>) {
        if lines.is_empty() {
            return;
        }
        self.operations.extend([
            Operation::new("q", vec![]),
            Operation::new(
                "re",
                vec![
                    x0.into(),
                    (PAGE_HEIGHT - bottom).into(),
                    (x1 - x0).into(),
                    (bottom - top).into(),
                ],
            ),
            Operation::new("W", vec![]),
            Operation::new("n", vec![]),
        ]);
        for (i, (indent, line)) in lines.iter().enumerate() {
            let baseline = top + 9.6 + i as f64 * LINE_HEIGHT;
            self.text(x0 + PADDING + indent, baseline, line);
        }
        self.operations.push(Operation::new("Q", vec![]));
    }

    /// The column headers that each dictionary page repeats.
    fn dictionary_header(&mut self) {
        self.text(COLUMNS[0] + PADDING, 74.0, "Word");
        self.text(COLUMNS[1] + PADDING, 74.0, "Approved meaning/");
        self.text(COLUMNS[0] + PADDING, 86.0, "(part of speech)");
        self.text(COLUMNS[1] + PADDING, 86.0, "ALTERNATIVES");
        self.text(COLUMNS[2] + PADDING, 86.0, "STE EXAMPLE");
        self.text(COLUMNS[3] + PADDING, 86.0, "Non-STE example");
    }

    fn footer(&mut self, label: &str) {
        self.text(50.0, 735.0, label);
        self.text(245.0, 735.0, "Part 2 - Dictionary");
    }
}

fn build(pages: Vec<PageBuilder>) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let mut kids = Vec::new();
    for page in pages {
        let content = Content {
            operations: page.operations,
        };
        let bytes = content.encode().expect("content operations encode");
        let content_id = doc.add_object(Stream::new(dictionary! {}, bytes));
        kids.push(Object::from(doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        })));
    }
    let count = kids.len() as i64;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => count,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), PAGE_WIDTH.into(), PAGE_HEIGHT.into()],
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    let mut out = Vec::new();
    doc.save_to(&mut out)
        .expect("writing to memory does not fail");
    out
}
