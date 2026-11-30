use std::path::Path;

use crate::models::{Document, DocumentFormat};

use self::docx::DocxParser;
use self::error::ParserError;
use self::latex::LatexParser;
use self::markdown::MarkdownParser;
use self::pdf::PdfParser;
use self::plain::PlainParser;

pub(crate) mod common;
pub mod docx;
pub mod error;
pub mod latex;
pub mod markdown;
pub mod pdf;
pub mod plain;

pub(crate) fn read_text(path: &Path) -> Result<String, ParserError> {
    Ok(String::from_utf8(std::fs::read(path)?)?)
}

pub(crate) fn document_name(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("document")
        .to_owned()
}

pub trait Parser {
    fn parse(&self, path: &Path) -> Result<Document, ParserError>;
}

pub fn match_parser(path: &Path) -> Box<dyn Parser> {
    match _find_format(path) {
        DocumentFormat::Pdf => Box::new(PdfParser),
        DocumentFormat::Markdown => Box::new(MarkdownParser),
        DocumentFormat::Docx => Box::new(DocxParser),
        DocumentFormat::Latex => Box::new(LatexParser),
        DocumentFormat::Plain => Box::new(PlainParser),
    }
}

fn _find_format(path: &Path) -> DocumentFormat {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("pdf") => DocumentFormat::Pdf,
        Some("md" | "markdown") => DocumentFormat::Markdown,
        Some("docx") => DocumentFormat::Docx,
        Some("tex" | "latex") => DocumentFormat::Latex,
        _ => DocumentFormat::Plain,
    }
}
