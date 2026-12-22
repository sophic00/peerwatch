//! Normative v3 cryptographic primitives, secret wrappers, domain-separated
//! hashes, and `AUTH` transcript helpers (`docs/spec/protocol.md §1.3, §3, §4.3,
//! §5, §6.2, §6.5, §11.2, §11.3`).
//!
//! All APIs are deterministic and perform zero I/O or ambient randomness so
//! native and `wasm32` targets produce identical bytes.

use core::fmt;

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret};
use zeroize::Zeroize;

use crate::cbor::encode_canonical;
use crate::errors::WireError;
use crate::types::{
    Alias, AuthNonce, Caps, ChannelId, EncPubKeyBytes, Hash32, InviteId, Mac32, Nonce24, PeerId,
    PublicKeyBytes, RoomId, SignatureBytes, StreamId,
};

/// Normative v3 domain separation prefixes (`docs/spec/protocol.md`).
pub mod domain {
    pub const ENVELOPE: &[u8] = b"pw-envelope-v3";
    pub const PEER: &[u8] = b"pw-peer-v3";
    pub const GENESIS: &[u8] = b"pw-genesis-v3";
    pub const CHANNEL: &[u8] = b"pw-channel-v3";
    pub const ALIAS: &[u8] = b"pw-alias-v3";
    pub const INVITE: &[u8] = b"pw-invite-v3";
    pub const INVITE_GRANT: &[u8] = b"pw-invite-grant-v3";
    pub const JOIN: &[u8] = b"pw-join-v3";
    pub const BLOCK: &[u8] = b"pw-block-v3";
    pub const MERKLE: &[u8] = b"pw-merkle-v3";
    pub const MANIFEST: &[u8] = b"pw-manifest-v3";
    pub const MANIFEST_CHUNK: &[u8] = b"pw-manifest-chunk-v3";
    pub const CONTENT: &[u8] = b"pw-content-v3";
    pub const SUBTITLE: &[u8] = b"pw-sub-v3";
    pub const PROPOSAL: &[u8] = b"pw-proposal-v3";
    pub const VOTE: &[u8] = b"pw-vote-v3";
    pub const LEASE: &[u8] = b"pw-lease-v3";
    pub const CERT: &[u8] = b"pw-cert-v3";
    pub const RECORD: &[u8] = b"pw-record-v3";
    pub const MEMBER_ADD: &[u8] = b"pw-member-add-v3";
    pub const BYE: &[u8] = b"pw-bye-v3";
    pub const SIGNAL_KEY: &[u8] = b"pw-signal-key-v3";
    pub const AUTH: &[u8] = b"pw-auth-v3";
    pub const AUTH_TAG: &[u8] = b"pw-auth-tag-v3";
    pub const AUTH_SIG: &[u8] = b"pw-auth-sig-v3";
    pub const SIGNAL: &[u8] = b"pw-signal-v3";
    pub const SIGNAL_SIG: &[u8] = b"pw-signal-sig-v3";
}

macro_rules! secret_bytes_wrapper {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        pub struct $name([u8; 32]);

        impl $name {
            /// Wrap raw 32-byte secret material.
            #[must_use]
            pub const fn from_bytes(bytes: [u8; 32]) -> Self {
                Self(bytes)
            }

            /// Borrow the underlying 32-byte secret material.
            #[must_use]
            pub const fn as_bytes(&self) -> &[u8; 32] {
                &self.0
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                self.0.zeroize();
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "([REDACTED])"))
            }
        }

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                bool::from(self.0.ct_eq(&other.0))
            }
        }

        impl Eq for $name {}
    };
}

secret_bytes_wrapper!(
    RoomSecret,
    "Room-scoped 32-byte shared secret (zeroized on drop, redacted in `Debug`)."
);
secret_bytes_wrapper!(
    AeadKey,
    "Derived 32-byte XChaCha20-Poly1305 / HMAC key (zeroized on drop, redacted in `Debug`)."
);
secret_bytes_wrapper!(
    SharedSecretBytes,
    "Derived 32-byte X25519 Diffie-Hellman shared secret (zeroized on drop, redacted in `Debug`)."
);

/// Deterministic Ed25519 signing keypair wrapper with redacted `Debug` output.
pub struct SigningKeyPair(SigningKey);

impl SigningKeyPair {
    /// Construct an Ed25519 signing keypair from a 32-byte seed.
    #[must_use]
    pub fn from_bytes(seed: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(seed))
    }

    /// Export the 32-byte secret seed.
    #[must_use]
    pub fn to_secret_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    /// Return the corresponding 32-byte Ed25519 public key.
    #[must_use]
    pub fn public_key(&self) -> PublicKeyBytes {
        self.0.verifying_key().to_bytes()
    }

    /// Derive the normative [`PeerId`] for this keypair.
    #[must_use]
    pub fn peer_id(&self) -> PeerId {
        derive_peer_id(&self.public_key())
    }

    /// Sign `domain || msg` using Ed25519.
    #[must_use]
    pub fn sign(&self, domain: &[u8], msg: &[u8]) -> SignatureBytes {
        self.sign_parts(domain, &[msg])
    }

    /// Sign `domain || parts[0] || parts[1] || ...` using Ed25519.
    #[must_use]
    pub fn sign_parts(&self, domain: &[u8], parts: &[&[u8]]) -> SignatureBytes {
        let buf = concat_parts(domain, parts);
        self.0.sign(&buf).to_bytes()
    }
}

impl fmt::Debug for SigningKeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SigningKeyPair([REDACTED])")
    }
}

/// Strictly verify an Ed25519 signature over `domain || msg`.
///
/// # Errors
///
/// Returns [`WireError::InvalidPublicKey`] if `pubkey` is not a valid Ed25519
/// encoding, or [`WireError::InvalidSignature`] if strict verification fails.
pub fn verify_ed25519(
    pubkey: &PublicKeyBytes,
    domain: &[u8],
    msg: &[u8],
    sig: &SignatureBytes,
) -> Result<(), WireError> {
    verify_ed25519_parts(pubkey, domain, &[msg], sig)
}

/// Strictly verify an Ed25519 signature over `domain || parts...`.
///
/// Uses `verify_strict` to reject small-order public keys and malleable
/// signatures.
///
/// # Errors
///
/// Returns [`WireError::InvalidPublicKey`] if `pubkey` cannot be parsed, or
/// [`WireError::InvalidSignature`] if strict signature verification fails.
pub fn verify_ed25519_parts(
    pubkey: &PublicKeyBytes,
    domain: &[u8],
    parts: &[&[u8]],
    sig: &SignatureBytes,
) -> Result<(), WireError> {
    let vk = VerifyingKey::from_bytes(pubkey).map_err(|_| WireError::InvalidPublicKey)?;
    let signature = Signature::from_bytes(sig);
    let buf = concat_parts(domain, parts);
    vk.verify_strict(&buf, &signature)
        .map_err(|_| WireError::InvalidSignature)
}

/// X25519 secret key wrapper with redacted `Debug` output and zeroization on drop.
pub struct X25519Secret(StaticSecret);

impl X25519Secret {
    /// Wrap a 32-byte X25519 secret scalar.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(StaticSecret::from(bytes))
    }

    /// Export the 32-byte secret scalar.
    #[must_use]
    pub fn to_secret_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    /// Derive the corresponding 32-byte X25519 public key.
    #[must_use]
    pub fn public_key(&self) -> EncPubKeyBytes {
        X25519PublicKey::from(&self.0).to_bytes()
    }

    /// Perform X25519 Diffie-Hellman and reject non-contributory shared secrets.
    ///
    /// # Errors
    ///
    /// Returns [`WireError::NonContributoryKey`] if `their_public` produces an
    /// all-zero shared secret (e.g. a low-order curve point).
    pub fn diffie_hellman(
        &self,
        their_public: &EncPubKeyBytes,
    ) -> Result<SharedSecretBytes, WireError> {
        let shared = self.0.diffie_hellman(&X25519PublicKey::from(*their_public));
        if !shared.was_contributory() {
            return Err(WireError::NonContributoryKey);
        }
        Ok(SharedSecretBytes::from_bytes(shared.to_bytes()))
    }
}

impl fmt::Debug for X25519Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("X25519Secret([REDACTED])")
    }
}

fn hmac_sha256_state(key: &[u8], parts: &[&[u8]]) -> Hmac<Sha256> {
    let mut mac = <Hmac<Sha256> as hkdf::HmacImpl>::new_from_slice(key);
    for part in parts {
        mac.update(part);
    }
    mac
}

/// Compute `HMAC-SHA256(key, parts...)`.
#[must_use]
pub fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> Mac32 {
    hmac_sha256_state(key, parts).finalize().into_bytes().into()
}

/// Constant-time verify `HMAC-SHA256(key, parts...) == expected`.
///
/// # Errors
///
/// Returns [`WireError::InvalidMac`] if the tag does not match.
pub fn verify_hmac_sha256(key: &[u8], parts: &[&[u8]], expected: &Mac32) -> Result<(), WireError> {
    hmac_sha256_state(key, parts)
        .verify_slice(expected)
        .map_err(|_| WireError::InvalidMac)
}

/// Derive a 32-byte key via `HKDF-SHA256(ikm, salt, info)`.
///
/// # Errors
///
/// Returns [`WireError::KeyDerivationFailed`] if HKDF expansion fails.
pub fn hkdf_sha256_key(ikm: &[u8], salt: Option<&[u8]>, info: &[u8]) -> Result<AeadKey, WireError> {
    let hk = Hkdf::<Sha256>::new(salt, ikm);
    let mut key = AeadKey([0u8; 32]);
    hk.expand(info, &mut key.0)
        .map_err(|_| WireError::KeyDerivationFailed)?;
    Ok(key)
}

/// Encrypt `plaintext` with `aad` using XChaCha20-Poly1305.
///
/// # Errors
///
/// Returns [`WireError::AeadEncryptFailed`] if encryption fails.
pub fn aead_encrypt(
    key: &AeadKey,
    nonce: &Nonce24,
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, WireError> {
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let xnonce = XNonce::from(*nonce);
    cipher
        .encrypt(
            &xnonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| WireError::AeadEncryptFailed)
}

/// Decrypt and authenticate `ciphertext` with `aad` using XChaCha20-Poly1305.
///
/// # Errors
///
/// Returns [`WireError::AeadDecryptFailed`] if authentication or decryption fails.
pub fn aead_decrypt(
    key: &AeadKey,
    nonce: &Nonce24,
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, WireError> {
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let xnonce = XNonce::from(*nonce);
    cipher
        .decrypt(
            &xnonce,
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| WireError::AeadDecryptFailed)
}

/// Perform X25519 DH + `HKDF-SHA256` + XChaCha20-Poly1305 encryption.
///
/// # Errors
///
/// Returns [`WireError::NonContributoryKey`], [`WireError::KeyDerivationFailed`],
/// or [`WireError::AeadEncryptFailed`] on failure.
pub fn seal_x25519_aead(
    ephemeral_secret: &X25519Secret,
    recipient_pub: &EncPubKeyBytes,
    salt: Option<&[u8]>,
    info: &[u8],
    nonce: &Nonce24,
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, WireError> {
    let shared = ephemeral_secret.diffie_hellman(recipient_pub)?;
    let key = hkdf_sha256_key(shared.as_bytes(), salt, info)?;
    aead_encrypt(&key, nonce, plaintext, aad)
}

/// Perform X25519 DH + `HKDF-SHA256` + XChaCha20-Poly1305 decryption.
///
/// # Errors
///
/// Returns [`WireError::NonContributoryKey`], [`WireError::KeyDerivationFailed`],
/// or [`WireError::AeadDecryptFailed`] on failure.
pub fn open_x25519_aead(
    recipient_secret: &X25519Secret,
    ephemeral_pub: &EncPubKeyBytes,
    salt: Option<&[u8]>,
    info: &[u8],
    nonce: &Nonce24,
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, WireError> {
    let shared = recipient_secret.diffie_hellman(ephemeral_pub)?;
    let key = hkdf_sha256_key(shared.as_bytes(), salt, info)?;
    aead_decrypt(&key, nonce, ciphertext, aad)
}

/// Compute `BLAKE3(domain || parts...)`.
#[must_use]
pub fn blake3_domain(domain: &[u8], parts: &[&[u8]]) -> Hash32 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain);
    for part in parts {
        hasher.update(part);
    }
    *hasher.finalize().as_bytes()
}

/// Derive `PeerId = BLAKE3("pw-peer-v3" || pubkey)`.
#[must_use]
pub fn derive_peer_id(pubkey: &PublicKeyBytes) -> PeerId {
    PeerId(blake3_domain(domain::PEER, &[pubkey]))
}

/// Derive genesis-pinned `RoomId = BLAKE3("pw-genesis-v3" || raw_genesis_body)[0..16]`.
#[must_use]
pub fn derive_room_id(raw_genesis_body: &[u8]) -> RoomId {
    RoomId(first_16(&blake3_domain(
        domain::GENESIS,
        &[raw_genesis_body],
    )))
}

/// Derive `room_channel = BLAKE3("pw-channel-v3" || room_id || room_secret)`.
#[must_use]
pub fn derive_room_channel(room_id: RoomId, room_secret: &RoomSecret) -> ChannelId {
    blake3_domain(domain::CHANNEL, &[&room_id.0, room_secret.as_bytes()])
}

/// Derive `alias = HMAC-SHA256(room_secret, "pw-alias-v3" || peer_id)[0..16]`.
#[must_use]
pub fn derive_alias(room_secret: &RoomSecret, peer_id: PeerId) -> Alias {
    first_16(&hmac_sha256(
        room_secret.as_bytes(),
        &[domain::ALIAS, &peer_id.0],
    ))
}

/// Derive `invite_channel = BLAKE3("pw-invite-v3" || room_id || invite_id)`.
#[must_use]
pub fn derive_invite_channel(room_id: RoomId, invite_id: &InviteId) -> ChannelId {
    blake3_domain(domain::INVITE, &[&room_id.0, invite_id])
}

/// Derive `invite_key = HKDF-SHA256(secret, salt=room_id || invite_id, info="pw-invite-v3", L=32)`.
///
/// # Errors
///
/// Returns [`WireError::KeyDerivationFailed`] if HKDF expansion fails.
pub fn derive_invite_key(
    secret: &[u8],
    room_id: RoomId,
    invite_id: &InviteId,
) -> Result<AeadKey, WireError> {
    let salt = [room_id.0, *invite_id];
    hkdf_sha256_key(secret, Some(salt.as_flattened()), domain::INVITE)
}

/// Derive `signal_key = HKDF-SHA256(shared_secret, salt=room_channel, info="pw-signal-v3", L=32)`.
///
/// # Errors
///
/// Returns [`WireError::KeyDerivationFailed`] if HKDF expansion fails.
pub fn derive_signal_key(
    shared_secret: &SharedSecretBytes,
    room_channel: &ChannelId,
) -> Result<AeadKey, WireError> {
    hkdf_sha256_key(shared_secret.as_bytes(), Some(room_channel), domain::SIGNAL)
}

/// Compute `HMAC-SHA256(invite_key, "pw-join-v3" || room_id || invite_id || pubkey || join_pub || nonce)`.
#[must_use]
pub fn compute_join_proof(
    invite_key: &AeadKey,
    room_id: RoomId,
    invite_id: &InviteId,
    pubkey: &PublicKeyBytes,
    join_pub: &EncPubKeyBytes,
    nonce: &AuthNonce,
) -> Mac32 {
    hmac_sha256(
        invite_key.as_bytes(),
        &[domain::JOIN, &room_id.0, invite_id, pubkey, join_pub, nonce],
    )
}

/// Constant-time verify a `JoinRequest` HMAC proof.
///
/// # Errors
///
/// Returns [`WireError::InvalidMac`] if `expected` does not match.
pub fn verify_join_proof(
    invite_key: &AeadKey,
    room_id: RoomId,
    invite_id: &InviteId,
    pubkey: &PublicKeyBytes,
    join_pub: &EncPubKeyBytes,
    nonce: &AuthNonce,
    expected: &Mac32,
) -> Result<(), WireError> {
    verify_hmac_sha256(
        invite_key.as_bytes(),
        &[domain::JOIN, &room_id.0, invite_id, pubkey, join_pub, nonce],
        expected,
    )
}

/// Compute `manifest_hash = BLAKE3("pw-manifest-v3" || canonical(manifest_body))`.
#[must_use]
pub fn hash_manifest(canonical_manifest_body: &[u8]) -> Hash32 {
    blake3_domain(domain::MANIFEST, &[canonical_manifest_body])
}

/// Compute `chunk_hash = BLAKE3("pw-manifest-chunk-v3" || canonical(chunk_body))`.
#[must_use]
pub fn hash_manifest_chunk(canonical_chunk_body: &[u8]) -> Hash32 {
    blake3_domain(domain::MANIFEST_CHUNK, &[canonical_chunk_body])
}

/// Derive `content_id = BLAKE3("pw-content-v3" || stream_id || final_manifest_hash)`.
#[must_use]
pub fn derive_content_id(stream_id: StreamId, final_manifest_hash: &Hash32) -> Hash32 {
    blake3_domain(domain::CONTENT, &[&stream_id.0, final_manifest_hash])
}

/// Compute subtitle hash `BLAKE3("pw-sub-v3" || bytes)`.
#[must_use]
pub fn hash_subtitle(subtitle_bytes: &[u8]) -> Hash32 {
    blake3_domain(domain::SUBTITLE, &[subtitle_bytes])
}

/// Compute `proposal_id = BLAKE3("pw-proposal-v3" || raw_proposal_body)`.
#[must_use]
pub fn hash_proposal(raw_proposal_body: &[u8]) -> Hash32 {
    blake3_domain(domain::PROPOSAL, &[raw_proposal_body])
}

/// Compute `vote_id = BLAKE3("pw-vote-v3" || raw_vote_body)`.
#[must_use]
pub fn hash_vote(raw_vote_body: &[u8]) -> Hash32 {
    blake3_domain(domain::VOTE, &[raw_vote_body])
}

/// Compute `lease_hash = BLAKE3("pw-lease-v3" || raw_lease_body)`.
#[must_use]
pub fn hash_lease(raw_lease_body: &[u8]) -> Hash32 {
    blake3_domain(domain::LEASE, &[raw_lease_body])
}

/// Compute `cert_hash = BLAKE3("pw-cert-v3" || raw_cert_body)`.
#[must_use]
pub fn hash_cert(raw_cert_body: &[u8]) -> Hash32 {
    blake3_domain(domain::CERT, &[raw_cert_body])
}

/// Compute `record_hash = BLAKE3("pw-record-v3" || canonical(raw_signed_envelope))`.
#[must_use]
pub fn hash_record(canonical_raw_signed_envelope: &[u8]) -> Hash32 {
    blake3_domain(domain::RECORD, &[canonical_raw_signed_envelope])
}

/// Inputs for building the DTLS-bound `AUTH` handshake transcript
/// (`docs/spec/protocol.md §4.3`).
#[derive(Debug, Clone, Copy)]
pub struct AuthTranscriptInput<'a> {
    pub room_id: RoomId,
    pub pubkey_initiator: &'a PublicKeyBytes,
    pub pubkey_responder: &'a PublicKeyBytes,
    pub enc_pubkey_initiator: &'a EncPubKeyBytes,
    pub enc_pubkey_responder: &'a EncPubKeyBytes,
    pub nonce_initiator: &'a AuthNonce,
    pub nonce_responder: &'a AuthNonce,
    pub dtls_fingerprint_initiator: &'a Hash32,
    pub dtls_fingerprint_responder: &'a Hash32,
    pub caps_initiator: &'a Caps,
    pub caps_responder: &'a Caps,
    pub version: u32,
}

/// Build the canonical `AUTH` transcript byte string (`docs/spec/protocol.md §4.3`).
///
/// # Errors
///
/// Propagates canonical CBOR encoding errors for either peer's [`Caps`].
pub fn build_auth_transcript(input: &AuthTranscriptInput<'_>) -> Result<Vec<u8>, WireError> {
    let caps_i = encode_canonical(input.caps_initiator)?;
    let caps_r = encode_canonical(input.caps_responder)?;
    let version_be = input.version.to_be_bytes();
    Ok(concat_parts(
        domain::AUTH,
        &[
            &input.room_id.0,
            input.pubkey_initiator,
            input.pubkey_responder,
            input.enc_pubkey_initiator,
            input.enc_pubkey_responder,
            input.nonce_initiator,
            input.nonce_responder,
            input.dtls_fingerprint_initiator,
            input.dtls_fingerprint_responder,
            &caps_i,
            &caps_r,
            &version_be,
        ],
    ))
}

/// Compute `auth_tag = HMAC-SHA256(room_secret, "pw-auth-tag-v3" || transcript)`.
#[must_use]
pub fn compute_auth_tag(room_secret: &RoomSecret, transcript: &[u8]) -> Mac32 {
    hmac_sha256(room_secret.as_bytes(), &[domain::AUTH_TAG, transcript])
}

/// Constant-time verify `auth_tag` against `room_secret` and `transcript`.
///
/// # Errors
///
/// Returns [`WireError::InvalidMac`] if `expected` does not match.
pub fn verify_auth_tag(
    room_secret: &RoomSecret,
    transcript: &[u8],
    expected: &Mac32,
) -> Result<(), WireError> {
    verify_hmac_sha256(
        room_secret.as_bytes(),
        &[domain::AUTH_TAG, transcript],
        expected,
    )
}

/// Sign `auth_sig = Ed25519(sk, "pw-auth-sig-v3" || transcript || auth_tag)`.
#[must_use]
pub fn sign_auth(keypair: &SigningKeyPair, transcript: &[u8], auth_tag: &Mac32) -> SignatureBytes {
    keypair.sign_parts(domain::AUTH_SIG, &[transcript, auth_tag])
}

/// Strictly verify `auth_sig` against `pubkey`, `transcript`, and `auth_tag`.
///
/// # Errors
///
/// Returns [`WireError::InvalidPublicKey`] or [`WireError::InvalidSignature`]
/// if verification fails.
pub fn verify_auth_sig(
    pubkey: &PublicKeyBytes,
    transcript: &[u8],
    auth_tag: &Mac32,
    sig: &SignatureBytes,
) -> Result<(), WireError> {
    verify_ed25519_parts(pubkey, domain::AUTH_SIG, &[transcript, auth_tag], sig)
}

const fn first_16(hash: &Hash32) -> [u8; 16] {
    let [
        b0,
        b1,
        b2,
        b3,
        b4,
        b5,
        b6,
        b7,
        b8,
        b9,
        b10,
        b11,
        b12,
        b13,
        b14,
        b15,
        ..,
    ] = *hash;
    [
        b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, b12, b13, b14, b15,
    ]
}

pub(crate) fn concat_parts(domain: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let cap = parts
        .iter()
        .fold(domain.len(), |acc, part| acc.saturating_add(part.len()));
    let mut out = Vec::with_capacity(cap);
    out.extend_from_slice(domain);
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::errors::ByeCode;
    use crate::types::PROTOCOL_VERSION;

    fn from_hex<const N: usize>(hex: &str) -> [u8; N] {
        let mut out = [0u8; N];
        let (chunks, remainder) = hex.as_bytes().as_chunks::<2>();
        assert!(remainder.is_empty(), "trailing hex chars");
        assert_eq!(chunks.len(), N, "hex length");
        for (dst, pair) in out.iter_mut().zip(chunks.iter()) {
            let pair_str = core::str::from_utf8(pair).expect("ascii hex");
            *dst = u8::from_str_radix(pair_str, 16).expect("valid hex byte");
        }
        out
    }

    fn to_hex(bytes: &[u8]) -> String {
        use core::fmt::Write;
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            let _ = write!(s, "{b:02x}");
        }
        s
    }

    #[test]
    fn rfc8032_ed25519_test_vector_and_strict_checks() {
        // RFC 8032 §7.1 TEST 1 (empty message)
        let seed: [u8; 32] =
            from_hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
        let expected_pk = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        let expected_sig = "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b";

        let kp = SigningKeyPair::from_bytes(&seed);
        assert_eq!(to_hex(&kp.public_key()), expected_pk);
        let sig = kp.sign(b"", b"");
        assert_eq!(to_hex(&sig), expected_sig);
        verify_ed25519(&kp.public_key(), b"", b"", &sig).expect("valid RFC 8032 signature");

        assert_eq!(
            verify_ed25519(&kp.public_key(), domain::ENVELOPE, b"", &sig),
            Err(WireError::InvalidSignature)
        );

        // Reject malleated s + L (Ed25519 group order L, little-endian).
        let l_le: [u8; 32] =
            from_hex("edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010");
        let mut malleated = sig;
        let mut carry = 0_u16;
        for (sb, lb) in malleated[32..64].iter_mut().zip(l_le.iter()) {
            let sum = u16::from(*sb) + u16::from(*lb) + carry;
            *sb = sum.to_le_bytes()[0];
            carry = sum >> 8;
        }
        assert_eq!(
            verify_ed25519(&kp.public_key(), b"", b"", &malleated),
            Err(WireError::InvalidSignature)
        );

        // Small-order / invalid public key (all-zero identity point in verify_strict).
        let zero_pk = [0u8; 32];
        assert!(matches!(
            verify_ed25519(&zero_pk, b"", b"", &[0u8; 64]),
            Err(WireError::InvalidPublicKey | WireError::InvalidSignature)
        ));
    }

    #[test]
    fn rfc7748_x25519_vector_commutativity_and_low_order_rejection() {
        // RFC 7748 §6.1 Alice/Bob keys
        let alice_sk = X25519Secret::from_bytes(from_hex(
            "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a",
        ));
        let bob_sk = X25519Secret::from_bytes(from_hex(
            "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb",
        ));
        assert_eq!(
            to_hex(&alice_sk.public_key()),
            "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
        );
        assert_eq!(
            to_hex(&bob_sk.public_key()),
            "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
        );
        let s_ab = alice_sk
            .diffie_hellman(&bob_sk.public_key())
            .expect("alice->bob");
        let s_ba = bob_sk
            .diffie_hellman(&alice_sk.public_key())
            .expect("bob->alice");
        assert_eq!(s_ab, s_ba);
        assert_eq!(
            to_hex(s_ab.as_bytes()),
            "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
        );

        assert_eq!(
            alice_sk.diffie_hellman(&[0u8; 32]),
            Err(WireError::NonContributoryKey)
        );
    }

    #[test]
    fn rfc4231_hmac_and_rfc5869_hkdf_vectors() {
        // RFC 4231 Test Case 2 (key = "Jefe", data = "what do ya want for nothing?")
        let expected_mac = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
        let mac = hmac_sha256(b"Jefe", &[b"what do ya want for nothing?"]);
        assert_eq!(to_hex(&mac), expected_mac);
        verify_hmac_sha256(b"Jefe", &[b"what do ya want for nothing?"], &mac).expect("verify");
        let mut bad_mac = mac;
        bad_mac[0] ^= 1;
        assert_eq!(
            verify_hmac_sha256(b"Jefe", &[b"what do ya want for nothing?"], &bad_mac),
            Err(WireError::InvalidMac)
        );

        let key32 = [0x5au8; 32];
        assert_eq!(
            hmac_sha256(&key32, &[b"a", b"bc"]),
            hmac_sha256(&key32, &[b"ab", b"c"])
        );

        // RFC 5869 Test Case 1 (first 32 bytes of OKM)
        let ikm = [0x0bu8; 22];
        let salt: [u8; 13] = from_hex("000102030405060708090a0b0c");
        let info: [u8; 10] = from_hex("f0f1f2f3f4f5f6f7f8f9");
        let okm = hkdf_sha256_key(&ikm, Some(&salt), &info).expect("hkdf");
        assert_eq!(
            to_hex(okm.as_bytes()),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf"
        );
    }

    #[test]
    fn xchacha20poly1305_and_x25519_aead_roundtrip_and_tampering() {
        let key = AeadKey::from_bytes([0x11u8; 32]);
        let wrong_key = AeadKey::from_bytes([0x12u8; 32]);
        let nonce = [0x22u8; 24];
        let wrong_nonce = [0x23u8; 24];
        let pt = b"peerwatch secret payload";
        let aad = b"header-v3";

        let ct = aead_encrypt(&key, &nonce, pt, aad).expect("encrypt");
        assert_eq!(aead_decrypt(&key, &nonce, &ct, aad).expect("decrypt"), pt);
        assert_eq!(
            aead_decrypt(&wrong_key, &nonce, &ct, aad),
            Err(WireError::AeadDecryptFailed)
        );
        assert_eq!(
            aead_decrypt(&key, &wrong_nonce, &ct, aad),
            Err(WireError::AeadDecryptFailed)
        );
        assert_eq!(
            aead_decrypt(&key, &nonce, &ct, b"wrong-aad"),
            Err(WireError::AeadDecryptFailed)
        );
        let truncated = &ct[..ct.len() - 1];
        assert_eq!(
            aead_decrypt(&key, &nonce, truncated, aad),
            Err(WireError::AeadDecryptFailed)
        );

        let eph = X25519Secret::from_bytes([0x31u8; 32]);
        let rec = X25519Secret::from_bytes([0x41u8; 32]);
        let sealed = seal_x25519_aead(
            &eph,
            &rec.public_key(),
            Some(b"salt"),
            domain::SIGNAL,
            &nonce,
            pt,
            aad,
        )
        .expect("seal");
        let opened = open_x25519_aead(
            &rec,
            &eph.public_key(),
            Some(b"salt"),
            domain::SIGNAL,
            &nonce,
            &sealed,
            aad,
        )
        .expect("open");
        assert_eq!(opened, pt);
    }

    #[test]
    fn domain_hashes_and_derivations_are_separated() {
        let body = b"same-payload";
        let all = [
            hash_manifest(body),
            hash_manifest_chunk(body),
            hash_subtitle(body),
            hash_proposal(body),
            hash_vote(body),
            hash_lease(body),
            hash_cert(body),
            hash_record(body),
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_ne!(
            derive_content_id(StreamId([1; 16]), &hash_manifest(body)),
            derive_content_id(StreamId([2; 16]), &hash_manifest(body))
        );

        let room_id = derive_room_id(b"genesis-bytes");
        let room_secret = RoomSecret::from_bytes([0x77u8; 32]);
        let room_ch = derive_room_channel(room_id, &room_secret);
        let inv_id = [0x88u8; 16];
        assert_ne!(room_ch, derive_invite_channel(room_id, &inv_id));
        let inv_key = derive_invite_key(b"invite-secret", room_id, &inv_id).expect("invite key");
        let kp_i = SigningKeyPair::from_bytes(&[0x01; 32]);
        let proof = compute_join_proof(
            &inv_key,
            room_id,
            &inv_id,
            &kp_i.public_key(),
            &[0xaa; 32],
            &[0xbb; 32],
        );
        verify_join_proof(
            &inv_key,
            room_id,
            &inv_id,
            &kp_i.public_key(),
            &[0xaa; 32],
            &[0xbb; 32],
            &proof,
        )
        .expect("join proof");

        let enc_i = X25519Secret::from_bytes([0x11; 32]);
        let enc_r = X25519Secret::from_bytes([0x22; 32]);
        let shared = enc_i.diffie_hellman(&enc_r.public_key()).expect("dh");
        let sig_key = derive_signal_key(&shared, &room_ch).expect("signal key");

        for (dbg, secret_hex) in [
            (format!("{room_secret:?}"), to_hex(room_secret.as_bytes())),
            (format!("{inv_key:?}"), to_hex(inv_key.as_bytes())),
            (format!("{sig_key:?}"), to_hex(sig_key.as_bytes())),
            (format!("{shared:?}"), to_hex(shared.as_bytes())),
            (format!("{kp_i:?}"), to_hex(&kp_i.to_secret_bytes())),
            (format!("{enc_i:?}"), to_hex(&enc_i.to_secret_bytes())),
        ] {
            assert!(dbg.contains("REDACTED"), "debug missing REDACTED: {dbg}");
            assert!(!dbg.contains(&secret_hex), "debug leaked secret: {dbg}");
        }
    }

    #[test]
    fn auth_transcript_binding_and_bye_codes() {
        let room_id = derive_room_id(b"genesis-bytes");
        let room_secret = RoomSecret::from_bytes([0x77u8; 32]);
        let kp_i = SigningKeyPair::from_bytes(&[0x01; 32]);
        let kp_r = SigningKeyPair::from_bytes(&[0x02; 32]);
        let enc_i = X25519Secret::from_bytes([0x11; 32]);
        let enc_r = X25519Secret::from_bytes([0x22; 32]);
        let caps = Caps::default();
        let t_in = AuthTranscriptInput {
            room_id,
            pubkey_initiator: &kp_i.public_key(),
            pubkey_responder: &kp_r.public_key(),
            enc_pubkey_initiator: &enc_i.public_key(),
            enc_pubkey_responder: &enc_r.public_key(),
            nonce_initiator: &[0x03; 32],
            nonce_responder: &[0x04; 32],
            dtls_fingerprint_initiator: &[0x05; 32],
            dtls_fingerprint_responder: &[0x06; 32],
            caps_initiator: &caps,
            caps_responder: &caps,
            version: PROTOCOL_VERSION,
        };
        let transcript = build_auth_transcript(&t_in).expect("transcript");
        let tag = compute_auth_tag(&room_secret, &transcript);
        verify_auth_tag(&room_secret, &transcript, &tag).expect("tag ok");
        let sig = sign_auth(&kp_i, &transcript, &tag);
        verify_auth_sig(&kp_i.public_key(), &transcript, &tag, &sig).expect("auth sig ok");

        let swapped = AuthTranscriptInput {
            pubkey_initiator: t_in.pubkey_responder,
            pubkey_responder: t_in.pubkey_initiator,
            ..t_in
        };
        let swapped_t = build_auth_transcript(&swapped).expect("swapped");
        assert_ne!(transcript, swapped_t);
        assert_eq!(
            verify_auth_tag(&room_secret, &swapped_t, &tag),
            Err(WireError::InvalidMac)
        );
        assert_eq!(
            verify_auth_sig(&kp_i.public_key(), &swapped_t, &tag, &sig),
            Err(WireError::InvalidSignature)
        );

        let wrong_secret = RoomSecret::from_bytes([0x78; 32]);
        assert_eq!(
            verify_auth_tag(&wrong_secret, &transcript, &tag),
            Err(WireError::InvalidMac)
        );
        let bad_fp = AuthTranscriptInput {
            dtls_fingerprint_initiator: &[0x99; 32],
            ..t_in
        };
        assert_ne!(build_auth_transcript(&bad_fp).expect("bad fp"), transcript);
        let bad_caps = Caps {
            max_h264_level: 52,
            ..Caps::default()
        };
        let bad_caps_in = AuthTranscriptInput {
            caps_initiator: &bad_caps,
            ..t_in
        };
        assert_ne!(
            build_auth_transcript(&bad_caps_in).expect("bad caps"),
            transcript
        );

        assert_eq!(WireError::InvalidPublicKey.bye_code(), ByeCode::AuthFailed);
        assert_eq!(WireError::InvalidSignature.bye_code(), ByeCode::AuthFailed);
        assert_eq!(WireError::InvalidMac.bye_code(), ByeCode::AuthFailed);
        assert_eq!(
            WireError::NonContributoryKey.bye_code(),
            ByeCode::ProtocolViolation
        );
        assert_eq!(
            WireError::AeadDecryptFailed.bye_code(),
            ByeCode::ProtocolViolation
        );
        assert_eq!(
            WireError::SignerKeyMismatch.bye_code(),
            ByeCode::ProtocolViolation
        );
        assert_eq!(
            WireError::GenesisRoomIdMismatch {
                expected: room_id,
                actual: RoomId([0; 16]),
            }
            .bye_code(),
            ByeCode::ProtocolViolation
        );
        assert_eq!(
            WireError::MissingSignature.bye_code(),
            ByeCode::ProtocolViolation
        );
        assert_eq!(WireError::AeadEncryptFailed.bye_code(), ByeCode::Internal);
        assert_eq!(WireError::KeyDerivationFailed.bye_code(), ByeCode::Internal);
    }
}
