//! Compile-time typestates for connection authentication and shared wire
//! clock/block guarantees.

use pw_wire::types::{Hash32, PeerId, PublicKeyBytes, RoomId};
pub use pw_wire::typestate::{MonotonicMs, UnixMs, UnverifiedBlock, VerifiedBlock};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Transport-assigned connection identifier (`docs/spec/core-api.md §2.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ConnId(pub u64);

/// Per-attempt identifier isolating overlapping ICE/DTLS reconnects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AttemptId(pub u64);

/// Deterministic WebRTC offerer/answerer role selected by `alias_A < alias_B`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PeerRole {
    Offerer,
    Answerer,
}

/// Verified DTLS + Ed25519 identity binding required to promote an
/// [`UnauthenticatedConn`] into an [`AuthenticatedPeer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthBinding {
    pub room_id: RoomId,
    pub peer_id: PeerId,
    pub pubkey: PublicKeyBytes,
    pub dtls_fingerprint: Hash32,
    pub authenticated_at: MonotonicMs,
}

/// Reasons [`UnauthenticatedConn::authenticate`] can reject promotion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum AuthTransitionError {
    #[error("connection has no DTLS fingerprint yet")]
    MissingDtlsFingerprint,
    #[error("DTLS fingerprint in AUTH payload does not match transport")]
    DtlsFingerprintMismatch,
    #[error("peer_id does not match BLAKE3(\"pw-peer-v3\" || pubkey)")]
    PeerIdPubkeyMismatch,
    #[error("authentication timestamp predates connection open timestamp")]
    TimestampRegressed,
}

/// Pre-`AUTH` transport connection keyed solely by `(conn_id, attempt_id)`.
///
/// Cannot be passed where an [`AuthenticatedPeer`] is expected:
///
/// ```compile_fail
/// use pw_core::typestate::{AttemptId, AuthenticatedPeer, ConnId, MonotonicMs, PeerRole, UnauthenticatedConn};
///
/// fn dispatch_control(_peer: &AuthenticatedPeer) {}
///
/// let conn = UnauthenticatedConn::new(ConnId(1), AttemptId(1), PeerRole::Offerer, MonotonicMs::new(100));
/// dispatch_control(&conn);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnauthenticatedConn {
    conn_id: ConnId,
    attempt_id: AttemptId,
    role: PeerRole,
    dtls_fingerprint: Option<Hash32>,
    opened_at: MonotonicMs,
}

impl UnauthenticatedConn {
    /// Construct a new pre-`AUTH` connection handle.
    #[must_use]
    pub const fn new(
        conn_id: ConnId,
        attempt_id: AttemptId,
        role: PeerRole,
        opened_at: MonotonicMs,
    ) -> Self {
        Self {
            conn_id,
            attempt_id,
            role,
            dtls_fingerprint: None,
            opened_at,
        }
    }

    /// Record the transport DTLS certificate fingerprint once DTLS connects.
    pub const fn set_dtls_fingerprint(&mut self, fingerprint: Hash32) {
        self.dtls_fingerprint = Some(fingerprint);
    }

    /// Builder variant attaching the transport DTLS certificate fingerprint.
    #[must_use]
    pub const fn with_dtls_fingerprint(mut self, fingerprint: Hash32) -> Self {
        self.dtls_fingerprint = Some(fingerprint);
        self
    }

    /// Transport connection ID.
    #[must_use]
    pub const fn conn_id(&self) -> ConnId {
        self.conn_id
    }

    /// Reconnect attempt ID.
    #[must_use]
    pub const fn attempt_id(&self) -> AttemptId {
        self.attempt_id
    }

    /// Assigned WebRTC role.
    #[must_use]
    pub const fn role(&self) -> PeerRole {
        self.role
    }

    /// Transport DTLS certificate fingerprint, if already observed.
    #[must_use]
    pub const fn dtls_fingerprint(&self) -> Option<&Hash32> {
        self.dtls_fingerprint.as_ref()
    }

    /// Monotonic timestamp when this attempt opened.
    #[must_use]
    pub const fn opened_at(&self) -> MonotonicMs {
        self.opened_at
    }

    /// Promote this connection into an [`AuthenticatedPeer`] after verifying the
    /// DTLS fingerprint binding, `PeerId` derivation, and monotonic timestamp.
    ///
    /// # Errors
    ///
    /// Returns [`AuthTransitionError::MissingDtlsFingerprint`] if no DTLS
    /// fingerprint has been recorded on the connection,
    /// [`AuthTransitionError::DtlsFingerprintMismatch`] if the transport and
    /// binding fingerprints differ, [`AuthTransitionError::PeerIdPubkeyMismatch`]
    /// if `binding.peer_id` does not match `PeerId::from_pubkey(&binding.pubkey)`,
    /// or [`AuthTransitionError::TimestampRegressed`] if `authenticated_at`
    /// precedes `opened_at`.
    pub fn authenticate(
        self,
        binding: AuthBinding,
    ) -> Result<AuthenticatedPeer, AuthTransitionError> {
        let Some(conn_fp) = self.dtls_fingerprint else {
            return Err(AuthTransitionError::MissingDtlsFingerprint);
        };
        if conn_fp != binding.dtls_fingerprint {
            return Err(AuthTransitionError::DtlsFingerprintMismatch);
        }
        if PeerId::from_pubkey(&binding.pubkey) != binding.peer_id {
            return Err(AuthTransitionError::PeerIdPubkeyMismatch);
        }
        if binding.authenticated_at < self.opened_at {
            return Err(AuthTransitionError::TimestampRegressed);
        }

        Ok(AuthenticatedPeer {
            conn_id: self.conn_id,
            attempt_id: self.attempt_id,
            role: self.role,
            room_id: binding.room_id,
            peer_id: binding.peer_id,
            pubkey: binding.pubkey,
            dtls_fingerprint: conn_fp,
            authenticated_at: binding.authenticated_at,
        })
    }
}

/// Authenticated peer bound to a verified [`PeerId`], [`RoomId`], and DTLS
/// fingerprint.
///
/// Fields are private with no public constructor, so an [`AuthenticatedPeer`]
/// can only be created through [`UnauthenticatedConn::authenticate`]:
///
/// ```compile_fail
/// use pw_core::typestate::{AttemptId, AuthenticatedPeer, ConnId, MonotonicMs, PeerRole};
/// use pw_wire::types::{PeerId, RoomId};
///
/// let _forged = AuthenticatedPeer {
///     conn_id: ConnId(1),
///     attempt_id: AttemptId(1),
///     role: PeerRole::Offerer,
///     room_id: RoomId([0; 16]),
///     peer_id: PeerId([0; 32]),
///     pubkey: [0; 32],
///     dtls_fingerprint: [0; 32],
///     authenticated_at: MonotonicMs::new(100),
/// };
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthenticatedPeer {
    conn_id: ConnId,
    attempt_id: AttemptId,
    role: PeerRole,
    room_id: RoomId,
    peer_id: PeerId,
    pubkey: PublicKeyBytes,
    dtls_fingerprint: Hash32,
    authenticated_at: MonotonicMs,
}

impl AuthenticatedPeer {
    /// Transport connection ID.
    #[must_use]
    pub const fn conn_id(&self) -> ConnId {
        self.conn_id
    }

    /// Reconnect attempt ID bound to this peer.
    #[must_use]
    pub const fn attempt_id(&self) -> AttemptId {
        self.attempt_id
    }

    /// Assigned WebRTC role.
    #[must_use]
    pub const fn role(&self) -> PeerRole {
        self.role
    }

    /// Verified room ID.
    #[must_use]
    pub const fn room_id(&self) -> RoomId {
        self.room_id
    }

    /// Verified peer ID.
    #[must_use]
    pub const fn peer_id(&self) -> PeerId {
        self.peer_id
    }

    /// Verified Ed25519 public key.
    #[must_use]
    pub const fn pubkey(&self) -> &PublicKeyBytes {
        &self.pubkey
    }

    /// Verified DTLS certificate fingerprint.
    #[must_use]
    pub const fn dtls_fingerprint(&self) -> &Hash32 {
        &self.dtls_fingerprint
    }

    /// Monotonic timestamp when authentication completed.
    #[must_use]
    pub const fn authenticated_at(&self) -> MonotonicMs {
        self.authenticated_at
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn unauthenticated_conn_transitions_and_rejects_invalid_bindings() {
        let pubkey = [0x17u8; 32];
        let peer_id = PeerId::from_pubkey(&pubkey);
        let fp = [0xAAu8; 32];
        let room_id = RoomId([0x11u8; 16]);

        // Missing fingerprint fails.
        let no_fp = UnauthenticatedConn::new(
            ConnId(1),
            AttemptId(1),
            PeerRole::Offerer,
            MonotonicMs::new(100),
        );
        assert_eq!(
            no_fp.authenticate(AuthBinding {
                room_id,
                peer_id,
                pubkey,
                dtls_fingerprint: fp,
                authenticated_at: MonotonicMs::new(150),
            }),
            Err(AuthTransitionError::MissingDtlsFingerprint)
        );

        // Fingerprint mismatch fails.
        let mut conn = UnauthenticatedConn::new(
            ConnId(1),
            AttemptId(2),
            PeerRole::Answerer,
            MonotonicMs::new(100),
        );
        conn.set_dtls_fingerprint(fp);
        assert_eq!(
            conn.authenticate(AuthBinding {
                room_id,
                peer_id,
                pubkey,
                dtls_fingerprint: [0xBBu8; 32],
                authenticated_at: MonotonicMs::new(150),
            }),
            Err(AuthTransitionError::DtlsFingerprintMismatch)
        );

        // PeerId / pubkey mismatch fails.
        assert_eq!(
            conn.authenticate(AuthBinding {
                room_id,
                peer_id: PeerId([0x99u8; 32]),
                pubkey,
                dtls_fingerprint: fp,
                authenticated_at: MonotonicMs::new(150),
            }),
            Err(AuthTransitionError::PeerIdPubkeyMismatch)
        );

        // Timestamp regression fails.
        assert_eq!(
            conn.authenticate(AuthBinding {
                room_id,
                peer_id,
                pubkey,
                dtls_fingerprint: fp,
                authenticated_at: MonotonicMs::new(99),
            }),
            Err(AuthTransitionError::TimestampRegressed)
        );

        // Valid binding transitions cleanly.
        let authed = conn
            .authenticate(AuthBinding {
                room_id,
                peer_id,
                pubkey,
                dtls_fingerprint: fp,
                authenticated_at: MonotonicMs::new(150),
            })
            .expect("valid auth");
        assert_eq!(authed.conn_id(), ConnId(1));
        assert_eq!(authed.attempt_id(), AttemptId(2));
        assert_eq!(authed.role(), PeerRole::Answerer);
        assert_eq!(authed.room_id(), room_id);
        assert_eq!(authed.peer_id(), peer_id);
        assert_eq!(*authed.pubkey(), pubkey);
        assert_eq!(*authed.dtls_fingerprint(), fp);
        assert_eq!(authed.authenticated_at(), MonotonicMs::new(150));
    }
}
