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

/// Parses the raw bytes of one document format into a [`Document`].
pub trait Parser {
    fn parse(&self, name: String, data: &[u8]) -> Result<Document, ParserError>;
}

pub fn match_parser(format: DocumentFormat) -> &'static dyn Parser {
    match format {
        DocumentFormat::Pdf => &PdfParser,
        DocumentFormat::Markdown => &MarkdownParser,
        DocumentFormat::Docx => &DocxParser,
        DocumentFormat::Latex => &LatexParser,
        DocumentFormat::Plain => &PlainParser,
    }
}

/// Guess the document format from the file extension, falling back to plain text.
pub fn detect_format(path: &Path) -> DocumentFormat {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("pdf") => DocumentFormat::Pdf,
        Some("md" | "markdown") => DocumentFormat::Markdown,
        Some("docx") => DocumentFormat::Docx,
        Some("tex" | "latex") => DocumentFormat::Latex,
        _ => DocumentFormat::Plain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_format_from_extension() {
        assert!(matches!(
            detect_format(Path::new("a/paper.PDF")),
            DocumentFormat::Pdf
        ));
        assert!(matches!(
            detect_format(Path::new("notes.markdown")),
            DocumentFormat::Markdown
        ));
        assert!(matches!(
            detect_format(Path::new("thesis.tex")),
            DocumentFormat::Latex
        ));
        assert!(matches!(
            detect_format(Path::new("README")),
            DocumentFormat::Plain
        ));
    }
}
