#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_lossless
)]

use std::collections::BTreeSet;

use ciborium::Value;
use hegel::TestCase;
use hegel::generators as gs;
use pw_wire::cbor::{
    DecodeLimits, decode_canonical, decode_canonical_default, encode_canonical, validate_canonical,
};
use pw_wire::envelope::{
    ENVELOPE_FLAG_BULK, ENVELOPE_FLAG_OPTIONAL, ENVELOPE_FLAG_SIGNED, Envelope,
};
use pw_wire::errors::WireError;
use pw_wire::types::{DEFAULT_MAX_ENVELOPE, PROTOCOL_VERSION, RoomId, StreamId};

fn draw_cbor_value(tc: &TestCase, depth: usize) -> Value {
    let max_choice = if depth >= 4 { 5 } else { 7 };
    match tc.draw(gs::integers::<u8>().min_value(0).max_value(max_choice)) {
        0 => Value::Null,
        1 => Value::Bool(tc.draw(gs::booleans())),
        2 => {
            let n = tc.draw(gs::integers::<i64>());
            Value::Integer(n.into())
        }
        3 => {
            let b = tc.draw(gs::binary().max_size(32));
            Value::Bytes(b)
        }
        4 => {
            let s = tc.draw(gs::text().max_size(32));
            Value::Text(s)
        }
        5 => {
            let f = tc.draw(
                gs::floats::<f64>()
                    .allow_nan(true)
                    .allow_infinity(true)
                    .allow_subnormal(true),
            );
            Value::Float(f)
        }
        6 => {
            let len = tc.draw(gs::integers::<usize>().min_value(0).max_value(4));
            let mut items = Vec::with_capacity(len);
            for _ in 0..len {
                items.push(draw_cbor_value(tc, depth + 1));
            }
            Value::Array(items)
        }
        _ => {
            let len = tc.draw(gs::integers::<usize>().min_value(0).max_value(4));
            let mut seen_keys = BTreeSet::new();
            let mut pairs = Vec::with_capacity(len);
            for _ in 0..len {
                let key = draw_cbor_value(tc, depth + 1);
                let key_bytes = encode_canonical(&key).expect("encode generated map key");
                if seen_keys.insert(key_bytes) {
                    let val = draw_cbor_value(tc, depth + 1);
                    pairs.push((key, val));
                }
            }
            Value::Map(pairs)
        }
    }
}

fn cbor_value_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Integer(x), Value::Integer(y)) => x == y,
        (Value::Bytes(x), Value::Bytes(y)) => x == y,
        (Value::Text(x), Value::Text(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => {
            if x.is_nan() && y.is_nan() {
                true
            } else {
                x.to_bits() == y.to_bits()
            }
        }
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| cbor_value_eq(x, y))
        }
        (Value::Map(xs), Value::Map(ys)) => {
            if xs.len() != ys.len() {
                return false;
            }
            let mut xs_sorted: Vec<_> = xs
                .iter()
                .map(|(k, v)| (encode_canonical(k).expect("encode k"), v))
                .collect();
            let mut ys_sorted: Vec<_> = ys
                .iter()
                .map(|(k, v)| (encode_canonical(k).expect("encode k"), v))
                .collect();
            xs_sorted.sort_by(|a, b| a.0.cmp(&b.0));
            ys_sorted.sort_by(|a, b| a.0.cmp(&b.0));
            xs_sorted
                .iter()
                .zip(ys_sorted.iter())
                .all(|((kx, vx), (ky, vy))| kx == ky && cbor_value_eq(vx, vy))
        }
        (Value::Tag(tx, vx), Value::Tag(ty, vy)) => tx == ty && cbor_value_eq(vx, vy),
        _ => false,
    }
}

fn draw_valid_envelope(tc: &TestCase) -> Envelope {
    let signed = tc.draw(gs::booleans());
    let optional = tc.draw(gs::booleans());
    let bulk = tc.draw(gs::booleans());
    let mut flags = 0_u64;
    if signed {
        flags |= ENVELOPE_FLAG_SIGNED;
    }
    if optional {
        flags |= ENVELOPE_FLAG_OPTIONAL;
    }
    if bulk {
        flags |= ENVELOPE_FLAG_BULK;
    }

    let room = RoomId(tc.draw(gs::arrays(gs::integers::<u8>())));
    let has_stream = tc.draw(gs::booleans());
    let stream = if has_stream {
        Some(StreamId(tc.draw(gs::arrays(gs::integers::<u8>()))))
    } else {
        None
    };

    let author = if signed || tc.draw(gs::booleans()) {
        Some(tc.draw(gs::arrays(gs::integers::<u8>())))
    } else {
        None
    };
    let seq = tc.draw(gs::optional(gs::integers::<u64>()));
    let sig = if signed {
        Some(tc.draw(gs::arrays(gs::integers::<u8>())))
    } else {
        None
    };

    let inner = draw_cbor_value(tc, 1);
    let payload =
        Envelope::encode_payload(&inner, DEFAULT_MAX_ENVELOPE).expect("encode inner payload");

    Envelope {
        v: PROTOCOL_VERSION,
        t: tc.draw(gs::integers::<u16>()),
        flags,
        room,
        stream,
        author,
        seq,
        payload,
        sig,
    }
}

#[hegel::test]
fn prop_envelope_roundtrip_and_idempotence(tc: TestCase) {
    let env = draw_valid_envelope(&tc);
    let encoded = env
        .encode_bounded(DEFAULT_MAX_ENVELOPE)
        .expect("encode bounded envelope");
    validate_canonical(&encoded, DecodeLimits::DEFAULT).expect("validate canonical");
    let decoded =
        Envelope::decode_bounded(&encoded, DecodeLimits::DEFAULT).expect("decode bounded envelope");
    assert_eq!(decoded, env);

    let reencoded = decoded
        .encode_bounded(DEFAULT_MAX_ENVELOPE)
        .expect("reencode bounded envelope");
    assert_eq!(reencoded, encoded);
}

#[hegel::test]
fn prop_cbor_value_roundtrip_and_idempotence(tc: TestCase) {
    let val = draw_cbor_value(&tc, 0);
    let encoded = encode_canonical(&val).expect("encode value");
    validate_canonical(&encoded, DecodeLimits::DEFAULT).expect("validate encoded value");
    let decoded: Value = decode_canonical_default(&encoded).expect("decode value");
    let reencoded = encode_canonical(&decoded).expect("reencode value");
    assert_eq!(reencoded, encoded);
    assert!(cbor_value_eq(&val, &decoded));
}

#[hegel::test]
fn prop_map_key_permutation_produces_identical_bytes(tc: TestCase) {
    let len = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
    let mut seen = BTreeSet::new();
    let mut entries = Vec::with_capacity(len);
    for _ in 0..len {
        let key = draw_cbor_value(&tc, 2);
        let key_bytes = encode_canonical(&key).expect("encode key");
        if seen.insert(key_bytes) {
            let val = draw_cbor_value(&tc, 2);
            entries.push((key, val));
        }
    }

    let forward = encode_canonical(&Value::Map(entries.clone())).expect("encode forward");
    entries.reverse();
    let reversed = encode_canonical(&Value::Map(entries)).expect("encode reversed");
    assert_eq!(forward, reversed);
}

#[hegel::test]
fn prop_non_minimal_integer_width_rejected(tc: TestCase) {
    let n = tc.draw(gs::integers::<u32>());
    let non_minimal = if let Ok(v) = u8::try_from(n)
        && v < 24
    {
        vec![0x18, v]
    } else if let Ok(v) = u8::try_from(n) {
        let mut bytes = vec![0x19];
        bytes.extend_from_slice(&u16::from(v).to_be_bytes());
        bytes
    } else if u16::try_from(n).is_ok() {
        let mut bytes = vec![0x1a];
        bytes.extend_from_slice(&n.to_be_bytes());
        bytes
    } else {
        let mut bytes = vec![0x1b];
        bytes.extend_from_slice(&u64::from(n).to_be_bytes());
        bytes
    };

    let err = validate_canonical(&non_minimal, DecodeLimits::DEFAULT)
        .expect_err("non-minimal int must fail");
    assert!(matches!(err, WireError::CborNonCanonical { .. }));
}

#[hegel::test]
fn prop_swapped_map_keys_rejected(tc: TestCase) {
    let k1 = draw_cbor_value(&tc, 3);
    let k2 = draw_cbor_value(&tc, 3);
    let b1 = encode_canonical(&k1).expect("encode k1");
    let b2 = encode_canonical(&k2).expect("encode k2");
    if b1 == b2 {
        return;
    }
    let (big, small) = if b1 > b2 { (b1, b2) } else { (b2, b1) };
    let mut raw = vec![0xa2];
    raw.extend_from_slice(&big);
    raw.push(0x00);
    raw.extend_from_slice(&small);
    raw.push(0x01);

    let err =
        validate_canonical(&raw, DecodeLimits::DEFAULT).expect_err("unsorted map keys must fail");
    assert!(matches!(err, WireError::CborNonCanonical { .. }));
}

#[hegel::test]
fn prop_trailing_bytes_rejected(tc: TestCase) {
    let val = draw_cbor_value(&tc, 2);
    let mut encoded = encode_canonical(&val).expect("encode value");
    let suffix = tc.draw(gs::binary().min_size(1).max_size(16));
    let suffix_len = suffix.len();
    encoded.extend_from_slice(&suffix);

    let err =
        validate_canonical(&encoded, DecodeLimits::DEFAULT).expect_err("trailing bytes must fail");
    assert_eq!(
        err,
        WireError::CborTrailingBytes {
            remaining: suffix_len
        }
    );
}

#[hegel::test]
fn prop_arbitrary_bytes_never_panic_and_valid_bytes_are_canonical_fixed_points(tc: TestCase) {
    let raw = tc.draw(gs::binary().max_size(128));
    if validate_canonical(&raw, DecodeLimits::DEFAULT).is_ok()
        && let Ok(val) = decode_canonical::<Value>(&raw, DecodeLimits::DEFAULT)
    {
        let reencoded = encode_canonical(&val).expect("reencode validated value");
        assert_eq!(reencoded, raw);
    }
}
