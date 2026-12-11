//! Deterministic RFC 8949 §4.2.1 canonical CBOR encoder and OOM-safe
//! pre-allocation validator (`docs/spec/protocol.md §1.1`).

use core::cmp::Ordering;
use core::fmt;

use bytes::Bytes;
use ciborium::Value;
use serde::de::{self, DeserializeOwned, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::errors::WireError;
use crate::types::{
    DEFAULT_MAX_ENVELOPE, MAX_CBOR_COLLECTION_LEN, MAX_CBOR_DEPTH, MAX_RELAY_FRAME,
};

/// Canonical IEEE 754 binary16 quiet NaN encoding (`0xf9 0x7e 0x00`).
const CANONICAL_F16_NAN: u16 = 0x7e00;

/// Pre-allocation bounds enforced before deserializing any CBOR frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeLimits {
    /// Maximum total encoded frame size in bytes.
    pub max_bytes: usize,
    /// Maximum container/tag nesting depth (capped at [`MAX_CBOR_DEPTH`]).
    pub max_depth: usize,
    /// Maximum array item count or map pair count.
    pub max_collection_len: usize,
    /// Maximum byte string length in bytes.
    pub max_bytes_len: usize,
    /// Maximum UTF-8 text string length in bytes.
    pub max_text_len: usize,
}

impl DecodeLimits {
    /// Default P2P `DataChannel` envelope limits (64 KiB, depth 16, len 4096).
    pub const DEFAULT: Self = Self::for_max_envelope(DEFAULT_MAX_ENVELOPE);

    /// Signaling relay frame limits (32 KiB, depth 16, len 4096).
    pub const RELAY: Self = Self::for_max_envelope(MAX_RELAY_FRAME);

    /// Construct limits for a negotiated maximum envelope size.
    #[must_use]
    pub const fn for_max_envelope(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            max_depth: MAX_CBOR_DEPTH,
            max_collection_len: MAX_CBOR_COLLECTION_LEN,
            max_bytes_len: max_bytes,
            max_text_len: max_bytes,
        }
    }
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Encode `value` into deterministic RFC 8949 §4.2.1 canonical CBOR bytes.
///
/// Enforces [`MAX_CBOR_DEPTH`] and [`MAX_CBOR_COLLECTION_LEN`] and rejects
/// duplicate CBOR map keys.
///
/// # Errors
///
/// Returns [`WireError::CborEncode`] if `serde` serialization fails, or
/// [`WireError::CborDepthExceeded`], [`WireError::CborCollectionTooLarge`], or
/// [`WireError::CborNonCanonical`] if canonical/structural limits are violated.
pub fn encode_canonical<T: Serialize>(value: &T) -> Result<Vec<u8>, WireError> {
    let cbor_val = Value::serialized(value).map_err(|e| WireError::CborEncode(e.to_string()))?;
    let mut out = Vec::new();
    encode_value(&cbor_val, 0, &mut out)?;
    Ok(out)
}

/// Encode `value` into canonical CBOR and enforce `out.len() <= max_bytes`.
///
/// # Errors
///
/// Propagates [`encode_canonical`] errors or returns [`WireError::FrameTooLarge`]
/// if the encoded payload exceeds `max_bytes`.
pub fn encode_canonical_bounded<T: Serialize>(
    value: &T,
    max_bytes: usize,
) -> Result<Vec<u8>, WireError> {
    let out = encode_canonical(value)?;
    if out.len() > max_bytes {
        return Err(WireError::FrameTooLarge {
            actual: out.len(),
            max: max_bytes,
        });
    }
    Ok(out)
}

/// Validate `bytes` as bounded RFC 8949 §4.2.1 canonical CBOR without
/// allocating heap memory.
///
/// Checks total frame length, nesting depth, definite-only lengths, shortest
/// integer/float encodings, valid UTF-8 text strings, strictly ascending
/// bytewise-sorted unique map keys, and absence of trailing bytes.
///
/// # Errors
///
/// Returns [`WireError`] describing the exact bounds, framing, or canonicality
/// violation.
#[allow(clippy::too_many_lines)]
pub fn validate_canonical(bytes: &[u8], limits: DecodeLimits) -> Result<(), WireError> {
    if bytes.len() > limits.max_bytes {
        return Err(WireError::FrameTooLarge {
            actual: bytes.len(),
            max: limits.max_bytes,
        });
    }
    if bytes.is_empty() {
        return Err(WireError::CborUnexpectedEof);
    }

    let max_depth = limits.max_depth.min(MAX_CBOR_DEPTH);
    let mut stack = [Frame::Tag; MAX_CBOR_DEPTH];
    let mut depth: usize = 0;
    let mut cursor: usize = 0;
    let mut need_root = true;

    while need_root || depth > 0 {
        let initial = read_u8(bytes, &mut cursor)?;
        let major = initial >> 5;
        let ai = initial & 0x1f;

        if matches!(ai, 28..=30) {
            return Err(WireError::CborNonCanonical {
                reason: "reserved additional info",
            });
        }
        if ai == 31 {
            return Err(WireError::CborNonCanonical {
                reason: "indefinite length or break not allowed",
            });
        }

        let mut leaf_complete = false;

        match major {
            0 | 1 => {
                let _ = read_canonical_arg(bytes, &mut cursor, ai)?;
                leaf_complete = true;
            }
            2 => {
                let arg = read_canonical_arg(bytes, &mut cursor, ai)?;
                let len = usize::try_from(arg).map_err(|_| WireError::CborStringTooLarge {
                    len: usize::MAX,
                    max: limits.max_bytes_len,
                })?;
                if len > limits.max_bytes_len {
                    return Err(WireError::CborStringTooLarge {
                        len,
                        max: limits.max_bytes_len,
                    });
                }
                let _ = read_slice(bytes, &mut cursor, len)?;
                leaf_complete = true;
            }
            3 => {
                let arg = read_canonical_arg(bytes, &mut cursor, ai)?;
                let len = usize::try_from(arg).map_err(|_| WireError::CborStringTooLarge {
                    len: usize::MAX,
                    max: limits.max_text_len,
                })?;
                if len > limits.max_text_len {
                    return Err(WireError::CborStringTooLarge {
                        len,
                        max: limits.max_text_len,
                    });
                }
                let slice = read_slice(bytes, &mut cursor, len)?;
                if core::str::from_utf8(slice).is_err() {
                    return Err(WireError::CborInvalidUtf8);
                }
                leaf_complete = true;
            }
            4 => {
                let arg = read_canonical_arg(bytes, &mut cursor, ai)?;
                let len = usize::try_from(arg).map_err(|_| WireError::CborCollectionTooLarge {
                    len: usize::MAX,
                    max: limits.max_collection_len,
                })?;
                if len > limits.max_collection_len {
                    return Err(WireError::CborCollectionTooLarge {
                        len,
                        max: limits.max_collection_len,
                    });
                }
                if depth >= max_depth {
                    return Err(WireError::CborDepthExceeded { max: max_depth });
                }
                let remaining = bytes.len().saturating_sub(cursor);
                if len > remaining {
                    return Err(WireError::CborUnexpectedEof);
                }
                if len == 0 {
                    leaf_complete = true;
                } else {
                    let slot = stack
                        .get_mut(depth)
                        .ok_or(WireError::CborDepthExceeded { max: max_depth })?;
                    *slot = Frame::Array { remaining: len };
                    depth = depth.saturating_add(1);
                }
            }
            5 => {
                let arg = read_canonical_arg(bytes, &mut cursor, ai)?;
                let len = usize::try_from(arg).map_err(|_| WireError::CborCollectionTooLarge {
                    len: usize::MAX,
                    max: limits.max_collection_len,
                })?;
                if len > limits.max_collection_len {
                    return Err(WireError::CborCollectionTooLarge {
                        len,
                        max: limits.max_collection_len,
                    });
                }
                if depth >= max_depth {
                    return Err(WireError::CborDepthExceeded { max: max_depth });
                }
                let min_bytes = len.checked_mul(2).ok_or(WireError::CborUnexpectedEof)?;
                let remaining = bytes.len().saturating_sub(cursor);
                if min_bytes > remaining {
                    return Err(WireError::CborUnexpectedEof);
                }
                if len == 0 {
                    leaf_complete = true;
                } else {
                    let slot = stack
                        .get_mut(depth)
                        .ok_or(WireError::CborDepthExceeded { max: max_depth })?;
                    *slot = Frame::Map {
                        remaining_pairs: len,
                        expecting_key: true,
                        key_start: cursor,
                        prev_key: None,
                    };
                    depth = depth.saturating_add(1);
                }
            }
            6 => {
                let _ = read_canonical_arg(bytes, &mut cursor, ai)?;
                if depth >= max_depth {
                    return Err(WireError::CborDepthExceeded { max: max_depth });
                }
                let slot = stack
                    .get_mut(depth)
                    .ok_or(WireError::CborDepthExceeded { max: max_depth })?;
                *slot = Frame::Tag;
                depth = depth.saturating_add(1);
            }
            7 => {
                validate_major7(bytes, &mut cursor, ai)?;
                leaf_complete = true;
            }
            _ => {
                return Err(WireError::CborNonCanonical {
                    reason: "invalid CBOR major type",
                });
            }
        }

        if !leaf_complete {
            continue;
        }

        while depth > 0 {
            let top_idx = depth.saturating_sub(1);
            let frame = stack.get_mut(top_idx).ok_or(WireError::CborUnexpectedEof)?;
            match frame {
                Frame::Tag => {
                    depth = top_idx;
                }
                Frame::Array { remaining } => {
                    *remaining = remaining.saturating_sub(1);
                    if *remaining == 0 {
                        depth = top_idx;
                    } else {
                        break;
                    }
                }
                Frame::Map {
                    remaining_pairs,
                    expecting_key,
                    key_start,
                    prev_key,
                } => {
                    if *expecting_key {
                        let curr_key = bytes
                            .get(*key_start..cursor)
                            .ok_or(WireError::CborUnexpectedEof)?;
                        if let Some((prev_start, prev_end)) = *prev_key {
                            let prev_slice = bytes
                                .get(prev_start..prev_end)
                                .ok_or(WireError::CborUnexpectedEof)?;
                            match prev_slice.cmp(curr_key) {
                                Ordering::Equal => {
                                    return Err(WireError::CborNonCanonical {
                                        reason: "duplicate map key",
                                    });
                                }
                                Ordering::Greater => {
                                    return Err(WireError::CborNonCanonical {
                                        reason: "unsorted map keys",
                                    });
                                }
                                Ordering::Less => {}
                            }
                        }
                        *prev_key = Some((*key_start, cursor));
                        *expecting_key = false;
                        break;
                    }
                    *remaining_pairs = remaining_pairs.saturating_sub(1);
                    if *remaining_pairs == 0 {
                        depth = top_idx;
                    } else {
                        *expecting_key = true;
                        *key_start = cursor;
                        break;
                    }
                }
            }
        }

        if depth == 0 {
            need_root = false;
        }
    }

    if cursor != bytes.len() {
        return Err(WireError::CborTrailingBytes {
            remaining: bytes.len().saturating_sub(cursor),
        });
    }

    Ok(())
}

/// Validate `bytes` against `limits` and decode `T` from canonical CBOR.
///
/// # Errors
///
/// Returns pre-allocation / canonicality errors from [`validate_canonical`]
/// before invoking `ciborium`, or [`WireError::CborDecode`] if `T` rejects the
/// validated CBOR structure.
pub fn decode_canonical<T: DeserializeOwned>(
    bytes: &[u8],
    limits: DecodeLimits,
) -> Result<T, WireError> {
    validate_canonical(bytes, limits)?;
    ciborium::de::from_reader(bytes).map_err(|e| WireError::CborDecode(e.to_string()))
}

/// Decode `T` using [`DecodeLimits::DEFAULT`].
///
/// # Errors
///
/// Propagates errors from [`decode_canonical`].
pub fn decode_canonical_default<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, WireError> {
    decode_canonical(bytes, DecodeLimits::DEFAULT)
}

#[derive(Clone, Copy)]
enum Frame {
    Array {
        remaining: usize,
    },
    Map {
        remaining_pairs: usize,
        expecting_key: bool,
        key_start: usize,
        prev_key: Option<(usize, usize)>,
    },
    Tag,
}

fn read_u8(bytes: &[u8], cursor: &mut usize) -> Result<u8, WireError> {
    let b = bytes
        .get(*cursor)
        .copied()
        .ok_or(WireError::CborUnexpectedEof)?;
    *cursor = cursor.saturating_add(1);
    Ok(b)
}

fn read_slice<'a>(bytes: &'a [u8], cursor: &mut usize, len: usize) -> Result<&'a [u8], WireError> {
    let end = cursor
        .checked_add(len)
        .ok_or(WireError::CborUnexpectedEof)?;
    let slice = bytes
        .get(*cursor..end)
        .ok_or(WireError::CborUnexpectedEof)?;
    *cursor = end;
    Ok(slice)
}

fn read_canonical_arg(bytes: &[u8], cursor: &mut usize, ai: u8) -> Result<u64, WireError> {
    match ai {
        0..=23 => Ok(u64::from(ai)),
        24 => {
            let v = read_u8(bytes, cursor)?;
            if v < 24 {
                return Err(WireError::CborNonCanonical {
                    reason: "non-minimal integer argument",
                });
            }
            Ok(u64::from(v))
        }
        25 => {
            let slice = read_slice(bytes, cursor, 2)?;
            let arr: [u8; 2] = slice.try_into().map_err(|_| WireError::CborUnexpectedEof)?;
            let v = u16::from_be_bytes(arr);
            if v < 256 {
                return Err(WireError::CborNonCanonical {
                    reason: "non-minimal integer argument",
                });
            }
            Ok(u64::from(v))
        }
        26 => {
            let slice = read_slice(bytes, cursor, 4)?;
            let arr: [u8; 4] = slice.try_into().map_err(|_| WireError::CborUnexpectedEof)?;
            let v = u32::from_be_bytes(arr);
            if v < 65_536 {
                return Err(WireError::CborNonCanonical {
                    reason: "non-minimal integer argument",
                });
            }
            Ok(u64::from(v))
        }
        27 => {
            let slice = read_slice(bytes, cursor, 8)?;
            let arr: [u8; 8] = slice.try_into().map_err(|_| WireError::CborUnexpectedEof)?;
            let v = u64::from_be_bytes(arr);
            if v < 4_294_967_296 {
                return Err(WireError::CborNonCanonical {
                    reason: "non-minimal integer argument",
                });
            }
            Ok(v)
        }
        _ => Err(WireError::CborNonCanonical {
            reason: "invalid additional info",
        }),
    }
}

fn validate_major7(bytes: &[u8], cursor: &mut usize, ai: u8) -> Result<(), WireError> {
    match ai {
        0..=23 => Ok(()),
        24 => {
            let v = read_u8(bytes, cursor)?;
            if v < 32 {
                return Err(WireError::CborNonCanonical {
                    reason: "non-minimal or reserved simple value",
                });
            }
            Ok(())
        }
        25 => {
            let slice = read_slice(bytes, cursor, 2)?;
            let arr: [u8; 2] = slice.try_into().map_err(|_| WireError::CborUnexpectedEof)?;
            let bits = u16::from_be_bytes(arr);
            if is_f16_nan(bits) && bits != CANONICAL_F16_NAN {
                return Err(WireError::CborNonCanonical {
                    reason: "non-canonical f16 NaN",
                });
            }
            Ok(())
        }
        26 => {
            let slice = read_slice(bytes, cursor, 4)?;
            let arr: [u8; 4] = slice.try_into().map_err(|_| WireError::CborUnexpectedEof)?;
            let v = f32::from_be_bytes(arr);
            if v.is_nan() {
                return Err(WireError::CborNonCanonical {
                    reason: "f32 NaN must use canonical f16 NaN",
                });
            }
            if f64_to_f16_bits_exact(f64::from(v)).is_some() {
                return Err(WireError::CborNonCanonical {
                    reason: "f32 float fits in f16",
                });
            }
            Ok(())
        }
        27 => {
            let slice = read_slice(bytes, cursor, 8)?;
            let arr: [u8; 8] = slice.try_into().map_err(|_| WireError::CborUnexpectedEof)?;
            let v = f64::from_be_bytes(arr);
            if v.is_nan() {
                return Err(WireError::CborNonCanonical {
                    reason: "f64 NaN must use canonical f16 NaN",
                });
            }
            if f64_to_f16_bits_exact(v).is_some() || f64_to_f32_bits_exact(v).is_some() {
                return Err(WireError::CborNonCanonical {
                    reason: "f64 float fits in shorter float",
                });
            }
            Ok(())
        }
        _ => Err(WireError::CborNonCanonical {
            reason: "invalid major 7 additional info",
        }),
    }
}

fn encode_value(value: &Value, depth: usize, out: &mut Vec<u8>) -> Result<(), WireError> {
    match value {
        Value::Integer(int) => encode_integer(i128::from(*int), out),
        Value::Bytes(bytes) => {
            let len = u64::try_from(bytes.len())
                .map_err(|_| WireError::CborEncode("byte string length overflows u64".into()))?;
            push_major_arg(2, len, out);
            out.extend_from_slice(bytes);
        }
        Value::Text(text) => {
            let len = u64::try_from(text.len())
                .map_err(|_| WireError::CborEncode("text string length overflows u64".into()))?;
            push_major_arg(3, len, out);
            out.extend_from_slice(text.as_bytes());
        }
        Value::Bool(b) => {
            out.push(if *b { 0xf5 } else { 0xf4 });
        }
        Value::Null => {
            out.push(0xf6);
        }
        Value::Float(f) => encode_float(*f, out),
        Value::Array(items) => {
            if depth >= MAX_CBOR_DEPTH {
                return Err(WireError::CborDepthExceeded {
                    max: MAX_CBOR_DEPTH,
                });
            }
            if items.len() > MAX_CBOR_COLLECTION_LEN {
                return Err(WireError::CborCollectionTooLarge {
                    len: items.len(),
                    max: MAX_CBOR_COLLECTION_LEN,
                });
            }
            let len = u64::try_from(items.len())
                .map_err(|_| WireError::CborEncode("array length overflows u64".into()))?;
            push_major_arg(4, len, out);
            let next_depth = depth.saturating_add(1);
            for item in items {
                encode_value(item, next_depth, out)?;
            }
        }
        Value::Map(entries) => {
            if depth >= MAX_CBOR_DEPTH {
                return Err(WireError::CborDepthExceeded {
                    max: MAX_CBOR_DEPTH,
                });
            }
            if entries.len() > MAX_CBOR_COLLECTION_LEN {
                return Err(WireError::CborCollectionTooLarge {
                    len: entries.len(),
                    max: MAX_CBOR_COLLECTION_LEN,
                });
            }
            let next_depth = depth.saturating_add(1);
            let mut encoded_pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                let mut k_bytes = Vec::new();
                encode_value(k, next_depth, &mut k_bytes)?;
                let mut v_bytes = Vec::new();
                encode_value(v, next_depth, &mut v_bytes)?;
                encoded_pairs.push((k_bytes, v_bytes));
            }
            encoded_pairs.sort_by(|a, b| a.0.cmp(&b.0));

            for pair in encoded_pairs.windows(2) {
                if let [prev, next] = pair
                    && prev.0 == next.0
                {
                    return Err(WireError::CborNonCanonical {
                        reason: "duplicate map key",
                    });
                }
            }

            let len = u64::try_from(encoded_pairs.len())
                .map_err(|_| WireError::CborEncode("map length overflows u64".into()))?;
            push_major_arg(5, len, out);
            for (k_bytes, v_bytes) in encoded_pairs {
                out.extend_from_slice(&k_bytes);
                out.extend_from_slice(&v_bytes);
            }
        }
        Value::Tag(tag, inner) => {
            if depth >= MAX_CBOR_DEPTH {
                return Err(WireError::CborDepthExceeded {
                    max: MAX_CBOR_DEPTH,
                });
            }
            push_major_arg(6, *tag, out);
            encode_value(inner, depth.saturating_add(1), out)?;
        }
        _ => {
            return Err(WireError::CborEncode("unsupported CBOR value".into()));
        }
    }
    Ok(())
}

fn encode_integer(n: i128, out: &mut Vec<u8>) {
    if n >= 0 {
        if let Ok(v) = u64::try_from(n) {
            push_major_arg(0, v, out);
        } else {
            push_bignum(2, n.to_be_bytes(), out);
        }
    } else {
        let inv = n ^ !0;
        if let Ok(v) = u64::try_from(inv) {
            push_major_arg(1, v, out);
        } else {
            push_bignum(3, inv.to_be_bytes(), out);
        }
    }
}

fn push_bignum(tag: u64, be_bytes: [u8; 16], out: &mut Vec<u8>) {
    let first_nonzero = be_bytes
        .iter()
        .position(|&b| b != 0)
        .unwrap_or(be_bytes.len());
    let significant = be_bytes.get(first_nonzero..).unwrap_or(&[]);
    push_major_arg(6, tag, out);
    push_major_arg(2, significant.len() as u64, out);
    out.extend_from_slice(significant);
}

fn encode_float(v: f64, out: &mut Vec<u8>) {
    if let Some(f16_bits) = f64_to_f16_bits_exact(v) {
        out.push(0xf9);
        out.extend_from_slice(&f16_bits.to_be_bytes());
    } else if let Some(f32_bits) = f64_to_f32_bits_exact(v) {
        out.push(0xfa);
        out.extend_from_slice(&f32_bits.to_be_bytes());
    } else {
        out.push(0xfb);
        out.extend_from_slice(&v.to_be_bytes());
    }
}

fn push_major_arg(major: u8, arg: u64, out: &mut Vec<u8>) {
    let m = major << 5;
    if let Ok(v) = u8::try_from(arg) {
        if v <= 23 {
            out.push(m | v);
        } else {
            out.push(m | 0x18);
            out.push(v);
        }
    } else if let Ok(v) = u16::try_from(arg) {
        out.push(m | 0x19);
        out.extend_from_slice(&v.to_be_bytes());
    } else if let Ok(v) = u32::try_from(arg) {
        out.push(m | 0x1a);
        out.extend_from_slice(&v.to_be_bytes());
    } else {
        out.push(m | 0x1b);
        out.extend_from_slice(&arg.to_be_bytes());
    }
}

const fn is_f16_nan(bits: u16) -> bool {
    (bits & 0x7c00) == 0x7c00 && (bits & 0x03ff) != 0
}

fn f64_to_f16_bits_exact(v: f64) -> Option<u16> {
    if v.is_nan() {
        return Some(CANONICAL_F16_NAN);
    }

    let bits = v.to_bits();
    let sign16 = u16::try_from((bits >> 63) & 1).ok()?;
    let exp64 = (bits >> 52) & 0x7ff;
    let mant64 = bits & ((1_u64 << 52) - 1);

    if exp64 == 0 {
        return if mant64 == 0 {
            Some(sign16 << 15)
        } else {
            None
        };
    }

    if exp64 == 0x7ff {
        return if mant64 == 0 {
            Some((sign16 << 15) | 0x7c00)
        } else {
            Some(CANONICAL_F16_NAN)
        };
    }

    let exp_i32 = i32::try_from(exp64).ok()?;
    let unbiased = exp_i32.checked_sub(1023)?;

    if (-14..=15).contains(&unbiased) {
        let low_mask = (1_u64 << 42) - 1;
        if (mant64 & low_mask) != 0 {
            return None;
        }
        let exp16 = u16::try_from(unbiased.checked_add(15)?).ok()?;
        let mant16 = u16::try_from(mant64 >> 42).ok()?;
        Some((sign16 << 15) | (exp16 << 10) | mant16)
    } else if (-24..=-15).contains(&unbiased) {
        let shift = u32::try_from((-14_i32).checked_sub(unbiased)?).ok()?;
        let drop_bits = 42_u32.checked_add(shift)?;
        let low_mask = (1_u64.checked_shl(drop_bits)?).saturating_sub(1);
        let full_sig = (1_u64 << 52) | mant64;
        if (full_sig & low_mask) != 0 {
            return None;
        }
        let mant16 = u16::try_from(full_sig.checked_shr(drop_bits)?).ok()?;
        Some((sign16 << 15) | mant16)
    } else {
        None
    }
}

fn f64_to_f32_bits_exact(v: f64) -> Option<u32> {
    if v.is_nan() {
        return None;
    }

    let bits = v.to_bits();
    let sign32 = u32::try_from((bits >> 63) & 1).ok()?;
    let exp64 = (bits >> 52) & 0x7ff;
    let mant64 = bits & ((1_u64 << 52) - 1);

    if exp64 == 0 {
        return if mant64 == 0 {
            Some(sign32 << 31)
        } else {
            None
        };
    }

    if exp64 == 0x7ff {
        return if mant64 == 0 {
            Some((sign32 << 31) | 0x7f80_0000)
        } else {
            None
        };
    }

    let exp_i32 = i32::try_from(exp64).ok()?;
    let unbiased = exp_i32.checked_sub(1023)?;

    if (-126..=127).contains(&unbiased) {
        let low_mask = (1_u64 << 29) - 1;
        if (mant64 & low_mask) != 0 {
            return None;
        }
        let exp32 = u32::try_from(unbiased.checked_add(127)?).ok()?;
        let mant32 = u32::try_from(mant64 >> 29).ok()?;
        Some((sign32 << 31) | (exp32 << 23) | mant32)
    } else if (-149..=-127).contains(&unbiased) {
        let shift = u32::try_from((-126_i32).checked_sub(unbiased)?).ok()?;
        let drop_bits = 29_u32.checked_add(shift)?;
        let low_mask = (1_u64.checked_shl(drop_bits)?).saturating_sub(1);
        let full_sig = (1_u64 << 52) | mant64;
        if (full_sig & low_mask) != 0 {
            return None;
        }
        let mant32 = u32::try_from(full_sig.checked_shr(drop_bits)?).ok()?;
        Some((sign32 << 31) | mant32)
    } else {
        None
    }
}

/// Strict CBOR byte-string serialization for fixed-size `[u8; N]` arrays.
pub mod fixed_bytes {
    use super::{Deserializer, Serializer, Visitor, de, fmt};

    /// Serialize `[u8; N]` strictly as a CBOR byte string (`bstr`).
    ///
    /// # Errors
    ///
    /// Propagates serializer errors.
    pub fn serialize<const N: usize, S: Serializer>(
        bytes: &[u8; N],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(bytes)
    }

    /// Deserialize `[u8; N]` strictly from a CBOR byte string of exact length `N`.
    ///
    /// Rejects CBOR text strings and integer arrays.
    ///
    /// # Errors
    ///
    /// Returns a `serde` error if the input is not a byte string of length `N`.
    pub fn deserialize<'de, const N: usize, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<[u8; N], D::Error> {
        struct FixedBytesVisitor<const N: usize>;

        impl<const N: usize> Visitor<'_> for FixedBytesVisitor<N> {
            type Value = [u8; N];

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "a byte string of exact length {N}")
            }

            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                v.try_into()
                    .map_err(|_| de::Error::invalid_length(v.len(), &self))
            }

            fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Self::Value, E> {
                self.visit_bytes(&v)
            }
        }

        deserializer.deserialize_bytes(FixedBytesVisitor::<N>)
    }
}

/// Strict CBOR byte-string serialization for `Option<[u8; N]>`.
pub mod opt_fixed_bytes {
    use super::{Deserialize, Deserializer, Serialize, Serializer, fixed_bytes};

    #[derive(Serialize)]
    #[serde(transparent)]
    struct BorrowedFixed<'a, const N: usize>(#[serde(with = "fixed_bytes")] &'a [u8; N]);

    #[derive(Deserialize)]
    #[serde(transparent)]
    struct OwnedFixed<const N: usize>(#[serde(with = "fixed_bytes")] [u8; N]);

    /// Serialize `Option<[u8; N]>` as CBOR `null` or `bstr .size N`.
    ///
    /// # Errors
    ///
    /// Propagates serializer errors.
    pub fn serialize<const N: usize, S: Serializer>(
        value: &Option<[u8; N]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(arr) => serializer.serialize_some(&BorrowedFixed(arr)),
            None => serializer.serialize_none(),
        }
    }

    /// Deserialize `Option<[u8; N]>` strictly from CBOR `null` or `bstr .size N`.
    ///
    /// # Errors
    ///
    /// Returns a `serde` error if the input is neither `null` nor a byte string
    /// of exact length `N`.
    pub fn deserialize<'de, const N: usize, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<[u8; N]>, D::Error> {
        Option::<OwnedFixed<N>>::deserialize(deserializer).map(|opt| opt.map(|v| v.0))
    }
}

/// Strict CBOR byte-string serialization for [`bytes::Bytes`].
///
/// Rejects CBOR text strings and integer arrays that `bytes::Bytes`'s default
/// `Deserialize` implementation would otherwise accept.
pub mod strict_bytes {
    use super::{Bytes, Deserializer, Serializer, Visitor, de, fmt};

    /// Serialize [`Bytes`] strictly as a CBOR byte string (`bstr`).
    ///
    /// # Errors
    ///
    /// Propagates serializer errors.
    pub fn serialize<S: Serializer>(bytes: &Bytes, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(bytes)
    }

    /// Deserialize [`Bytes`] strictly from a CBOR byte string (`bstr`).
    ///
    /// # Errors
    ///
    /// Returns a `serde` error if the input is not a CBOR byte string.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Bytes, D::Error> {
        struct StrictBytesVisitor;

        impl Visitor<'_> for StrictBytesVisitor {
            type Value = Bytes;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a CBOR byte string")
            }

            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                Ok(Bytes::copy_from_slice(v))
            }

            fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Self::Value, E> {
                Ok(Bytes::from(v))
            }
        }

        deserializer.deserialize_byte_buf(StrictBytesVisitor)
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::float_cmp,
    clippy::cast_lossless
)]
mod tests {
    use super::*;
    use ciborium::value::Integer;

    fn f16_bits_to_f64(bits: u16) -> f64 {
        let sign = if (bits & 0x8000) != 0 {
            -1.0_f64
        } else {
            1.0_f64
        };
        let exp = (bits >> 10) & 0x1f;
        let mant = bits & 0x03ff;

        if exp == 0 {
            if mant == 0 {
                return sign * 0.0;
            }
            return sign * f64::from(mant) * 2.0_f64.powi(-24);
        }
        if exp == 31 {
            if mant == 0 {
                return sign * f64::INFINITY;
            }
            return f64::NAN;
        }
        let significand = 1.0_f64 + f64::from(mant) / 1024.0_f64;
        sign * significand * 2.0_f64.powi(i32::from(exp).saturating_sub(15))
    }

    #[test]
    fn exhaustive_f16_roundtrip_matches_canonical_rules() {
        for bits in 0_u16..=u16::MAX {
            let val = f16_bits_to_f64(bits);
            let encoded = f64_to_f16_bits_exact(val);
            if val.is_nan() {
                assert_eq!(encoded, Some(CANONICAL_F16_NAN), "NaN bits={bits:#06x}");
            } else {
                assert_eq!(encoded, Some(bits), "non-NaN bits={bits:#06x}, val={val}");
            }
        }
    }

    #[test]
    fn boundary_integers_encode_shortest_form_and_roundtrip() {
        let cases: &[(i128, &[u8])] = &[
            (0, &[0x00]),
            (23, &[0x17]),
            (24, &[0x18, 0x18]),
            (255, &[0x18, 0xff]),
            (256, &[0x19, 0x01, 0x00]),
            (65_535, &[0x19, 0xff, 0xff]),
            (65_536, &[0x1a, 0x00, 0x01, 0x00, 0x00]),
            (i128::from(u32::MAX), &[0x1a, 0xff, 0xff, 0xff, 0xff]),
            (
                i128::from(u32::MAX) + 1,
                &[0x1b, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00],
            ),
            (
                i128::from(u64::MAX),
                &[0x1b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            ),
            (-1, &[0x20]),
            (-24, &[0x37]),
            (-25, &[0x38, 0x18]),
            (-256, &[0x38, 0xff]),
            (-257, &[0x39, 0x01, 0x00]),
            (-65_536, &[0x39, 0xff, 0xff]),
            (-65_537, &[0x3a, 0x00, 0x01, 0x00, 0x00]),
            (
                i128::from(i64::MIN),
                &[0x3b, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            ),
        ];

        for &(n, expected) in cases {
            let int = Integer::try_from(n).expect("fits ciborium integer");
            let val = Value::Integer(int);
            let encoded = encode_canonical(&val).expect("encode integer");
            assert_eq!(encoded.as_slice(), expected, "for n={n}");
            let decoded: Value = decode_canonical_default(&encoded).expect("decode integer");
            assert_eq!(decoded, val);
        }
    }

    #[test]
    fn rfc8949_map_key_sorting_and_unknown_key_ignoring() {
        #[derive(Debug, PartialEq, Eq, Deserialize)]
        struct Small {
            a: u32,
        }

        // RFC 8949 §4.2.1 sorts by encoded key bytes lexicographically (NOT length-first).
        // 10 -> 0x0a, 100 -> 0x18 0x64, -1 -> 0x20, "z" -> 0x61 0x7a, "aa" -> 0x62 0x61 0x61, [1] -> 0x81 0x01
        let val = Value::Map(vec![
            (
                Value::Array(vec![Value::Integer(1.into())]),
                Value::Integer(6.into()),
            ),
            (Value::Text("aa".into()), Value::Integer(5.into())),
            (Value::Text("z".into()), Value::Integer(4.into())),
            (Value::Integer((-1).into()), Value::Integer(3.into())),
            (Value::Integer(100.into()), Value::Integer(2.into())),
            (Value::Integer(10.into()), Value::Integer(1.into())),
        ]);

        let bytes = encode_canonical(&val).expect("encode map");
        assert_eq!(
            bytes,
            vec![
                0xa6, // map(6)
                0x0a, 0x01, // 10: 1
                0x18, 0x64, 0x02, // 100: 2
                0x20, 0x03, // -1: 3
                0x61, 0x7a, 0x04, // "z": 4
                0x62, 0x61, 0x61, 0x05, // "aa": 5
                0x81, 0x01, 0x06, // [1]: 6
            ]
        );
        validate_canonical(&bytes, DecodeLimits::DEFAULT).expect("canonical map validates");

        // Unknown CBOR map keys are ignored on struct decode (protocol.md §1.1).
        let wire = Value::Map(vec![
            (Value::Text("a".into()), Value::Integer(42.into())),
            (Value::Text("future_field".into()), Value::Bool(true)),
        ]);
        let wire_bytes = encode_canonical(&wire).expect("encode with extra key");
        let parsed: Small = decode_canonical_default(&wire_bytes).expect("ignore unknown key");
        assert_eq!(parsed, Small { a: 42 });
    }

    #[test]
    fn rejects_non_canonical_encodings() {
        let invalid: &[(&str, &[u8])] = &[
            ("non-minimal uint 0", &[0x18, 0x00]),
            ("non-minimal uint 23", &[0x18, 0x17]),
            ("non-minimal uint 255", &[0x19, 0x00, 0xff]),
            ("non-minimal uint 65535", &[0x1a, 0x00, 0x00, 0xff, 0xff]),
            (
                "non-minimal uint u32::MAX",
                &[0x1b, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff],
            ),
            ("non-minimal bstr len", &[0x58, 0x01, 0xaa]),
            ("non-minimal tag", &[0xd8, 0x02, 0x00]),
            ("indefinite bytes", &[0x5f, 0x41, 0xaa, 0xff]),
            ("indefinite text", &[0x7f, 0x61, 0x61, 0xff]),
            ("indefinite array", &[0x9f, 0x01, 0xff]),
            ("indefinite map", &[0xbf, 0x01, 0x02, 0xff]),
            ("bare break", &[0xff]),
            ("reserved ai 28", &[0x1c]),
            ("reserved ai 29", &[0x1d]),
            ("reserved ai 30", &[0x1e]),
            ("non-minimal simple 20", &[0xf8, 0x14]),
            ("reserved simple 31", &[0xf8, 0x1f]),
            ("f32 encoding of 1.5", &[0xfa, 0x3f, 0xc0, 0x00, 0x00]),
            ("f64 encoding of 1.5", &[0xfb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0]),
            (
                "f64 encoding of 100000.0",
                &[0xfb, 0x40, 0xf8, 0x6a, 0, 0, 0, 0, 0],
            ),
            ("non-canonical f16 NaN", &[0xf9, 0x7e, 0x01]),
            ("f32 NaN", &[0xfa, 0x7f, 0xc0, 0x00, 0x00]),
            ("f64 NaN", &[0xfb, 0x7f, 0xf8, 0, 0, 0, 0, 0, 0]),
            ("unsorted map keys", &[0xa2, 0x02, 0x00, 0x01, 0x00]),
            (
                "unsorted text keys",
                &[0xa2, 0x62, 0x61, 0x61, 0x01, 0x61, 0x7a, 0x02],
            ),
            ("duplicate map key", &[0xa2, 0x01, 0x00, 0x01, 0x01]),
        ];

        for &(label, bytes) in invalid {
            let err = validate_canonical(bytes, DecodeLimits::DEFAULT)
                .expect_err(&format!("expected non-canonical error for {label}"));
            assert!(
                matches!(err, WireError::CborNonCanonical { .. }),
                "{label}: got {err:?}"
            );
        }

        // Invalid UTF-8
        assert_eq!(
            validate_canonical(&[0x62, 0xff, 0xfe], DecodeLimits::DEFAULT),
            Err(WireError::CborInvalidUtf8)
        );

        // Trailing bytes
        assert_eq!(
            validate_canonical(&[0x01, 0x02], DecodeLimits::DEFAULT),
            Err(WireError::CborTrailingBytes { remaining: 1 })
        );

        // Empty / truncated
        assert_eq!(
            validate_canonical(&[], DecodeLimits::DEFAULT),
            Err(WireError::CborUnexpectedEof)
        );
        assert_eq!(
            validate_canonical(&[0x18], DecodeLimits::DEFAULT),
            Err(WireError::CborUnexpectedEof)
        );
    }

    #[test]
    fn pre_allocation_oom_and_depth_guards() {
        // bstr declaring u64::MAX bytes
        let bstr_bomb = [0x5b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
        assert!(matches!(
            validate_canonical(&bstr_bomb, DecodeLimits::DEFAULT),
            Err(WireError::CborStringTooLarge { .. })
        ));

        // tstr declaring 1_000_000 bytes
        let tstr_bomb = [0x7a, 0x00, 0x0f, 0x42, 0x40];
        assert_eq!(
            validate_canonical(&tstr_bomb, DecodeLimits::DEFAULT),
            Err(WireError::CborStringTooLarge {
                len: 1_000_000,
                max: DEFAULT_MAX_ENVELOPE,
            })
        );

        // array declaring 4097 items (> MAX_CBOR_COLLECTION_LEN = 4096)
        let arr_bomb = [0x99, 0x10, 0x01];
        assert_eq!(
            validate_canonical(&arr_bomb, DecodeLimits::DEFAULT),
            Err(WireError::CborCollectionTooLarge {
                len: 4097,
                max: MAX_CBOR_COLLECTION_LEN,
            })
        );

        // array declaring 1000 items with only 2 trailing bytes -> EOF before allocating
        let short_arr = [0x99, 0x03, 0xe8, 0x01, 0x02];
        assert_eq!(
            validate_canonical(&short_arr, DecodeLimits::DEFAULT),
            Err(WireError::CborUnexpectedEof)
        );

        // Depth 16 passes, depth 17 fails
        let mut depth16 = vec![0x81; 16];
        depth16.push(0x00);
        validate_canonical(&depth16, DecodeLimits::DEFAULT).expect("depth 16 allowed");

        let mut depth17 = vec![0x81; 17];
        depth17.push(0x00);
        assert_eq!(
            validate_canonical(&depth17, DecodeLimits::DEFAULT),
            Err(WireError::CborDepthExceeded {
                max: MAX_CBOR_DEPTH
            })
        );

        // Frame size cap
        let oversized = vec![0u8; DEFAULT_MAX_ENVELOPE + 1];
        assert_eq!(
            validate_canonical(&oversized, DecodeLimits::DEFAULT),
            Err(WireError::FrameTooLarge {
                actual: DEFAULT_MAX_ENVELOPE + 1,
                max: DEFAULT_MAX_ENVELOPE,
            })
        );
    }

    #[test]
    fn strict_bytes_rejects_text_and_int_arrays() {
        #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
        struct Holder {
            #[serde(with = "strict_bytes")]
            payload: Bytes,
        }

        let valid = Holder {
            payload: Bytes::from_static(b"hello"),
        };
        let encoded = encode_canonical(&valid).expect("encode");
        let decoded: Holder = decode_canonical_default(&encoded).expect("decode");
        assert_eq!(decoded, valid);

        // Text string instead of byte string must fail
        let text_payload = Value::Map(vec![(
            Value::Text("payload".into()),
            Value::Text("hello".into()),
        )]);
        let text_bytes = encode_canonical(&text_payload).expect("encode text");
        assert!(matches!(
            decode_canonical_default::<Holder>(&text_bytes),
            Err(WireError::CborDecode(_))
        ));

        // Array of integers instead of byte string must fail
        let array_payload = Value::Map(vec![(
            Value::Text("payload".into()),
            Value::Array(vec![Value::Integer(1.into()), Value::Integer(2.into())]),
        )]);
        let array_bytes = encode_canonical(&array_payload).expect("encode array");
        assert!(matches!(
            decode_canonical_default::<Holder>(&array_bytes),
            Err(WireError::CborDecode(_))
        ));
    }
}
