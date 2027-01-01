//! Errors. None of them carries text, an address or a header from upstream, so they are safe to log and to show.
use std::time::Duration;

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum SourceError {
    #[error("no answer")]
    Unreachable,
    #[error("no answer in time")]
    TimedOut,
    #[error("answered with something unusable")]
    Nonsense,
    #[error("answered with status {0}")]
    Refused(u16),
    #[error("asked us to slow down")]
    SlowDown(Option<Duration>),
    #[error("did not accept the sign-in")]
    SignInRefused,
    #[error("has no password yet")]
    NoPassword,
    #[error("has no key yet")]
    NoKey,
    #[error("left alone for a moment after errors")]
    Paused,
    #[error("does not know this title")]
    NotFound,
}

impl SourceError {
    /// Whether trying again soon may help.
    pub fn is_passing(&self) -> bool {
        match self {
            Self::Unreachable | Self::TimedOut | Self::SlowDown(_) => true,
            Self::Refused(status) => *status >= 500,
            Self::Nonsense
            | Self::SignInRefused
            | Self::NoPassword
            | Self::NoKey
            | Self::Paused
            | Self::NotFound => false,
        }
    }
}

pub type SourceResult<T> = Result<T, SourceError>;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("store: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("store holds something unreadable: {0}")]
    Json(#[from] serde_json::Error),
    #[error("store: {0}")]
    Io(#[from] std::io::Error),
}

pub type StoreResult<T> = Result<T, StoreError>;

/// What a request can end in, besides an answer.
#[derive(Debug, thiserror::Error)]
pub enum PageError {
    #[error("unknown device")]
    UnknownDevice,
    /// Also for a profile of another household: the difference is nobody's business.
    #[error("unknown profile")]
    UnknownProfile,
    #[error("profile is locked")]
    LockedProfile,
    #[error("unknown title")]
    UnknownTitle,
    #[error("unknown word")]
    UnknownWord,
    #[error("unknown channel")]
    UnknownChannel,
    #[error("unknown play session")]
    UnknownPlay,
    #[error("unknown image")]
    UnknownImage,
    #[error("nothing to show yet")]
    NotReady,
    /// Temporary upstream refusal with a recommended retry delay.
    #[error("nothing to show yet")]
    NotReadyAfter(Duration),
    #[error("not available yet")]
    NotAvailable,
    #[error("not a valid request")]
    BadRequest,
    #[error("wrong code")]
    WrongCode,
    #[error("too many devices")]
    TooManyDevices,
    #[error("a search is already running for this household")]
    SearchBusy,
    #[error("subtitle does not match this title")]
    WrongSubtitle,
    /// With how long to wait.
    #[error("too many requests")]
    TooManyRequests(Duration),
    #[error(transparent)]
    Store(#[from] StoreError),
}

pub type PageResult<T> = Result<T, PageError>;
