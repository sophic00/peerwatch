//! Exact-byte signed CRDT record envelopes, genesis-pinned room identity, and
//! compile-time verified record typestates (`docs/spec/protocol.md §2, §5`).

use bytes::Bytes;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::cbor::{
    DecodeLimits, decode_canonical, encode_canonical, encode_canonical_bounded, validate_canonical,
};
use crate::crypto::{SigningKeyPair, blake3_domain, domain, hash_record, verify_ed25519};
use crate::errors::WireError;
use crate::types::{Hash32, PublicKeyBytes, RoomId, RoomMode, SignatureBytes};
use crate::typestate::UnixMs;

/// Trait implemented by typed record bodies wrapped in [`RawSignedEnvelope`].
pub trait SignedBody: Serialize + DeserializeOwned {
    /// Normative domain separator prefixed to `raw_body_bytes` when signing.
    const DOMAIN: &'static [u8];

    /// Ed25519 public key expected to have signed this body.
    fn signer_pubkey(&self) -> PublicKeyBytes;
}

/// Wire wrapper carrying exact canonical CBOR body bytes alongside an Ed25519
/// signature over `T::DOMAIN || raw_body_bytes`.
///
/// Preserving `raw_body_bytes` verbatim lets peers verify and re-gossip signed
/// records without lossy decode/re-encode cycles (including forward-compatible
/// unknown CBOR map keys).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawSignedEnvelope {
    #[serde(with = "crate::cbor::strict_bytes")]
    pub raw_body_bytes: Bytes,
    #[serde(with = "crate::cbor::fixed_bytes")]
    pub signature: SignatureBytes,
}

impl RawSignedEnvelope {
    /// Encode `body` as canonical CBOR and sign `T::DOMAIN || raw_body_bytes`.
    ///
    /// # Errors
    ///
    /// Returns [`WireError::SignerKeyMismatch`] if `body.signer_pubkey()` does
    /// not match `keypair.public_key()`, or propagates canonical CBOR encoding
    /// errors.
    pub fn sign<T: SignedBody>(body: &T, keypair: &SigningKeyPair) -> Result<Self, WireError> {
        if body.signer_pubkey() != keypair.public_key() {
            return Err(WireError::SignerKeyMismatch);
        }
        let raw = encode_canonical(body)?;
        let signature = keypair.sign(T::DOMAIN, &raw);
        Ok(Self {
            raw_body_bytes: Bytes::from(raw),
            signature,
        })
    }

    /// Validate inner `raw_body_bytes` canonicality and encode bounded CBOR.
    ///
    /// # Errors
    ///
    /// Returns inner canonicality/bounds errors or [`WireError::FrameTooLarge`]
    /// if the encoded envelope exceeds `max_bytes`.
    pub fn encode_bounded(&self, max_bytes: usize) -> Result<Vec<u8>, WireError> {
        validate_canonical(
            &self.raw_body_bytes,
            DecodeLimits::for_max_envelope(max_bytes),
        )?;
        encode_canonical_bounded(self, max_bytes)
    }

    /// Decode a [`RawSignedEnvelope`] from canonical CBOR, validating inner
    /// `raw_body_bytes` bounds and canonicality before returning.
    ///
    /// # Errors
    ///
    /// Propagates [`WireError`] on bounds failure or non-canonical CBOR in
    /// either the outer frame or `raw_body_bytes`.
    pub fn decode_bounded(bytes: &[u8], limits: DecodeLimits) -> Result<Self, WireError> {
        let env: Self = decode_canonical(bytes, limits)?;
        validate_canonical(&env.raw_body_bytes, limits)?;
        Ok(env)
    }

    /// Strictly verify `self.signature` over `domain || self.raw_body_bytes`
    /// without decoding the inner body.
    ///
    /// # Errors
    ///
    /// Returns [`WireError::InvalidPublicKey`] or [`WireError::InvalidSignature`]
    /// if verification fails.
    pub fn verify_raw(
        &self,
        domain: &[u8],
        signer_pubkey: &PublicKeyBytes,
    ) -> Result<(), WireError> {
        verify_ed25519(signer_pubkey, domain, &self.raw_body_bytes, &self.signature)
    }

    /// Decode `T` from canonical `raw_body_bytes`, verify `signature` directly
    /// over `T::DOMAIN || raw_body_bytes`, and compute `record_hash`.
    ///
    /// # Errors
    ///
    /// Returns CBOR decode/bounds errors, [`WireError::InvalidPublicKey`], or
    /// [`WireError::InvalidSignature`] on verification failure.
    pub fn verify<T: SignedBody>(
        self,
        limits: DecodeLimits,
    ) -> Result<VerifiedRecord<T>, WireError> {
        let body: T = decode_canonical(&self.raw_body_bytes, limits)?;
        self.verify_raw(T::DOMAIN, &body.signer_pubkey())?;
        let record_hash = self.record_hash()?;
        Ok(VerifiedRecord {
            envelope: self,
            body,
            record_hash,
        })
    }

    /// Verify a [`RoomGenesisBody`] envelope and check its genesis-pinned
    /// [`RoomId`] against `expected_room_id` when provided.
    ///
    /// # Errors
    ///
    /// Propagates [`Self::verify`] errors or returns
    /// [`WireError::GenesisRoomIdMismatch`] if `expected_room_id` disagrees with
    /// the derived room ID.
    pub fn verify_genesis(
        self,
        expected_room_id: Option<RoomId>,
        limits: DecodeLimits,
    ) -> Result<(RoomId, VerifiedRecord<RoomGenesisBody>), WireError> {
        let verified = self.verify::<RoomGenesisBody>(limits)?;
        let room_id = verified.room_id();
        if let Some(expected) = expected_room_id {
            verified.verify_room_id(expected)?;
        }
        Ok((room_id, verified))
    }

    /// Compute `record_hash = BLAKE3("pw-record-v3" || canonical(self))`.
    ///
    /// # Errors
    ///
    /// Propagates canonical CBOR encoding errors.
    pub fn record_hash(&self) -> Result<Hash32, WireError> {
        let canonical = encode_canonical(self)?;
        Ok(hash_record(&canonical))
    }

    /// Compute `BLAKE3(domain || self.raw_body_bytes)`.
    #[must_use]
    pub fn body_hash(&self, domain: &[u8]) -> Hash32 {
        blake3_domain(domain, &[&self.raw_body_bytes])
    }
}

/// Signed record whose body canonicality and Ed25519 signature over the exact
/// wire bytes have been verified.
///
/// Unverified [`RawSignedEnvelope`] values cannot be substituted:
///
/// ```compile_fail
/// use bytes::Bytes;
/// use pw_wire::signed::{RawSignedEnvelope, RoomGenesisBody, VerifiedRecord};
///
/// fn accept_verified(_rec: VerifiedRecord<RoomGenesisBody>) {}
///
/// let env = RawSignedEnvelope {
///     raw_body_bytes: Bytes::new(),
///     signature: [0u8; 64],
/// };
/// accept_verified(env);
/// ```
///
/// Fields are private with no public struct literal constructor:
///
/// ```compile_fail
/// use bytes::Bytes;
/// use pw_wire::signed::{RawSignedEnvelope, RoomGenesisBody, VerifiedRecord};
/// use pw_wire::types::RoomMode;
/// use pw_wire::typestate::UnixMs;
///
/// let _forged = VerifiedRecord {
///     envelope: RawSignedEnvelope {
///         raw_body_bytes: Bytes::new(),
///         signature: [0u8; 64],
///     },
///     body: RoomGenesisBody {
///         mode: RoomMode::Democratic,
///         creator_pubkey: [0u8; 32],
///         created_ms: UnixMs::new(0),
///         nonce: [0u8; 16],
///     },
///     record_hash: [0u8; 32],
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRecord<T> {
    envelope: RawSignedEnvelope,
    body: T,
    record_hash: Hash32,
}

impl<T> VerifiedRecord<T> {
    /// Sign `body` with `keypair` and return the verified record directly.
    ///
    /// # Errors
    ///
    /// Propagates errors from [`RawSignedEnvelope::sign`] or
    /// [`RawSignedEnvelope::record_hash`].
    pub fn sign(body: T, keypair: &SigningKeyPair) -> Result<Self, WireError>
    where
        T: SignedBody,
    {
        let envelope = RawSignedEnvelope::sign(&body, keypair)?;
        let record_hash = envelope.record_hash()?;
        Ok(Self {
            envelope,
            body,
            record_hash,
        })
    }

    /// Borrow the decoded typed body.
    #[must_use]
    pub const fn body(&self) -> &T {
        &self.body
    }

    /// Borrow the original exact-byte [`RawSignedEnvelope`] for gossiping.
    #[must_use]
    pub const fn envelope(&self) -> &RawSignedEnvelope {
        &self.envelope
    }

    /// Borrow the exact signed canonical CBOR body bytes.
    #[must_use]
    pub const fn raw_body_bytes(&self) -> &Bytes {
        &self.envelope.raw_body_bytes
    }

    /// Borrow the verified Ed25519 signature.
    #[must_use]
    pub const fn signature(&self) -> &SignatureBytes {
        &self.envelope.signature
    }

    /// Return the precomputed `record_hash` (`pw-record-v3`).
    #[must_use]
    pub const fn record_hash(&self) -> &Hash32 {
        &self.record_hash
    }

    /// Consume the wrapper and return `(body, envelope)`.
    #[must_use]
    pub fn into_parts(self) -> (T, RawSignedEnvelope) {
        (self.body, self.envelope)
    }

    /// Consume the wrapper and return the verbatim [`RawSignedEnvelope`].
    #[must_use]
    pub fn into_envelope(self) -> RawSignedEnvelope {
        self.envelope
    }
}

/// Genesis record pinning `mode` and `creator_pubkey` into `RoomId`
/// (`docs/spec/protocol.md §5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomGenesisBody {
    pub mode: RoomMode,
    #[serde(with = "crate::cbor::fixed_bytes")]
    pub creator_pubkey: PublicKeyBytes,
    pub created_ms: UnixMs,
    #[serde(with = "crate::cbor::fixed_bytes")]
    pub nonce: [u8; 16],
}

impl SignedBody for RoomGenesisBody {
    const DOMAIN: &'static [u8] = domain::GENESIS;

    fn signer_pubkey(&self) -> PublicKeyBytes {
        self.creator_pubkey
    }
}

impl VerifiedRecord<RoomGenesisBody> {
    /// Derive the genesis-pinned [`RoomId`] from the exact signed body bytes.
    #[must_use]
    pub fn room_id(&self) -> RoomId {
        RoomId::from_genesis_bytes(&self.envelope.raw_body_bytes)
    }

    /// Assert that the genesis-pinned [`RoomId`] equals `expected`.
    ///
    /// # Errors
    ///
    /// Returns [`WireError::GenesisRoomIdMismatch`] if the derived room ID
    /// differs from `expected`.
    pub fn verify_room_id(&self, expected: RoomId) -> Result<(), WireError> {
        let actual = self.room_id();
        if actual != expected {
            return Err(WireError::GenesisRoomIdMismatch { expected, actual });
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use ciborium::Value;

    use super::*;
    use crate::types::DEFAULT_MAX_ENVELOPE;

    fn sample_genesis(kp: &SigningKeyPair, mode: RoomMode) -> RoomGenesisBody {
        RoomGenesisBody {
            mode,
            creator_pubkey: kp.public_key(),
            created_ms: UnixMs::new(1_700_000_000_000),
            nonce: [0x55u8; 16],
        }
    }

    #[test]
    fn genesis_roundtrip_pinning_and_error_cases() {
        let kp = SigningKeyPair::from_bytes(&[0x11u8; 32]);
        let other = SigningKeyPair::from_bytes(&[0x22u8; 32]);
        let body = sample_genesis(&kp, RoomMode::Democratic);

        assert_eq!(
            RawSignedEnvelope::sign(&body, &other),
            Err(WireError::SignerKeyMismatch)
        );

        let rec = VerifiedRecord::sign(body.clone(), &kp).expect("sign genesis");
        let room_id = rec.room_id();
        rec.verify_room_id(room_id).expect("matching room_id");
        assert_eq!(
            rec.verify_room_id(RoomId([0u8; 16])),
            Err(WireError::GenesisRoomIdMismatch {
                expected: RoomId([0u8; 16]),
                actual: room_id,
            })
        );

        let env = rec.clone().into_envelope();
        assert_eq!(
            env.body_hash(domain::GENESIS),
            blake3_domain(domain::GENESIS, &[&env.raw_body_bytes])
        );
        let wire = env
            .encode_bounded(DEFAULT_MAX_ENVELOPE)
            .expect("encode bounded");
        let decoded =
            RawSignedEnvelope::decode_bounded(&wire, DecodeLimits::DEFAULT).expect("decode");
        assert_eq!(decoded, env);

        let (verified_id, verified) = decoded
            .verify_genesis(Some(room_id), DecodeLimits::DEFAULT)
            .expect("verify genesis");
        assert_eq!(verified_id, room_id);
        assert_eq!(verified.body(), &body);
        assert_eq!(verified.record_hash(), rec.record_hash());
        assert_eq!(verified.raw_body_bytes(), rec.raw_body_bytes());
        assert_eq!(verified.signature(), rec.signature());
        assert_eq!(verified.into_parts().0, body);

        let collab =
            VerifiedRecord::sign(sample_genesis(&kp, RoomMode::Collaborative), &kp).expect("sign");
        assert_ne!(collab.room_id(), room_id);

        assert_eq!(
            env.verify_raw(domain::PROPOSAL, &kp.public_key()),
            Err(WireError::InvalidSignature)
        );

        assert!(matches!(
            env.verify_genesis(Some(RoomId([0xaa; 16])), DecodeLimits::DEFAULT),
            Err(WireError::GenesisRoomIdMismatch { .. })
        ));
    }

    #[test]
    fn unknown_cbor_map_key_preserved_verbatim_and_tamper_fails() {
        let kp = SigningKeyPair::from_bytes(&[0x33u8; 32]);
        let body = Value::Map(vec![
            (Value::Text("mode".into()), Value::Text("Democratic".into())),
            (
                Value::Text("creator_pubkey".into()),
                Value::Bytes(kp.public_key().to_vec()),
            ),
            (
                Value::Text("created_ms".into()),
                Value::Integer(1_700_000_000_000_u64.into()),
            ),
            (Value::Text("nonce".into()), Value::Bytes(vec![0x77u8; 16])),
            (
                Value::Text("future_ext".into()),
                Value::Text("keep-me".into()),
            ),
        ]);
        let raw_bytes = encode_canonical(&body).expect("encode future body");
        let sig = kp.sign(domain::GENESIS, &raw_bytes);
        let env = RawSignedEnvelope {
            raw_body_bytes: Bytes::from(raw_bytes.clone()),
            signature: sig,
        };
        let expected_room_id = RoomId::from_genesis_bytes(&raw_bytes);

        let (got_id, verified) = env
            .clone()
            .verify_genesis(Some(expected_room_id), DecodeLimits::DEFAULT)
            .expect("forward-compatible genesis verifies");
        assert_eq!(got_id, expected_room_id);
        assert_eq!(verified.raw_body_bytes().as_ref(), raw_bytes.as_slice());

        // Flipping a single bit in the unknown extension field invalidates sig and room_id.
        let needle = b"keep-me";
        let pos = raw_bytes
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("extension bytes present");
        let mut tampered = raw_bytes;
        tampered[pos] ^= 0x01;
        assert_ne!(RoomId::from_genesis_bytes(&tampered), expected_room_id);
        let tampered_env = RawSignedEnvelope {
            raw_body_bytes: Bytes::from(tampered),
            signature: sig,
        };
        assert_eq!(
            tampered_env.verify::<RoomGenesisBody>(DecodeLimits::DEFAULT),
            Err(WireError::InvalidSignature)
        );
    }
}
