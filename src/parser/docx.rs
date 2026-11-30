use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use flate2::read::DeflateDecoder;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

use crate::models::{Document, DocumentFormat, ElementContent, Image, ImageSource, Table};

use super::common::ParsedBlocks;
use super::error::ParserError;
use super::{Parser, document_name};

struct ZipEntry {
    name: String,
    method: u16,
    compressed_size: usize,
    local_offset: usize,
}

fn format_error(message: impl std::fmt::Display) -> ParserError {
    ParserError::format("docx", message)
}

fn slice(data: &[u8], offset: usize, length: usize) -> Result<&[u8], ParserError> {
    data.get(offset..offset + length)
        .ok_or_else(|| format_error("truncated docx archive"))
}

fn le_u16(data: &[u8], offset: usize) -> Result<u16, ParserError> {
    Ok(u16::from_le_bytes(
        slice(data, offset, 2)?.try_into().unwrap(),
    ))
}

fn le_u32(data: &[u8], offset: usize) -> Result<u32, ParserError> {
    Ok(u32::from_le_bytes(
        slice(data, offset, 4)?.try_into().unwrap(),
    ))
}

fn zip_entries(data: &[u8]) -> Result<Vec<ZipEntry>, ParserError> {
    let search_start = data.len().saturating_sub(65_557);
    let end = (search_start..data.len())
        .rev()
        .find(|&offset| data[offset..].starts_with(b"PK\x05\x06"))
        .ok_or_else(|| format_error("missing zip end-of-central-directory record"))?;

    let count = le_u16(data, end + 10)? as usize;
    let directory_offset = le_u32(data, end + 16)? as usize;
    let mut entries = Vec::with_capacity(count);
    let mut offset = directory_offset;

    for _ in 0..count {
        if !data
            .get(offset..)
            .is_some_and(|rest| rest.starts_with(b"PK\x01\x02"))
        {
            return Err(format_error("invalid zip central directory"));
        }
        let method = le_u16(data, offset + 10)?;
        let compressed_size = le_u32(data, offset + 20)? as usize;
        let name_length = le_u16(data, offset + 28)? as usize;
        let extra_length = le_u16(data, offset + 30)? as usize;
        let comment_length = le_u16(data, offset + 32)? as usize;
        let local_offset = le_u32(data, offset + 42)? as usize;
        let name_start = offset + 46;
        let name = slice(data, name_start, name_length)?;
        entries.push(ZipEntry {
            name: String::from_utf8_lossy(name).into_owned(),
            method,
            compressed_size,
            local_offset,
        });
        offset = name_start + name_length + extra_length + comment_length;
    }
    Ok(entries)
}

fn read_entry(data: &[u8], entries: &[ZipEntry], name: &str) -> Result<Vec<u8>, ParserError> {
    let entry = entries
        .iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| format_error(format!("missing archive entry {name}")))?;
    let header = entry.local_offset;
    if !data
        .get(header..)
        .is_some_and(|rest| rest.starts_with(b"PK\x03\x04"))
    {
        return Err(format_error(format!("invalid local header for {name}")));
    }
    let name_length = le_u16(data, header + 26)? as usize;
    let extra_length = le_u16(data, header + 28)? as usize;
    let start = header + 30 + name_length + extra_length;
    let compressed = slice(data, start, entry.compressed_size)?;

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

fn attribute(tag: &BytesStart, name: &str) -> Option<String> {
    tag.try_get_attribute(name)
        .ok()
        .flatten()
        .and_then(|attribute| {
            attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .ok()
                .map(|value| value.into_owned())
        })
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

#[derive(Default)]
struct Paragraph {
    text: String,
    heading: Option<usize>,
    image_description: Option<String>,
    image_relationship: Option<String>,
}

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
        let row = std::mem::take(&mut self.row);
        if self.headers.is_empty() {
            self.headers = row;
        } else {
            self.rows.push(row);
        }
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

fn finish_paragraph(
    paragraph: Paragraph,
    page: usize,
    out: &mut ParsedBlocks,
    relationships: &HashMap<String, String>,
    entries: &[ZipEntry],
    data: &[u8],
) {
    let element_page = Some(u32::try_from(page).unwrap_or(u32::MAX));
    if let Some(level) = paragraph.heading {
        let title = paragraph.text.trim();
        if !title.is_empty() {
            out.push_heading(title, level, page);
        }
        return;
    }

    if let Some(relationship) = paragraph.image_relationship {
        let target = relationships
            .get(&relationship)
            .cloned()
            .unwrap_or_default();
        let source = read_entry(data, entries, &format!("word/{target}"))
            .map(ImageSource::Embedded)
            .unwrap_or(ImageSource::External(target));
        let description = paragraph
            .image_description
            .filter(|description| !description.is_empty());
        out.push(
            ElementContent::Image(Image {
                description,
                source,
            }),
            element_page,
        );
        return;
    }

    let text = paragraph.text.trim();
    if !text.is_empty() {
        out.push(ElementContent::Text(text.to_owned()), element_page);
    }
}

fn parse_document_xml(
    xml: &str,
    data: &[u8],
    entries: &[ZipEntry],
    relationships: &HashMap<String, String>,
    out: &mut ParsedBlocks,
) -> Result<(), ParserError> {
    let mut reader = Reader::from_str(xml);
    let mut page = 1usize;
    let mut paragraph: Option<Paragraph> = None;
    let mut table: Option<TableState> = None;
    let mut in_text = false;

    let handle_tag = |tag: &BytesStart,
                      page: &mut usize,
                      out: &mut ParsedBlocks,
                      paragraph: &mut Option<Paragraph>,
                      table: &mut Option<TableState>,
                      in_text: &mut bool| {
        match tag.name().local_name().as_ref() {
            "p" if table.is_none() => *paragraph = Some(Paragraph::default()),
            "tbl" => *table = Some(TableState::default()),
            "tr" => {
                if let Some(table) = table.as_mut() {
                    table.row.clear();
                }
            }
            "tc" => {
                if let Some(table) = table.as_mut() {
                    table.cell.clear();
                }
            }
            "t" => *in_text = true,
            "pStyle" => {
                if let (Some(paragraph), Some(style)) =
                    (paragraph.as_mut(), attribute(tag, "w:val"))
                {
                    paragraph.heading = heading_from_style(&style);
                }
            }
            "outlineLvl" => {
                if let (Some(paragraph), Some(level)) =
                    (paragraph.as_mut(), attribute(tag, "w:val"))
                {
                    paragraph.heading = level.parse::<usize>().ok().map(|level| level + 1);
                }
            }
            "br" => {
                if attribute(tag, "w:type").as_deref() == Some("page") {
                    *page += 1;
                    out.note_page(*page);
                }
            }
            "lastRenderedPageBreak" => {
                *page += 1;
                out.note_page(*page);
            }
            "docPr" => {
                if let Some(paragraph) = paragraph.as_mut() {
                    paragraph.image_description =
                        attribute(tag, "descr").or_else(|| attribute(tag, "name"));
                }
            }
            "blip" => {
                if let Some(paragraph) = paragraph.as_mut() {
                    paragraph.image_relationship =
                        attribute(tag, "r:embed").or_else(|| attribute(tag, "r:link"));
                }
            }
            _ => {}
        }
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(tag)) => handle_tag(
                &tag,
                &mut page,
                out,
                &mut paragraph,
                &mut table,
                &mut in_text,
            ),
            Ok(Event::Empty(tag)) => handle_tag(
                &tag,
                &mut page,
                out,
                &mut paragraph,
                &mut table,
                &mut in_text,
            ),
            Ok(Event::Text(text)) if in_text => {
                let decoded = text.xml10_content();
                if let Some(table) = table.as_mut() {
                    table.cell.push_str(&decoded);
                } else if let Some(paragraph) = paragraph.as_mut() {
                    paragraph.text.push_str(&decoded);
                }
            }
            Ok(Event::End(tag)) => match tag.name().local_name().as_ref() {
                "t" => in_text = false,
                "tc" => {
                    if let Some(table) = table.as_mut() {
                        table.row.push(std::mem::take(&mut table.cell));
                    }
                }
                "tr" => {
                    if let Some(table) = table.as_mut() {
                        table.end_row();
                    }
                }
                "tbl" => {
                    if let Some(table) = table.take() {
                        out.push(
                            ElementContent::Table(Table {
                                headers: table.headers,
                                rows: table.rows,
                            }),
                            Some(u32::try_from(page).unwrap_or(u32::MAX)),
                        );
                    }
                }
                "p" => {
                    if let Some(finished) = paragraph.take() {
                        finish_paragraph(finished, page, out, relationships, entries, data);
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(error) => return Err(format_error(error)),
            _ => {}
        }
    }

    if let Some(finished) = paragraph.take() {
        finish_paragraph(finished, page, out, relationships, entries, data);
    }
    Ok(())
}

pub struct DocxParser;

impl Parser for DocxParser {
    fn parse(&self, path: &Path) -> Result<Document, ParserError> {
        let data = std::fs::read(path)?;
        let entries = zip_entries(&data)?;
        let document_xml = String::from_utf8(read_entry(&data, &entries, "word/document.xml")?)?;
        let relationships = read_entry(&data, &entries, "word/_rels/document.xml.rels")
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|xml| read_relationships(&xml))
            .unwrap_or_default();

        let mut blocks = ParsedBlocks::new();
        parse_document_xml(&document_xml, &data, &entries, &relationships, &mut blocks)?;
        Ok(blocks.into_document(document_name(path), DocumentFormat::Docx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SectionContent;
    use crate::parser::common::test_support::remove;

    fn make_zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut archive = Vec::new();
        let mut offsets = Vec::new();
        for (name, contents) in files {
            offsets.push((*name, archive.len() as u32, contents.len() as u32));
            archive.extend_from_slice(b"PK\x03\x04");
            archive.extend_from_slice(&20u16.to_le_bytes());
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 4]);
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
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 4]);
            archive.extend_from_slice(&size.to_le_bytes());
            archive.extend_from_slice(&size.to_le_bytes());
            archive.extend_from_slice(&(name.len() as u16).to_le_bytes());
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 2]);
            archive.extend_from_slice(&[0; 4]);
            archive.extend_from_slice(&offset.to_le_bytes());
            archive.extend_from_slice(name.as_bytes());
        }
        let central_size = archive.len() as u32 - central_offset;
        archive.extend_from_slice(b"PK\x05\x06");
        archive.extend_from_slice(&[0; 2]);
        archive.extend_from_slice(&[0; 2]);
        archive.extend_from_slice(&(offsets.len() as u16).to_le_bytes());
        archive.extend_from_slice(&(offsets.len() as u16).to_le_bytes());
        archive.extend_from_slice(&central_size.to_le_bytes());
        archive.extend_from_slice(&central_offset.to_le_bytes());
        archive.extend_from_slice(&[0; 2]);
        archive
    }

    #[test]
    fn builds_sections_from_heading_styles() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Introduction</w:t></w:r></w:p>
<w:p><w:r><w:t>Some text.</w:t></w:r></w:p>
<w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>Method</w:t></w:r></w:p>
<w:p><w:r><w:t>More text.</w:t></w:r></w:p>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Results</w:t></w:r></w:p>
</w:body></w:document>"#;
        let archive = make_zip(&[("word/document.xml", xml)]);
        let path = std::env::temp_dir().join(format!(
            "scholia-docx-{}.docx",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, archive).unwrap();

        let document = DocxParser.parse(&path).unwrap();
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
    fn tracks_page_breaks() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>One</w:t></w:r></w:p>
<w:p><w:r><w:br w:type="page"/></w:r></w:p>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Two</w:t></w:r></w:p>
</w:body></w:document>"#;
        let archive = make_zip(&[("word/document.xml", xml)]);
        let path = std::env::temp_dir().join(format!(
            "scholia-docx-{}.docx",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, archive).unwrap();

        let document = DocxParser.parse(&path).unwrap();
        remove(&path);
        assert_eq!(document.structure[0].end_page, 1);
        assert_eq!(document.structure[1].start_page, 2);
    }
}
