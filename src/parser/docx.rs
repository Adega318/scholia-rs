use std::path::Path;

use crate::models::{Document, Structure};

use super::Parser;
use super::error::ParserError;

pub struct DocxParser;

impl Parser for DocxParser {
    fn parse(&self, path: &Path) -> Result<Document, ParserError> {
        todo!()
    }

    fn structure(&self, path: &Path) -> Result<Structure, ParserError> {
        todo!()
    }
}
