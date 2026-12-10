#![forbid(unsafe_code)]
//! Pure Sans-I/O protocol core for `PeerWatch` v3.
//!
//! `pw-core` performs zero I/O, reads no system clocks, and uses no ambient
//! randomness. Native daemons (`pw-node`), browser Web Workers (`pw-wasm`),
//! and the deterministic simulator (`pw-sim`) all drive [`PeerCore`] through
//! the same [`Event`] / [`Command`] loop.

pub mod api;
pub mod bitmap;
pub mod errors;
pub mod room;
pub mod sync;
pub mod typestate;

pub use pw_wire::merkle;
pub use pw_wire::types;

use std::collections::BTreeMap;

use api::{Command, CoreConfig, Event};
use room::RoomState;
use sync::SyncController;
use types::{PeerId, RoomMode};
use typestate::MonotonicMs;

/// Deterministic Sans-I/O protocol engine contract (`docs/spec/core-api.md`).
pub trait Core {
    fn handle(&mut self, event: Event) -> Vec<Command>;
    fn next_timeout(&self) -> Option<u64>;
}

/// Top-level `PeerWatch` v3 state machine.
#[derive(Debug)]
pub struct PeerCore {
    config: CoreConfig,
    now: MonotonicMs,
    room: Option<RoomState>,
    sync: SyncController,
    timers: BTreeMap<u32, u64>,
    connected_peers: BTreeMap<PeerId, [u8; 32]>,
}

impl PeerCore {
    /// Construct a fresh [`PeerCore`] starting at monotonic time `0`.
    #[must_use]
    pub fn new(config: CoreConfig) -> Self {
        let sync = SyncController::new(config.sync);
        Self {
            config,
            now: MonotonicMs::new(0),
            room: None,
            sync,
            timers: BTreeMap::new(),
            connected_peers: BTreeMap::new(),
        }
    }

    /// Current local monotonic timestamp.
    #[must_use]
    pub const fn now(&self) -> MonotonicMs {
        self.now
    }

    /// Current local monotonic timestamp in milliseconds.
    #[must_use]
    pub const fn now_ms(&self) -> u64 {
        self.now.as_u64()
    }

    /// Active core configuration.
    #[must_use]
    pub const fn config(&self) -> &CoreConfig {
        &self.config
    }

    /// Active CRDT room state, if initialized.
    #[must_use]
    pub const fn room(&self) -> Option<&RoomState> {
        self.room.as_ref()
    }

    /// Active playback sync controller.
    #[must_use]
    pub const fn sync_controller(&self) -> &SyncController {
        &self.sync
    }

    /// Number of currently tracked connected peers.
    #[must_use]
    pub fn connected_peer_count(&self) -> usize {
        self.connected_peers.len()
    }

    /// Initialize an empty room state in `mode`.
    pub fn init_room_mode(&mut self, mode: RoomMode) {
        self.room = Some(RoomState::new_empty(mode));
    }
}

impl Core for PeerCore {
    fn handle(&mut self, event: Event) -> Vec<Command> {
        match event {
            Event::Start {
                config,
                identity: _,
                now_ms,
            } => {
                self.config = config;
                self.now = MonotonicMs::new(now_ms);
                self.sync = SyncController::new(self.config.sync);
                Vec::new()
            }
            Event::Tick { now_ms } => {
                let candidate = MonotonicMs::new(now_ms);
                if candidate >= self.now {
                    self.now = candidate;
                }
                Vec::new()
            }
            Event::Timer { id, now_ms } => {
                let candidate = MonotonicMs::new(now_ms);
                if candidate >= self.now {
                    self.now = candidate;
                }
                self.timers.remove(&id.0);
                Vec::new()
            }
            Event::PeerConnected {
                peer,
                dtls_fingerprint,
            } => {
                self.connected_peers.insert(peer, dtls_fingerprint);
                Vec::new()
            }
            Event::PeerDisconnected { peer, .. } => {
                self.connected_peers.remove(&peer);
                Vec::new()
            }
            Event::Shutdown => {
                self.connected_peers.clear();
                self.timers.clear();
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn next_timeout(&self) -> Option<u64> {
        self.timers.values().copied().min()
    }
}
