pub type Result<T> = std::result::Result<T, SyncError>;

const FILE_ERROR: &str = "File or data error; check permissions and available disk space.";

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("{0}")]
    Message(String),
    #[error("{FILE_ERROR}")]
    Io(#[from] std::io::Error),
    #[error("{FILE_ERROR}")]
    Json(#[from] serde_json::Error),
    #[error("{FILE_ERROR}")]
    Plist(#[from] plist::Error),
}

impl SyncError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    pub(crate) fn recoverable_export_error(&self) -> bool {
        matches!(self, Self::Message(_))
    }
}
