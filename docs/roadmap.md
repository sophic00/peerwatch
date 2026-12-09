---
tier: design
---

# Roadmap

Each milestone ends with a concrete, runnable demo. The v3 ordering de-risks
the hardest platform boundary (`str0m` ↔ browser WebRTC + MSE playback) right
in M0 instead of waiting until late sprints.

---

## 1. Milestones

### M0 — Core contract, simulator skeleton, and `str0m` ↔ Browser spike

- **7-crate workspace**: `pw-wire`, `pw-core`, `pw-wasm`, `pw-node`, `pw-cli`,
  `pw-relay` (depends on `pw-wire`, not `pw-core`), `pw-sim` with CI checks
  (`fmt`, `clippy -D warnings`, `test`, `wasm32` check on `pw-wire` + `pw-core`
  + `pw-wasm`, doc linter).
- **`pw-wire` + `pw-core` foundation**: canonical CBOR framing,
  `RawSignedEnvelope`, pre-allocation decoder limits, genesis-pinned `room_id`,
  domain-separated BLAKE3 hashing, per-segment Merkle trees, Ed25519/X25519
  identities, single-signature DTLS-bound `AUTH`, `(conn_id, attempt_id)`
  transport boundary with explicit SDP/ICE effects and deterministic
  offerer/answerer tie-breaking, CRDT room state (`RoomGenesis`, `MemberAdd`,
  `ByeRecord`, `KickCertificate`, `HostLease`, `PeerSignalKey`, queue),
  admitted-minus-`BYE` quorum, explicit governance faults, and `pw-sim`
  deterministic harness with property tests.
- **Risk-retirement spike**: minimal `str0m` native peer ↔ browser tab
  DataChannel (`control`/`bulk`/`data`) exchanging 32 KiB Merkle-verified
  blocks and feeding a short fMP4 segment into browser MSE.
- **Demo**: `pw-sim` passes CRDT merge + lease convergence + governance-fault
  property tests, and one native peer streams a synthetic fMP4 clip to a
  browser tab over `str0m` ↔ WebRTC.

### M1 — First 2-peer watch party (end-to-end vertical slice)

- **`pw-relay`**: nonpersistent in-memory `axum` WebSocket mailbox (depends on
  `pw-wire`, bounded queues, size/rate/IP limits, zero disk DB/history/media)
  plus short-lived `coturn` TURN credential minting (`RelayTurnCredentials`).
- **Invites & deadlock-free join**: `pw3_...` tokens, zero-cleartext
  `InviteEnvelope`, `JoinAccept`, self-signed `PEER_SIGNAL_KEY`, STUN + local
  `coturn` TURN test with relay-minted credentials.
- **Media pipeline (`pw-node`)**: `ffprobe`, remux, HW-accelerated
  transcode-ahead (VA-API/NVENC/VideoToolbox/QSV + x264 fallback) with dual
  time (120 s) + byte throttle and clean subprocess kill, shared normative
  fMP4/WebM output profile verified against a golden corpus, audio track
  selection, WebVTT subtitle extraction (`≤ 16` tracks).
- **Playback & sync**: shared MSE state machine in `web/` with unified
  `(player_gen, op_token)` stale-callback rejection, `writable_bytes()`
  backpressure, subtitles, autoplay gate ("Click to join / unmute"),
  Hosted-Browser zero-copy `Transferable` delivery vs Native-Local tiny
  `/ws/control` descriptors + authenticated `/media/` `fetch()`, hardened
  native local web UI server (`http://127.0.0.1:<port>/#token=...` fragment →
  short-lived session cookie/header, strict `Host`/`Origin`/CSP, no permissive
  CORS, one active playback tab) + `--player headless` seeder, `play_epoch`
  discontinuity resets, min-delay `SYNC` clock filter, retuned PI controller
  (`Kp=0.30, Ki=0.0225`, ±5% clamp, 2 s hard-seek, `dt_s` clamping, Page
  Visibility `AWAY` suspend/resync, Host-stall/Pause-&-Drain `r(t)` freeze),
  and Free-Roam.
- **Demo**: Native daemon hosts a local MKV (transcoded with subtitles) and a
  browser tab joins via invite through `pw-relay` and watches in lockstep sync.

### M2 — Multi-peer swarm, staged scale gate & storage tiers

- **Full mesh (staged scale gate)**: validate **8-peer** full mesh first
  (direct + forced-TURN soak tests) with aggregate SCTP `bufferedAmount` pacing
  (128 / 256 KiB watermarks), then unlock the **16-peer** envelope after
  measured soak evidence.
- **Scheduler**: `(req_id, sched_gen)` lifecycle on `REQUEST`/`BLOCK`/`CANCEL`/
  `NOT_HAVE`, receiver queue/credit caps, strict cryptographic blame (zero
  false positives on stale/unsolicited/cancelled frames),
  `INIT`/`URGENT`/`WINDOW`/`SEEK`/`BACKFILL` (rarest-first),
  capacity-proportional selection, BDP-adaptive `Q`, hedging, queue-only
  `CANCEL`, endgame, `AVAILABILITY` (compact raw/RLE + active `frontier` block
  masks).
- **Storage**: RAM hot tier (immediate serving of verified blocks + hot leaf
  hash cache) + persisted per-segment BLAKE3 leaf hashes (single-32-KiB-read
  proof serving) + native atomic per-segment files (`seg_<id>.bin` + `.leaves`
  via `write → fsync → rename`, instant 20 GiB LRU + scrub) + browser 64 MiB
  OPFS pack slabs (sliding window + 10% rare-reserve + quota fallback).
- **Generation-tagged seek-restart**: `gen_id`-tagged `MediaCommand::SeekSource`
  killing and restarting `ffmpeg` cleanly on out-of-frontier host seeks,
  appending strictly monotonic immutable `seg_index` entries mapped by
  `[t_start_ms, t_end_ms]` with pinned SPS/PPS (or explicit appended `INIT`).
- **Demo**: 4–8 peers stream a 1080p film across native + browser peers; a
  poisoning peer sending one bad block is banned locally with zero false
  positives.

### M3 — Governance, dual modes, chat & hardening

- **`DEMOCRATIC` mode**: `PROPOSAL`, live `PROPOSAL_COMPAT`, `VOTE`,
  `VoteCertificate` over admitted-minus-`BYE` voters, explicit governance
  faults on equivocation or conflicting certificates/leases, and **Pause &
  Drain** recovery on host disconnect (no automatic host takeover).
- **`COLLABORATIVE` mode**: shared CRDT playlist (`QUEUE_ADD`/`QUEUE_REMOVE`),
  auto-advance `QueueClaim` leases (including after Pause & Drain), and
  `CONTROL_REQ` playback forwarding.
- **Moderation & social**: `KICK` certificates (Option B banlist exclusion),
  P2P text chat (dedup + Lamport order).
- **Browser proposals**: JS transmux adapter (`mp4box.js`/`mediabunny`) for
  browser-proposed MP4/WebM verified against the shared golden corpus.
- **Hardening**: cargo-fuzz targets (CBOR, `RawSignedEnvelope`, Merkle,
  fMP4/EBML parser limits, signaling), 8-peer gate → 16-peer soak & chaos tests
  (relay kill, host kill → Pause & Drain, partition/heal, packet loss),
  `peerwatch doctor`.
- **Demo**: 5-peer room runs both Democratic and Collaborative sessions,
  handles mid-film Host departure cleanly via Pause & Drain + fresh vote /
  queue advance, and excludes a kicked peer cleanly.

### M4 (v2 / Post-v1)

- **Native client extras (v2)**: external `mpv` player integration (plus
  localhost HTTP range server & OS sandboxing), CLI room/playback controls,
  `ratatui` TUI, and Tauri desktop shell wrapping the `pw-node` local daemon
  API.
- **Voice chat**: Opus media tracks on the existing `str0m` / WebRTC
  connections (push-to-talk default, `VOICE` capability flag).
- **Scale & LAN extras**: partial-mesh gossip (>16 peers), LAN mDNS discovery,
  ABR ladder, passphrase-at-rest for native keys, TOFU safety numbers.
