use clap::Parser;

use self::cli::{Cli, Commands};
use self::parser::error::ParserError;
use self::parser::match_parser;

mod cli;
mod models;
mod parser;

fn main() -> Result<(), ParserError> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Chunk(args) => {
            let document = match_parser(&args.input).parse(&args.input)?;
            println!("{document}");
        }
        Commands::Inspect(args) => {
            let document = match_parser(&args.input).parse(&args.input)?;
            for section in &document.structure {
                println!("{}", document.display_section(section));
            }
        }
    }

    Ok(())
}
