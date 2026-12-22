//! Outer wire envelope framing and negotiated message-size bounds
//! (`docs/spec/protocol.md §1.3, §1.4`).

use bytes::Bytes;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::cbor::{
    DecodeLimits, decode_canonical, encode_canonical, encode_canonical_bounded, validate_canonical,
};
use crate::crypto::{SigningKeyPair, concat_parts, verify_ed25519};
use crate::errors::WireError;
use crate::types::{
    MAX_MAX_ENVELOPE, MIN_MAX_ENVELOPE, PROTOCOL_VERSION, PublicKeyBytes, RoomId, SignatureBytes,
    StreamId,
};

/// Domain prefix for outer [`Envelope`] Ed25519 signatures.
pub const ENVELOPE_SIG_DOMAIN: &[u8] = crate::crypto::domain::ENVELOPE;

/// Bit 0: envelope carries an Ed25519 `author` + `sig`.
pub const ENVELOPE_FLAG_SIGNED: u64 = 1 << 0;

/// Bit 1: optional message type (safe to ignore if unknown).
pub const ENVELOPE_FLAG_OPTIONAL: u64 = 1 << 1;

/// Bit 2: bulk-channel message indicator.
pub const ENVELOPE_FLAG_BULK: u64 = 1 << 2;

/// Outer wire envelope shared across `control`, `bulk`, and `data` channels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub v: u32,
    pub t: u16,
    pub flags: u64,
    pub room: RoomId,
    pub stream: Option<StreamId>,
    #[serde(with = "crate::cbor::opt_fixed_bytes")]
    pub author: Option<PublicKeyBytes>,
    pub seq: Option<u64>,
    #[serde(with = "crate::cbor::strict_bytes")]
    pub payload: Bytes,
    #[serde(with = "crate::cbor::opt_fixed_bytes")]
    pub sig: Option<SignatureBytes>,
}

#[derive(Serialize)]
struct EnvelopeSignable<'a> {
    v: u32,
    t: u16,
    flags: u64,
    room: RoomId,
    stream: Option<StreamId>,
    #[serde(with = "crate::cbor::opt_fixed_bytes")]
    author: Option<PublicKeyBytes>,
    seq: Option<u64>,
    #[serde(with = "crate::cbor::strict_bytes")]
    payload: &'a Bytes,
}

impl Envelope {
    /// Whether bit 0 (`ENVELOPE_FLAG_SIGNED`) is set.
    #[must_use]
    pub const fn is_signed(&self) -> bool {
        (self.flags & ENVELOPE_FLAG_SIGNED) != 0
    }

    /// Whether bit 1 (`ENVELOPE_FLAG_OPTIONAL`) is set.
    #[must_use]
    pub const fn is_optional(&self) -> bool {
        (self.flags & ENVELOPE_FLAG_OPTIONAL) != 0
    }

    /// Whether bit 2 (`ENVELOPE_FLAG_BULK`) is set.
    #[must_use]
    pub const fn is_bulk(&self) -> bool {
        (self.flags & ENVELOPE_FLAG_BULK) != 0
    }

    /// Validate envelope protocol version and signed-flag invariants.
    ///
    /// # Errors
    ///
    /// Returns [`WireError::UnsupportedVersion`] if `self.v != PROTOCOL_VERSION`
    /// or [`WireError::InvalidSignedFlags`] if `ENVELOPE_FLAG_SIGNED` disagrees
    /// with the presence of `author`/`sig`.
    pub fn validate_header(&self) -> Result<(), WireError> {
        if self.v != PROTOCOL_VERSION {
            return Err(WireError::UnsupportedVersion {
                expected: PROTOCOL_VERSION,
                actual: self.v,
            });
        }
        let has_author = self.author.is_some();
        let has_sig = self.sig.is_some();
        if self.is_signed() {
            if !has_author || !has_sig {
                return Err(WireError::InvalidSignedFlags {
                    flags: self.flags,
                    has_author,
                    has_sig,
                });
            }
        } else if has_sig {
            return Err(WireError::InvalidSignedFlags {
                flags: self.flags,
                has_author,
                has_sig,
            });
        }
        Ok(())
    }

    fn signable_cbor_bytes(&self) -> Result<Vec<u8>, WireError> {
        let signable = EnvelopeSignable {
            v: self.v,
            t: self.t,
            flags: self.flags,
            room: self.room,
            stream: self.stream,
            author: self.author,
            seq: self.seq,
            payload: &self.payload,
        };
        encode_canonical(&signable)
    }

    /// Build `"pw-envelope-v3" || canonical(Envelope without sig)`.
    ///
    /// # Errors
    ///
    /// Propagates canonical CBOR encoding errors from [`encode_canonical`].
    pub fn signing_preimage(&self) -> Result<Vec<u8>, WireError> {
        Ok(concat_parts(
            ENVELOPE_SIG_DOMAIN,
            &[&self.signable_cbor_bytes()?],
        ))
    }

    /// Mark this envelope as signed, set `author` to `keypair.public_key()`, and
    /// populate `sig` with `Ed25519(sk, "pw-envelope-v3" || canonical(without sig))`.
    ///
    /// # Errors
    ///
    /// Propagates canonical CBOR encoding errors from [`encode_canonical`].
    pub fn sign(&mut self, keypair: &SigningKeyPair) -> Result<(), WireError> {
        self.flags |= ENVELOPE_FLAG_SIGNED;
        self.author = Some(keypair.public_key());
        let canonical = self.signable_cbor_bytes()?;
        self.sig = Some(keypair.sign(ENVELOPE_SIG_DOMAIN, &canonical));
        Ok(())
    }

    /// Validate envelope header flags and strictly verify the outer Ed25519
    /// signature over `"pw-envelope-v3" || canonical(without sig)`.
    ///
    /// # Errors
    ///
    /// Returns header validation errors, [`WireError::MissingSignature`] if
    /// unsigned, canonical CBOR encoding errors, [`WireError::InvalidPublicKey`],
    /// or [`WireError::InvalidSignature`].
    pub fn verify_signature(&self) -> Result<(), WireError> {
        self.validate_header()?;
        let (Some(author), Some(sig)) = (self.author.as_ref(), self.sig.as_ref()) else {
            return Err(WireError::MissingSignature);
        };
        let canonical = self.signable_cbor_bytes()?;
        verify_ed25519(author, ENVELOPE_SIG_DOMAIN, &canonical, sig)
    }

    /// Encode a typed message payload into bounded canonical CBOR [`Bytes`].
    ///
    /// # Errors
    ///
    /// Propagates errors from [`encode_canonical_bounded`].
    pub fn encode_payload<T: Serialize>(payload: &T, max_bytes: usize) -> Result<Bytes, WireError> {
        encode_canonical_bounded(payload, max_bytes).map(Bytes::from)
    }

    /// Validate header and inner canonical payload, then encode bounded CBOR.
    ///
    /// # Errors
    ///
    /// Returns header validation errors, inner payload canonicality/bounds
    /// errors, or [`WireError::FrameTooLarge`] if the encoded envelope exceeds
    /// `max_bytes`.
    pub fn encode_bounded(&self, max_bytes: usize) -> Result<Vec<u8>, WireError> {
        self.validate_header()?;
        validate_canonical(&self.payload, DecodeLimits::for_max_envelope(max_bytes))?;
        encode_canonical_bounded(self, max_bytes)
    }

    /// Decode an outer envelope from `bytes`, enforcing pre-allocation limits,
    /// header invariants, and inner `payload` canonical CBOR validity.
    ///
    /// # Errors
    ///
    /// Returns [`WireError`] on bounds failure, non-canonical CBOR in either
    /// the outer frame or inner `payload`, unsupported version, or inconsistent
    /// signed flags.
    pub fn decode_bounded(bytes: &[u8], limits: DecodeLimits) -> Result<Self, WireError> {
        let env: Self = decode_canonical(bytes, limits)?;
        env.validate_header()?;
        validate_canonical(&env.payload, limits)?;
        Ok(env)
    }

    /// Decode the inner canonical CBOR `payload` into `T`.
    ///
    /// # Errors
    ///
    /// Propagates errors from [`decode_canonical`].
    pub fn decode_payload<T: DeserializeOwned>(
        &self,
        limits: DecodeLimits,
    ) -> Result<T, WireError> {
        decode_canonical(&self.payload, limits)
    }
}

/// Negotiate the pairwise `max_message_size` (`min(local, remote)`) clamped to
/// `[MIN_MAX_ENVELOPE, MAX_MAX_ENVELOPE]`, returning `None` if either peer
/// advertises less than [`MIN_MAX_ENVELOPE`] (48 KiB).
#[must_use]
pub fn negotiate_max_envelope(local: usize, remote: usize) -> Option<usize> {
    if local < MIN_MAX_ENVELOPE || remote < MIN_MAX_ENVELOPE {
        return None;
    }
    Some(local.min(remote).min(MAX_MAX_ENVELOPE))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::cbor::decode_canonical_default;
    use crate::errors::ByeCode;
    use crate::types::{DEFAULT_MAX_ENVELOPE, MAX_CBOR_COLLECTION_LEN, MAX_CBOR_DEPTH};
    use ciborium::Value;

    fn sample_unsigned_envelope() -> Envelope {
        let payload = Envelope::encode_payload(
            &Value::Map(vec![(Value::Text("t0".into()), Value::Integer(123.into()))]),
            DEFAULT_MAX_ENVELOPE,
        )
        .expect("payload");
        Envelope {
            v: PROTOCOL_VERSION,
            t: 0x03,
            flags: 0,
            room: RoomId([0x11; 16]),
            stream: None,
            author: None,
            seq: None,
            payload,
            sig: None,
        }
    }

    #[test]
    fn envelope_roundtrip_and_header_validation() {
        let env = sample_unsigned_envelope();
        let bytes = env.encode_bounded(DEFAULT_MAX_ENVELOPE).expect("encode");
        let decoded = Envelope::decode_bounded(&bytes, DecodeLimits::DEFAULT).expect("decode");
        assert_eq!(decoded, env);
        assert!(!decoded.is_signed());
        assert!(!decoded.is_optional());
        assert!(!decoded.is_bulk());

        let mut bad_ver = env.clone();
        bad_ver.v = 2;
        assert_eq!(
            bad_ver.validate_header(),
            Err(WireError::UnsupportedVersion {
                expected: PROTOCOL_VERSION,
                actual: 2,
            })
        );

        let mut signed_missing_sig = env.clone();
        signed_missing_sig.flags = ENVELOPE_FLAG_SIGNED;
        signed_missing_sig.author = Some([0x22; 32]);
        assert!(matches!(
            signed_missing_sig.validate_header(),
            Err(WireError::InvalidSignedFlags { .. })
        ));

        let mut unsigned_with_sig = env;
        unsigned_with_sig.sig = Some([0x33; 64]);
        assert!(matches!(
            unsigned_with_sig.validate_header(),
            Err(WireError::InvalidSignedFlags { .. })
        ));
    }

    #[test]
    fn signing_preimage_omits_sig_and_prefixes_domain() {
        let mut env = sample_unsigned_envelope();
        env.flags = ENVELOPE_FLAG_SIGNED | ENVELOPE_FLAG_BULK;
        env.author = Some([0xaa; 32]);
        env.seq = Some(7);
        env.sig = Some([0x11; 64]);
        let p1 = env.signing_preimage().expect("preimage 1");
        assert!(p1.starts_with(ENVELOPE_SIG_DOMAIN));

        env.sig = Some([0x99; 64]);
        let p2 = env.signing_preimage().expect("preimage 2");
        assert_eq!(p1, p2);
    }

    #[test]
    fn decode_bounded_rejects_non_canonical_inner_payload() {
        let mut env = sample_unsigned_envelope();
        // Indefinite-length empty array inside payload
        env.payload = Bytes::from_static(&[0x9f, 0xff]);
        let raw = encode_canonical(&env).expect("outer canonical");
        assert!(matches!(
            Envelope::decode_bounded(&raw, DecodeLimits::DEFAULT),
            Err(WireError::CborNonCanonical { .. })
        ));
    }

    #[test]
    fn room_id_and_peer_id_require_bstr_not_arrays() {
        let env = sample_unsigned_envelope();
        let raw = env.encode_bounded(DEFAULT_MAX_ENVELOPE).expect("encode");
        let val: Value = decode_canonical_default(&raw).expect("decode Value");
        let entries = match val {
            Value::Map(entries) => entries,
            other => {
                assert!(matches!(other, Value::Map(_)), "expected CBOR map");
                return;
            }
        };
        let room_val = entries
            .iter()
            .find_map(|(k, v)| match k {
                Value::Text(name) if name == "room" => Some(v),
                _ => None,
            })
            .expect("room field");
        assert!(matches!(room_val, Value::Bytes(b) if b.len() == 16));

        // Encoding RoomId as an array of 16 integers must fail strict decode.
        let bad_room = Value::Array(vec![Value::Integer(0.into()); 16]);
        let bad_room_bytes = encode_canonical(&bad_room).expect("encode array");
        assert!(matches!(
            decode_canonical_default::<RoomId>(&bad_room_bytes),
            Err(WireError::CborDecode(_))
        ));
    }

    #[test]
    fn envelope_sign_and_verify_roundtrip_and_tamper_rejection() {
        let kp = SigningKeyPair::from_bytes(&[0x44u8; 32]);
        let mut env = sample_unsigned_envelope();
        assert_eq!(env.verify_signature(), Err(WireError::MissingSignature));

        env.seq = Some(1);
        env.sign(&kp).expect("sign envelope");
        assert!(env.is_signed());
        assert_eq!(env.author, Some(kp.public_key()));
        env.verify_signature().expect("verify signed envelope");

        let mut tampered_seq = env.clone();
        tampered_seq.seq = Some(2);
        assert_eq!(
            tampered_seq.verify_signature(),
            Err(WireError::InvalidSignature)
        );

        let mut tampered_payload = env.clone();
        tampered_payload.payload = Bytes::from_static(&[0xf6]);
        assert_eq!(
            tampered_payload.verify_signature(),
            Err(WireError::InvalidSignature)
        );

        let mut tampered_sig = env;
        tampered_sig.sig.as_mut().expect("signed")[0] ^= 0x80;
        assert_eq!(
            tampered_sig.verify_signature(),
            Err(WireError::InvalidSignature)
        );
    }

    #[test]
    fn negotiate_max_envelope_and_bye_code_mappings() {
        assert_eq!(negotiate_max_envelope(MIN_MAX_ENVELOPE - 1, 65_536), None);
        assert_eq!(negotiate_max_envelope(65_536, MIN_MAX_ENVELOPE - 1), None);
        assert_eq!(
            negotiate_max_envelope(MIN_MAX_ENVELOPE, 65_536),
            Some(MIN_MAX_ENVELOPE)
        );
        assert_eq!(
            negotiate_max_envelope(512 * 1024, 512 * 1024),
            Some(MAX_MAX_ENVELOPE)
        );

        assert_eq!(
            WireError::FrameTooLarge { actual: 2, max: 1 }.bye_code(),
            ByeCode::EnvelopeTooLarge
        );
        assert_eq!(
            WireError::UnsupportedVersion {
                expected: 3,
                actual: 2
            }
            .bye_code(),
            ByeCode::VersionMismatch
        );
        assert_eq!(
            WireError::CborDepthExceeded {
                max: MAX_CBOR_DEPTH
            }
            .bye_code(),
            ByeCode::CborInvalid
        );
        assert_eq!(
            WireError::CborCollectionTooLarge {
                len: 5000,
                max: MAX_CBOR_COLLECTION_LEN
            }
            .bye_code(),
            ByeCode::CborInvalid
        );
        assert_eq!(
            WireError::InvalidSignedFlags {
                flags: 1,
                has_author: false,
                has_sig: false
            }
            .bye_code(),
            ByeCode::ProtocolViolation
        );
        assert_eq!(
            WireError::CborEncode("err".into()).bye_code(),
            ByeCode::Internal
        );
    }
}
