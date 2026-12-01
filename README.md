# scholia

**scholia** is a structure-aware chunker for academic documents written in Rust (edition 2024). It parses structured documents into a nested section tree with typed content elements (text, tables, images, code, equations), tracking page numbers and element positions so documents can later be split into chunks for indexing or RAG pipelines.

## Features

- **Multi-format input**: Markdown, LaTeX, PDF, DOCX, and plain text
- **Structure-aware parsing**: Detects headings/sections and nests them (`1 → 1.1 → 1.1.1`), building a tree with page ranges
- **Typed elements**: `Text`, `Table`, `Image`, `Code`, `Equation`, each with metadata (page, index)
- **Page tracking**: PDF bookmarks, `\newpage`/form feeds, DOCX page breaks, HTML page-break markers
- **CLI**: `chunk` (split into chunks with metadata) and `inspect` (show structure without chunking); reads files or stdin, with `--from` to override format detection

## CLI

```
scholia <COMMAND>

Commands:
  chunk    Split a document into chunks with metadata
  inspect  Show the structure of a document without chunking it
```

### `chunk`

```
scholia chunk <INPUT> [OPTIONS]

Options:
  -o, --output <OUTPUT>              Output file (default: stdout)
      --from <KIND>                  Input format [default: auto]
                                     [possible values: auto, md, latex, pdf, docx, txt]
      --strategy <STRATEGY>          Chunking strategy [default: section]
                                     [possible values: section, tokens]
      --max-tokens <MAX_TOKENS>      Maximum tokens per chunk [default: 512]
      --overlap <OVERLAP>            Tokens repeated between consecutive chunks [default: 64]
      --format <FORMAT>              Output format [default: jsonl]
                                     [possible values: json, jsonl]
```

### `inspect`

```
scholia inspect <INPUT> [OPTIONS]

Options:
      --from <KIND>                  Input format [default: auto]
                                     [possible values: auto, md, latex, pdf, docx, txt]
      --json                         Print the outline as JSON instead of a tree
```

`INPUT` can be a file path or `-` for stdin. The format is detected from the file extension (stdin defaults to plain text) unless `--from` is given.

> **Status:** only `INPUT` and `--from` are implemented so far. `chunk` currently prints the parsed document, and `--output`, `--strategy`, `--max-tokens`, `--overlap`, `--format` and `inspect --json` are accepted but ignored (see the roadmap).

## Architecture

```
src/
├── main.rs        # CLI entry point; reads the input and dispatches chunk / inspect
├── cli.rs         # clap argument definitions
├── models.rs      # Document, Section, Element, ElementContent data model
└── parser/
    ├── mod.rs     # Parser trait (parses raw bytes), format detection and dispatch
    ├── common.rs  # Shared block stream, SectionBuilder (nesting logic), table builder
    ├── error.rs   # ParserError
    ├── markdown.rs# pulldown-cmark based Markdown parser
    ├── latex.rs   # Regex-based LaTeX parser
    ├── plain.rs   # Heuristic plain-text heading detection
    ├── pdf.rs     # lopdf-based PDF parser (outline + text extraction)
    └── docx.rs    # Hand-rolled ZIP + quick-xml DOCX parser
```

### Data model

- `Document` — name, source format, nested `Structure`, and a map of `Id → Element`
- `Structure = Vec<Section>` — sections nest recursively via `SectionContent::Element(Id)` or `SectionContent::Section(Section)`
- `Section` — title, `start_page`/`end_page` range, content
- `Element` — typed `ElementContent` plus `ElementMetadata` (page, index)
- `ElementContent` — `Text`, `Table`, `Image`, `Code`, `Equation`
- `DocumentFormat` — `Pdf`, `Markdown`, `Docx`, `Latex`, `Plain`

Each format parser converts the raw bytes of its input into the same `Block` stream (headings + elements), which `SectionBuilder` folds into the nested section tree.

## Roadmap

- [x] Multi-format parsing (Markdown, LaTeX, PDF, DOCX, plain text)
- [x] Nested section model with page tracking
- [x] Typed elements (text, table, image, code, equation)
- [ ] Chunk config (section vs token strategy, max tokens, overlap)
- [ ] JSON output (`chunk --format`, `inspect --json`)
- [ ] `--output` file support
- [ ] Real chunking implementation (the `chunk` command currently just prints the parsed document)

## Development

```bash
cargo build
cargo test
cargo clippy --all-targets
```

The project uses a `nix` dev shell (`shell.nix`, `.envrc`) for reproducible dependencies.

## License

Apache-2.0 (see `LICENSE`).
