use clap::Parser;

use self::cli::{Cli, Commands};
use self::parser::Parser as _;
use self::parser::error::ParserError;
use self::parser::pdf::PdfParser;

mod cli;
mod models;
mod parser;

fn main() -> Result<(), ParserError> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Chunk(args) => {
            let document = PdfParser::parse(&args.input)?;
            println!("chunk: {:?}", document);
        }
        Commands::Inspect(args) => {
            let structure = PdfParser::structure(&args.input)?;
            println!("inspect: {:?}", structure);
        }
    }

    Ok(())
}
