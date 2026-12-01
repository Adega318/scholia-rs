use std::collections::HashMap;

use crate::models::{
    Document, DocumentFormat, Element, ElementContent, ElementMetadata, Id, Section,
    SectionContent, Structure, Table,
};

use super::error::ParserError;

/// Decode a text-based document.
pub(crate) fn read_text(data: &[u8]) -> Result<&str, ParserError> {
    Ok(std::str::from_utf8(data)?)
}

/// Flush accumulated paragraph text as a single text element.
pub(crate) fn flush_paragraph(paragraph: &mut String, out: &mut ParsedBlocks, page: usize) {
    let content = paragraph.trim();
    if !content.is_empty() {
        out.push(ElementContent::Text(content.to_owned()), page);
    }
    paragraph.clear();
}

/// Accumulates table cells and rows while a format parser walks a table.
#[derive(Default)]
pub(crate) struct TableBuilder {
    first_row_is_header: bool,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
}

impl TableBuilder {
    /// A table whose first non-empty row becomes the header row.
    pub(crate) fn with_header_row() -> Self {
        Self {
            first_row_is_header: true,
            ..Self::default()
        }
    }

    pub(crate) fn push_text(&mut self, text: &str) {
        self.cell.push_str(text);
    }

    pub(crate) fn start_row(&mut self) {
        self.row.clear();
    }

    pub(crate) fn start_cell(&mut self) {
        self.cell.clear();
    }

    pub(crate) fn end_cell(&mut self) {
        self.row.push(std::mem::take(&mut self.cell));
    }

    /// Use the cells collected so far as the header row.
    pub(crate) fn end_header(&mut self) {
        self.headers = std::mem::take(&mut self.row);
    }

    pub(crate) fn end_row(&mut self) {
        if self.row.iter().all(|cell| cell.trim().is_empty()) {
            self.row.clear();
            return;
        }
        let row = std::mem::take(&mut self.row);
        if self.first_row_is_header && self.headers.is_empty() {
            self.headers = row;
        } else {
            self.rows.push(row);
        }
    }

    pub(crate) fn finish(self) -> Table {
        Table {
            headers: self.headers,
            rows: self.rows,
        }
    }
}

/// A parsed block is either a heading discovered through a format-specific index
/// (heading level, outline entry, numbered index, ...) or a content element.
enum Block {
    Heading {
        title: String,
        level: usize,
        page: usize,
    },
    Element {
        id: Id,
        element: Element,
    },
}

/// Ordered stream of blocks produced by a format parser. `push` assigns the
/// document-wide element index, so every element keeps its position in the
/// original file even after it is filed into a section.
#[derive(Default)]
pub(crate) struct ParsedBlocks {
    blocks: Vec<Block>,
    element_count: usize,
}

impl ParsedBlocks {
    pub(crate) fn push_heading(&mut self, title: impl Into<String>, level: usize, page: usize) {
        let title = title.into().trim().to_owned();
        if title.is_empty() {
            return;
        }
        self.blocks.push(Block::Heading {
            title,
            level: level.max(1),
            page: page.max(1),
        });
    }

    pub(crate) fn push(&mut self, content: ElementContent, page: usize) {
        let page = page.max(1);
        // Keep the text of a section in a single element: consecutive text
        // blocks (separate source lines or paragraphs) are appended to the
        // previous text element instead of becoming new elements. Headings and
        // other element kinds still break the run.
        if let ElementContent::Text(text) = &content
            && let Some(Block::Element { element, .. }) = self.blocks.last_mut()
            && element.metadata.page == page
            && let ElementContent::Text(existing) = &mut element.content
        {
            if !existing.is_empty() {
                existing.push_str("\n\n");
            }
            existing.push_str(text);
            return;
        }

        self.blocks.push(Block::Element {
            id: Id::new(),
            element: Element {
                content,
                metadata: ElementMetadata {
                    page,
                    index: self.element_count,
                },
            },
        });
        self.element_count += 1;
    }

    pub(crate) fn into_document(self, name: String, source_format: DocumentFormat) -> Document {
        let mut elements = HashMap::with_capacity(self.element_count);
        let mut builder = SectionBuilder::new(name.clone());

        for block in self.blocks {
            match block {
                Block::Heading { title, level, page } => builder.heading(title, level, page),
                Block::Element { id, element } => {
                    builder.element(id, element.metadata.page);
                    elements.insert(id, element);
                }
            }
        }

        Document {
            name,
            source_format,
            structure: builder.finish(),
            elements,
        }
    }
}

#[derive(Debug)]
struct SectionNode {
    title: String,
    level: usize,
    start_page: usize,
    end_page: usize,
    children: Vec<NodeContent>,
}

impl SectionNode {
    fn new(title: String, level: usize, page: usize) -> Self {
        Self {
            title,
            level,
            start_page: page,
            end_page: page,
            children: Vec::new(),
        }
    }

    fn empty() -> Self {
        Self::new(String::new(), 0, 1)
    }
}

#[derive(Debug)]
enum NodeContent {
    Element(Id),
    Section(usize),
}

/// Builds a nested structure from a flat block stream. An index/heading with
/// level `n` closes every open section at level `>= n`, which is what makes
/// `1`, `1.1`, `1.1.1` (or `#`, `##`, `###`, ...) nest correctly.
struct SectionBuilder {
    preamble_title: String,
    preamble: Vec<(Id, usize)>,
    nodes: Vec<SectionNode>,
    roots: Vec<usize>,
    stack: Vec<usize>,
}

impl SectionBuilder {
    fn new(preamble_title: String) -> Self {
        Self {
            preamble_title,
            preamble: Vec::new(),
            nodes: Vec::new(),
            roots: Vec::new(),
            stack: Vec::new(),
        }
    }

    /// Extend every open section so its page range covers `page`.
    fn extend_open_sections(&mut self, page: usize) {
        for &open in &self.stack {
            let node = &mut self.nodes[open];
            node.end_page = node.end_page.max(page);
        }
    }

    fn heading(&mut self, title: String, level: usize, page: usize) {
        while let Some(&top) = self.stack.last() {
            if self.nodes[top].level >= level {
                self.stack.pop();
            } else {
                break;
            }
        }

        let index = self.nodes.len();
        self.nodes.push(SectionNode::new(title, level, page));

        if let Some(&parent) = self.stack.last() {
            self.nodes[parent]
                .children
                .push(NodeContent::Section(index));
        } else {
            self.roots.push(index);
        }
        self.extend_open_sections(page);
        self.stack.push(index);
    }

    fn element(&mut self, id: Id, page: usize) {
        if let Some(&top) = self.stack.last() {
            self.extend_open_sections(page);
            self.nodes[top].children.push(NodeContent::Element(id));
        } else {
            self.preamble.push((id, page));
        }
    }

    fn finish(mut self) -> Structure {
        let mut structure = Vec::new();
        if let (Some(&(_, start_page)), Some(&(_, end_page))) =
            (self.preamble.first(), self.preamble.last())
        {
            structure.push(Section {
                title: self.preamble_title,
                start_page,
                end_page,
                content: self
                    .preamble
                    .into_iter()
                    .map(|(id, _)| SectionContent::Element(id))
                    .collect(),
            });
        }
        for root in self.roots {
            structure.push(convert_section(root, &mut self.nodes));
        }
        structure
    }
}

fn convert_section(index: usize, nodes: &mut [SectionNode]) -> Section {
    let node = std::mem::replace(&mut nodes[index], SectionNode::empty());
    let content = node
        .children
        .into_iter()
        .map(|child| match child {
            NodeContent::Element(id) => SectionContent::Element(id),
            NodeContent::Section(child) => SectionContent::Section(convert_section(child, nodes)),
        })
        .collect();
    Section {
        title: node.title,
        start_page: node.start_page,
        end_page: node.end_page,
        content,
    }
}
