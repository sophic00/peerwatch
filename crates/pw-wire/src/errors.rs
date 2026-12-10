//! Normative v3 wire and relay error codes (`docs/spec/errors.md`).

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Protocol disconnect codes carried in `BYE` (`PW_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u16)]
pub enum ByeCode {
    Normal = 0,
    VersionMismatch = 1,
    UnsupportedMessage = 2,
    AuthFailed = 3,
    Banned = 4,
    NotInvited = 5,
    RoomFull = 6,
    ProtocolViolation = 7,
    AuthorityViolation = 8,
    RateLimited = 9,
    EnvelopeTooLarge = 10,
    CborInvalid = 11,
    Timeout = 12,
    HostLost = 13,
    StreamReplaced = 14,
    ModeMismatch = 15,
    Internal = 16,
    GovernanceFault = 17,
}

/// Nonpersistent signaling relay error codes (`RL_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u16)]
pub enum RelayErrorCode {
    Ok = 0,
    BadFrame = 1,
    UnknownMessage = 2,
    FrameTooLarge = 3,
    ChannelFull = 4,
    ChannelQuota = 5,
    AliasTaken = 6,
    NotSubscribed = 7,
    NoSuchAlias = 8,
    BytesExceeded = 9,
    RateLimited = 10,
    IdleTimeout = 11,
    ShuttingDown = 12,
    Unauthorized = 13,
}

/// Wire framing, bounds, and block integrity verification errors.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WireError {
    #[error("invalid block index {block} for segment with {block_count} blocks")]
    BlockOutOfRange { block: u32, block_count: u32 },
    #[error("block byte length mismatch: expected {expected} bytes, got {actual}")]
    BlockLengthMismatch { expected: usize, actual: usize },
    #[error("merkle proof verification failed")]
    InvalidMerkleProof,
}
