use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no Savant drive at {} (run `savant init` first)", .0.display())]
    NotADrive(PathBuf),

    /// Also returned for paths the caller isn't allowed to see, so hidden folders can't be probed.
    #[error("not found: {0}")]
    NotFound(String),

    #[error("invalid path {path:?}: {reason}")]
    InvalidPath { path: String, reason: &'static str },

    #[error("{0} is a folder")]
    IsAFolder(String),

    #[error("{0} is not a folder")]
    NotAFolder(String),

    #[error("{0} has no readable text — use get_original for the file itself")]
    NoText(String),

    /// A linked file whose text is made in the background (a transcript) and isn't there yet.
    #[error("{0}")]
    NotReadYet(String),

    #[error("unknown vault {0:?}")]
    UnknownVault(String),

    #[error("unknown AI app {0:?} (add it with `savant client add`)")]
    UnknownClient(String),

    #[error("invalid settings: {0}")]
    Config(String),

    #[error("invalid search pattern: {0}")]
    Pattern(String),

    #[error("{0}")]
    Import(String),

    /// About something read live from a service (it isn't a file in the drive), or the service's
    /// answer when it couldn't be read.
    #[error("{0}")]
    Live(String),

    /// An AI app asked to write where it may not (see [`crate::notes`]).
    #[error("{0}")]
    NotAllowed(String),

    /// The drive was locked or unplugged mid-way: nothing more is written (not even onto the disk underneath).
    #[error("your drive was locked or disconnected, so nothing more was saved")]
    Closed,

    #[error(transparent)]
    Io(#[from] std::io::Error),
}
