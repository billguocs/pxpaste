pub mod ai_tasks;
pub mod annotation;
pub mod compositor;
pub mod document;
pub mod geometry;
pub mod pin;
pub mod settings;
pub mod storage;
pub mod sync;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("invalid selection or empty region")]
    EmptySelection,
    #[error("document not found: {0}")]
    DocumentNotFound(String),
    #[error("pin not found: {0}")]
    PinNotFound(String),
    #[error("pin group not found: {0}")]
    GroupNotFound(String),
    #[error("no closed pin available to restore in group: {0}")]
    NoClosedPin(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("image error: {0}")]
    Image(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type CoreResult<T> = Result<T, CoreError>;
