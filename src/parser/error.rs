use thiserror::Error;

#[derive(Debug, Error)]
pub enum ParserError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid UTF-8 in document: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),

    #[error("invalid {format} document: {message}")]
    Format {
        format: &'static str,
        message: String,
    },
}

impl ParserError {
    pub(crate) fn format(format: &'static str, message: impl std::fmt::Display) -> Self {
        Self::Format {
            format,
            message: message.to_string(),
        }
    }
}
