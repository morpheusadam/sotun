//! One error type for the crate. The HTTP door never turns provider trouble into an error:
//! only an unknown task or a broken task file reaches the caller as an `Err`.

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("unknown task `{0}`")]
    UnknownTask(String),
    #[error("task file {file}: {msg}")]
    TaskFile { file: String, msg: String },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, LlmError>;
