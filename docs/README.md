---
tier: index
---

# PeerWatch v3 Documentation

PeerWatch is a serverless, peer-to-peer watch party for 5–16 people. A group
joins an ephemeral room, selects videos democratically or via a shared
collaborative queue, and streams them BitTorrent-style over encrypted WebRTC
while playing back in lockstep.

There is **no media server**, **no accounts**, and **no persistent server
state**. The only optional infrastructure is a tiny nonpersistent in-memory
signaling relay (`pw-relay`), STUN, and optional TURN (`coturn` with ephemeral
credentials minted by `pw-relay`).

---

## Documentation tiers & precedence

| Tier | Directory | Scope | Precedence |
|---|---|---|---|
| **Normative** | [`spec/`](spec/) | wire schema, Core API, error codes, limits | **wins** |
| **Design** | [`design/`](design/) | architecture, rationale, math, threat model | defers to `spec/` |
| **Guide** | [`guide/`](guide/) | configuration, relay ops, testing | defers to both |

### Reading order

| # | Document | Tier | Scope |
|---|---|---|---|
| 1 | [architecture.md](design/architecture.md) | design | System map, 7-crate layout (`pw-wire`), Option A frontends, 5 state machines |
| 2 | [protocol.md](spec/protocol.md) | **normative** | Canonical CBOR, raw signed envelopes, genesis-pinned `room_id`, 2-level segment/block model, CRDT state, message catalog, limits, nonpersistent relay |
| 3 | [core-api.md](spec/core-api.md) | **normative** | Sans-I/O `Event`/`Command` boundary, `(conn_id, attempt_id)` SDP/ICE effects, aggregate SCTP pacing, `gen_id` media & `(player_gen, op_token)` player contracts |
| 4 | [errors.md](spec/errors.md) | **normative** | `PW_`, `RL_`, and `L_` error codes and strike ladder |
| 5 | [connectivity.md](design/connectivity.md) | design | `str0m` ↔ WebRTC, ICE/STUN/TURN (ephemeral creds via `pw-relay`), nonpersistent relay, 8-peer gate, deadlock-free join |
| 6 | [identity.md](design/identity.md) | design | Ed25519 + X25519, genesis-pinned `room_id`, single-sig AUTH, encrypted invites, Option B kick exclusion |
| 7 | [media-pipeline.md](design/media-pipeline.md) | design | Normative fMP4/WebM profile, `gen_id` monotonic segments, dual time+byte throttle, seek-restart, WebVTT subtitles |
| 8 | [distribution.md](design/distribution.md) | design | Segment Merkle trees, `(req_id, sched_gen)` + `NOT_HAVE`, credit caps, strict blame, compact raw/RLE + frontier availability, scheduler math |
| 9 | [storage.md](design/storage.md) | design | RAM-first serving, persisted leaf hashes, native atomic per-segment files (`20 GiB` LRU) & browser `64 MiB` OPFS slabs |
| 10 | [sync.md](design/sync.md) | design | `play_epoch` filter, retuned PI controller (±5%, 2 s seek, `dt_s` clamp), tab/autoplay/Host-stall safety, Free-Roam, Pause & Drain |
| 11 | [governance.md](design/governance.md) | design | CRDT raw signed envelopes, `DEMOCRATIC` & `COLLABORATIVE` modes, admitted-minus-`BYE` quorum, governance faults, kicks |
| 12 | [security.md](design/security.md) | design | Threat model, defense layers, local Web UI hardening, local-only block blame, honest limits |
| 13 | [frontends.md](design/frontends.md) | design | Option A frontends & shared MSE state machine (`Transferable` vs `/ws/control` descriptor + `/media/` `fetch()`); v2 deferrals |
| 14 | [performance.md](design/performance.md) | design | Bandwidth, manifest, cold-start, CPU/RAM, and sync accuracy budgets |
| 15 | [design-log.md](design/design-log.md) | design | Retained foundations (D1–D20) and v3 architectural decisions (D21–D38) |
| 16 | [config.md](guide/config.md) | guide | Daemon configuration, env vars, defaults |
| 17 | [relay-ops.md](guide/relay-ops.md) | guide | Self-hosting nonpersistent in-memory `pw-relay` and `coturn` (ephemeral TURN minting) |
| 18 | [testing.md](guide/testing.md) | guide | `pw-sim` simulation, golden corpus/vectors, fuzzing, `str0m` ↔ browser E2E, 8-peer gate, CI |
| 19 | [roadmap.md](roadmap.md) | design | Milestones M0–M4 (with early `str0m` ↔ browser MSE spike) |

---

## Core v3 invariants (CI-linted)

- **7-crate workspace**: `pw-wire` (canonical CBOR, raw signed envelopes, wire
  schemas, relay frames, pre-allocation limits), `pw-core`, `pw-wasm`,
  `pw-node`, `pw-cli`, `pw-relay` (depends on `pw-wire`), `pw-sim`.
- **2-level data granularity**: **Segment** ≈ 4 s keyframe-aligned (`0` =
  primary init, `1..=N` = strictly monotonic, append-only, immutable entries
  mapped via `[t_start_ms, t_end_ms]`) → **Block** = 32 KiB
  (request/transfer/Merkle leaf). Default max envelope = 64 KiB.
- **Stable stream identity & shared output profile**: `stream_id` is fixed at
  proposal/queue time (`content_id` on `MANIFEST_FINAL`); `gen_id`-tagged
  seek-restarts with dual time (120 s) + byte transcode throttling; normative
  fMP4 (H.264/AAC) + unanimous WebM (VP9/Opus) + optional WebVTT subtitles
  (`≤ 16` tracks).
- **CRDT room state & governance**: genesis-pinned `room_id`, raw signed
  envelopes preserved verbatim, admitted-minus-`BYE` strict-majority quorum,
  explicit governance faults (no silent tie-breaking), `HostLease` strictly
  `VoteCertificate | QueueClaim`, and **Pause & Drain** on host disconnect (no
  automatic host takeover).
- **Dual room modes**: `DEMOCRATIC` (vote per video, Host controls) and
  `COLLABORATIVE` (shared queue + `CONTROL_REQ` through Host).
- **Option B kicks & nonpersistent relay**: single `room_secret`, zero epoch
  rotation, zero disk DB / zero room history / zero media in `pw-relay`
  (bounded queues + rate limits + ephemeral `coturn` TURN credential minting);
  verified `KickCertificate` banlist enforced at signaling and `AUTH`; DTLS +
  ephemeral X25519 provide forward secrecy.
- **Transport**: **`str0m`** (native Sans-I/O WebRTC) ↔ `RTCPeerConnection`
  (browser main thread), `(conn_id, attempt_id)` pre-AUTH transport keying,
  aggregate SCTP `bufferedAmount` pacing (`128 / 256 KiB`), validated at 8
  peers before unlocking the 16-peer mesh envelope.
- **Swarm & storage tiers**: `(req_id, sched_gen)` request lifecycle with
  receiver credit caps, explicit `NOT_HAVE` fast re-scheduling, strict
  cryptographic blame (zero false positives on stale/cancelled frames),
  persisted per-segment BLAKE3 leaf hashes (single-32-KiB-read proof serving),
  native atomic per-segment files (`write → fsync → rename`, 20 GiB instant
  LRU), and browser `64 MiB` OPFS pack slabs + leaf hashes.
- **Sync & shared MSE frontends (v1 Option A)**: monotonic `play_epoch` in
  `SYNC`/`START_AT`, unified `(player_gen, op_token)` player callbacks, PI
  `dt_s` clamping, Page Visibility `AWAY` suspend/resync, Host-stall / Pause &
  Drain `r(t)` freeze, autoplay gate, and one shared MSE state machine in
  `web/` across Browser App (`Transferable` `ArrayBuffer`s) and Native Daemon
  (`peerwatch`: `#token=` fragment bootstrap, tiny `/ws/control` descriptors +
  authenticated `/media/` `fetch()`, plus `--player headless` / `doctor`).
  External `mpv`, CLI room/playback controls, TUI, and Tauri move to **v2**.

---

## Maintaining docs

```sh
python3 scripts/gen_catalog.py              # re-render protocol.md §7 tables
python3 scripts/gen_catalog.py --check      # verify catalog is up to date
python3 scripts/lint_invariants.py          # invariants, links, orphans, tiers, §refs
```
