#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use bytes::Bytes;
use ciborium::Value;
use hegel::TestCase;
use hegel::generators as gs;
use pw_wire::cbor::DecodeLimits;
use pw_wire::crypto::{
    AeadKey, AuthTranscriptInput, RoomSecret, SigningKeyPair, X25519Secret, aead_decrypt,
    aead_encrypt, build_auth_transcript, compute_auth_tag, domain, hkdf_sha256_key, sign_auth,
    verify_auth_sig, verify_auth_tag, verify_ed25519,
};
use pw_wire::envelope::{ENVELOPE_FLAG_BULK, ENVELOPE_FLAG_OPTIONAL, Envelope};
use pw_wire::errors::WireError;
use pw_wire::signed::{RawSignedEnvelope, RoomGenesisBody, VerifiedRecord};
use pw_wire::types::{Caps, DEFAULT_MAX_ENVELOPE, PROTOCOL_VERSION, RoomId, RoomMode, StreamId};
use pw_wire::typestate::UnixMs;

fn draw_genesis(tc: &TestCase, kp: &SigningKeyPair) -> RoomGenesisBody {
    let mode = if tc.draw(gs::booleans()) {
        RoomMode::Democratic
    } else {
        RoomMode::Collaborative
    };
    RoomGenesisBody {
        mode,
        creator_pubkey: kp.public_key(),
        created_ms: UnixMs::new(tc.draw(gs::integers::<u64>())),
        nonce: tc.draw(gs::arrays(gs::integers::<u8>())),
    }
}

fn flip_random_byte(tc: &TestCase, bytes: &mut [u8]) {
    let idx = tc.draw(
        gs::integers::<usize>()
            .min_value(0)
            .max_value(bytes.len() - 1),
    );
    let mask = tc.draw(gs::integers::<u8>().min_value(1).max_value(255));
    bytes[idx] ^= mask;
}

#[hegel::test]
fn prop_raw_signed_envelope_any_bit_flip_in_body_fails(tc: TestCase) {
    let seed: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let kp = SigningKeyPair::from_bytes(&seed);
    let body = draw_genesis(&tc, &kp);
    let env = RawSignedEnvelope::sign(&body, &kp).expect("sign genesis");
    let orig_room_id = RoomId::from_genesis_bytes(&env.raw_body_bytes);

    let mut tampered_bytes = env.raw_body_bytes.to_vec();
    flip_random_byte(&tc, &mut tampered_bytes);

    assert_ne!(RoomId::from_genesis_bytes(&tampered_bytes), orig_room_id);
    let tampered = RawSignedEnvelope {
        raw_body_bytes: Bytes::from(tampered_bytes),
        signature: env.signature,
    };
    assert_eq!(
        tampered.verify_raw(domain::GENESIS, &kp.public_key()),
        Err(WireError::InvalidSignature)
    );
    assert!(
        tampered
            .verify::<RoomGenesisBody>(DecodeLimits::DEFAULT)
            .is_err()
    );
}

#[hegel::test]
fn prop_raw_signed_envelope_any_bit_flip_in_signature_fails(tc: TestCase) {
    let seed: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let kp = SigningKeyPair::from_bytes(&seed);
    let body = draw_genesis(&tc, &kp);
    let env = RawSignedEnvelope::sign(&body, &kp).expect("sign genesis");

    let mut bad_sig = env.signature;
    flip_random_byte(&tc, &mut bad_sig);

    let tampered = RawSignedEnvelope {
        raw_body_bytes: env.raw_body_bytes,
        signature: bad_sig,
    };
    assert_eq!(
        tampered.verify_raw(domain::GENESIS, &kp.public_key()),
        Err(WireError::InvalidSignature)
    );
    assert_eq!(
        tampered.verify::<RoomGenesisBody>(DecodeLimits::DEFAULT),
        Err(WireError::InvalidSignature)
    );
}

#[hegel::test]
fn prop_ed25519_sign_verify_and_bit_flip_rejection(tc: TestCase) {
    let seed: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let kp = SigningKeyPair::from_bytes(&seed);
    let dom = tc.draw(gs::binary().min_size(1).max_size(24));
    let msg = tc.draw(gs::binary().min_size(1).max_size(128));
    let sig = kp.sign(&dom, &msg);
    verify_ed25519(&kp.public_key(), &dom, &msg, &sig).expect("valid sig");

    match tc.draw(gs::integers::<u8>().min_value(0).max_value(3)) {
        0 => {
            let mut bad_msg = msg;
            flip_random_byte(&tc, &mut bad_msg);
            assert_eq!(
                verify_ed25519(&kp.public_key(), &dom, &bad_msg, &sig),
                Err(WireError::InvalidSignature)
            );
        }
        1 => {
            let mut bad_dom = dom;
            flip_random_byte(&tc, &mut bad_dom);
            assert_eq!(
                verify_ed25519(&kp.public_key(), &bad_dom, &msg, &sig),
                Err(WireError::InvalidSignature)
            );
        }
        2 => {
            let mut bad_sig = sig;
            flip_random_byte(&tc, &mut bad_sig);
            assert_eq!(
                verify_ed25519(&kp.public_key(), &dom, &msg, &bad_sig),
                Err(WireError::InvalidSignature)
            );
        }
        _ => {
            let other_seed: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
            let other = SigningKeyPair::from_bytes(&other_seed);
            if other.public_key() != kp.public_key() {
                assert_eq!(
                    verify_ed25519(&other.public_key(), &dom, &msg, &sig),
                    Err(WireError::InvalidSignature)
                );
            }
        }
    }
}

#[hegel::test]
fn prop_x25519_dh_commutativity_and_aead_roundtrip(tc: TestCase) {
    let a = X25519Secret::from_bytes(tc.draw(gs::arrays(gs::integers::<u8>())));
    let b = X25519Secret::from_bytes(tc.draw(gs::arrays(gs::integers::<u8>())));
    let s_ab = a.diffie_hellman(&b.public_key()).expect("dh ab");
    let s_ba = b.diffie_hellman(&a.public_key()).expect("dh ba");
    assert_eq!(s_ab, s_ba);

    let key = hkdf_sha256_key(s_ab.as_bytes(), Some(b"salt"), domain::SIGNAL).expect("hkdf");
    let nonce: [u8; 24] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let pt = tc.draw(gs::binary().max_size(128));
    let aad = tc.draw(gs::binary().min_size(1).max_size(64));
    let ct = aead_encrypt(&key, &nonce, &pt, &aad).expect("encrypt");
    assert_eq!(aead_decrypt(&key, &nonce, &ct, &aad).expect("decrypt"), pt);

    match tc.draw(gs::integers::<u8>().min_value(0).max_value(3)) {
        0 => {
            let mut bad_ct = ct;
            flip_random_byte(&tc, &mut bad_ct);
            assert_eq!(
                aead_decrypt(&key, &nonce, &bad_ct, &aad),
                Err(WireError::AeadDecryptFailed)
            );
        }
        1 => {
            let mut bad_aad = aad;
            flip_random_byte(&tc, &mut bad_aad);
            assert_eq!(
                aead_decrypt(&key, &nonce, &ct, &bad_aad),
                Err(WireError::AeadDecryptFailed)
            );
        }
        2 => {
            let mut bad_nonce = nonce;
            flip_random_byte(&tc, &mut bad_nonce);
            assert_eq!(
                aead_decrypt(&key, &bad_nonce, &ct, &aad),
                Err(WireError::AeadDecryptFailed)
            );
        }
        _ => {
            let mut raw_key = *key.as_bytes();
            flip_random_byte(&tc, &mut raw_key);
            let bad_key = AeadKey::from_bytes(raw_key);
            assert_eq!(
                aead_decrypt(&bad_key, &nonce, &ct, &aad),
                Err(WireError::AeadDecryptFailed)
            );
        }
    }
}

#[hegel::test]
fn prop_genesis_room_id_deterministic_and_sensitive(tc: TestCase) {
    let seed: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let kp = SigningKeyPair::from_bytes(&seed);
    let body = draw_genesis(&tc, &kp);
    let r1 = VerifiedRecord::sign(body.clone(), &kp).expect("sign 1");
    let r2 = VerifiedRecord::sign(body.clone(), &kp).expect("sign 2");
    assert_eq!(r1.room_id(), r2.room_id());

    let other_id = match tc.draw(gs::integers::<u8>().min_value(0).max_value(3)) {
        0 => {
            let mut mutated = body;
            mutated.mode = match mutated.mode {
                RoomMode::Democratic => RoomMode::Collaborative,
                RoomMode::Collaborative => RoomMode::Democratic,
            };
            VerifiedRecord::sign(mutated, &kp).expect("sign").room_id()
        }
        1 => {
            let delta = tc.draw(gs::integers::<u64>().min_value(1));
            let mut mutated = body;
            mutated.created_ms = UnixMs::new(mutated.created_ms.as_u64().wrapping_add(delta));
            VerifiedRecord::sign(mutated, &kp).expect("sign").room_id()
        }
        2 => {
            let mut mutated = body;
            flip_random_byte(&tc, &mut mutated.nonce);
            VerifiedRecord::sign(mutated, &kp).expect("sign").room_id()
        }
        _ => {
            let mut other_seed = seed;
            flip_random_byte(&tc, &mut other_seed);
            let other_kp = SigningKeyPair::from_bytes(&other_seed);
            let mut mutated = body;
            mutated.creator_pubkey = other_kp.public_key();
            VerifiedRecord::sign(mutated, &other_kp)
                .expect("sign")
                .room_id()
        }
    };
    assert_ne!(other_id, r1.room_id());
}

#[hegel::test]
fn prop_envelope_sign_verify_and_tamper_rejection(tc: TestCase) {
    let seed: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let kp = SigningKeyPair::from_bytes(&seed);
    let mut flags = 0_u64;
    if tc.draw(gs::booleans()) {
        flags |= ENVELOPE_FLAG_OPTIONAL;
    }
    if tc.draw(gs::booleans()) {
        flags |= ENVELOPE_FLAG_BULK;
    }
    let payload_val = Value::Bytes(tc.draw(gs::binary().max_size(64)));
    let payload =
        Envelope::encode_payload(&payload_val, DEFAULT_MAX_ENVELOPE).expect("encode payload");

    let mut env = Envelope {
        v: PROTOCOL_VERSION,
        t: tc.draw(gs::integers::<u16>()),
        flags,
        room: RoomId(tc.draw(gs::arrays(gs::integers::<u8>()))),
        stream: tc
            .draw(gs::optional(gs::arrays(gs::integers::<u8>())))
            .map(StreamId),
        author: None,
        seq: tc.draw(gs::optional(gs::integers::<u64>())),
        payload,
        sig: None,
    };
    env.sign(&kp).expect("sign envelope");
    let wire = env.encode_bounded(DEFAULT_MAX_ENVELOPE).expect("encode");
    let decoded = Envelope::decode_bounded(&wire, DecodeLimits::DEFAULT).expect("decode");
    decoded.verify_signature().expect("verify decoded");

    let mut tampered = decoded;
    let delta = tc.draw(gs::integers::<u16>().min_value(1));
    tampered.t = tampered.t.wrapping_add(delta);
    assert_eq!(
        tampered.verify_signature(),
        Err(WireError::InvalidSignature)
    );
}

#[hegel::test]
fn prop_auth_transcript_tag_and_sig_roundtrip(tc: TestCase) {
    let kp_i = SigningKeyPair::from_bytes(&tc.draw(gs::arrays(gs::integers::<u8>())));
    let kp_r = SigningKeyPair::from_bytes(&tc.draw(gs::arrays(gs::integers::<u8>())));
    let enc_i = X25519Secret::from_bytes(tc.draw(gs::arrays(gs::integers::<u8>())));
    let enc_r = X25519Secret::from_bytes(tc.draw(gs::arrays(gs::integers::<u8>())));
    let room_secret = RoomSecret::from_bytes(tc.draw(gs::arrays(gs::integers::<u8>())));
    let nonce_i: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let nonce_r: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let fp_i: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let fp_r: [u8; 32] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let caps = Caps::default();
    let input = AuthTranscriptInput {
        room_id: RoomId(tc.draw(gs::arrays(gs::integers::<u8>()))),
        pubkey_initiator: &kp_i.public_key(),
        pubkey_responder: &kp_r.public_key(),
        enc_pubkey_initiator: &enc_i.public_key(),
        enc_pubkey_responder: &enc_r.public_key(),
        nonce_initiator: &nonce_i,
        nonce_responder: &nonce_r,
        dtls_fingerprint_initiator: &fp_i,
        dtls_fingerprint_responder: &fp_r,
        caps_initiator: &caps,
        caps_responder: &caps,
        version: PROTOCOL_VERSION,
    };
    let transcript = build_auth_transcript(&input).expect("transcript");
    let tag = compute_auth_tag(&room_secret, &transcript);
    verify_auth_tag(&room_secret, &transcript, &tag).expect("tag ok");
    let sig_i = sign_auth(&kp_i, &transcript, &tag);
    verify_auth_sig(&kp_i.public_key(), &transcript, &tag, &sig_i).expect("sig i ok");
    let sig_r = sign_auth(&kp_r, &transcript, &tag);
    verify_auth_sig(&kp_r.public_key(), &transcript, &tag, &sig_r).expect("sig r ok");
}
