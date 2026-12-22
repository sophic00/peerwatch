#![cfg(target_arch = "wasm32")]
#![allow(clippy::expect_used, clippy::indexing_slicing)]

mod common;

use bytes::Bytes;
use pw_wire::cbor::DecodeLimits;
use pw_wire::crypto::{AeadKey, SigningKeyPair, X25519Secret, aead_decrypt, aead_encrypt};
use pw_wire::errors::WireError;
use pw_wire::signed::{RawSignedEnvelope, RoomGenesisBody};
use pw_wire::types::RoomMode;
use pw_wire::typestate::UnixMs;
use wasm_bindgen_test::wasm_bindgen_test;

fn parse_insta_body(snapshot_src: &str) -> &str {
    snapshot_src
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---"))
        .map_or(snapshot_src, |(_, body)| body)
        .trim()
}

#[wasm_bindgen_test]
fn wasm_matches_native_crypto_insta_golden_vectors() {
    let snapshots = [
        (
            "crypto_ed25519_signature",
            include_str!("snapshots/crypto_snapshots__crypto_ed25519_signature.snap"),
        ),
        (
            "crypto_x25519_aead",
            include_str!("snapshots/crypto_snapshots__crypto_x25519_aead.snap"),
        ),
        (
            "crypto_room_derivations",
            include_str!("snapshots/crypto_snapshots__crypto_room_derivations.snap"),
        ),
        (
            "crypto_auth_transcript",
            include_str!("snapshots/crypto_snapshots__crypto_auth_transcript.snap"),
        ),
        (
            "crypto_genesis_raw_signed_envelope",
            include_str!("snapshots/crypto_snapshots__crypto_genesis_raw_signed_envelope.snap"),
        ),
        (
            "crypto_signed_outer_envelope",
            include_str!("snapshots/crypto_snapshots__crypto_signed_outer_envelope.snap"),
        ),
    ];

    let wasm_vectors = common::all_crypto_golden_vectors();
    for ((snap_name, snap_src), (vec_name, vec_val)) in snapshots.iter().zip(wasm_vectors.iter()) {
        assert_eq!(snap_name, vec_name);
        let expected = parse_insta_body(snap_src);
        assert_eq!(
            vec_val, expected,
            "native vs wasm32 crypto mismatch for {vec_name}"
        );
    }
}

#[wasm_bindgen_test]
fn wasm_rejects_bit_flips_aead_tampering_and_low_order_x25519() {
    let kp = SigningKeyPair::from_bytes(&[0x51; 32]);
    let body = RoomGenesisBody {
        mode: RoomMode::Democratic,
        creator_pubkey: kp.public_key(),
        created_ms: UnixMs::new(1_700_000_000_000),
        nonce: [0x61; 16],
    };
    let env = RawSignedEnvelope::sign(&body, &kp).expect("sign genesis");
    let mut bad_body = env.raw_body_bytes.to_vec();
    bad_body[0] ^= 0x01;
    let tampered = RawSignedEnvelope {
        raw_body_bytes: Bytes::from(bad_body),
        signature: env.signature,
    };
    assert!(
        tampered
            .verify::<RoomGenesisBody>(DecodeLimits::DEFAULT)
            .is_err()
    );

    let key = AeadKey::from_bytes([0x71; 32]);
    let nonce = [0x81; 24];
    let mut ct = aead_encrypt(&key, &nonce, b"wasm-msg", b"wasm-aad").expect("encrypt");
    *ct.last_mut().expect("non-empty ct") ^= 0x01;
    assert_eq!(
        aead_decrypt(&key, &nonce, &ct, b"wasm-aad"),
        Err(WireError::AeadDecryptFailed)
    );

    let sk = X25519Secret::from_bytes([0x91; 32]);
    assert_eq!(
        sk.diffie_hellman(&[0u8; 32]),
        Err(WireError::NonContributoryKey)
    );
}
