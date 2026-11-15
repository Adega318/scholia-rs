use std::path::Path;

use crate::models::{Document, Structure};

use super::Parser;
use super::error::ParserError;

struct PlainParser;

impl Parser for PlainParser {
    fn parse(path: &Path) -> Result<Document, ParserError> {
        todo!()
    }

    fn structure(path: &Path) -> Result<Structure, ParserError> {
        todo!()
    }
}
