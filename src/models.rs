use std::collections::HashMap;

use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Id(Uuid);

impl Id {
    pub fn new() -> Self {
        Id(Uuid::new_v4())
    }
}

#[derive(Debug)]
pub struct Document {
    pub name: String,
    pub source_format: DocumentFormat,
    pub structure: Structure,
    pub elements: HashMap<Id, Element>,
}

#[derive(Debug)]
pub enum DocumentFormat {
    Pdf,
    Markdown,
    Docx,
    Latex,
    Plain,
}

impl std::fmt::Display for DocumentFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DocumentFormat::Pdf => "pdf",
            DocumentFormat::Markdown => "markdown",
            DocumentFormat::Docx => "docx",
            DocumentFormat::Latex => "latex",
            DocumentFormat::Plain => "plain",
        })
    }
}

impl std::fmt::Display for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{} ({})", self.name, self.source_format)?;
        for section in &self.structure {
            section.fmt_indented(f, 1)?;
        }
        Ok(())
    }
}

pub type Structure = Vec<Section>;

#[derive(Debug)]
pub struct Section {
    pub title: String,
    pub start_page: usize,
    pub end_page: usize,
    pub content: Vec<SectionContent>,
}

impl std::fmt::Display for Section {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.fmt_indented(f, 0)
    }
}

impl Section {
    fn fmt_indented(&self, f: &mut std::fmt::Formatter<'_>, depth: usize) -> std::fmt::Result {
        let indent = "  ".repeat(depth);
        writeln!(f, "{indent}{}", self.title)?;
        writeln!(f, "{indent}  pages {}-{}", self.start_page, self.end_page)?;
        for content in &self.content {
            content.fmt_indented(f, depth + 1)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum SectionContent {
    Element(Id),
    Section(Section),
}

impl std::fmt::Display for SectionContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.fmt_indented(f, 0)
    }
}

impl SectionContent {
    fn fmt_indented(&self, f: &mut std::fmt::Formatter<'_>, depth: usize) -> std::fmt::Result {
        let indent = "  ".repeat(depth);
        match self {
            SectionContent::Element(id) => writeln!(f, "{indent}- element {}", id.0.simple()),
            SectionContent::Section(section) => section.fmt_indented(f, depth),
        }
    }
}

#[derive(Debug)]
pub struct Element {
    pub content: ElementContent,
    pub metadata: ElementMetadata,
}

#[derive(Debug)]
pub enum ElementContent {
    Text(String),
    Table(Table),
    Image(Image),
    Code(Code),
    Equation(String),
}

#[derive(Debug)]
pub struct ElementMetadata {
    pub page: Option<u32>,
    pub index: usize,
}

#[derive(Debug)]
pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug)]
pub struct Image {
    pub description: Option<String>,
    pub source: ImageSource,
}

#[derive(Debug)]
pub enum ImageSource {
    Embedded(Vec<u8>),
    External(String),
}

#[derive(Debug)]
pub struct Code {
    pub language: Option<String>,
    pub source: String,
}
