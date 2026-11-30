use std::collections::HashMap;

use crate::models::{
    Document, DocumentFormat, Element, ElementContent, ElementMetadata, Id, Section,
    SectionContent, Structure,
};

/// Flush accumulated paragraph text as a single text element.
pub(crate) fn flush_paragraph(paragraph: &mut String, out: &mut ParsedBlocks, page: usize) {
    let content = paragraph.trim();
    if !content.is_empty() {
        out.push(
            ElementContent::Text(content.to_owned()),
            Some(u32::try_from(page).unwrap_or(u32::MAX)),
        );
    }
    paragraph.clear();
}

/// A parsed block is either a heading discovered through a format-specific index
/// (heading level, outline entry, numbered index, ...) or a content element.
pub(crate) enum Block {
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
    pub(crate) blocks: Vec<Block>,
    pub(crate) pages: usize,
    element_count: usize,
}

impl ParsedBlocks {
    pub(crate) fn new() -> Self {
        Self {
            pages: 1,
            ..Self::default()
        }
    }

    pub(crate) fn note_page(&mut self, page: usize) {
        self.pages = self.pages.max(page.max(1));
    }

    pub(crate) fn push_heading(&mut self, title: impl Into<String>, level: usize, page: usize) {
        let title = title.into().trim().to_string();
        if title.is_empty() {
            return;
        }
        let page = page.max(1);
        self.note_page(page);
        self.blocks.push(Block::Heading {
            title,
            level: level.max(1),
            page,
        });
    }

    pub(crate) fn push(&mut self, content: ElementContent, page: Option<u32>) -> Id {
        // Keep the text of a section in a single element: consecutive text
        // blocks (separate source lines or paragraphs) are appended to the
        // previous text element instead of becoming new elements. Headings and
        // other element kinds still break the run.
        if let ElementContent::Text(text) = &content
            && let Some(Block::Element { id, element }) = self.blocks.last_mut()
            && element.metadata.page == page
            && let ElementContent::Text(existing) = &mut element.content
        {
            if !existing.is_empty() {
                existing.push_str("\n\n");
            }
            existing.push_str(text);
            return *id;
        }

        let id = Id::new();
        if let Some(page) = page {
            self.note_page(page as usize);
        }
        self.blocks.push(Block::Element {
            id,
            element: Element {
                content,
                metadata: ElementMetadata {
                    page,
                    index: self.element_count,
                },
            },
        });
        self.element_count += 1;
        id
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
    current_page: usize,
}

impl SectionBuilder {
    fn new(preamble_title: String) -> Self {
        Self {
            preamble_title,
            preamble: Vec::new(),
            nodes: Vec::new(),
            roots: Vec::new(),
            stack: Vec::new(),
            current_page: 1,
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
        self.current_page = page;

        let index = self.nodes.len();
        self.nodes.push(SectionNode::new(title, level, page));

        if let Some(&parent) = self.stack.last() {
            self.nodes[parent]
                .children
                .push(NodeContent::Section(index));
        } else {
            self.roots.push(index);
        }
        for &ancestor in &self.stack {
            self.nodes[ancestor].end_page = self.nodes[ancestor].end_page.max(page);
        }
        self.stack.push(index);
    }

    fn element(&mut self, id: Id, page: Option<u32>) {
        let page = page.map(|page| page as usize).unwrap_or(self.current_page);
        if let Some(&top) = self.stack.last() {
            for &ancestor in &self.stack {
                self.nodes[ancestor].end_page = self.nodes[ancestor].end_page.max(page);
            }
            self.nodes[top].children.push(NodeContent::Element(id));
        } else {
            self.preamble.push((id, page));
        }
    }

    fn finish(mut self) -> Structure {
        let mut structure = Vec::new();
        if !self.preamble.is_empty() {
            structure.push(Section {
                title: self.preamble_title,
                start_page: self.preamble.first().unwrap().1,
                end_page: self.preamble.last().unwrap().1,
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

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;

    use uuid::Uuid;

    pub(crate) fn temp_file(name: &str, contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("scholia-{}-{name}", Uuid::new_v4().simple()));
        std::fs::write(&path, contents).expect("write test fixture");
        path
    }

    pub(crate) fn remove(path: &PathBuf) {
        let _ = std::fs::remove_file(path);
    }
}
