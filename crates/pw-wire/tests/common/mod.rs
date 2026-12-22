#![allow(clippy::expect_used)]

use ciborium::Value;
use pw_wire::cbor::encode_canonical;
use pw_wire::crypto::{
    AuthTranscriptInput, RoomSecret, SigningKeyPair, X25519Secret, aead_encrypt,
    build_auth_transcript, compute_auth_tag, compute_join_proof, derive_alias, derive_content_id,
    derive_invite_channel, derive_invite_key, derive_room_channel, domain, hash_cert, hash_lease,
    hash_manifest, hash_manifest_chunk, hash_proposal, hash_subtitle, hash_vote, seal_x25519_aead,
    sign_auth,
};
use pw_wire::envelope::{ENVELOPE_FLAG_BULK, ENVELOPE_FLAG_SIGNED, Envelope};
use pw_wire::signed::{RawSignedEnvelope, RoomGenesisBody, VerifiedRecord};
use pw_wire::types::{
    Caps, DEFAULT_MAX_ENVELOPE, PROTOCOL_VERSION, RoomId, RoomMode, SegmentEntry, StreamId,
};
use pw_wire::typestate::UnixMs;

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

// Deterministic public-only crypto golden vectors (no raw secret keys or raw
// derived symmetric keys are emitted).
#[allow(dead_code)]
pub(crate) fn vector_crypto_ed25519_signature() -> String {
    let kp = SigningKeyPair::from_bytes(&[0x01; 32]);
    let sig = kp.sign(domain::PROPOSAL, b"peerwatch-v3-ed25519-vector");
    format!(
        "pubkey={}\npeer_id={}\nsig={}",
        to_hex(&kp.public_key()),
        to_hex(&kp.peer_id().0),
        to_hex(&sig)
    )
}

#[allow(dead_code)]
pub(crate) fn vector_crypto_x25519_aead() -> String {
    let eph = X25519Secret::from_bytes([0x11; 32]);
    let rec = X25519Secret::from_bytes([0x22; 32]);
    let nonce = [0x33; 24];
    let ct = seal_x25519_aead(
        &eph,
        &rec.public_key(),
        Some(b"pw-golden-salt"),
        domain::SIGNAL,
        &nonce,
        b"peerwatch-v3-aead-vector",
        b"pw-golden-aad",
    )
    .expect("seal x25519 aead");
    format!(
        "eph_pub={}\nrecipient_pub={}\nnonce={}\nciphertext={}",
        to_hex(&eph.public_key()),
        to_hex(&rec.public_key()),
        to_hex(&nonce),
        to_hex(&ct)
    )
}

#[allow(dead_code)]
pub(crate) fn vector_crypto_room_derivations() -> String {
    let kp = SigningKeyPair::from_bytes(&[0x07; 32]);
    let genesis = VerifiedRecord::sign(
        RoomGenesisBody {
            mode: RoomMode::Democratic,
            creator_pubkey: kp.public_key(),
            created_ms: UnixMs::new(1_700_000_000_000),
            nonce: [0x44; 16],
        },
        &kp,
    )
    .expect("sign genesis");
    let room_id = genesis.room_id();
    let room_secret = RoomSecret::from_bytes([0x55; 32]);
    let room_channel = derive_room_channel(room_id, &room_secret);
    let alias = derive_alias(&room_secret, kp.peer_id());
    let invite_id = [0x66; 16];
    let invite_channel = derive_invite_channel(room_id, &invite_id);
    // Prove invite_key determinism via ciphertext of a fixed plaintext rather
    // than snapshotting raw symmetric key bytes.
    let invite_key = derive_invite_key(b"golden-invite-capability", room_id, &invite_id)
        .expect("derive invite key");
    let invite_ct = aead_encrypt(
        &invite_key,
        &[0x77; 24],
        b"join-request-fixture",
        &invite_channel,
    )
    .expect("encrypt invite fixture");
    let join_proof = compute_join_proof(
        &invite_key,
        room_id,
        &invite_id,
        &kp.public_key(),
        &X25519Secret::from_bytes([0x88; 32]).public_key(),
        &[0x99; 32],
    );
    let manifest_hash = hash_manifest(b"manifest-body");
    let chunk_hash = hash_manifest_chunk(b"chunk-body");
    let content_id = derive_content_id(StreamId([0xaa; 16]), &manifest_hash);
    let sub_hash = hash_subtitle(b"WEBVTT\n");
    let proposal_id = hash_proposal(b"proposal-body");
    let vote_id = hash_vote(b"vote-body");
    let lease_hash = hash_lease(b"lease-body");
    let cert_hash = hash_cert(b"cert-body");
    format!(
        "room_id={}\nroom_channel={}\nalias={}\ninvite_channel={}\ninvite_ct={}\njoin_proof={}\n\
manifest_hash={}\nchunk_hash={}\ncontent_id={}\nsubtitle_hash={}\nproposal_id={}\nvote_id={}\n\
lease_hash={}\ncert_hash={}",
        to_hex(&room_id.0),
        to_hex(&room_channel),
        to_hex(&alias),
        to_hex(&invite_channel),
        to_hex(&invite_ct),
        to_hex(&join_proof),
        to_hex(&manifest_hash),
        to_hex(&chunk_hash),
        to_hex(&content_id),
        to_hex(&sub_hash),
        to_hex(&proposal_id),
        to_hex(&vote_id),
        to_hex(&lease_hash),
        to_hex(&cert_hash),
    )
}

#[allow(dead_code)]
pub(crate) fn vector_crypto_auth_transcript() -> String {
    let kp_i = SigningKeyPair::from_bytes(&[0x12; 32]);
    let kp_r = SigningKeyPair::from_bytes(&[0x34; 32]);
    let enc_i = X25519Secret::from_bytes([0x56; 32]);
    let enc_r = X25519Secret::from_bytes([0x78; 32]);
    let room_secret = RoomSecret::from_bytes([0x9a; 32]);
    let caps = Caps::default();
    let input = AuthTranscriptInput {
        room_id: RoomId([0xbc; 16]),
        pubkey_initiator: &kp_i.public_key(),
        pubkey_responder: &kp_r.public_key(),
        enc_pubkey_initiator: &enc_i.public_key(),
        enc_pubkey_responder: &enc_r.public_key(),
        nonce_initiator: &[0x01; 32],
        nonce_responder: &[0x02; 32],
        dtls_fingerprint_initiator: &[0x03; 32],
        dtls_fingerprint_responder: &[0x04; 32],
        caps_initiator: &caps,
        caps_responder: &caps,
        version: PROTOCOL_VERSION,
    };
    let transcript = build_auth_transcript(&input).expect("build auth transcript");
    let auth_tag = compute_auth_tag(&room_secret, &transcript);
    let auth_sig = sign_auth(&kp_i, &transcript, &auth_tag);
    format!(
        "transcript={}\nauth_tag={}\nauth_sig={}",
        to_hex(&transcript),
        to_hex(&auth_tag),
        to_hex(&auth_sig),
    )
}

#[allow(dead_code)]
pub(crate) fn vector_crypto_genesis_raw_signed_envelope() -> String {
    let kp = SigningKeyPair::from_bytes(&[0x21; 32]);
    let body = RoomGenesisBody {
        mode: RoomMode::Collaborative,
        creator_pubkey: kp.public_key(),
        created_ms: UnixMs::new(1_700_000_001_234),
        nonce: [0xde; 16],
    };
    let env = RawSignedEnvelope::sign(&body, &kp).expect("sign genesis envelope");
    let room_id = RoomId::from_genesis_bytes(&env.raw_body_bytes);
    let record_hash = env.record_hash().expect("record hash");
    let wire = env
        .encode_bounded(DEFAULT_MAX_ENVELOPE)
        .expect("encode genesis envelope");
    format!(
        "room_id={}\nrecord_hash={}\nenvelope_cbor={}",
        to_hex(&room_id.0),
        to_hex(&record_hash),
        to_hex(&wire),
    )
}

#[allow(dead_code)]
pub(crate) fn vector_crypto_signed_outer_envelope() -> String {
    let kp = SigningKeyPair::from_bytes(&[0x42; 32]);
    let payload = Envelope::encode_payload(
        &Value::Map(vec![(
            Value::Text("reason".into()),
            Value::Text("bye".into()),
        )]),
        DEFAULT_MAX_ENVELOPE,
    )
    .expect("encode payload");
    let mut env = Envelope {
        v: PROTOCOL_VERSION,
        t: 0x05,
        flags: ENVELOPE_FLAG_BULK,
        room: RoomId([0xef; 16]),
        stream: Some(StreamId([0x10; 16])),
        author: None,
        seq: Some(3),
        payload,
        sig: None,
    };
    env.sign(&kp).expect("sign outer envelope");
    let wire = env
        .encode_bounded(DEFAULT_MAX_ENVELOPE)
        .expect("encode outer envelope");
    to_hex(&wire)
}

#[allow(dead_code)]
pub(crate) fn all_crypto_golden_vectors() -> [(&'static str, String); 6] {
    [
        (
            "crypto_ed25519_signature",
            vector_crypto_ed25519_signature(),
        ),
        ("crypto_x25519_aead", vector_crypto_x25519_aead()),
        ("crypto_room_derivations", vector_crypto_room_derivations()),
        ("crypto_auth_transcript", vector_crypto_auth_transcript()),
        (
            "crypto_genesis_raw_signed_envelope",
            vector_crypto_genesis_raw_signed_envelope(),
        ),
        (
            "crypto_signed_outer_envelope",
            vector_crypto_signed_outer_envelope(),
        ),
    ]
}
