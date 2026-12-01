use std::sync::LazyLock;

use regex::Regex;

use crate::models::{Document, DocumentFormat};

use super::Parser;
use super::common::{ParsedBlocks, flush_paragraph, read_text};
use super::error::ParserError;

static NUMBERED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?P<index>\d+(?:\.\d+)*)(?:\s*[.)])?[ \t]+(?P<title>\S.*)$").unwrap()
});

static PREFIXED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(?P<kind>chapter|part|section)\s+(?P<index>\d+(?:\.\d+)*|[IVXLCDM]{1,8}|[A-Z])[.:]?\s+(?P<title>\S.*)$",
    )
    .unwrap()
});

static LETTER_AND_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?P<letter>[A-Z])\.(?P<sub>\d+(?:\.\d+)*)\s+(?P<title>\S.*)$").unwrap()
});

static BARE_INDEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?P<index>[IVXLCDM]{1,8}|[A-Z])[.)]\s+(?P<title>\S.*)$").unwrap()
});

/// Detect a heading from its textual index marker (`1.2`, `Chapter III`,
/// `A.1`, ...). Returns the title and the nesting level derived from the index.
pub(crate) fn detect_heading(line: &str) -> Option<(String, usize)> {
    if let Some(captures) = PREFIXED.captures(line) {
        let kind = captures["kind"].to_ascii_lowercase();
        let index = &captures["index"];
        let level = if index.contains('.') {
            index.split('.').count()
        } else if kind == "section" {
            2
        } else {
            1
        };
        return Some((captures["title"].trim().to_owned(), level));
    }

    if let Some(captures) = LETTER_AND_NUMBER.captures(line) {
        let level = 1 + captures["sub"].split('.').count();
        return Some((captures["title"].trim().to_owned(), level));
    }

    if let Some(captures) = NUMBERED.captures(line) {
        let index = &captures["index"];
        let title = captures["title"].trim();
        // A lone number is often a list item, so require a title-like line.
        if index.contains('.')
            || (title.chars().next().is_some_and(char::is_uppercase) && title.len() <= 120)
        {
            return Some((title.to_owned(), index.split('.').count()));
        }
    }

    if let Some(captures) = BARE_INDEX.captures(line) {
        let title = &captures["title"];
        if title.chars().next().is_some_and(char::is_uppercase) {
            return Some((title.trim().to_owned(), 1));
        }
    }

    None
}

fn underline_level(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    if trimmed.len() < 3
        || trimmed
            .bytes()
            .any(|byte| byte != b'=' && byte != b'-' && byte != b' ')
    {
        return None;
    }
    if trimmed.starts_with('=') {
        Some(1)
    } else {
        Some(2)
    }
}

/// Parse one page of text, detecting headings from index markers (`1.2 Title`)
/// and setext-style underlines (`Title` followed by `=====`).
pub(crate) fn parse_page(page_text: &str, page: usize, out: &mut ParsedBlocks) {
    let lines: Vec<&str> = page_text.lines().collect();
    let mut paragraph = String::new();

    let mut line_index = 0;
    while line_index < lines.len() {
        let line = lines[line_index];

        if let Some((title, level)) = detect_heading(line) {
            flush_paragraph(&mut paragraph, out, page);
            out.push_heading(title, level, page);
            line_index += 1;
            continue;
        }

        if !line.trim().is_empty()
            && let Some(level) = lines
                .get(line_index + 1)
                .and_then(|next| underline_level(next))
        {
            flush_paragraph(&mut paragraph, out, page);
            out.push_heading(line.trim(), level, page);
            line_index += 2;
            continue;
        }

        if line.trim().is_empty() {
            flush_paragraph(&mut paragraph, out, page);
        } else {
            if !paragraph.is_empty() {
                paragraph.push('\n');
            }
            paragraph.push_str(line);
        }
        line_index += 1;
    }
    flush_paragraph(&mut paragraph, out, page);
}

pub struct PlainParser;

impl Parser for PlainParser {
    fn parse(&self, name: String, data: &[u8]) -> Result<Document, ParserError> {
        let mut blocks = ParsedBlocks::default();
        // Form feeds separate pages.
        for (index, page_text) in read_text(data)?.split('\x0C').enumerate() {
            parse_page(page_text, index + 1, &mut blocks);
        }
        Ok(blocks.into_document(name, DocumentFormat::Plain))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ElementContent, Id, SectionContent};

    fn parse(name: &str, text: &str) -> Document {
        PlainParser.parse(name.into(), text.as_bytes()).unwrap()
    }

    #[test]
    fn builds_nested_sections_from_index_markers() {
        let document = parse(
            "outline",
            "Preamble text.\n\n1. First section\nSome text.\n\n1.1 Nested section\nNested text.\n\n2. Second section\nMore text.\n",
        );

        assert_eq!(document.structure.len(), 3);
        assert_eq!(document.structure[0].title, "outline");
        assert_eq!(document.structure[1].title, "First section");
        assert_eq!(document.elements.len(), 4);
        let SectionContent::Section(nested) = &document.structure[1].content[1] else {
            panic!("expected nested section");
        };
        assert_eq!(nested.title, "Nested section");
        assert_eq!(document.structure[2].title, "Second section");
    }

    #[test]
    fn merges_text_paragraphs_into_one_element_per_section() {
        let document = parse(
            "merged",
            "first line\nsecond line\n\nthird line\n\n1. Section\nfourth line\n\nfifth line\n",
        );

        assert_eq!(document.elements.len(), 2);
        assert_eq!(document.structure[0].title, "merged");
        assert_eq!(document.structure[0].content.len(), 1);

        let text_of = |id: &Id| match &document.elements[id].content {
            ElementContent::Text(text) => text.as_str(),
            other => panic!("expected text element, got {other:?}"),
        };
        let SectionContent::Element(preamble) = &document.structure[0].content[0] else {
            panic!("expected one preamble element");
        };
        assert_eq!(text_of(preamble), "first line\nsecond line\n\nthird line");

        assert_eq!(document.structure[1].title, "Section");
        assert_eq!(document.structure[1].content.len(), 1);
        let SectionContent::Element(body) = &document.structure[1].content[0] else {
            panic!("expected one section element");
        };
        assert_eq!(text_of(body), "fourth line\n\nfifth line");
    }

    #[test]
    fn detects_chapter_and_letter_indexes() {
        assert_eq!(
            detect_heading("Chapter III: The Index"),
            Some(("The Index".into(), 1))
        );
        assert_eq!(
            detect_heading("A.2 Appendices"),
            Some(("Appendices".into(), 2))
        );
        assert_eq!(
            detect_heading("Section 4.1.2 Results"),
            Some(("Results".into(), 3))
        );
    }

    #[test]
    fn detects_underlined_headings() {
        let document = parse("setext", "Title\n=====\nBody.\n\nPart\n----\nMore.\n");
        assert_eq!(document.structure[0].title, "Title");
        let SectionContent::Section(part) = &document.structure[0].content[1] else {
            panic!("expected nested section");
        };
        assert_eq!(part.title, "Part");
    }

    #[test]
    fn tracks_pages_across_form_feeds() {
        let document = parse("pages", "1. One\nfirst\x0C2. Two\nsecond");
        assert_eq!(document.structure[0].start_page, 1);
        assert_eq!(document.structure[0].end_page, 1);
        assert_eq!(document.structure[1].start_page, 2);
        assert_eq!(document.structure[1].end_page, 2);
    }
}
