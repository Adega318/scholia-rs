use pulldown_cmark::{CodeBlockKind, Event, Options, Parser as MarkdownEvents, Tag, TagEnd};

use crate::models::{Code, Document, DocumentFormat, ElementContent, Image, ImageSource};

use super::Parser;
use super::common::{ParsedBlocks, TableBuilder, flush_paragraph, read_text};
use super::error::ParserError;

fn is_page_break(html: &str) -> bool {
    let html = html.to_ascii_lowercase();
    html.contains("pagebreak") || html.contains("page-break") || html.contains("newpage")
}

fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// A block whose inner events are collected until its end tag.
enum Capture {
    Heading {
        level: usize,
        title: String,
    },
    Code {
        language: Option<String>,
        source: String,
    },
    Table(TableBuilder),
    Image {
        destination: String,
        alt: String,
    },
}

impl Capture {
    /// Feed one event to the capture; returns `true` once the block has ended.
    fn feed(&mut self, event: &Event) -> bool {
        match (self, event) {
            (Self::Heading { title, .. }, Event::Text(text) | Event::Code(text)) => {
                title.push_str(text)
            }
            (Self::Heading { .. }, Event::End(TagEnd::Heading(_))) => return true,
            (Self::Code { source, .. }, Event::Text(text)) => source.push_str(text),
            (Self::Code { .. }, Event::End(TagEnd::CodeBlock)) => return true,
            (Self::Image { alt, .. }, Event::Text(text)) => alt.push_str(text),
            (Self::Image { .. }, Event::End(TagEnd::Image)) => return true,
            (Self::Table(table), event) => match event {
                // pulldown-cmark emits header cells directly inside TableHead.
                Event::End(TagEnd::TableHead) => table.end_header(),
                Event::Start(Tag::TableRow) => table.start_row(),
                Event::Start(Tag::TableCell) => table.start_cell(),
                Event::Text(text) | Event::Code(text) => table.push_text(text),
                Event::End(TagEnd::TableCell) => table.end_cell(),
                Event::End(TagEnd::TableRow) => table.end_row(),
                Event::End(TagEnd::Table) => return true,
                _ => {}
            },
            _ => {}
        }
        false
    }

    fn finish(self, out: &mut ParsedBlocks, page: usize) {
        match self {
            Self::Heading { level, title } => out.push_heading(title, level, page),
            Self::Code { language, source } => {
                out.push(ElementContent::Code(Code { language, source }), page)
            }
            Self::Table(table) => out.push(ElementContent::Table(table.finish()), page),
            Self::Image { destination, alt } => out.push(
                ElementContent::Image(Image {
                    description: non_empty(&alt),
                    source: ImageSource::External(destination),
                }),
                page,
            ),
        }
    }
}

fn parse_text(text: &str, out: &mut ParsedBlocks) {
    // A form feed is a page break in the same way as an explicit HTML marker.
    let normalized = text.replace('\x0C', "\n\n<!-- pagebreak -->\n\n");
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_HEADING_ATTRIBUTES | Options::ENABLE_STRIKETHROUGH;

    let mut page = 1usize;
    let mut paragraph = String::new();
    let mut capture: Option<Capture> = None;

    for event in MarkdownEvents::new_ext(&normalized, options) {
        if let Some(active) = capture.as_mut() {
            if active.feed(&event)
                && let Some(finished) = capture.take()
            {
                finished.finish(out, page);
            }
            continue;
        }

        let started = match event {
            Event::Start(Tag::Heading { level, .. }) => Some(Capture::Heading {
                level: level as usize,
                title: String::new(),
            }),
            Event::Start(Tag::CodeBlock(kind)) => Some(Capture::Code {
                language: match kind {
                    CodeBlockKind::Fenced(language) => non_empty(&language),
                    CodeBlockKind::Indented => None,
                },
                source: String::new(),
            }),
            Event::Start(Tag::Table(_)) => Some(Capture::Table(TableBuilder::default())),
            Event::Start(Tag::Image { dest_url, .. }) => Some(Capture::Image {
                destination: dest_url.into_string(),
                alt: String::new(),
            }),
            Event::Start(Tag::Paragraph | Tag::Item | Tag::BlockQuote(_) | Tag::List(_))
            | Event::End(
                TagEnd::Paragraph
                | TagEnd::Item
                | TagEnd::List(_)
                | TagEnd::BlockQuote(_)
                | TagEnd::FootnoteDefinition,
            ) => {
                flush_paragraph(&mut paragraph, out, page);
                None
            }
            Event::Text(text) | Event::Code(text) => {
                paragraph.push_str(&text);
                None
            }
            Event::SoftBreak | Event::HardBreak => {
                paragraph.push('\n');
                None
            }
            Event::Html(html) | Event::InlineHtml(html) if is_page_break(&html) => {
                flush_paragraph(&mut paragraph, out, page);
                page += 1;
                None
            }
            _ => None,
        };

        if started.is_some() {
            flush_paragraph(&mut paragraph, out, page);
            capture = started;
        }
    }
    flush_paragraph(&mut paragraph, out, page);
}

pub struct MarkdownParser;

impl Parser for MarkdownParser {
    fn parse(&self, name: String, data: &[u8]) -> Result<Document, ParserError> {
        let mut blocks = ParsedBlocks::default();
        parse_text(read_text(data)?, &mut blocks);
        Ok(blocks.into_document(name, DocumentFormat::Markdown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SectionContent;

    fn parse(text: &str) -> Document {
        MarkdownParser
            .parse("test".into(), text.as_bytes())
            .unwrap()
    }

    #[test]
    fn builds_sections_from_atx_headings() {
        let document = parse(
            "# Introduction\n\nSome text.\n\n## Method\n\nMore text.\n\n# Results\n\nFinal text.\n",
        );

        assert_eq!(document.structure.len(), 2);
        assert_eq!(document.structure[0].title, "Introduction");
        let SectionContent::Section(method) = &document.structure[0].content[1] else {
            panic!("expected nested section");
        };
        assert_eq!(method.title, "Method");
        assert_eq!(document.structure[1].title, "Results");
    }

    #[test]
    fn extracts_code_tables_and_images_into_elements() {
        let document = parse(
            "# Data\n\n```rust\nlet x = 1;\n```\n\n| Name | Value |\n| ---- | ----- |\n| a    | 1     |\n\n![A plot](plot.png)\n",
        );

        let contents: Vec<_> = document.elements.values().map(|e| &e.content).collect();
        assert!(contents.iter().any(|content| matches!(
            content,
            ElementContent::Code(Code { language: Some(language), .. }) if language == "rust"
        )));
        let table = contents
            .iter()
            .find_map(|content| match content {
                ElementContent::Table(table) => Some(table),
                _ => None,
            })
            .expect("expected a table element");
        assert_eq!(table.headers, vec!["Name", "Value"]);
        assert_eq!(table.rows, vec![vec!["a", "1"]]);
        assert!(contents.iter().any(|content| matches!(
            content,
            ElementContent::Image(Image { description: Some(alt), .. }) if alt == "A plot"
        )));
    }

    #[test]
    fn tracks_page_break_markers() {
        let document =
            parse("# One\n\nfirst\n\n<!-- pagebreak -->\n\n# Two\n\nsecond\x0C# Three\n");
        let pages: Vec<_> = document
            .structure
            .iter()
            .map(|section| section.start_page)
            .collect();
        assert_eq!(pages, vec![1, 2, 3]);
    }
}
