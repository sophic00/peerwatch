//! Normative v3 wire and relay error codes (`docs/spec/errors.md`).

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::types::RoomId;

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
    #[error("wire frame size {actual} bytes exceeds maximum {max} bytes")]
    FrameTooLarge { actual: usize, max: usize },
    #[error("unexpected end of CBOR input")]
    CborUnexpectedEof,
    #[error("CBOR nesting depth exceeds maximum {max}")]
    CborDepthExceeded { max: usize },
    #[error("CBOR collection length {len} exceeds maximum {max}")]
    CborCollectionTooLarge { len: usize, max: usize },
    #[error("CBOR byte/text string length {len} exceeds maximum {max}")]
    CborStringTooLarge { len: usize, max: usize },
    #[error("non-canonical CBOR encoding: {reason}")]
    CborNonCanonical { reason: &'static str },
    #[error("invalid UTF-8 in CBOR text string")]
    CborInvalidUtf8,
    #[error("trailing bytes after CBOR root item: {remaining} byte(s)")]
    CborTrailingBytes { remaining: usize },
    #[error("CBOR serialization error: {0}")]
    CborEncode(String),
    #[error("CBOR deserialization error: {0}")]
    CborDecode(String),
    #[error("unsupported protocol version: expected {expected}, got {actual}")]
    UnsupportedVersion { expected: u32, actual: u32 },
    #[error(
        "invalid signed envelope flags ({flags:#x}): has_author={has_author}, has_sig={has_sig}"
    )]
    InvalidSignedFlags {
        flags: u64,
        has_author: bool,
        has_sig: bool,
    },
    #[error("invalid Ed25519 public key")]
    InvalidPublicKey,
    #[error("Ed25519 signature verification failed")]
    InvalidSignature,
    #[error("HMAC-SHA256 verification failed")]
    InvalidMac,
    #[error("X25519 shared secret is non-contributory")]
    NonContributoryKey,
    #[error("XChaCha20-Poly1305 encryption failed")]
    AeadEncryptFailed,
    #[error("XChaCha20-Poly1305 decryption or authentication failed")]
    AeadDecryptFailed,
    #[error("HKDF key derivation failed")]
    KeyDerivationFailed,
    #[error("signing keypair does not match body signer_pubkey")]
    SignerKeyMismatch,
    #[error("genesis-pinned room_id mismatch: expected {expected:?}, got {actual:?}")]
    GenesisRoomIdMismatch { expected: RoomId, actual: RoomId },
    #[error("envelope is unsigned or missing author/signature")]
    MissingSignature,
}

impl WireError {
    /// Map this wire error to the normative `BYE` disconnect code (`PW_*`).
    #[must_use]
    pub const fn bye_code(&self) -> ByeCode {
        match self {
            Self::FrameTooLarge { .. } => ByeCode::EnvelopeTooLarge,
            Self::UnsupportedVersion { .. } => ByeCode::VersionMismatch,
            Self::CborUnexpectedEof
            | Self::CborDepthExceeded { .. }
            | Self::CborCollectionTooLarge { .. }
            | Self::CborStringTooLarge { .. }
            | Self::CborNonCanonical { .. }
            | Self::CborInvalidUtf8
            | Self::CborTrailingBytes { .. }
            | Self::CborDecode(_) => ByeCode::CborInvalid,
            Self::InvalidPublicKey | Self::InvalidSignature | Self::InvalidMac => {
                ByeCode::AuthFailed
            }
            Self::InvalidSignedFlags { .. }
            | Self::BlockOutOfRange { .. }
            | Self::BlockLengthMismatch { .. }
            | Self::InvalidMerkleProof
            | Self::NonContributoryKey
            | Self::AeadDecryptFailed
            | Self::SignerKeyMismatch
            | Self::GenesisRoomIdMismatch { .. }
            | Self::MissingSignature => ByeCode::ProtocolViolation,
            Self::CborEncode(_) | Self::AeadEncryptFailed | Self::KeyDerivationFailed => {
                ByeCode::Internal
            }
        }
    }
}
