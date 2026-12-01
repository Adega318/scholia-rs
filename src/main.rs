use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use clap::Parser;

use self::cli::{Cli, Commands};
use self::models::{Document, DocumentFormat};
use self::parser::error::ParserError;
use self::parser::{detect_format, match_parser};

mod cli;
mod models;
mod parser;

/// Read and parse `input` (`-` for stdin). An explicit format wins over the
/// one detected from the file extension; stdin defaults to plain text.
fn load(input: &Path, format: Option<DocumentFormat>) -> Result<Document, ParserError> {
    let (name, data) = if input == Path::new("-") {
        let mut data = Vec::new();
        std::io::stdin().read_to_end(&mut data)?;
        ("stdin".to_owned(), data)
    } else {
        let name = input
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("document")
            .to_owned();
        (name, std::fs::read(input)?)
    };
    let format = format.unwrap_or_else(|| detect_format(input));
    match_parser(format).parse(name, &data)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let (input, format) = cli.command.input();

    let document = match load(input, format) {
        Ok(document) => document,
        Err(error) => {
            eprintln!("scholia: {}: {error}", input.display());
            return ExitCode::FAILURE;
        }
    };

    match cli.command {
        Commands::Chunk(_) => print!("{document}"),
        Commands::Inspect(_) => {
            for section in &document.structure {
                print!("{section}");
            }
        }
    }
    ExitCode::SUCCESS
}
