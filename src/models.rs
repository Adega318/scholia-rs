use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Id(String);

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

pub type Structure = Vec<Section>;

#[derive(Debug)]
pub struct Section {
    pub title: Option<String>,
    pub start_page: Option<u32>,
    pub end_page: Option<u32>,
    pub content: Vec<SectionContent>,
}

#[derive(Debug)]
pub enum SectionContent {
    Element(Id),
    Section(Section),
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
