use std::collections::HashMap;
use std::io::Read;

use flate2::read::DeflateDecoder;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

use crate::models::{Document, DocumentFormat, ElementContent, Image, ImageSource};

use super::Parser;
use super::common::{ParsedBlocks, TableBuilder, read_text};
use super::error::ParserError;

/// Word's `w:outlineLvl` value for body text (levels 0-8 are headings).
const BODY_TEXT_OUTLINE_LEVEL: usize = 9;

fn format_error(message: impl std::fmt::Display) -> ParserError {
    ParserError::format("docx", message)
}

/// Minimal reader for the stored/deflated ZIP entries a DOCX package holds.
struct Archive<'a> {
    data: &'a [u8],
    entries: Vec<ZipEntry>,
}

struct ZipEntry {
    name: String,
    method: u16,
    compressed_size: usize,
    local_offset: usize,
}

impl<'a> Archive<'a> {
    fn new(data: &'a [u8]) -> Result<Self, ParserError> {
        let search_start = data.len().saturating_sub(65_557);
        let end = (search_start..data.len())
            .rev()
            .find(|&offset| data[offset..].starts_with(b"PK\x05\x06"))
            .ok_or_else(|| format_error("missing zip end-of-central-directory record"))?;

        let mut archive = Self {
            data,
            entries: Vec::new(),
        };
        let count = archive.u16_at(end + 10)? as usize;
        let mut offset = archive.u32_at(end + 16)? as usize;
        archive.entries.reserve(count);

        for _ in 0..count {
            if !data
                .get(offset..)
                .is_some_and(|rest| rest.starts_with(b"PK\x01\x02"))
            {
                return Err(format_error("invalid zip central directory"));
            }
            let name_length = archive.u16_at(offset + 28)? as usize;
            let extra_length = archive.u16_at(offset + 30)? as usize;
            let comment_length = archive.u16_at(offset + 32)? as usize;
            let name_start = offset + 46;
            let entry = ZipEntry {
                name: String::from_utf8_lossy(archive.bytes(name_start, name_length)?).into_owned(),
                method: archive.u16_at(offset + 10)?,
                compressed_size: archive.u32_at(offset + 20)? as usize,
                local_offset: archive.u32_at(offset + 42)? as usize,
            };
            archive.entries.push(entry);
            offset = name_start + name_length + extra_length + comment_length;
        }
        Ok(archive)
    }

    fn bytes(&self, offset: usize, length: usize) -> Result<&'a [u8], ParserError> {
        self.data
            .get(offset..offset + length)
            .ok_or_else(|| format_error("truncated docx archive"))
    }

    fn u16_at(&self, offset: usize) -> Result<u16, ParserError> {
        let bytes = self.bytes(offset, 2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32_at(&self, offset: usize) -> Result<u32, ParserError> {
        let bytes = self.bytes(offset, 4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read(&self, name: &str) -> Result<Vec<u8>, ParserError> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| format_error(format!("missing archive entry {name}")))?;
        let header = entry.local_offset;
        if !self
            .data
            .get(header..)
            .is_some_and(|rest| rest.starts_with(b"PK\x03\x04"))
        {
            return Err(format_error(format!("invalid local header for {name}")));
        }
        let name_length = self.u16_at(header + 26)? as usize;
        let extra_length = self.u16_at(header + 28)? as usize;
        let start = header + 30 + name_length + extra_length;
        let compressed = self.bytes(start, entry.compressed_size)?;

        match entry.method {
            0 => Ok(compressed.to_vec()),
            8 => {
                let mut contents = Vec::new();
                DeflateDecoder::new(compressed).read_to_end(&mut contents)?;
                Ok(contents)
            }
            method => Err(format_error(format!(
                "unsupported zip compression method {method}"
            ))),
        }
    }
}

fn attribute(tag: &BytesStart, name: &str) -> Option<String> {
    let attribute = tag.try_get_attribute(name).ok().flatten()?;
    attribute
        .normalized_value(XmlVersion::Implicit1_0)
        .ok()
        .map(|value| value.into_owned())
}

fn heading_from_style(style: &str) -> Option<usize> {
    let lower = style.to_ascii_lowercase();
    if let Some(number) = lower
        .strip_prefix("heading")
        .and_then(|number| number.parse::<usize>().ok())
    {
        return Some(number);
    }
    if let Ok(number) = style.parse::<usize>() {
        return Some(number);
    }
    match lower.as_str() {
        "title" => Some(1),
        "subtitle" => Some(2),
        _ => None,
    }
}

fn read_relationships(xml: &str) -> HashMap<String, String> {
    let mut reader = Reader::from_str(xml);
    let mut relationships = HashMap::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) => {
                if tag.name().local_name().as_ref() == "Relationship"
                    && let (Some(id), Some(target)) =
                        (attribute(&tag, "Id"), attribute(&tag, "Target"))
                {
                    relationships.insert(id, target);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    relationships
}

#[derive(Default)]
struct Paragraph {
    text: String,
    heading: Option<usize>,
    image_description: Option<String>,
    image_relationship: Option<String>,
}

/// Walks `word/document.xml` and turns paragraphs and tables into blocks.
struct DocumentReader<'a> {
    archive: &'a Archive<'a>,
    relationships: HashMap<String, String>,
    /// Word records both explicit page breaks and, after rendering, every
    /// page boundary (`lastRenderedPageBreak`), which also follows explicit
    /// breaks. Count only rendered breaks when the file has any.
    use_rendered_breaks: bool,
    out: ParsedBlocks,
    page: usize,
    paragraph: Option<Paragraph>,
    table: Option<TableBuilder>,
    in_text: bool,
}

impl DocumentReader<'_> {
    fn start_tag(&mut self, tag: &BytesStart) {
        match tag.name().local_name().as_ref() {
            "p" if self.table.is_none() => self.paragraph = Some(Paragraph::default()),
            "tbl" => self.table = Some(TableBuilder::with_header_row()),
            "tr" => {
                if let Some(table) = self.table.as_mut() {
                    table.start_row();
                }
            }
            "tc" => {
                if let Some(table) = self.table.as_mut() {
                    table.start_cell();
                }
            }
            "t" => self.in_text = true,
            "pStyle" => {
                if let (Some(paragraph), Some(style)) =
                    (self.paragraph.as_mut(), attribute(tag, "w:val"))
                {
                    paragraph.heading = heading_from_style(&style);
                }
            }
            "outlineLvl" => {
                if let (Some(paragraph), Some(level)) =
                    (self.paragraph.as_mut(), attribute(tag, "w:val"))
                {
                    paragraph.heading = level
                        .parse::<usize>()
                        .ok()
                        .filter(|&level| level < BODY_TEXT_OUTLINE_LEVEL)
                        .map(|level| level + 1);
                }
            }
            "br" => {
                if !self.use_rendered_breaks && attribute(tag, "w:type").as_deref() == Some("page")
                {
                    self.page += 1;
                }
            }
            "lastRenderedPageBreak" => self.page += 1,
            "docPr" => {
                if let Some(paragraph) = self.paragraph.as_mut() {
                    paragraph.image_description =
                        attribute(tag, "descr").or_else(|| attribute(tag, "name"));
                }
            }
            "blip" => {
                if let Some(paragraph) = self.paragraph.as_mut() {
                    paragraph.image_relationship =
                        attribute(tag, "r:embed").or_else(|| attribute(tag, "r:link"));
                }
            }
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if !self.in_text {
            return;
        }
        if let Some(table) = self.table.as_mut() {
            table.push_text(text);
        } else if let Some(paragraph) = self.paragraph.as_mut() {
            paragraph.text.push_str(text);
        }
    }

    fn end_tag(&mut self, name: &str) {
        match name {
            "t" => self.in_text = false,
            "tc" => {
                if let Some(table) = self.table.as_mut() {
                    table.end_cell();
                }
            }
            "tr" => {
                if let Some(table) = self.table.as_mut() {
                    table.end_row();
                }
            }
            "tbl" => {
                if let Some(table) = self.table.take() {
                    self.out
                        .push(ElementContent::Table(table.finish()), self.page);
                }
            }
            "p" => self.finish_paragraph(),
            _ => {}
        }
    }

    fn finish_paragraph(&mut self) {
        let Some(paragraph) = self.paragraph.take() else {
            return;
        };
        if let Some(level) = paragraph.heading {
            self.out.push_heading(paragraph.text, level, self.page);
        } else if let Some(relationship) = paragraph.image_relationship {
            let target = self
                .relationships
                .get(&relationship)
                .cloned()
                .unwrap_or_default();
            let source = self
                .archive
                .read(&format!("word/{target}"))
                .map(ImageSource::Embedded)
                .unwrap_or(ImageSource::External(target));
            let description = paragraph
                .image_description
                .filter(|description| !description.is_empty());
            self.out.push(
                ElementContent::Image(Image {
                    description,
                    source,
                }),
                self.page,
            );
        } else {
            let text = paragraph.text.trim();
            if !text.is_empty() {
                self.out
                    .push(ElementContent::Text(text.to_owned()), self.page);
            }
        }
    }

    fn read(mut self, xml: &str) -> Result<ParsedBlocks, ParserError> {
        let mut reader = Reader::from_str(xml);
        loop {
            match reader.read_event().map_err(format_error)? {
                Event::Start(tag) | Event::Empty(tag) => self.start_tag(&tag),
                Event::Text(text) => self.text(&text.xml10_content()),
                Event::End(tag) => self.end_tag(tag.name().local_name().as_ref()),
                Event::Eof => break,
                _ => {}
            }
        }
        self.finish_paragraph();
        Ok(self.out)
    }
}

pub struct DocxParser;

impl Parser for DocxParser {
    fn parse(&self, name: String, data: &[u8]) -> Result<Document, ParserError> {
        let archive = Archive::new(data)?;
        let document_xml = archive.read("word/document.xml")?;
        let document_xml = read_text(&document_xml)?;
        let relationships = archive
            .read("word/_rels/document.xml.rels")
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|xml| read_relationships(&xml))
            .unwrap_or_default();

        let reader = DocumentReader {
            archive: &archive,
            relationships,
            use_rendered_breaks: document_xml.contains("lastRenderedPageBreak"),
            out: ParsedBlocks::default(),
            page: 1,
            paragraph: None,
            table: None,
            in_text: false,
        };
        Ok(reader
            .read(document_xml)?
            .into_document(name, DocumentFormat::Docx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SectionContent;

    fn make_zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut archive = Vec::new();
        let mut offsets = Vec::new();
        for (name, contents) in files {
            offsets.push((*name, archive.len() as u32, contents.len() as u32));
            archive.extend_from_slice(b"PK\x03\x04");
            archive.extend_from_slice(&20u16.to_le_bytes());
            archive.extend_from_slice(&[0; 12]);
            archive.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            archive.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            archive.extend_from_slice(&(name.len() as u16).to_le_bytes());
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(name.as_bytes());
            archive.extend_from_slice(contents.as_bytes());
        }

        let central_offset = archive.len() as u32;
        for (name, offset, size) in &offsets {
            archive.extend_from_slice(b"PK\x01\x02");
            archive.extend_from_slice(&20u16.to_le_bytes());
            archive.extend_from_slice(&20u16.to_le_bytes());
            archive.extend_from_slice(&[0; 12]);
            archive.extend_from_slice(&size.to_le_bytes());
            archive.extend_from_slice(&size.to_le_bytes());
            archive.extend_from_slice(&(name.len() as u16).to_le_bytes());
            archive.extend_from_slice(&[0; 12]);
            archive.extend_from_slice(&offset.to_le_bytes());
            archive.extend_from_slice(name.as_bytes());
        }
        let central_size = archive.len() as u32 - central_offset;
        archive.extend_from_slice(b"PK\x05\x06");
        archive.extend_from_slice(&[0; 4]);
        archive.extend_from_slice(&(offsets.len() as u16).to_le_bytes());
        archive.extend_from_slice(&(offsets.len() as u16).to_le_bytes());
        archive.extend_from_slice(&central_size.to_le_bytes());
        archive.extend_from_slice(&central_offset.to_le_bytes());
        archive.extend_from_slice(&[0; 2]);
        archive
    }

    fn parse(body: &str) -> Document {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
        );
        let archive = make_zip(&[("word/document.xml", &xml)]);
        DocxParser.parse("test".into(), &archive).unwrap()
    }

    fn heading(level: usize, title: &str) -> String {
        format!(
            r#"<w:p><w:pPr><w:pStyle w:val="Heading{level}"/></w:pPr><w:r><w:t>{title}</w:t></w:r></w:p>"#
        )
    }

    fn text(text: &str) -> String {
        format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
    }

    #[test]
    fn builds_sections_from_heading_styles() {
        let document = parse(
            &[
                heading(1, "Introduction"),
                text("Some text."),
                heading(2, "Method"),
                text("More text."),
                heading(1, "Results"),
            ]
            .concat(),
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
    fn extracts_tables_with_header_row() {
        let document = parse(
            "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Name</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Value</w:t></w:r></w:p></w:tc></w:tr>\
             <w:tr><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>1</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
        );
        let ElementContent::Table(table) = &document.elements.values().next().unwrap().content
        else {
            panic!("expected a table");
        };
        assert_eq!(table.headers, vec!["Name", "Value"]);
        assert_eq!(table.rows, vec![vec!["a", "1"]]);
    }

    #[test]
    fn tracks_page_breaks() {
        let document = parse(
            &[
                heading(1, "One"),
                r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#.to_owned(),
                heading(1, "Two"),
            ]
            .concat(),
        );
        assert_eq!(document.structure[0].end_page, 1);
        assert_eq!(document.structure[1].start_page, 2);
    }

    #[test]
    fn does_not_double_count_rendered_page_breaks() {
        let document = parse(
            &[
                heading(1, "One"),
                r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#.to_owned(),
                r#"<w:p><w:r><w:lastRenderedPageBreak/><w:t>Two body</w:t></w:r></w:p>"#.to_owned(),
                heading(1, "Two"),
            ]
            .concat(),
        );
        assert_eq!(document.structure[0].end_page, 2);
        assert_eq!(document.structure[1].start_page, 2);
    }

    #[test]
    fn outline_level_nine_is_body_text() {
        let document = parse(
            &[
                heading(1, "Intro"),
                r#"<w:p><w:pPr><w:outlineLvl w:val="9"/></w:pPr><w:r><w:t>Body</w:t></w:r></w:p>"#
                    .to_owned(),
                r#"<w:p><w:pPr><w:outlineLvl w:val="1"/></w:pPr><w:r><w:t>Sub</w:t></w:r></w:p>"#
                    .to_owned(),
            ]
            .concat(),
        );
        assert_eq!(document.structure.len(), 1);
        let intro = &document.structure[0];
        assert!(matches!(intro.content[0], SectionContent::Element(_)));
        let SectionContent::Section(sub) = &intro.content[1] else {
            panic!("expected nested section");
        };
        assert_eq!(sub.title, "Sub");
    }
}
