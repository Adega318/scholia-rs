use std::path::Path;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser as MarkdownEvents, Tag, TagEnd};

use crate::models::{Code, Document, DocumentFormat, ElementContent, Image, ImageSource, Table};

use super::common::ParsedBlocks;
use super::error::ParserError;
use super::{Parser, document_name, read_text};

#[derive(Default)]
struct TableState {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
}

impl TableState {
    fn end_row(&mut self) {
        if self.row.iter().all(|cell| cell.trim().is_empty()) {
            self.row.clear();
            return;
        }
        self.rows.push(std::mem::take(&mut self.row));
    }
}

fn is_page_break(html: &str) -> bool {
    let html = html.to_ascii_lowercase();
    html.contains("pagebreak") || html.contains("page-break") || html.contains("newpage")
}

fn parse_text(text: &str, out: &mut ParsedBlocks) {
    // A form feed is a page break in the same way as an explicit HTML marker.
    let normalized = text.replace('\x0C', "<!-- pagebreak -->");
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_HEADING_ATTRIBUTES | Options::ENABLE_STRIKETHROUGH;
    let events = MarkdownEvents::new_ext(&normalized, options);

    let mut page = 1usize;
    let mut paragraph = String::new();
    let mut heading: Option<(usize, String)> = None;
    let mut code: Option<(Option<String>, String)> = None;
    let mut table: Option<TableState> = None;
    let mut image: Option<(String, String)> = None;

    let flush_paragraph = |paragraph: &mut String, out: &mut ParsedBlocks, page: usize| {
        let content = paragraph.trim();
        if !content.is_empty() {
            out.push(
                ElementContent::Text(content.to_owned()),
                Some(u32::try_from(page).unwrap_or(u32::MAX)),
            );
        }
        paragraph.clear();
    };

    for event in events {
        if heading.is_some() {
            match &event {
                Event::Text(text) | Event::Code(text) => heading.as_mut().unwrap().1.push_str(text),
                Event::End(TagEnd::Heading(_)) => {
                    let (level, title) = heading.take().unwrap();
                    out.push_heading(title.trim(), level, page);
                }
                _ => {}
            }
            continue;
        }

        if code.is_some() {
            match &event {
                Event::Text(text) => code.as_mut().unwrap().1.push_str(text),
                Event::End(TagEnd::CodeBlock) => {
                    let (language, source) = code.take().unwrap();
                    out.push(
                        ElementContent::Code(Code { language, source }),
                        Some(u32::try_from(page).unwrap_or(u32::MAX)),
                    );
                }
                _ => {}
            }
            continue;
        }

        if table.is_some() {
            match &event {
                Event::End(TagEnd::TableHead) => {
                    // pulldown-cmark emits header cells directly inside TableHead.
                    let state = table.as_mut().unwrap();
                    state.headers = std::mem::take(&mut state.row);
                }
                Event::Start(Tag::TableRow) => table.as_mut().unwrap().row.clear(),
                Event::Start(Tag::TableCell) => table.as_mut().unwrap().cell.clear(),
                Event::Text(text) | Event::Code(text) => {
                    table.as_mut().unwrap().cell.push_str(text)
                }
                Event::End(TagEnd::TableCell) => {
                    let state = table.as_mut().unwrap();
                    state.row.push(std::mem::take(&mut state.cell));
                }
                Event::End(TagEnd::TableRow) => table.as_mut().unwrap().end_row(),
                Event::End(TagEnd::Table) => {
                    let state = table.take().unwrap();
                    out.push(
                        ElementContent::Table(Table {
                            headers: state.headers,
                            rows: state.rows,
                        }),
                        Some(u32::try_from(page).unwrap_or(u32::MAX)),
                    );
                }
                _ => {}
            }
            continue;
        }

        if image.is_some() {
            match &event {
                Event::Text(text) => image.as_mut().unwrap().1.push_str(text),
                Event::End(TagEnd::Image) => {
                    let (destination, alt) = image.take().unwrap();
                    let description = {
                        let alt = alt.trim();
                        (!alt.is_empty()).then(|| alt.to_owned())
                    };
                    out.push(
                        ElementContent::Image(Image {
                            description,
                            source: ImageSource::External(destination),
                        }),
                        Some(u32::try_from(page).unwrap_or(u32::MAX)),
                    );
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                flush_paragraph(&mut paragraph, out, page);
                heading = Some((level as usize, String::new()));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                flush_paragraph(&mut paragraph, out, page);
                let language = match kind {
                    CodeBlockKind::Fenced(language) => {
                        let language = language.trim();
                        (!language.is_empty()).then(|| language.to_owned())
                    }
                    CodeBlockKind::Indented => None,
                };
                code = Some((language, String::new()));
            }
            Event::Start(Tag::Table(_)) => {
                flush_paragraph(&mut paragraph, out, page);
                table = Some(TableState::default());
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                flush_paragraph(&mut paragraph, out, page);
                image = Some((dest_url.into_string(), String::new()));
            }
            Event::Start(Tag::Paragraph | Tag::Item | Tag::BlockQuote(_) | Tag::List(_)) => {
                flush_paragraph(&mut paragraph, out, page);
            }
            Event::End(
                TagEnd::Paragraph
                | TagEnd::Item
                | TagEnd::List(_)
                | TagEnd::BlockQuote(_)
                | TagEnd::FootnoteDefinition,
            ) => flush_paragraph(&mut paragraph, out, page),
            Event::Text(text) | Event::Code(text) => paragraph.push_str(&text),
            Event::SoftBreak | Event::HardBreak => paragraph.push('\n'),
            Event::Html(html) if is_page_break(&html) => {
                flush_paragraph(&mut paragraph, out, page);
                page += 1;
                out.note_page(page);
            }
            _ => {}
        }
    }
    flush_paragraph(&mut paragraph, out, page);
}

pub struct MarkdownParser;

impl Parser for MarkdownParser {
    fn parse(&self, path: &Path) -> Result<Document, ParserError> {
        let text = read_text(path)?;
        let mut blocks = ParsedBlocks::new();
        parse_text(&text, &mut blocks);
        Ok(blocks.into_document(document_name(path), DocumentFormat::Markdown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SectionContent;
    use crate::parser::common::test_support::{remove, temp_file};

    #[test]
    fn builds_sections_from_atx_headings() {
        let path = temp_file(
            "outline.md",
            "# Introduction\n\nSome text.\n\n## Method\n\nMore text.\n\n# Results\n\nFinal text.\n",
        );
        let document = MarkdownParser.parse(&path).unwrap();
        remove(&path);

        assert_eq!(document.structure.len(), 2);
        assert_eq!(document.structure[0].title, "Introduction");
        let SectionContent::Section(method) = &document.structure[0].content[1] else {
            panic!("expected nested section");
        };
        assert_eq!(method.title, "Method");
        assert_eq!(document.structure[1].title, "Results");
    }

    #[test]
    fn extracts_code_and_tables_into_elements() {
        let path = temp_file(
            "blocks.md",
            "# Data\n\n```rust\nlet x = 1;\n```\n\n| Name | Value |\n| ---- | ----- |\n| a    | 1     |\n",
        );
        let document = MarkdownParser.parse(&path).unwrap();
        remove(&path);

        let contents: Vec<_> = document.elements.values().map(|e| &e.content).collect();
        assert!(
            contents
                .iter()
                .any(|content| matches!(content, ElementContent::Code(_)))
        );
        let table = contents
            .iter()
            .find_map(|content| match content {
                ElementContent::Table(table) => Some(table),
                _ => None,
            })
            .expect("expected a table element");
        assert_eq!(table.headers, vec!["Name", "Value"]);
        assert_eq!(table.rows, vec![vec!["a", "1"]]);
    }
}
