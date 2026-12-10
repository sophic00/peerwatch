//! Normative v3 error codes (`docs/spec/errors.md`).

pub use pw_wire::errors::{ByeCode, RelayErrorCode, WireError};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Local-only error codes (`L_*`, codes 100..599, never sent on wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u16)]
pub enum LocalErrorCode {
    PlayerInit = 100,
    PlayerCodecUnsupported = 101,
    PlayerAppendRejected = 102,
    PlayerQuota = 103,
    PlayerDecode = 104,
    PlayerSeekFailed = 105,
    PlayerAutoplayBlocked = 108,
    PlayerAppendTimeout = 109,

    StoreIo = 200,
    StoreQuota = 201,
    StoreCorrupt = 202,
    StoreScrubFailed = 203,
    StoreUnavailable = 204,

    MediaNoFfmpeg = 300,
    MediaProbeFailed = 301,
    MediaUnsupportedCodec = 302,
    MediaEncoderFailed = 303,
    MediaBoxTooLarge = 304,
    MediaNoKeyframes = 305,
    MediaUnderrun = 306,
    MediaTimeout = 307,
    MediaMoovMissing = 308,

    NetNoTurn = 400,
    NetIceFailed = 401,
    NetStunUnreachable = 402,
    NetRelayUnreachable = 403,
    NetDataChannelFailed = 404,

    PlatformNoMse = 500,
    PlatformNoOpfs = 501,
    PlatformNoWorker = 502,
    PlatformBackground = 503,
    PlatformXdg = 504,
}

/// Rich in-process disconnect reason distinguishing transport failure from `BYE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisconnectReason {
    Bye(ByeCode),
    IceFailed,
    ConsentExpired,
    ChannelClosed,
    LocalShutdown,
}

/// Core protocol and validation errors.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error("bitmap decoding failed: {0}")]
    InvalidBitmap(&'static str),
    #[error("collaborative-only action rejected in democratic room")]
    ModeMismatch,
}
