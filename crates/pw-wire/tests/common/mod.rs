#![allow(clippy::expect_used)]

use ciborium::Value;
use pw_wire::cbor::encode_canonical;
use pw_wire::envelope::{ENVELOPE_FLAG_BULK, ENVELOPE_FLAG_SIGNED, Envelope};
use pw_wire::types::{
    Caps, DEFAULT_MAX_ENVELOPE, PROTOCOL_VERSION, RoomId, SegmentEntry, StreamId,
};

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    use core::fmt::Write;
    let mut s = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[allow(dead_code)]
pub(crate) fn vector_caps_default() -> String {
    let bytes = encode_canonical(&Caps::default()).expect("encode default caps");
    to_hex(&bytes)
}

#[allow(dead_code)]
pub(crate) fn vector_segment_entry() -> String {
    let entry = SegmentEntry {
        seg_index: 42,
        t_start_ms: 168_000,
        t_end_ms: 172_000,
        byte_len: 1_048_576,
        segment_root: [0xab; 32],
    };
    let bytes = encode_canonical(&entry).expect("encode segment entry");
    to_hex(&bytes)
}

pub(crate) fn sample_signed_envelope() -> Envelope {
    let payload = Envelope::encode_payload(
        &Value::Map(vec![
            (Value::Text("code".into()), Value::Integer(0.into())),
            (Value::Text("reason".into()), Value::Text("leaving".into())),
        ]),
        DEFAULT_MAX_ENVELOPE,
    )
    .expect("encode signed payload");

    Envelope {
        v: PROTOCOL_VERSION,
        t: 0x05,
        flags: ENVELOPE_FLAG_SIGNED | ENVELOPE_FLAG_BULK,
        room: RoomId([0x10; 16]),
        stream: Some(StreamId([0x20; 16])),
        author: Some([0x30; 32]),
        seq: Some(9),
        payload,
        sig: Some([0x40; 64]),
    }
}

#[allow(dead_code)]
pub(crate) fn vector_envelope_unsigned() -> String {
    let payload = Envelope::encode_payload(
        &Value::Map(vec![
            (
                Value::Text("max_message_size".into()),
                Value::Integer(65_536.into()),
            ),
            (Value::Text("version".into()), Value::Integer(3.into())),
        ]),
        DEFAULT_MAX_ENVELOPE,
    )
    .expect("encode unsigned payload");

    let env = Envelope {
        v: PROTOCOL_VERSION,
        t: 0x01,
        flags: 0,
        room: RoomId([0xaa; 16]),
        stream: None,
        author: None,
        seq: None,
        payload,
        sig: None,
    };

    let bytes = env
        .encode_bounded(DEFAULT_MAX_ENVELOPE)
        .expect("encode unsigned envelope");
    to_hex(&bytes)
}

#[allow(dead_code)]
pub(crate) fn vector_envelope_signed() -> String {
    let env = sample_signed_envelope();
    let bytes = env
        .encode_bounded(DEFAULT_MAX_ENVELOPE)
        .expect("encode signed envelope");
    to_hex(&bytes)
}

#[allow(dead_code)]
pub(crate) fn vector_envelope_signing_preimage() -> String {
    let env = sample_signed_envelope();
    let bytes = env.signing_preimage().expect("signing preimage");
    to_hex(&bytes)
}

#[allow(dead_code)]
pub(crate) fn vector_canonical_edge_values() -> String {
    let val = Value::Map(vec![
        (
            Value::Array(vec![Value::Integer(1.into()), Value::Integer(2.into())]),
            Value::Bytes(vec![0xde, 0xad, 0xbe, 0xef]),
        ),
        (Value::Text("aa".into()), Value::Float(f64::NAN)),
        (Value::Text("z".into()), Value::Float(-0.0)),
        (Value::Integer((-1).into()), Value::Float(1.5)),
        (Value::Integer((-25).into()), Value::Float(100_000.0)),
        (Value::Integer(24.into()), Value::Float(1.1)),
        (Value::Integer(10.into()), Value::Null),
        (
            Value::Integer(0.into()),
            Value::Map(vec![
                (Value::Text("b".into()), Value::Bool(false)),
                (Value::Text("a".into()), Value::Bool(true)),
            ]),
        ),
    ]);
    let bytes = encode_canonical(&val).expect("encode edge values");
    to_hex(&bytes)
}

#[allow(dead_code)]
pub(crate) fn all_golden_vectors() -> [(&'static str, String); 6] {
    [
        ("caps_default", vector_caps_default()),
        ("segment_entry", vector_segment_entry()),
        ("envelope_unsigned", vector_envelope_unsigned()),
        ("envelope_signed", vector_envelope_signed()),
        (
            "envelope_signing_preimage",
            vector_envelope_signing_preimage(),
        ),
        ("canonical_edge_values", vector_canonical_edge_values()),
    ]
}
