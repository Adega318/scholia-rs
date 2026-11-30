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
            section.fmt_indented(f, 1, &self.elements)?;
        }
        Ok(())
    }
}

impl Document {
    /// Pretty-print one section with this document's elements resolved, so
    /// element references show their content instead of opaque ids.
    pub fn display_section<'a>(&'a self, section: &'a Section) -> SectionDisplay<'a> {
        SectionDisplay {
            section,
            elements: &self.elements,
        }
    }
}

pub struct SectionDisplay<'a> {
    section: &'a Section,
    elements: &'a HashMap<Id, Element>,
}

impl std::fmt::Display for SectionDisplay<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.section.fmt_indented(f, 0, self.elements)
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

impl Section {
    fn fmt_indented(
        &self,
        f: &mut std::fmt::Formatter<'_>,
        depth: usize,
        elements: &HashMap<Id, Element>,
    ) -> std::fmt::Result {
        let indent = "  ".repeat(depth);
        writeln!(f, "{indent}{}", self.title)?;
        writeln!(f, "{indent}  pages {}-{}", self.start_page, self.end_page)?;
        for content in &self.content {
            content.fmt_indented(f, depth + 1, elements)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum SectionContent {
    Element(Id),
    Section(Section),
}

impl SectionContent {
    fn fmt_indented(
        &self,
        f: &mut std::fmt::Formatter<'_>,
        depth: usize,
        elements: &HashMap<Id, Element>,
    ) -> std::fmt::Result {
        let indent = "  ".repeat(depth);
        match self {
            SectionContent::Element(id) => match elements.get(id) {
                Some(element) => {
                    let rendered = element_text(element);
                    let mut lines = rendered.lines();
                    if let Some(first) = lines.next() {
                        writeln!(f, "{indent}- [{}] {first}", element.metadata.index)?;
                    }
                    for line in lines {
                        writeln!(f, "{indent}  {line}")?;
                    }
                    Ok(())
                }
                None => writeln!(f, "{indent}- element {}", id.0.simple()),
            },
            SectionContent::Section(section) => section.fmt_indented(f, depth, elements),
        }
    }
}

fn element_text(element: &Element) -> String {
    match &element.content {
        ElementContent::Text(text) => text.trim_end().to_owned(),
        ElementContent::Table(table) => {
            let mut lines = vec!["table:".to_owned()];
            if !table.headers.is_empty() {
                lines.push(table.headers.join(" | "));
            }
            for row in &table.rows {
                lines.push(row.join(" | "));
            }
            if lines.len() == 1 {
                lines.push("(empty)".to_owned());
            }
            lines.join("\n")
        }
        ElementContent::Image(image) => {
            let description = image.description.as_deref().unwrap_or("image");
            match &image.source {
                ImageSource::Embedded(bytes) => {
                    format!("image: {description} (embedded, {} bytes)", bytes.len())
                }
                ImageSource::External(source) if !source.is_empty() => {
                    format!("image: {description} ({source})")
                }
                ImageSource::External(_) => format!("image: {description}"),
            }
        }
        ElementContent::Code(code) => {
            let header = match &code.language {
                Some(language) => format!("code ({language}):"),
                None => "code:".to_owned(),
            };
            let source = code.source.trim_end();
            if source.is_empty() {
                header
            } else {
                format!("{header}\n{source}")
            }
        }
        ElementContent::Equation(equation) => format!("equation: {equation}"),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn element(content: ElementContent, index: usize) -> Element {
        Element {
            content,
            metadata: ElementMetadata {
                page: Some(1),
                index,
            },
        }
    }

    #[test]
    fn document_display_shows_element_content() {
        let id = Id::new();
        let mut elements = HashMap::new();
        elements.insert(
            id,
            element(ElementContent::Text("Hello world\nsecond line".into()), 0),
        );
        let document = Document {
            name: "sample".into(),
            source_format: DocumentFormat::Plain,
            structure: vec![Section {
                title: "Intro".into(),
                start_page: 1,
                end_page: 1,
                content: vec![SectionContent::Element(id)],
            }],
            elements,
        };

        let printed = format!("{document}");
        assert!(printed.contains("- [0] Hello world"));
        assert!(printed.contains("  second line"));
        assert!(!printed.contains(&id.0.simple().to_string()));
    }

    #[test]
    fn section_display_shows_code_table_and_nested_sections() {
        let code_id = Id::new();
        let table_id = Id::new();
        let mut elements = HashMap::new();
        elements.insert(
            code_id,
            element(
                ElementContent::Code(Code {
                    language: Some("rust".into()),
                    source: "let x = 1;".into(),
                }),
                0,
            ),
        );
        elements.insert(
            table_id,
            element(
                ElementContent::Table(Table {
                    headers: vec!["A".into(), "B".into()],
                    rows: vec![vec!["1".into(), "2".into()]],
                }),
                1,
            ),
        );

        let section = Section {
            title: "Parent".into(),
            start_page: 1,
            end_page: 1,
            content: vec![
                SectionContent::Element(code_id),
                SectionContent::Section(Section {
                    title: "Child".into(),
                    start_page: 1,
                    end_page: 1,
                    content: vec![SectionContent::Element(table_id)],
                }),
            ],
        };

        let printed = format!(
            "{}",
            SectionDisplay {
                section: &section,
                elements: &elements,
            }
        );
        assert!(printed.contains("- [0] code (rust):"));
        assert!(printed.contains("  let x = 1;"));
        assert!(printed.contains("Child"));
        assert!(printed.contains("- [1] table:"));
        assert!(printed.contains("A | B"));
        assert!(printed.contains("1 | 2"));
    }
}
