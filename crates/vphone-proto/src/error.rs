//! Error type of the shared-memory wrappers.

use std::fmt;

/// Failure of an OS call or a protocol-level precondition.
#[derive(Debug)]
pub enum Error {
    /// The named object does not exist (yet). Normal for a runner that starts before the app.
    NotFound { name: String },
    /// An OS call failed.
    Os {
        op: &'static str,
        name: String,
        code: i32,
        message: String,
    },
    /// `publish` was given a buffer that is not exactly 512 x 1024 x 4 bytes.
    BadFrameSize { expected: usize, got: usize },
}

impl Error {
    /// True if this is [`Error::NotFound`].
    pub fn is_not_found(&self) -> bool {
        matches!(self, Error::NotFound { .. })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound { name } => write!(f, "{name} does not exist"),
            Error::Os {
                op,
                name,
                code,
                message,
            } => write!(f, "{op}({name}) failed: {message} (0x{code:08X})"),
            Error::BadFrameSize { expected, got } => {
                write!(f, "frame buffer is {got} bytes, expected {expected}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Result alias.
pub type Result<T> = std::result::Result<T, Error>;
