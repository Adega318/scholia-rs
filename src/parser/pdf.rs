use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use indexmap::IndexMap;
use lopdf::{Document as PdfDocument, Object, ObjectId, Outline, decode_text_string};

use crate::models::{Document, DocumentFormat, ElementContent};

use super::common::ParsedBlocks;
use super::error::ParserError;
use super::plain::detect_heading;
use super::{Parser, document_name};

type OutlineEntry = (String, usize, usize); // title, level, page

fn collect_outlines(
    outlines: Vec<Outline>,
    level: usize,
    pages_by_id: &HashMap<ObjectId, u32>,
    entries: &mut Vec<OutlineEntry>,
) {
    for outline in outlines {
        match outline {
            Outline::Destination(destination) => {
                let Ok(title_object) = destination.title() else {
                    continue;
                };
                let Ok(title) = decode_text_string(title_object) else {
                    continue;
                };
                let page = match destination.page() {
                    Ok(Object::Reference(id)) => pages_by_id.get(id).copied().unwrap_or(1),
                    Ok(Object::Integer(number)) => (*number).max(1) as u32,
                    _ => 1,
                };
                entries.push((title.trim().to_owned(), level, page as usize));
            }
            Outline::SubOutlines(children) => {
                collect_outlines(children, level + 1, pages_by_id, entries)
            }
        }
    }
}

/// Outline destinations sometimes point at page 1 or lack a page entirely.
/// Fall back to locating the heading text inside the extracted page text.
fn resolve_outline_pages(entries: &mut [OutlineEntry], texts: &[String]) {
    for (title, _, page) in entries {
        // Only ambiguous destinations (page 1) need to be located by title;
        // a valid destination is left alone even if the text differs slightly.
        if *page != 1
            || texts
                .first()
                .is_some_and(|text| text.contains(title.as_str()))
        {
            continue;
        }
        if let Some(found) = texts
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, text)| text.contains(title.as_str()))
            .map(|(index, _)| index + 1)
        {
            *page = found;
        }
    }
}

/// A token made only of digits and dots (a page number or heading index).
fn is_number_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
}

/// Drop a trailing line that only holds the heading index or page number
/// extracted just before the next heading.
fn trim_trailing_number_line(text: &str) -> &str {
    let trimmed = text.trim_end();
    let line_start = trimmed.rfind('\n').map_or(0, |index| index + 1);
    if is_number_token(trimmed[line_start..].trim()) {
        &trimmed[..line_start]
    } else {
        trimmed
    }
}

/// Whether a line starts like a numbered section or chapter title.
fn looks_like_running_header(line: &str) -> bool {
    let starts_with_number = line
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_digit());
    let lower = line.to_lowercase();
    starts_with_number
        || lower.starts_with("capítulo ")
        || lower.starts_with("capitulo ")
        || lower.starts_with("chapter ")
}

/// The first line of a page often repeats the current section as a running
/// header. Drop it when the same heading appears later on the page or belongs
/// to an earlier page.
fn strip_running_header<'a>(
    text: &'a str,
    headings: &[(String, usize)],
    heading_pages: &HashMap<String, usize>,
    page: usize,
) -> &'a str {
    let Some((first_line, rest)) = text.split_once('\n') else {
        return text;
    };
    let first_line = first_line.trim();
    if !looks_like_running_header(first_line) {
        return text;
    }
    let repeats_heading = headings
        .iter()
        .any(|(title, _)| first_line.contains(title.as_str()) && rest.contains(title.as_str()));
    let earlier_heading = heading_pages
        .iter()
        .any(|(title, &origin)| origin < page && first_line.contains(title.as_str()));
    if repeats_heading || earlier_heading {
        rest
    } else {
        text
    }
}

/// Whether the text before `start` on its line looks like heading numbering
/// (empty, `1.2`, `Capítulo 1`, ...) rather than running prose.
fn is_heading_prefix(text: &str, start: usize) -> bool {
    let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
    let prefix = text[line_start..start].trim();
    if prefix.is_empty()
        || prefix
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
    {
        return true;
    }
    let prefix = prefix.to_lowercase();
    prefix.starts_with("capítulo ")
        || prefix.starts_with("capitulo ")
        || prefix.starts_with("chapter ")
}

/// Find the next occurrence of `title` that looks like a heading rather than a
/// mention inside a paragraph.
fn find_heading(text: &str, title: &str, from: usize) -> Option<usize> {
    let mut search = from;
    while let Some(offset) = text[search..].find(title) {
        let start = search + offset;
        if is_heading_prefix(text, start) {
            return Some(start);
        }
        search = start + title.len().max(1);
    }
    None
}

/// Emit a page's text split at the outline headings that belong to it, so text
/// before a heading stays in the previous section.
fn add_page_text(
    text: &str,
    page: usize,
    headings: &[(String, usize)],
    heading_pages: &HashMap<String, usize>,
    out: &mut ParsedBlocks,
) {
    let text = strip_running_header(text, headings, heading_pages, page);
    let mut cursor = 0;
    for (title, level) in headings {
        if title.is_empty() {
            continue;
        }
        match find_heading(text, title, cursor) {
            Some(start) => {
                // Text before the heading on its own line is heading numbering
                // (`1.1`, `Capítulo 1`), not part of the previous section.
                let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
                let body_end = line_start.max(cursor);
                add_paragraphs(&text[cursor..body_end], page, out);
                out.push_heading(title, *level, page);
                cursor = start + title.len();
            }
            None => out.push_heading(title, *level, page),
        }
    }
    add_paragraphs(&text[cursor..], page, out);
}

fn add_paragraphs(text: &str, page: usize, out: &mut ParsedBlocks) {
    let text = trim_trailing_number_line(text);
    let mut paragraph = String::new();
    let page_number = u32::try_from(page).unwrap_or(u32::MAX);
    for line in text.lines() {
        if line.trim().is_empty() {
            let content = paragraph.trim();
            if !content.is_empty() {
                out.push(ElementContent::Text(content.to_owned()), Some(page_number));
            }
            paragraph.clear();
        } else {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(line.trim());
        }
    }
    let content = paragraph.trim();
    if !content.is_empty() {
        out.push(ElementContent::Text(content.to_owned()), Some(page_number));
    }
}

fn parse_document(pdf: &PdfDocument, out: &mut ParsedBlocks) -> Result<(), ParserError> {
    let page_map = pdf.get_pages();
    out.note_page(page_map.len());
    let pages_by_id: HashMap<ObjectId, u32> =
        page_map.iter().map(|(&number, &id)| (id, number)).collect();
    let page_numbers: Vec<u32> = page_map.keys().copied().collect();
    let texts: Vec<String> = page_numbers
        .iter()
        .map(|number| pdf.extract_text(&[*number]).unwrap_or_default())
        .collect();

    let mut entries = Vec::new();
    let mut named_destinations = IndexMap::new();
    if let Ok(Some(outlines)) = pdf.get_outlines(None, None, &mut named_destinations) {
        collect_outlines(outlines, 1, &pages_by_id, &mut entries);
    }
    resolve_outline_pages(&mut entries, &texts);
    let has_outline = !entries.is_empty();

    let mut heading_pages: HashMap<String, usize> = HashMap::new();
    for (title, _, page) in &entries {
        if !title.is_empty() {
            heading_pages
                .entry(title.clone())
                .and_modify(|origin| *origin = (*origin).min(*page))
                .or_insert(*page);
        }
    }

    let mut headings_by_page: BTreeMap<usize, Vec<(String, usize)>> = BTreeMap::new();
    for (title, level, page) in entries {
        headings_by_page
            .entry(page.max(1))
            .or_default()
            .push((title, level));
    }

    for (index, text) in texts.iter().enumerate() {
        let page = index + 1;
        let headings = headings_by_page.remove(&page).unwrap_or_default();

        if !has_outline {
            // No PDF outline: use the index markers found in the page text.
            let mut paragraph = String::new();
            for line in text.lines() {
                if let Some((title, level)) = detect_heading(line) {
                    let content = paragraph.trim();
                    if !content.is_empty() {
                        out.push(
                            ElementContent::Text(content.to_owned()),
                            Some(u32::try_from(page).unwrap_or(u32::MAX)),
                        );
                        paragraph.clear();
                    }
                    out.push_heading(title, level, page);
                } else if line.trim().is_empty() {
                    let content = paragraph.trim();
                    if !content.is_empty() {
                        out.push(
                            ElementContent::Text(content.to_owned()),
                            Some(u32::try_from(page).unwrap_or(u32::MAX)),
                        );
                        paragraph.clear();
                    }
                } else {
                    if !paragraph.is_empty() {
                        paragraph.push('\n');
                    }
                    paragraph.push_str(line);
                }
            }
            let content = paragraph.trim();
            if !content.is_empty() {
                out.push(
                    ElementContent::Text(content.to_owned()),
                    Some(u32::try_from(page).unwrap_or(u32::MAX)),
                );
            }
        } else {
            add_page_text(text, page, &headings, &heading_pages, out);
        }
    }

    for (page, headings) in headings_by_page {
        for (title, level) in headings {
            out.push_heading(title, level, page);
        }
    }
    Ok(())
}

pub struct PdfParser;

impl Parser for PdfParser {
    fn parse(&self, path: &Path) -> Result<Document, ParserError> {
        let pdf = PdfDocument::load(path).map_err(|error| ParserError::format("pdf", error))?;
        let mut blocks = ParsedBlocks::new();
        parse_document(&pdf, &mut blocks)?;
        Ok(blocks.into_document(document_name(path), DocumentFormat::Pdf))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::common::test_support::remove;
    use lopdf::{Stream, dictionary};

    fn make_pdf(texts: &[&str]) -> (PdfDocument, Vec<ObjectId>) {
        let mut pdf = PdfDocument::new();
        pdf.version = "1.4".to_owned();
        let pages_id = pdf.new_object_id();
        let font_id = pdf.add_object(lopdf::dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Courier",
        });
        let resources_id = pdf.add_object(lopdf::dictionary! {
            "Font" => lopdf::dictionary! { "F1" => font_id },
        });

        let mut kids = Vec::new();
        let mut page_ids = Vec::new();
        for text in texts {
            let mut content = String::from("BT /F1 12 Tf 72 720 Td ");
            for (index, line) in text.lines().enumerate() {
                if index > 0 {
                    content.push_str(" T*");
                }
                content.push_str(&format!(" ({line}) Tj"));
            }
            content.push_str(" ET");
            let content_id =
                pdf.add_object(Stream::new(lopdf::dictionary! {}, content.into_bytes()));
            let page_id = pdf.add_object(lopdf::dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
                "Resources" => resources_id,
            });
            kids.push(Object::Reference(page_id));
            page_ids.push(page_id);
        }

        pdf.set_object(
            pages_id,
            lopdf::dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => texts.len() as i64,
                "Resources" => resources_id,
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            },
        );
        let catalog_id = pdf.add_object(lopdf::dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        pdf.trailer.set("Root", catalog_id);
        (pdf, page_ids)
    }

    fn save(pdf: &mut PdfDocument) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("scholia-pdf-{}.pdf", uuid::Uuid::new_v4().simple()));
        pdf.save_to(&mut std::fs::File::create(&path).unwrap())
            .unwrap();
        path
    }

    #[test]
    fn detects_index_markers_in_pdf_text() {
        let (mut pdf, _) = make_pdf(&["1. Introduction", "1.1 Method", "2. Results"]);
        let path = save(&mut pdf);

        let document = PdfParser.parse(&path).unwrap();
        remove(&path);

        let titles: Vec<&str> = document
            .structure
            .iter()
            .map(|section| section.title.as_str())
            .collect();
        assert_eq!(titles, vec!["Introduction", "Results"]);
        let crate::models::SectionContent::Section(method) = &document.structure[0].content[0]
        else {
            panic!("expected nested section");
        };
        assert_eq!(method.title, "Method");
        assert_eq!(document.structure[1].start_page, 3);
    }

    #[test]
    fn builds_sections_from_outline_entries() {
        let (mut pdf, pages) = make_pdf(&["Introduction text", "Results text"]);
        let outlines_id = pdf.new_object_id();
        let first_id = pdf.new_object_id();
        let child_id = pdf.new_object_id();
        let second_id = pdf.new_object_id();
        let fit = Object::Name(b"Fit".to_vec());

        pdf.set_object(
            first_id,
            lopdf::dictionary! {
                "Title" => Object::string_literal("Introduction"),
                "Dest" => vec![Object::Reference(pages[0]), fit.clone()],
                "Parent" => Object::Reference(outlines_id),
                "Next" => Object::Reference(second_id),
                "First" => Object::Reference(child_id),
            },
        );
        pdf.set_object(
            child_id,
            lopdf::dictionary! {
                "Title" => Object::string_literal("Method"),
                "Dest" => vec![Object::Reference(pages[0]), fit.clone()],
                "Parent" => Object::Reference(first_id),
            },
        );
        pdf.set_object(
            second_id,
            lopdf::dictionary! {
                "Title" => Object::string_literal("Results"),
                "Dest" => vec![Object::Reference(pages[1]), fit],
                "Parent" => Object::Reference(outlines_id),
                "Prev" => Object::Reference(first_id),
            },
        );
        pdf.set_object(
            outlines_id,
            lopdf::dictionary! {
                "Type" => "Outlines",
                "First" => Object::Reference(first_id),
                "Last" => Object::Reference(second_id),
                "Count" => 3,
            },
        );
        pdf.catalog_mut()
            .unwrap()
            .set(b"Outlines", Object::Reference(outlines_id));

        let path = save(&mut pdf);
        let document = PdfParser.parse(&path).unwrap();
        remove(&path);

        let titles: Vec<&str> = document
            .structure
            .iter()
            .map(|section| section.title.as_str())
            .collect();
        assert_eq!(titles, vec!["Introduction", "Results"]);
        let crate::models::SectionContent::Section(method) = &document.structure[0].content[0]
        else {
            panic!("expected nested section from outline child");
        };
        assert_eq!(method.title, "Method");
        assert_eq!(document.structure[1].start_page, 2);
    }

    #[test]
    fn keeps_text_before_a_heading_in_the_previous_section() {
        let (mut pdf, pages) =
            make_pdf(&["Chapter 1 Introduction\nIntro text.\n1.1\nMotivation\nMotivation body."]);
        let outlines_id = pdf.new_object_id();
        let intro_id = pdf.new_object_id();
        let motivation_id = pdf.new_object_id();
        let fit = Object::Name(b"Fit".to_vec());

        pdf.set_object(
            intro_id,
            lopdf::dictionary! {
                "Title" => Object::string_literal("Introduction"),
                "Dest" => vec![Object::Reference(pages[0]), fit.clone()],
                "Parent" => Object::Reference(outlines_id),
                "First" => Object::Reference(motivation_id),
                "Last" => Object::Reference(motivation_id),
            },
        );
        pdf.set_object(
            motivation_id,
            lopdf::dictionary! {
                "Title" => Object::string_literal("Motivation"),
                "Dest" => vec![Object::Reference(pages[0]), fit],
                "Parent" => Object::Reference(intro_id),
            },
        );
        pdf.set_object(
            outlines_id,
            lopdf::dictionary! {
                "Type" => "Outlines",
                "First" => Object::Reference(intro_id),
                "Last" => Object::Reference(intro_id),
                "Count" => 2,
            },
        );
        pdf.catalog_mut()
            .unwrap()
            .set(b"Outlines", Object::Reference(outlines_id));

        let path = save(&mut pdf);
        let document = PdfParser.parse(&path).unwrap();
        remove(&path);

        assert_eq!(document.structure[0].title, "Introduction");
        let crate::models::SectionContent::Section(motivation) = &document.structure[0].content[1]
        else {
            panic!("expected nested Motivation section");
        };
        assert_eq!(motivation.title, "Motivation");

        let section_text = |section: &crate::models::Section| {
            section
                .content
                .iter()
                .filter_map(|content| match content {
                    crate::models::SectionContent::Element(id) => {
                        match &document.elements[id].content {
                            ElementContent::Text(text) => Some(text.as_str()),
                            _ => None,
                        }
                    }
                    crate::models::SectionContent::Section(_) => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(section_text(&document.structure[0]), "Intro text.");
        assert_eq!(section_text(motivation), "Motivation body.");
    }
}
