use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::models::{Code, Document, DocumentFormat, ElementContent, Image, ImageSource, Table};

use super::common::ParsedBlocks;
use super::error::ParserError;
use super::{Parser, document_name, read_text};

static PAGE_COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\(?:newpage|clearpage|cleardoublepage)\b").unwrap());
static BEGIN_ENV: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\begin\{(?P<name>[^}]+)\}(?P<args>.*)").unwrap());
static CAPTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\\caption(?:\[[^\]]*\])?\{(?P<title>[^{}]*(?:\{[^{}]*\}[^{}]*)*)\}").unwrap()
});
static GRAPHICS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\includegraphics(?:\[[^\]]*\])?\{(?P<path>[^}]+)\}").unwrap());
static FORMATTING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\\(?:textbf|textit|emph|underline|texttt|mathrm|text|mbox)\{([^{}]*)\}").unwrap()
});
static IGNORED_COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\(?:label|cite|ref|eqref|footnote|index)\{[^{}]*\}").unwrap());
static ROW_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\\\").unwrap());

/// Strip LaTeX comment text, leaving escaped percent signs intact.
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'%' {
            return &line[..index];
        }
    }
    line
}

fn extract_braced(text: &str) -> Option<(String, usize)> {
    if !text.starts_with('{') {
        return None;
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for (offset, character) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        match character {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((text[1..offset].to_owned(), offset + 1));
                }
            }
            _ => {}
        }
    }
    None
}

fn skip_optional(text: &str) -> &str {
    let text = text.trim_start();
    if !text.starts_with('[') {
        return text;
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for (offset, character) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        match character {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return &text[offset + 1..];
                }
            }
            _ => {}
        }
    }
    text
}

fn plain_text(text: &str) -> String {
    let mut result = text.to_owned();
    for _ in 0..4 {
        let replaced = FORMATTING.replace_all(&result, "$1");
        let replaced = IGNORED_COMMAND.replace_all(&replaced, "");
        if replaced == result {
            break;
        }
        result = replaced.into_owned();
    }
    result
        .replace("\\%", "%")
        .replace("\\&", "&")
        .replace("\\_", "_")
        .replace("\\$", "$")
        .replace('~', " ")
        .trim()
        .to_owned()
}

/// Read the sectioning command at `text` (which starts with a backslash) and
/// turn its index-like command name into a nesting level.
fn section_at(text: &str) -> Option<(String, usize)> {
    let command = text.strip_prefix('\\')?;
    let end = command
        .find(|character: char| !character.is_ascii_alphabetic())
        .unwrap_or(command.len());
    let name = &command[..end];
    let level = match name {
        "part" => 1,
        "chapter" => 2,
        "section" => 3,
        "subsection" => 4,
        "subsubsection" => 5,
        "paragraph" => 6,
        "subparagraph" => 7,
        _ => return None,
    };
    let after_name = command[end..].strip_prefix('*').unwrap_or(&command[end..]);
    let after_options = skip_optional(after_name);
    let (title, _) = extract_braced(after_options)?;
    Some((plain_text(&title), level))
}

/// Find the first sectioning command on a line.
fn section_command(line: &str) -> Option<(String, usize)> {
    let mut offset = 0;
    while let Some(position) = line[offset..].find('\\') {
        let start = offset + position;
        if let Some(result) = section_at(&line[start..]) {
            return Some(result);
        }
        offset = start + 1;
    }
    None
}

enum Environment {
    None,
    Verbatim {
        marker: String,
        language: Option<String>,
        content: String,
    },
    Figure(String),
    Tabular(String),
    Math {
        end: String,
        content: String,
    },
}

impl Environment {
    fn is_finished(&self, line: &str) -> bool {
        match self {
            Self::None => false,
            Self::Verbatim { marker, .. } => line.contains(&format!("\\end{{{marker}}}")),
            Self::Figure(_) => line.contains("\\end{figure"),
            Self::Tabular(_) => {
                line.contains("\\end{tabular")
                    || line.contains("\\end{array")
                    || line.contains("\\end{longtable")
            }
            Self::Math { end, .. } => line.contains(end),
        }
    }

    fn finish(self, out: &mut ParsedBlocks, page: usize) {
        let element_page = Some(u32::try_from(page).unwrap_or(u32::MAX));
        match self {
            Self::None => {}
            Self::Verbatim {
                content, language, ..
            } => {
                out.push(
                    ElementContent::Code(Code {
                        language,
                        source: content,
                    }),
                    element_page,
                );
            }
            Self::Figure(content) => {
                let description = CAPTION
                    .captures(&content)
                    .map(|captures| plain_text(&captures["title"]));
                let path = GRAPHICS
                    .captures(&content)
                    .map(|captures| captures["path"].trim().to_owned())
                    .unwrap_or_default();
                out.push(
                    ElementContent::Image(Image {
                        description,
                        source: ImageSource::External(path),
                    }),
                    element_page,
                );
            }
            Self::Tabular(content) => {
                let mut headers = Vec::new();
                let mut rows = Vec::new();
                for row in ROW_SEPARATOR.split(&content) {
                    let cells: Vec<String> = row
                        .split('&')
                        .map(|cell| plain_text(&cell.replace("\\hline", "")))
                        .filter(|cell| !cell.is_empty())
                        .collect();
                    if cells.is_empty() {
                        continue;
                    }
                    if headers.is_empty() {
                        headers = cells;
                    } else {
                        rows.push(cells);
                    }
                }
                out.push(ElementContent::Table(Table { headers, rows }), element_page);
            }
            Self::Math { content, .. } => {
                out.push(
                    ElementContent::Equation(content.trim().to_owned()),
                    element_page,
                );
            }
        }
    }
}

fn parse_text(text: &str, out: &mut ParsedBlocks) {
    let mut page = 1usize;
    let mut paragraph = String::new();
    let mut environment = Environment::None;

    let flush_paragraph = |paragraph: &mut String, out: &mut ParsedBlocks, page: usize| {
        let content = paragraph.trim();
        if !content.is_empty() {
            out.push(
                ElementContent::Text(content.to_owned()),
                Some(u32::try_from(page).unwrap_or(u32::MAX)),
            );
        }
        paragraph.clear();
    };

    for raw_line in text.lines() {
        let line = strip_comment(raw_line);
        let trimmed = line.trim();

        if let Environment::None = &environment {
            if trimmed.is_empty()
                || trimmed.starts_with("\\documentclass")
                || trimmed.starts_with("\\usepackage")
                || trimmed.starts_with("\\begin{document}")
                || trimmed.starts_with("\\end{")
                || trimmed.starts_with("\\tableofcontents")
            {
                continue;
            }

            if PAGE_COMMAND.is_match(line) {
                flush_paragraph(&mut paragraph, out, page);
                page += 1;
                out.note_page(page);
                continue;
            }

            if let Some((title, level)) = section_command(line) {
                flush_paragraph(&mut paragraph, out, page);
                out.push_heading(title, level, page);
                continue;
            }

            if let Some(captures) = BEGIN_ENV.captures(line) {
                let name = &captures["name"];
                let args = &captures["args"];
                flush_paragraph(&mut paragraph, out, page);
                environment = if matches!(name, "verbatim" | "lstlisting" | "minted") {
                    let language = args
                        .trim()
                        .strip_prefix('[')
                        .and_then(|args| args.strip_suffix(']'))
                        .map(str::to_owned);
                    Environment::Verbatim {
                        marker: name.to_owned(),
                        language,
                        content: String::new(),
                    }
                } else if name.starts_with("figure") {
                    Environment::Figure(String::new())
                } else if matches!(name, "tabular" | "tabularx" | "array" | "longtable") {
                    Environment::Tabular(String::new())
                } else if matches!(
                    name,
                    "equation" | "equations" | "align" | "gather" | "displaymath"
                ) {
                    Environment::Math {
                        end: format!("\\end{{{name}}}"),
                        content: String::new(),
                    }
                } else {
                    Environment::None
                };
                continue;
            }

            if trimmed.starts_with("\\[") {
                flush_paragraph(&mut paragraph, out, page);
                environment = Environment::Math {
                    end: "\\]".to_owned(),
                    content: trimmed.trim_start_matches("\\[").to_owned(),
                };
                continue;
            }

            if trimmed.starts_with("$$") {
                flush_paragraph(&mut paragraph, out, page);
                environment = Environment::Math {
                    end: "$$".to_owned(),
                    content: trimmed.trim_start_matches("$$").to_owned(),
                };
                continue;
            }

            let text = plain_text(trimmed.strip_prefix("\\item").unwrap_or(trimmed));
            if !text.is_empty() {
                if !paragraph.is_empty() {
                    paragraph.push('\n');
                }
                paragraph.push_str(&text);
            }
            continue;
        }

        if environment.is_finished(line) {
            let finished = std::mem::replace(&mut environment, Environment::None);
            finished.finish(out, page);
        } else {
            match &mut environment {
                Environment::Verbatim { content, .. }
                | Environment::Figure(content)
                | Environment::Tabular(content)
                | Environment::Math { content, .. } => {
                    content.push_str(line);
                    content.push('\n');
                }
                Environment::None => {}
            }
        }
    }

    flush_paragraph(&mut paragraph, out, page);
    environment.finish(out, page);
}

pub struct LatexParser;

impl Parser for LatexParser {
    fn parse(&self, path: &Path) -> Result<Document, ParserError> {
        let text = read_text(path)?;
        let mut blocks = ParsedBlocks::new();
        parse_text(&text, &mut blocks);
        Ok(blocks.into_document(document_name(path), DocumentFormat::Latex))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SectionContent;
    use crate::parser::common::test_support::{remove, temp_file};

    #[test]
    fn builds_sections_from_sectioning_commands() {
        let path = temp_file(
            "outline.tex",
            "\\documentclass{article}\n\\begin{document}\n\\section{Introduction}\nSome text.\n\\subsection{Method}\nMore text.\n\\newpage\n\\section{Results}\nFinal text.\n\\end{document}\n",
        );
        let document = LatexParser.parse(&path).unwrap();
        remove(&path);

        assert_eq!(document.structure.len(), 2);
        assert_eq!(document.structure[0].title, "Introduction");
        let SectionContent::Section(method) = &document.structure[0].content[1] else {
            panic!("expected nested section");
        };
        assert_eq!(method.title, "Method");
        assert_eq!(document.structure[1].title, "Results");
        assert_eq!(document.structure[1].start_page, 2);
        assert_eq!(document.elements.len(), 3);
    }

    #[test]
    fn extracts_verbatim_code_and_captions() {
        let path = temp_file(
            "blocks.tex",
            "\\section{Data}\n\\begin{verbatim}\nlet x = 1;\n\\end{verbatim}\n\\begin{figure}\n\\includegraphics{plot.png}\n\\caption{A plot}\n\\end{figure}\n",
        );
        let document = LatexParser.parse(&path).unwrap();
        remove(&path);

        let contents: Vec<_> = document
            .elements
            .values()
            .map(|element| &element.content)
            .collect();
        assert!(
            contents
                .iter()
                .any(|content| matches!(content, ElementContent::Code(_)))
        );
        assert!(
            contents
                .iter()
                .any(|content| matches!(content, ElementContent::Image(_)))
        );
    }
}
