//! Markdown to prose. Code blocks, HTML, link targets, images, and front
//! matter are not prose; inline code and math hold a place in the sentence.

use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use super::document::{Block, BlockKind, Prose, Side, reveal, substitute};

pub fn prose(source: &str) -> Prose {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_MATH
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
    let mut builder = Builder {
        masked: Prose::blank(source),
        blocks: Vec::new(),
        stack: Vec::new(),
        current: None,
        hidden: 0,
    };
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        builder.event(source, event, range);
    }
    builder.close();
    Prose {
        masked: builder.masked,
        blocks: builder.blocks,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Container {
    Heading,
    Item,
    OrderedList,
    List,
    Quote,
    Cell,
    Other,
}

struct Open {
    range: Option<Range<usize>>,
    code: Vec<Range<usize>>,
    /// Markup that is not prose comes before the first prose of the block.
    lead: bool,
}

struct Builder {
    masked: String,
    blocks: Vec<Block>,
    stack: Vec<Container>,
    current: Option<Open>,
    /// The depth of elements whose text is not prose, such as an image.
    hidden: usize,
}

impl Builder {
    fn event(&mut self, source: &str, event: Event<'_>, range: Range<usize>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) if self.hidden == 0 => {
                if source[range.clone()] == *text {
                    reveal(&mut self.masked, source, range.clone());
                } else {
                    substitute(&mut self.masked, range.clone(), &text, Side::Right);
                }
                self.extend(range);
            }
            Event::Code(_) | Event::InlineMath(_) if self.hidden == 0 => self.code(range),
            Event::InlineHtml(_) | Event::FootnoteReference(_) if self.hidden == 0 => self.markup(),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        let container = match tag {
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } => return,
            Tag::Superscript | Tag::Subscript => return,
            Tag::Image { .. } => {
                self.markup();
                self.hidden += 1;
                return;
            }
            Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::MetadataBlock(_) => {
                self.close();
                self.hidden += 1;
                return;
            }
            Tag::Heading { .. } => Container::Heading,
            Tag::Item => Container::Item,
            Tag::List(Some(_)) => Container::OrderedList,
            Tag::List(None) => Container::List,
            Tag::BlockQuote(_) => Container::Quote,
            Tag::TableCell => Container::Cell,
            _ => Container::Other,
        };
        self.close();
        self.stack.push(container);
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link => {}
            TagEnd::Superscript | TagEnd::Subscript => {}
            TagEnd::Image => self.hidden = self.hidden.saturating_sub(1),
            TagEnd::CodeBlock | TagEnd::HtmlBlock | TagEnd::MetadataBlock(_) => {
                self.hidden = self.hidden.saturating_sub(1);
            }
            _ => {
                self.close();
                self.stack.pop();
            }
        }
    }

    fn open(&mut self) -> &mut Open {
        self.current.get_or_insert_with(|| Open {
            range: None,
            code: Vec::new(),
            lead: false,
        })
    }

    fn extend(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let block = self.open();
        block.range = Some(match block.range.take() {
            Some(old) => old.start.min(range.start)..old.end.max(range.end),
            None => range,
        });
    }

    /// Notes inline markup that is not prose, such as an image or HTML.
    fn markup(&mut self) {
        let block = self.open();
        block.lead |= block.range.is_none();
    }

    fn code(&mut self, range: Range<usize>) {
        let block = self.open();
        block.lead |= block.range.is_none() && block.code.is_empty();
        block.code.push(range);
    }

    fn close(&mut self) {
        let Some(open) = self.current.take() else {
            return;
        };
        let Some(range) = open.range else { return };
        let has = |c: Container| self.stack.contains(&c);
        let kind = if has(Container::Heading) {
            BlockKind::Heading
        } else if has(Container::Cell) {
            BlockKind::TableCell
        } else if has(Container::Item) {
            BlockKind::ListItem
        } else {
            BlockKind::Paragraph
        };
        self.blocks.push(Block {
            range,
            kind,
            ordered: has(Container::OrderedList),
            quoted: has(Container::Quote),
            code: open.code,
            lead: open.lead,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_masked_and_offsets_stay() {
        let source =
            "# Title\n\nOpen the **valve** and [the pump](http://x.y).\n\n```\ncode; here\n```\n";
        let prose = prose(source);
        assert_eq!(prose.masked.len(), source.len());
        assert_eq!(prose.blocks.len(), 2);
        assert_eq!(prose.blocks[0].kind, BlockKind::Heading);
        let body = &prose.masked[prose.blocks[1].range.clone()];
        assert_eq!(
            body.split_whitespace().collect::<Vec<_>>(),
            ["Open", "the", "valve", "and", "the", "pump", "."]
        );
        assert!(!prose.masked.contains("code"));
    }

    #[test]
    fn lists_and_code() {
        let source = "1. Run `ste lint .` now.\n2. Stop.\n\n- item\n";
        let prose = prose(source);
        let kinds: Vec<_> = prose.blocks.iter().map(|b| (b.kind, b.ordered)).collect();
        assert_eq!(
            kinds,
            [
                (BlockKind::ListItem, true),
                (BlockKind::ListItem, true),
                (BlockKind::ListItem, false)
            ]
        );
        assert_eq!(&source[prose.blocks[0].code[0].clone()], "`ste lint .`");
    }
}
