use std::path::Path;

use crate::models::{Document, Structure};

use self::error::ParserError;

pub mod docx;
pub mod error;
pub mod latex;
pub mod markdown;
pub mod pdf;
pub mod plain;

pub trait Parser {
    fn parse(path: &Path) -> Result<Document, ParserError>;

    fn structure(path: &Path) -> Result<Structure, ParserError>;
}
