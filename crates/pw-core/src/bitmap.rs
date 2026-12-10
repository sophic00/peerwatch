//! Compact `RAW` / `RLE` segment availability bitmaps (`docs/spec/protocol.md §6.7`).
//!
//! For a 2-hour movie (~1,800 segments), raw encoding is 226 bytes worst case
//! and RLE encoding is 8 bytes for a complete seeder.

use serde::{Deserialize, Serialize};

use crate::errors::CoreError;

/// Maximum wire bytes allowed for a single `AVAILABILITY` bitmap (4 KiB).
pub const MAX_BITMAP_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BitmapEncoding {
    Raw,
    Rle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentBitmap {
    pub encoding: BitmapEncoding,
    pub total_bits: u32,
    pub data: Vec<u8>,
}

impl SegmentBitmap {
    /// Encode a slice of booleans using whichever of `Raw` or `Rle` is smaller.
    #[must_use]
    pub fn encode(bits: &[bool]) -> Self {
        let total_bits = u32::try_from(bits.len()).unwrap_or(u32::MAX);
        let raw = encode_raw(bits);
        let rle = encode_rle(bits);
        if rle.len() < raw.len() {
            Self {
                encoding: BitmapEncoding::Rle,
                total_bits,
                data: rle,
            }
        } else {
            Self {
                encoding: BitmapEncoding::Raw,
                total_bits,
                data: raw,
            }
        }
    }

    /// Decode and validate bounds before allocating.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidBitmap`] if the wire payload exceeds
    /// [`MAX_BITMAP_BYTES`], `total_bits` exceeds `max_segments`, or the
    /// `RAW` / `RLE` payload is malformed or out of bounds.
    pub fn decode(&self, max_segments: u32) -> Result<Vec<bool>, CoreError> {
        if self.data.len() > MAX_BITMAP_BYTES {
            return Err(CoreError::InvalidBitmap("bitmap exceeds 4 KiB wire cap"));
        }
        if self.total_bits > max_segments {
            return Err(CoreError::InvalidBitmap("total_bits exceeds limit"));
        }
        let n = usize::try_from(self.total_bits)
            .map_err(|_| CoreError::InvalidBitmap("total_bits exceeds usize"))?;
        match self.encoding {
            BitmapEncoding::Raw => {
                let expected = n.div_ceil(8);
                if self.data.len() != expected {
                    return Err(CoreError::InvalidBitmap("raw bitmap length mismatch"));
                }
                let mut out = Vec::with_capacity(n);
                for &byte in &self.data {
                    let mut mask = 1u8;
                    for _ in 0..8 {
                        if out.len() == n {
                            break;
                        }
                        out.push((byte & mask) != 0);
                        mask = mask.wrapping_shl(1);
                    }
                }
                Ok(out)
            }
            BitmapEncoding::Rle => {
                let (chunks, rem) = self.data.as_chunks::<8>();
                if !rem.is_empty() {
                    return Err(CoreError::InvalidBitmap("rle payload not 8-byte aligned"));
                }
                let mut out = vec![false; n];
                let mut prev_end = 0usize;
                for &[b0, b1, b2, b3, b4, b5, b6, b7] in chunks {
                    let start = usize::try_from(u32::from_be_bytes([b0, b1, b2, b3]))
                        .map_err(|_| CoreError::InvalidBitmap("rle start exceeds usize"))?;
                    let len = usize::try_from(u32::from_be_bytes([b4, b5, b6, b7]))
                        .map_err(|_| CoreError::InvalidBitmap("rle len exceeds usize"))?;
                    if len == 0 || start < prev_end {
                        return Err(CoreError::InvalidBitmap("unsorted or empty rle run"));
                    }
                    let end = start
                        .checked_add(len)
                        .ok_or(CoreError::InvalidBitmap("rle run overflow"))?;
                    let Some(slice) = out.get_mut(start..end) else {
                        return Err(CoreError::InvalidBitmap("rle run out of bounds"));
                    };
                    slice.fill(true);
                    prev_end = end;
                }
                Ok(out)
            }
        }
    }
}

fn encode_raw(bits: &[bool]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bits.len().div_ceil(8));
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        let mut mask = 1u8;
        for &bit in chunk {
            if bit {
                byte |= mask;
            }
            mask = mask.wrapping_shl(1);
        }
        out.push(byte);
    }
    out
}

fn encode_rle(bits: &[bool]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut run_start: Option<usize> = None;

    for (idx, &bit) in bits.iter().enumerate() {
        match (run_start, bit) {
            (None, true) => run_start = Some(idx),
            (Some(start), false) => {
                push_rle_run(&mut out, start, idx);
                run_start = None;
            }
            _ => {}
        }
    }
    if let Some(start) = run_start {
        push_rle_run(&mut out, start, bits.len());
    }
    out
}

fn push_rle_run(out: &mut Vec<u8>, start: usize, end: usize) {
    let start_u32 = u32::try_from(start).unwrap_or(u32::MAX);
    let len_u32 = u32::try_from(end.saturating_sub(start)).unwrap_or(u32::MAX);
    out.extend_from_slice(&start_u32.to_be_bytes());
    out.extend_from_slice(&len_u32.to_be_bytes());
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn complete_two_hour_movie_compresses_to_8_bytes() {
        let bits = vec![true; 1_801];
        let encoded = SegmentBitmap::encode(&bits);
        assert_eq!(encoded.encoding, BitmapEncoding::Rle);
        assert_eq!(encoded.data.len(), 8);
        assert_eq!(encoded.decode(2_000).unwrap(), bits);
    }

    #[test]
    fn checkerboard_falls_back_to_compact_raw_226_bytes() {
        let bits: Vec<bool> = (0..1_801).map(|i| i % 2 == 0).collect();
        let encoded = SegmentBitmap::encode(&bits);
        assert_eq!(encoded.encoding, BitmapEncoding::Raw);
        assert_eq!(encoded.data.len(), 226);
        assert_eq!(encoded.decode(2_000).unwrap(), bits);
    }
}
