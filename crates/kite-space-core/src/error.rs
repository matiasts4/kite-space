use serde::Serialize;
use serde_json::Value;
use std::fmt;

/// Deterministic CLI exit codes defined in SPEC.md §7.
pub const EXIT_OK: i32 = 0;
pub const EXIT_INTERNAL: i32 = 1;
pub const EXIT_INVALID_INPUT: i32 = 2;
pub const EXIT_CONFLICT: i32 = 3;
pub const EXIT_UNSUPPORTED_ENV: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidInput,
    PathRejected,
    NotAGitRepo,
    UnsupportedEnvironment,
    NotFound,
    Conflict,
    OverlapConflict,
    MissingEvidence,
    DirtyTarget,
    GitError,
    StorageError,
    IoError,
}

impl ErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::PathRejected => "path_rejected",
            Self::NotAGitRepo => "not_a_git_repo",
            Self::UnsupportedEnvironment => "unsupported_environment",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::OverlapConflict => "overlap_conflict",
            Self::MissingEvidence => "missing_evidence",
            Self::DirtyTarget => "dirty_target",
            Self::GitError => "git_error",
            Self::StorageError => "storage_error",
            Self::IoError => "io_error",
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidInput | Self::PathRejected | Self::MissingEvidence | Self::NotFound => {
                EXIT_INVALID_INPUT
            }
            Self::Conflict | Self::OverlapConflict | Self::DirtyTarget => EXIT_CONFLICT,
            Self::NotAGitRepo | Self::UnsupportedEnvironment => EXIT_UNSUPPORTED_ENV,
            Self::GitError | Self::StorageError | Self::IoError => EXIT_INTERNAL,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SpaceError {
    pub code: ErrorCode,
    pub message: String,
    pub details: Option<Value>,
}

impl SpaceError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, msg)
    }

    pub fn path_rejected(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::PathRejected, msg)
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, msg)
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, msg)
    }

    pub fn git(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::GitError, msg)
    }

    pub fn exit_code(&self) -> i32 {
        self.code.exit_code()
    }
}

impl fmt::Display for SpaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for SpaceError {}

impl From<std::io::Error> for SpaceError {
    fn from(err: std::io::Error) -> Self {
        Self::new(ErrorCode::IoError, err.to_string())
    }
}

impl From<rusqlite::Error> for SpaceError {
    fn from(err: rusqlite::Error) -> Self {
        Self::new(ErrorCode::StorageError, err.to_string())
    }
}

impl From<serde_json::Error> for SpaceError {
    fn from(err: serde_json::Error) -> Self {
        Self::new(ErrorCode::StorageError, err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, SpaceError>;
