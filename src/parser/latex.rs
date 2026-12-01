use std::sync::LazyLock;

use regex::Regex;

use crate::models::{Code, Document, DocumentFormat, ElementContent, Image, ImageSource, Table};

use super::Parser;
use super::common::{ParsedBlocks, flush_paragraph, read_text};
use super::error::ParserError;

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

/// Strip LaTeX comment text, leaving escaped percent signs intact.
fn strip_comment(line: &str) -> &str {
    let mut escaped = false;
    for (index, byte) in line.bytes().enumerate() {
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

/// If `text` starts with `open`, return the group's inner text and the rest
/// after the matching `close`, honouring nesting and backslash escapes.
fn split_group(text: &str, open: char, close: char) -> Option<(&str, &str)> {
    if !text.starts_with(open) {
        return None;
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for (offset, character) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == open {
            depth += 1;
        } else if character == close {
            depth -= 1;
            if depth == 0 {
                return Some((&text[1..offset], &text[offset + 1..]));
            }
        }
    }
    None
}

/// Skip a leading `[...]` option group, if any.
fn skip_optional(text: &str) -> &str {
    let text = text.trim_start();
    split_group(text, '[', ']').map_or(text, |(_, rest)| rest)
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
/// turn its command name into a nesting level.
fn section_at(text: &str) -> Option<(String, usize)> {
    let command = text.strip_prefix('\\')?;
    let end = command
        .find(|character: char| !character.is_ascii_alphabetic())
        .unwrap_or(command.len());
    let level = match &command[..end] {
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
    let (title, _) = split_group(skip_optional(after_name), '{', '}')?;
    Some((plain_text(title), level))
}

/// Find the first sectioning command on a line.
fn section_command(line: &str) -> Option<(String, usize)> {
    line.match_indices('\\')
        .find_map(|(start, _)| section_at(&line[start..]))
}

enum EnvironmentKind {
    Verbatim { language: Option<String> },
    Figure,
    Tabular,
    Math,
}

/// A multi-line block whose lines are collected until `end` appears.
struct Environment {
    kind: EnvironmentKind,
    end: String,
    content: String,
}

impl Environment {
    /// Recognise an environment from `\begin{name}<args>`. Returns it together
    /// with the text after the opening that already belongs to its body.
    fn begin<'a>(name: &str, args: &'a str) -> Option<(Self, &'a str)> {
        let (kind, body) = match name {
            "verbatim" | "lstlisting" | "minted" => {
                let args = args.trim_start();
                // `lstlisting[language=X]` or `minted{python}`.
                let (language, body) = split_group(args, '[', ']')
                    .or_else(|| split_group(args, '{', '}'))
                    .map_or((None, args), |(language, rest)| {
                        (Some(language.trim().to_owned()), rest)
                    });
                (EnvironmentKind::Verbatim { language }, body)
            }
            _ if name.starts_with("figure") => (EnvironmentKind::Figure, args),
            "tabular" | "tabularx" | "array" | "longtable" => {
                // Skip the position option and the column specification.
                let args = skip_optional(args).trim_start();
                let body = split_group(args, '{', '}').map_or(args, |(_, rest)| rest);
                (EnvironmentKind::Tabular, body)
            }
            "equation" | "equation*" | "align" | "align*" | "gather" | "gather*"
            | "displaymath" => (EnvironmentKind::Math, args),
            _ => return None,
        };
        Some((Self::new(kind, format!("\\end{{{name}}}")), body))
    }

    fn new(kind: EnvironmentKind, end: impl Into<String>) -> Self {
        Self {
            kind,
            end: end.into(),
            content: String::new(),
        }
    }

    /// Add a line to the body. Returns `true` when the line closes the
    /// environment; text before the end marker is kept.
    fn feed(&mut self, line: &str) -> bool {
        match line.find(&self.end) {
            Some(end) => {
                self.content.push_str(&line[..end]);
                true
            }
            None => {
                self.content.push_str(line);
                self.content.push('\n');
                false
            }
        }
    }

    fn finish(self, out: &mut ParsedBlocks, page: usize) {
        let content = self.content;
        let element = match self.kind {
            EnvironmentKind::Verbatim { language } => ElementContent::Code(Code {
                language,
                source: content,
            }),
            EnvironmentKind::Figure => ElementContent::Image(Image {
                description: CAPTION
                    .captures(&content)
                    .map(|captures| plain_text(&captures["title"])),
                source: ImageSource::External(
                    GRAPHICS
                        .captures(&content)
                        .map(|captures| captures["path"].trim().to_owned())
                        .unwrap_or_default(),
                ),
            }),
            EnvironmentKind::Tabular => ElementContent::Table(parse_tabular(&content)),
            EnvironmentKind::Math => ElementContent::Equation(content.trim().to_owned()),
        };
        out.push(element, page);
    }
}

fn parse_tabular(content: &str) -> Table {
    let mut headers = Vec::new();
    let mut rows = Vec::new();
    for row in content.split("\\\\") {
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
    Table { headers, rows }
}

fn is_ignored_line(trimmed: &str) -> bool {
    trimmed.is_empty()
        || trimmed.starts_with("\\documentclass")
        || trimmed.starts_with("\\usepackage")
        || trimmed.starts_with("\\begin{document}")
        || trimmed.starts_with("\\end{")
        || trimmed.starts_with("\\tableofcontents")
}

fn parse_text(text: &str, out: &mut ParsedBlocks) {
    let mut page = 1usize;
    let mut paragraph = String::new();
    let mut environment: Option<Environment> = None;

    for raw_line in text.lines() {
        let line = strip_comment(raw_line);

        if let Some(active) = environment.as_mut() {
            if active.feed(line)
                && let Some(finished) = environment.take()
            {
                finished.finish(out, page);
            }
            continue;
        }

        let trimmed = line.trim();
        if is_ignored_line(trimmed) {
            continue;
        }

        if PAGE_COMMAND.is_match(line) {
            flush_paragraph(&mut paragraph, out, page);
            page += 1;
            continue;
        }

        if let Some((title, level)) = section_command(line) {
            flush_paragraph(&mut paragraph, out, page);
            out.push_heading(title, level, page);
            continue;
        }

        let opened = if let Some(captures) = BEGIN_ENV.captures(line) {
            // Unknown environments (itemize, center, ...) only break the paragraph.
            flush_paragraph(&mut paragraph, out, page);
            match Environment::begin(&captures["name"], captures.name("args").unwrap().as_str()) {
                Some(opened) => opened,
                None => continue,
            }
        } else if let Some(rest) = trimmed.strip_prefix("\\[") {
            (Environment::new(EnvironmentKind::Math, "\\]"), rest)
        } else if let Some(rest) = trimmed.strip_prefix("$$") {
            (Environment::new(EnvironmentKind::Math, "$$"), rest)
        } else {
            let text = plain_text(trimmed.strip_prefix("\\item").unwrap_or(trimmed));
            if !text.is_empty() {
                if !paragraph.is_empty() {
                    paragraph.push('\n');
                }
                paragraph.push_str(&text);
            }
            continue;
        };

        flush_paragraph(&mut paragraph, out, page);
        let (mut opened, rest) = opened;
        // The environment may close on the line that opened it.
        if !rest.trim().is_empty() && opened.feed(rest) {
            opened.finish(out, page);
        } else {
            environment = Some(opened);
        }
    }

    flush_paragraph(&mut paragraph, out, page);
    if let Some(unclosed) = environment {
        unclosed.finish(out, page);
    }
}

pub struct LatexParser;

impl Parser for LatexParser {
    fn parse(&self, name: String, data: &[u8]) -> Result<Document, ParserError> {
        let mut blocks = ParsedBlocks::default();
        parse_text(read_text(data)?, &mut blocks);
        Ok(blocks.into_document(name, DocumentFormat::Latex))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SectionContent;

    fn parse(text: &str) -> Document {
        LatexParser.parse("test".into(), text.as_bytes()).unwrap()
    }

    fn contents(document: &Document) -> Vec<&ElementContent> {
        let mut elements: Vec<_> = document.elements.values().collect();
        elements.sort_by_key(|element| element.metadata.index);
        elements
            .into_iter()
            .map(|element| &element.content)
            .collect()
    }

    #[test]
    fn builds_sections_from_sectioning_commands() {
        let document = parse(
            "\\documentclass{article}\n\\begin{document}\n\\section{Introduction}\nSome text.\n\\subsection{Method}\nMore text.\n\\newpage\n\\section{Results}\nFinal text.\n\\end{document}\n",
        );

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
    fn extracts_verbatim_code_figures_and_tables() {
        let document = parse(
            "\\section{Data}\n\\begin{minted}{python}\nx = 1\n\\end{minted}\n\\begin{figure}[h]\n\\includegraphics{plot.png}\n\\caption{A plot}\n\\end{figure}\n\\begin{tabular}{l|r}\nName & Value \\\\ \\hline\na & 1 \\\\\n\\end{tabular}\n",
        );

        let contents = contents(&document);
        assert!(matches!(
            contents[0],
            ElementContent::Code(Code { language: Some(language), source })
                if language == "python" && source == "x = 1\n"
        ));
        assert!(matches!(
            contents[1],
            ElementContent::Image(Image { description: Some(caption), source: ImageSource::External(path) })
                if caption == "A plot" && path == "plot.png"
        ));
        let ElementContent::Table(table) = contents[2] else {
            panic!("expected a table, got {:?}", contents[2]);
        };
        assert_eq!(table.headers, vec!["Name", "Value"]);
        assert_eq!(table.rows, vec![vec!["a", "1"]]);
    }

    #[test]
    fn single_line_math_does_not_swallow_following_text() {
        let document = parse(
            "\\section{Maths}\n$$ a + b $$\n\\[ c \\]\n\\begin{equation} d \\end{equation}\nAfter the maths.\n",
        );

        let contents = contents(&document);
        let equations: Vec<_> = contents
            .iter()
            .filter_map(|content| match content {
                ElementContent::Equation(equation) => Some(equation.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(equations, vec!["a + b", "c", "d"]);
        assert!(matches!(
            contents.last(),
            Some(ElementContent::Text(text)) if text == "After the maths."
        ));
    }
}
