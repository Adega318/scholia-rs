use std::path::Path;

use crate::models::{Document, DocumentFormat, Structure};

use self::docx::DocxParser;
use self::error::ParserError;
use self::latex::LatexParser;
use self::markdown::MarkdownParser;
use self::pdf::PdfParser;
use self::plain::PlainParser;

pub mod docx;
pub mod error;
pub mod latex;
pub mod markdown;
pub mod pdf;
pub mod plain;

pub trait Parser {
    fn parse(&self, path: &Path) -> Result<Document, ParserError>;

    fn structure(&self, path: &Path) -> Result<Structure, ParserError>;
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
