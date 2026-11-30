use clap::Parser;

use self::cli::{Cli, Commands};
use self::parser::error::ParserError;
use self::parser::match_parser;

mod cli;
mod models;
mod parser;

fn main() -> Result<(), ParserError> {
    let cli = Cli::parse();

    let input = match &cli.command {
        Commands::Chunk(args) => &args.input,
        Commands::Inspect(args) => &args.input,
    };
    let document = match_parser(input).parse(input)?;

    match cli.command {
        Commands::Chunk(_) => println!("{document}"),
        Commands::Inspect(_) => {
            for section in &document.structure {
                println!("{section}");
            }
        }
    }

    Ok(())
}
