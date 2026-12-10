//! Compile-time typestates and distinct clock-domain newtypes.
//!
//! Enforces trust boundaries at the Rust type level:
//! - [`MonotonicMs`] vs [`UnixMs`] prevents mixing local monotonic timestamps
//!   with wire-serialized wall-clock timestamps.
//! - [`UnverifiedBlock`] -> [`VerifiedBlock`] ensures untrusted network bytes
//!   cannot enter storage or playback without passing size + Merkle proof checks.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::errors::WireError;
use crate::merkle::{hash_block, verify_block_proof};
use crate::types::{Hash32, SegmentEntry, StreamId};

/// Local monotonic clock timestamp in milliseconds.
///
/// Intentionally does not implement `Serialize`, `Deserialize`, or conversions
/// from [`UnixMs`] so local scheduler/sync clocks cannot leak onto the wire or
/// be confused with wall-clock timestamps:
///
/// ```compile_fail
/// use pw_wire::typestate::{MonotonicMs, UnixMs};
///
/// fn accepts_unix(_ts: UnixMs) {}
///
/// let mono = MonotonicMs::new(1_000);
/// accepts_unix(mono);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct MonotonicMs(u64);

impl MonotonicMs {
    /// Wrap a monotonic millisecond timestamp.
    #[must_use]
    pub const fn new(ms: u64) -> Self {
        Self(ms)
    }

    /// Unwrap the raw millisecond count.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Saturating addition of a duration in milliseconds.
    #[must_use]
    pub const fn saturating_add(self, delta_ms: u64) -> Self {
        Self(self.0.saturating_add(delta_ms))
    }

    /// Saturating elapsed duration since `earlier`.
    #[must_use]
    pub const fn saturating_sub(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }

    /// Checked addition of a duration in milliseconds.
    #[must_use]
    pub const fn checked_add(self, delta_ms: u64) -> Option<Self> {
        match self.0.checked_add(delta_ms) {
            Some(ms) => Some(Self(ms)),
            None => None,
        }
    }

    /// Checked elapsed duration since `earlier`.
    #[must_use]
    pub const fn checked_sub(self, earlier: Self) -> Option<u64> {
        self.0.checked_sub(earlier.0)
    }
}

/// Wall-clock Unix epoch timestamp in milliseconds for signed wire records.
///
/// Cannot be implicitly mixed with [`MonotonicMs`].
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct UnixMs(u64);

impl UnixMs {
    /// Wrap a Unix epoch millisecond timestamp.
    #[must_use]
    pub const fn new(ms: u64) -> Self {
        Self(ms)
    }

    /// Unwrap the raw millisecond count.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Saturating addition of a duration in milliseconds.
    #[must_use]
    pub const fn saturating_add(self, delta_ms: u64) -> Self {
        Self(self.0.saturating_add(delta_ms))
    }

    /// Saturating elapsed duration since `earlier`.
    #[must_use]
    pub const fn saturating_sub(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }

    /// Checked addition of a duration in milliseconds.
    #[must_use]
    pub const fn checked_add(self, delta_ms: u64) -> Option<Self> {
        match self.0.checked_add(delta_ms) {
            Some(ms) => Some(Self(ms)),
            None => None,
        }
    }

    /// Checked elapsed duration since `earlier`.
    #[must_use]
    pub const fn checked_sub(self, earlier: Self) -> Option<u64> {
        self.0.checked_sub(earlier.0)
    }
}

/// Network-received block awaiting exact length and Merkle proof verification.
///
/// Cannot be passed where a [`VerifiedBlock`] is required:
///
/// ```compile_fail
/// use bytes::Bytes;
/// use pw_wire::types::StreamId;
/// use pw_wire::typestate::{UnverifiedBlock, VerifiedBlock};
///
/// fn store_verified(_block: VerifiedBlock) {}
///
/// let raw = UnverifiedBlock::new(StreamId([0; 16]), 1, 0, Bytes::from_static(b"abc"), Vec::new());
/// store_verified(raw);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnverifiedBlock {
    stream_id: StreamId,
    seg_index: u32,
    block_index: u32,
    bytes: Bytes,
    proof: Vec<Hash32>,
}

impl UnverifiedBlock {
    /// Wrap untrusted block bytes and their sibling Merkle proof for verification.
    #[must_use]
    pub fn new(
        stream_id: StreamId,
        seg_index: u32,
        block_index: u32,
        bytes: Bytes,
        proof: Vec<Hash32>,
    ) -> Self {
        Self {
            stream_id,
            seg_index,
            block_index,
            bytes,
            proof,
        }
    }

    /// Target stream identifier.
    #[must_use]
    pub const fn stream_id(&self) -> StreamId {
        self.stream_id
    }

    /// Segment index within the stream.
    #[must_use]
    pub const fn seg_index(&self) -> u32 {
        self.seg_index
    }

    /// Block index within the segment.
    #[must_use]
    pub const fn block_index(&self) -> u32 {
        self.block_index
    }

    /// Unverified payload byte length.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    /// Sibling Merkle proof hashes.
    #[must_use]
    pub fn proof(&self) -> &[Hash32] {
        &self.proof
    }

    /// Verify exact expected block length and Merkle proof against `entry`.
    ///
    /// # Errors
    ///
    /// Returns [`WireError::BlockOutOfRange`] if `block_index` exceeds the
    /// segment's block count, [`WireError::BlockLengthMismatch`] if payload
    /// length disagrees with [`SegmentEntry::expected_block_len`], or
    /// [`WireError::InvalidMerkleProof`] if Merkle verification fails.
    pub fn verify(self, entry: &SegmentEntry) -> Result<VerifiedBlock, WireError> {
        let block_count = entry.block_count();
        let Some(expected_len) = entry.expected_block_len(self.block_index) else {
            return Err(WireError::BlockOutOfRange {
                block: self.block_index,
                block_count,
            });
        };

        if self.bytes.len() != expected_len {
            return Err(WireError::BlockLengthMismatch {
                expected: expected_len,
                actual: self.bytes.len(),
            });
        }

        let Ok(block_idx_usize) = usize::try_from(self.block_index) else {
            return Err(WireError::BlockOutOfRange {
                block: self.block_index,
                block_count,
            });
        };
        let Ok(block_count_usize) = usize::try_from(block_count) else {
            return Err(WireError::BlockOutOfRange {
                block: self.block_index,
                block_count,
            });
        };

        if !verify_block_proof(
            &self.bytes,
            block_idx_usize,
            block_count_usize,
            &self.proof,
            &entry.segment_root,
        ) {
            return Err(WireError::InvalidMerkleProof);
        }

        let leaf_hash = hash_block(&self.bytes);
        Ok(VerifiedBlock {
            stream_id: self.stream_id,
            seg_index: self.seg_index,
            block_index: self.block_index,
            bytes: self.bytes,
            leaf_hash,
        })
    }
}

/// Block whose exact byte length and Merkle proof against `segment_root` have
/// been verified.
///
/// Fields are private and there is no public constructor, so a [`VerifiedBlock`]
/// can only be obtained via [`UnverifiedBlock::verify`]:
///
/// ```compile_fail
/// use bytes::Bytes;
/// use pw_wire::types::StreamId;
/// use pw_wire::typestate::VerifiedBlock;
///
/// let _forged = VerifiedBlock {
///     stream_id: StreamId([0; 16]),
///     seg_index: 1,
///     block_index: 0,
///     bytes: Bytes::from_static(b"forged"),
///     leaf_hash: [0; 32],
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBlock {
    stream_id: StreamId,
    seg_index: u32,
    block_index: u32,
    bytes: Bytes,
    leaf_hash: Hash32,
}

impl VerifiedBlock {
    /// Verified stream identifier.
    #[must_use]
    pub const fn stream_id(&self) -> StreamId {
        self.stream_id
    }

    /// Verified segment index.
    #[must_use]
    pub const fn seg_index(&self) -> u32 {
        self.seg_index
    }

    /// Verified block index within the segment.
    #[must_use]
    pub const fn block_index(&self) -> u32 {
        self.block_index
    }

    /// Borrow verified payload bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Borrow the underlying zero-copy [`Bytes`] handle.
    #[must_use]
    pub const fn bytes(&self) -> &Bytes {
        &self.bytes
    }

    /// BLAKE3 leaf hash (`pw-block-v3`) for persistence alongside the segment.
    #[must_use]
    pub const fn leaf_hash(&self) -> &Hash32 {
        &self.leaf_hash
    }

    /// Consume the wrapper and take ownership of the verified [`Bytes`].
    #[must_use]
    pub fn into_bytes(self) -> Bytes {
        self.bytes
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::merkle::{build_proof, compute_segment_root, hash_block};
    use crate::types::BLOCK_SIZE;

    #[test]
    fn clock_newtypes_support_checked_and_saturating_math() {
        let t0 = MonotonicMs::new(1_000);
        let t1 = t0.saturating_add(500);
        assert_eq!(t1.as_u64(), 1_500);
        assert_eq!(t1.saturating_sub(t0), 500);
        assert_eq!(t0.checked_sub(t1), None);
        assert_eq!(MonotonicMs::new(u64::MAX).checked_add(1), None);

        let u0 = UnixMs::new(2_000);
        let u1 = u0.checked_add(250).expect("no overflow");
        assert_eq!(u1.checked_sub(u0), Some(250));
        assert_eq!(u0.saturating_sub(u1), 0);
    }

    #[test]
    fn block_typestate_verifies_valid_and_rejects_invalid_inputs() {
        let b0 = vec![0x11u8; BLOCK_SIZE];
        let b1 = vec![0x22u8; 777];
        let mut full = Vec::with_capacity(b0.len() + b1.len());
        full.extend_from_slice(&b0);
        full.extend_from_slice(&b1);

        let leaves = vec![hash_block(&b0), hash_block(&b1)];
        let root = compute_segment_root(&leaves).expect("root");
        let entry = SegmentEntry {
            seg_index: 1,
            t_start_ms: 0,
            t_end_ms: 4_000,
            byte_len: u32::try_from(full.len()).expect("len fits u32"),
            segment_root: root,
        };
        let stream = StreamId([0x42; 16]);
        let proof1 = build_proof(&leaves, 1).expect("proof");

        // Valid verification succeeds.
        let unverified =
            UnverifiedBlock::new(stream, 1, 1, Bytes::copy_from_slice(&b1), proof1.clone());
        assert_eq!(unverified.byte_len(), 777);
        let verified = unverified.verify(&entry).expect("valid block");
        assert_eq!(verified.stream_id(), stream);
        assert_eq!(verified.seg_index(), 1);
        assert_eq!(verified.block_index(), 1);
        assert_eq!(verified.as_bytes(), b1.as_slice());
        assert_eq!(Some(verified.leaf_hash()), leaves.get(1));

        // Out-of-range block index fails.
        let oob = UnverifiedBlock::new(stream, 1, 2, Bytes::copy_from_slice(&b1), proof1.clone());
        assert_eq!(
            oob.verify(&entry),
            Err(WireError::BlockOutOfRange {
                block: 2,
                block_count: 2
            })
        );

        // Wrong length fails before Merkle check.
        let bad_len =
            UnverifiedBlock::new(stream, 1, 1, Bytes::from_static(b"short"), proof1.clone());
        assert_eq!(
            bad_len.verify(&entry),
            Err(WireError::BlockLengthMismatch {
                expected: 777,
                actual: 5
            })
        );

        // Tampered payload with matching length fails Merkle check.
        let mut tampered = b1;
        if let Some(first) = tampered.get_mut(0) {
            *first ^= 0xFF;
        }
        let bad_merkle = UnverifiedBlock::new(stream, 1, 1, Bytes::from(tampered), proof1);
        assert_eq!(
            bad_merkle.verify(&entry),
            Err(WireError::InvalidMerkleProof)
        );
    }
}
