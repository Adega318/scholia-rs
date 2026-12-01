use std::collections::{BTreeMap, HashMap};

use indexmap::IndexMap;
use lopdf::{Document as PdfDocument, Object, ObjectId, Outline, decode_text_string};

use crate::models::{Document, DocumentFormat};

use super::Parser;
use super::common::{ParsedBlocks, flush_paragraph};
use super::error::ParserError;
use super::plain;

type OutlineEntry = (String, usize, usize); // title, level, page

fn collect_outlines(
    outlines: Vec<Outline>,
    level: usize,
    pages_by_id: &HashMap<ObjectId, usize>,
    entries: &mut Vec<OutlineEntry>,
) {
    for outline in outlines {
        match outline {
            Outline::Destination(destination) => {
                let Some(title) = destination
                    .title()
                    .ok()
                    .and_then(|title| decode_text_string(title).ok())
                else {
                    continue;
                };
                let page = match destination.page() {
                    Ok(Object::Reference(id)) => pages_by_id.get(id).copied().unwrap_or(1),
                    Ok(Object::Integer(number)) => usize::try_from(*number).unwrap_or(1).max(1),
                    _ => 1,
                };
                entries.push((title.trim().to_owned(), level, page));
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
            .skip(1)
            .position(|text| text.contains(title.as_str()))
        {
            // `position` counts from the second page.
            *page = found + 2;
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

/// Whether the text starts with a chapter word (`Chapter 1`, `Capítulo 2`).
fn starts_with_chapter_word(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["chapter ", "capítulo ", "capitulo "]
        .iter()
        .any(|word| lower.starts_with(word))
}

/// Start of the line containing byte offset `position`.
fn line_start(text: &str, position: usize) -> usize {
    text[..position].rfind('\n').map_or(0, |index| index + 1)
}

/// Drop a trailing line that only holds the heading index or page number
/// extracted just before the next heading.
fn trim_trailing_number_line(text: &str) -> &str {
    let trimmed = text.trim_end();
    let last_line = line_start(trimmed, trimmed.len());
    if is_number_token(trimmed[last_line..].trim()) {
        &trimmed[..last_line]
    } else {
        trimmed
    }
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
    let looks_like_header = first_line
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_digit())
        || starts_with_chapter_word(first_line);
    if !looks_like_header {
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
    let prefix = text[line_start(text, start)..start].trim();
    prefix.is_empty() || is_number_token(prefix) || starts_with_chapter_word(prefix)
}

/// Find the next occurrence of `title` that looks like a heading rather than a
/// mention inside a paragraph.
fn find_heading(text: &str, title: &str, from: usize) -> Option<usize> {
    text[from..]
        .match_indices(title)
        .map(|(offset, _)| from + offset)
        .find(|&start| is_heading_prefix(text, start))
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
        if let Some(start) = find_heading(text, title, cursor) {
            // Text before the heading on its own line is heading numbering
            // (`1.1`, `Capítulo 1`), not part of the previous section.
            let body_end = line_start(text, start).max(cursor);
            add_paragraphs(&text[cursor..body_end], page, out);
            cursor = start + title.len();
        }
        out.push_heading(title, *level, page);
    }
    add_paragraphs(&text[cursor..], page, out);
}

/// Emit blank-line separated paragraphs, re-joining the lines that PDF text
/// extraction wrapped.
fn add_paragraphs(text: &str, page: usize, out: &mut ParsedBlocks) {
    let mut paragraph = String::new();
    for line in trim_trailing_number_line(text).lines() {
        let line = line.trim();
        if line.is_empty() {
            flush_paragraph(&mut paragraph, out, page);
        } else {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(line);
        }
    }
    flush_paragraph(&mut paragraph, out, page);
}

fn parse_document(pdf: &PdfDocument, out: &mut ParsedBlocks) {
    let page_map = pdf.get_pages();
    let pages_by_id: HashMap<ObjectId, usize> = page_map
        .iter()
        .map(|(&number, &id)| (id, number as usize))
        .collect();
    let texts: Vec<String> = page_map
        .keys()
        .map(|&number| pdf.extract_text(&[number]).unwrap_or_default())
        .collect();

    let mut entries = Vec::new();
    let mut named_destinations = IndexMap::new();
    if let Ok(Some(outlines)) = pdf.get_outlines(None, None, &mut named_destinations) {
        collect_outlines(outlines, 1, &pages_by_id, &mut entries);
    }

    if entries.is_empty() {
        // No PDF outline: use the index markers found in the page text.
        for (index, text) in texts.iter().enumerate() {
            plain::parse_page(text, index + 1, out);
        }
        return;
    }

    resolve_outline_pages(&mut entries, &texts);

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
            .entry(page)
            .or_default()
            .push((title, level));
    }

    for (index, text) in texts.iter().enumerate() {
        let page = index + 1;
        let headings = headings_by_page.remove(&page).unwrap_or_default();
        add_page_text(text, page, &headings, &heading_pages, out);
    }

    // Outline entries that point past the last extracted page.
    for (page, headings) in headings_by_page {
        for (title, level) in headings {
            out.push_heading(title, level, page);
        }
    }
}

pub struct PdfParser;

impl Parser for PdfParser {
    fn parse(&self, name: String, data: &[u8]) -> Result<Document, ParserError> {
        let pdf = PdfDocument::load_mem(data).map_err(|error| ParserError::format("pdf", error))?;
        let mut blocks = ParsedBlocks::default();
        parse_document(&pdf, &mut blocks);
        Ok(blocks.into_document(name, DocumentFormat::Pdf))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ElementContent, Section, SectionContent};
    use lopdf::{Stream, dictionary};

    fn make_pdf(texts: &[&str]) -> (PdfDocument, Vec<ObjectId>) {
        let mut pdf = PdfDocument::new();
        pdf.version = "1.4".to_owned();
        let pages_id = pdf.new_object_id();
        let font_id = pdf.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Courier",
        });
        let resources_id = pdf.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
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
            let content_id = pdf.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            let page_id = pdf.add_object(dictionary! {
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
            dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => texts.len() as i64,
                "Resources" => resources_id,
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            },
        );
        let catalog_id = pdf.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        pdf.trailer.set("Root", catalog_id);
        (pdf, page_ids)
    }

    type OutlineSpec<'a> = (&'a str, ObjectId, &'a [(&'a str, ObjectId)]);

    /// Attach an outline built from `(title, page, children)` entries.
    fn add_outline(pdf: &mut PdfDocument, entries: &[OutlineSpec]) {
        let outlines_id = pdf.new_object_id();
        let ids: Vec<ObjectId> = entries.iter().map(|_| pdf.new_object_id()).collect();
        let fit = || Object::Name(b"Fit".to_vec());

        for (index, (title, page, children)) in entries.iter().enumerate() {
            let mut entry = dictionary! {
                "Title" => Object::string_literal(*title),
                "Dest" => vec![Object::Reference(*page), fit()],
                "Parent" => Object::Reference(outlines_id),
            };
            if let Some(next) = ids.get(index + 1) {
                entry.set("Next", Object::Reference(*next));
            }
            let child_ids: Vec<ObjectId> = children.iter().map(|_| pdf.new_object_id()).collect();
            for ((child_title, child_page), &child_id) in children.iter().zip(&child_ids) {
                pdf.set_object(
                    child_id,
                    dictionary! {
                        "Title" => Object::string_literal(*child_title),
                        "Dest" => vec![Object::Reference(*child_page), fit()],
                        "Parent" => Object::Reference(ids[index]),
                    },
                );
            }
            if let (Some(first), Some(last)) = (child_ids.first(), child_ids.last()) {
                entry.set("First", Object::Reference(*first));
                entry.set("Last", Object::Reference(*last));
            }
            pdf.set_object(ids[index], entry);
        }
        pdf.set_object(
            outlines_id,
            dictionary! {
                "Type" => "Outlines",
                "First" => Object::Reference(ids[0]),
                "Last" => Object::Reference(*ids.last().unwrap()),
            },
        );
        pdf.catalog_mut()
            .unwrap()
            .set(b"Outlines", Object::Reference(outlines_id));
    }

    fn parse(pdf: &mut PdfDocument) -> Document {
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfParser.parse("test".into(), &bytes).unwrap()
    }

    fn titles(document: &Document) -> Vec<&str> {
        document
            .structure
            .iter()
            .map(|section| section.title.as_str())
            .collect()
    }

    #[test]
    fn detects_index_markers_in_pdf_text() {
        let (mut pdf, _) = make_pdf(&["1. Introduction", "1.1 Method", "2. Results"]);
        let document = parse(&mut pdf);

        assert_eq!(titles(&document), vec!["Introduction", "Results"]);
        let SectionContent::Section(method) = &document.structure[0].content[0] else {
            panic!("expected nested section");
        };
        assert_eq!(method.title, "Method");
        assert_eq!(document.structure[1].start_page, 3);
    }

    #[test]
    fn builds_sections_from_outline_entries() {
        let (mut pdf, pages) = make_pdf(&["Introduction text", "Results text"]);
        add_outline(
            &mut pdf,
            &[
                ("Introduction", pages[0], &[("Method", pages[0])]),
                ("Results", pages[1], &[]),
            ],
        );
        let document = parse(&mut pdf);

        assert_eq!(titles(&document), vec!["Introduction", "Results"]);
        let SectionContent::Section(method) = &document.structure[0].content[0] else {
            panic!("expected nested section from outline child");
        };
        assert_eq!(method.title, "Method");
        assert_eq!(document.structure[1].start_page, 2);
    }

    #[test]
    fn keeps_text_before_a_heading_in_the_previous_section() {
        let (mut pdf, pages) =
            make_pdf(&["Chapter 1 Introduction\nIntro text.\n1.1\nMotivation\nMotivation body."]);
        add_outline(
            &mut pdf,
            &[("Introduction", pages[0], &[("Motivation", pages[0])])],
        );
        let document = parse(&mut pdf);

        assert_eq!(document.structure[0].title, "Introduction");
        let SectionContent::Section(motivation) = &document.structure[0].content[1] else {
            panic!("expected nested Motivation section");
        };
        assert_eq!(motivation.title, "Motivation");

        let section_text = |section: &Section| {
            section
                .content
                .iter()
                .filter_map(|content| match content {
                    SectionContent::Element(id) => match &document.elements[id].content {
                        ElementContent::Text(text) => Some(text.as_str()),
                        _ => None,
                    },
                    SectionContent::Section(_) => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(section_text(&document.structure[0]), "Intro text.");
        assert_eq!(section_text(motivation), "Motivation body.");
    }

    #[test]
    fn rejects_invalid_pdf_data() {
        let error = PdfParser.parse("broken".into(), b"not a pdf").unwrap_err();
        assert!(matches!(error, ParserError::Format { format: "pdf", .. }));
    }
}
