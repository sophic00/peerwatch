#![cfg(target_arch = "wasm32")]
#![allow(clippy::expect_used)]

mod common;

use pw_wire::cbor::{DecodeLimits, validate_canonical};
use pw_wire::errors::WireError;
use pw_wire::types::{DEFAULT_MAX_ENVELOPE, MAX_CBOR_COLLECTION_LEN, MAX_CBOR_DEPTH};
use wasm_bindgen_test::wasm_bindgen_test;

fn parse_insta_body(snapshot_src: &str) -> &str {
    let mut dashes = 0_u8;
    let mut offset = 0_usize;
    for line in snapshot_src.split_inclusive('\n') {
        offset = offset.saturating_add(line.len());
        if line.trim_end_matches(['\r', '\n']) == "---" {
            dashes = dashes.saturating_add(1);
            if dashes == 2 {
                return snapshot_src.get(offset..).unwrap_or("").trim();
            }
        }
    }
    snapshot_src.trim()
}

#[wasm_bindgen_test]
fn wasm_matches_native_insta_golden_vectors() {
    let snapshots = [
        (
            "caps_default",
            include_str!("snapshots/cbor_snapshots__caps_default.snap"),
        ),
        (
            "segment_entry",
            include_str!("snapshots/cbor_snapshots__segment_entry.snap"),
        ),
        (
            "envelope_unsigned",
            include_str!("snapshots/cbor_snapshots__envelope_unsigned.snap"),
        ),
        (
            "envelope_signed",
            include_str!("snapshots/cbor_snapshots__envelope_signed.snap"),
        ),
        (
            "envelope_signing_preimage",
            include_str!("snapshots/cbor_snapshots__envelope_signing_preimage.snap"),
        ),
        (
            "canonical_edge_values",
            include_str!("snapshots/cbor_snapshots__canonical_edge_values.snap"),
        ),
    ];

    let wasm_vectors = common::all_golden_vectors();
    for ((snap_name, snap_src), (vec_name, vec_hex)) in snapshots.iter().zip(wasm_vectors.iter()) {
        assert_eq!(snap_name, vec_name);
        let expected = parse_insta_body(snap_src);
        assert_eq!(
            vec_hex, expected,
            "native vs wasm32 mismatch for {vec_name}"
        );
    }
}

#[wasm_bindgen_test]
fn wasm_rejects_oom_bombs_and_non_canonical_cbor() {
    let bstr_bomb = [0x5b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
    assert!(matches!(
        validate_canonical(&bstr_bomb, DecodeLimits::DEFAULT),
        Err(WireError::CborStringTooLarge { .. })
    ));

    let arr_bomb = [0x99, 0x10, 0x01];
    assert_eq!(
        validate_canonical(&arr_bomb, DecodeLimits::DEFAULT),
        Err(WireError::CborCollectionTooLarge {
            len: 4097,
            max: MAX_CBOR_COLLECTION_LEN,
        })
    );

    let mut depth17 = vec![0x81; 17];
    depth17.push(0x00);
    assert_eq!(
        validate_canonical(&depth17, DecodeLimits::DEFAULT),
        Err(WireError::CborDepthExceeded {
            max: MAX_CBOR_DEPTH
        })
    );

    let oversized = vec![0u8; DEFAULT_MAX_ENVELOPE.saturating_add(1)];
    assert_eq!(
        validate_canonical(&oversized, DecodeLimits::DEFAULT),
        Err(WireError::FrameTooLarge {
            actual: DEFAULT_MAX_ENVELOPE.saturating_add(1),
            max: DEFAULT_MAX_ENVELOPE,
        })
    );

    assert!(matches!(
        validate_canonical(&[0x18, 0x00], DecodeLimits::DEFAULT),
        Err(WireError::CborNonCanonical { .. })
    ));
}
