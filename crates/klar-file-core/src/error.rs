use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid name '{0}'")]
    InvalidName(String),

    #[error("already exists: {0}")]
    AlreadyExists(PathBuf),

    #[error("cannot copy or move a directory into itself")]
    CopyIntoSelf,

    #[error("unsupported file type: {0}")]
    UnsupportedFileType(PathBuf),

    #[error("too many name collisions in '{0}'")]
    NameCollisionLimit(PathBuf),

    #[error("trash error: {0}")]
    Trash(String),

    #[error("config error: {0}")]
    Config(String),

    #[error("archive error: {0}")]
    Archive(String),

    #[error("failed to open '{path}': {source}")]
    Open {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}
