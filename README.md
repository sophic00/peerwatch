# PeerWatch

**A serverless, peer-to-peer watch party.** A group of 5–16 friends joins an
ephemeral room, selects local videos democratically or through a shared
collaborative queue, and distributes the stream BitTorrent-style over encrypted
WebRTC while playing back in lockstep.

No media server. No accounts. No persistent server state.

```
   Browser App (WASM + WebRTC + MSE + OPFS)        ←─────┐
                                                          ├── full mesh, encrypted WebRTC
   Native Daemon (str0m + ffmpeg + local Web UI / headless) ←┘
```

## Status

**v3 architecture locked across all 6 components with a 7-crate workspace
design (`pw-wire` extracted from `pw-core`).** Track milestones in
[docs/roadmap.md](docs/roadmap.md).

## Key architectural pillars (v3)

1. **7-crate workspace & Pure Sans-I/O core (`pw-wire` + `pw-core`)**: `pw-wire`
   owns canonical CBOR framing, raw signed envelopes, wire schemas, relay frames,
   and pre-allocation limits (`pw-relay` depends on `pw-wire`, not `pw-core`).
   `pw-core` has zero I/O, zero ambient clocks or RNG, compiles identically to
   native and `wasm32-unknown-unknown`, and is verified in a deterministic
   multi-peer simulator (`pw-sim`).
2. **`str0m` ↔ Browser WebRTC**: pure-Rust Sans-I/O WebRTC natively, built-in
   `RTCPeerConnection` on the browser main thread, `(conn_id, attempt_id)`
   pre-AUTH transport keying with deterministic offerer/answerer tie-breaking,
   aggregate SCTP backpressure pacing (`128 / 256 KiB`), and an 8-peer
   validation gate before unlocking the 16-peer mesh envelope.
3. **2-level monotonic segment media, swarm & storage (`Segment → Block`)**:
   Segment `0` is the primary fMP4 init segment, `1..=N` are strictly
   monotonic, append-only, immutable ≈ 4 s keyframe-aligned segments mapped by
   `[t_start_ms, t_end_ms]` with generation-tagged (`gen_id`) seek-restarts,
   dual time + byte transcode throttling, a shared normative fMP4/WebM output
   profile across native `ffmpeg` and browser JS transmux (`mp4box.js`/
   `mediabunny`), `(req_id, sched_gen)` request lifecycle with receiver credit
   caps, `NOT_HAVE` fast re-scheduling, strict cryptographic blame, persisted
   per-segment BLAKE3 leaf hashes (single-32-KiB-read proof serving), atomic
   per-segment native files (`20 GiB` LRU) + `64 MiB` browser OPFS slabs, and
   optional WebVTT sidecar subtitles (`≤ 16` tracks).
4. **CRDT room state, dual modes & Pause & Drain**: genesis-pinned `room_id`,
   raw signed envelopes preserved verbatim across gossip, admitted-minus-`BYE`
   strict-majority quorums, explicit governance faults on equivocation or
   conflicting certificates, dual **Democratic** and **Collaborative** room
   modes, and **Pause & Drain** recovery on host disconnect (no automatic host
   takeover in v1).
5. **Nonpersistent in-memory signaling & honest security**: `pw-relay` holds
   zero disk DB, zero room history, and zero media, with bounded queues,
   abuse/rate limits, and short-lived `coturn` TURN credential minting (never
   embedding the master secret in clients). Invites carry zero cleartext room
   metadata; kicks use Option B verified `KickCertificate` banlists enforced at
   signaling and DTLS-bound `AUTH`.
6. **Two clean v1 frontends (Option A) & shared MSE sync**: a zero-install
   **Browser App** (`web/` + `pw-wasm`) and a cross-platform **Native Daemon**
   (`peerwatch`) that serves the exact same `web/` UI and MSE state machine
   locally over `127.0.0.1` (`#token=...` fragment → short-lived session
   cookie/header, strict `Host`/`Origin`/CSP, one active playback tab;
   zero-copy `Transferable` `ArrayBuffer`s in Hosted-Browser vs tiny
   `/ws/control` descriptors + authenticated `/media/` `fetch()` in
   Native-Local), `play_epoch` discontinuities, `(player_gen, op_token)`
   callback filtering, autoplay & background-tab handling, plus `--player
   headless` seeder mode and `doctor`. `mpv`, CLI room/playback controls, TUI,
   and Tauri desktop packaging are deferred to **v2**.

## Workspace layout (7 crates)

```
crates/
  pw-wire/   canonical CBOR framing, raw signed envelopes, wire schemas,
             relay frames, pre-allocation limits (native + wasm32)
  pw-core/   pure Sans-I/O protocol, crypto, CRDT state, governance/faults,
             manifest/Merkle, scheduler, sync, errors (native + wasm32)
  pw-wasm/   wasm-bindgen browser Worker shell + OPFS pack store
  pw-node/   native Tokio runtime: str0m WebRTC, disk store, ffmpeg pipeline,
             secure local HTTP/WS web UI server, signaling client
  pw-cli/    `peerwatch` binary: daemon + local web UI host + headless seeder + doctor
  pw-relay/  nonpersistent in-memory axum WebSocket signaling mailbox + TURN minter (depends on pw-wire)
  pw-sim/    deterministic multi-peer simulator & property tests
web/         shared web UI (Browser WASM mode & Native Daemon local mode)
docs/        v3 specification & guides (start at docs/README.md)
scripts/     catalog generator & documentation invariant linter
```

## Building & checking

Requires Rust 2024 edition (1.85+).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python3 scripts/lint_invariants.py
python3 scripts/gen_catalog.py --check
```

## License

MIT — see [LICENSE](LICENSE).
