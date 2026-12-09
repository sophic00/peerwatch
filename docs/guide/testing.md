---
tier: guide
---

# Testing & Verification Strategy

PeerWatch tests deterministic protocol logic in isolation first, then validates
real `str0m` ↔ browser interop, media pipelines, and adversarial edge cases.

---

## 1. Deterministic simulation (`pw-sim`)

`pw-core` is pure Sans-I/O, so `pw-sim` runs N virtual peers over a fake
monotonic clock, controllable loss/jitter/partition network, and injectable
store faults. Same seed ⇒ byte-identical command trace and `debug_snapshot()`.

Key property tests (Hegel: `hegeltest` + `#[hegel::state_machine]`) & scenarios:

- **CRDT convergence & raw envelopes**: arbitrary partition/reorder/duplicate
  delivery of `RawSignedEnvelope` records (`RoomGenesis` with genesis-pinned
  `room_id`, `MemberAdd`, `ByeRecord`, `KickCertificate`, `PeerSignalKey`,
  `HostLease`, `QueueAdd`/`QueueRemove`) converges byte-identically on every
  honest peer without decode/re-encode cycles.
- **Lease safety, admitted-minus-`BYE` quorum & explicit faults**: at most one
  authoritative `HostLease` per `(stream_id, term)`; stale-term or non-host
  `SYNC` triggers `PW_AUTHORITY_VIOLATION`; `PROPOSAL` and `KICK` strict
  majorities evaluate over `Admitted \ Banned \ Departed(signed BYE)`; voter
  equivocation or conflicting valid certificates/leases halt that round/term
  with an explicit `GovernanceFault` (never silent tie-breaking).
- **Dual room modes**: `DEMOCRATIC` rejects `CONTROL_REQ`/`QUEUE_*`
  (`PW_MODE_MISMATCH`); `COLLABORATIVE` forwards `CONTROL_REQ` cleanly through
  Host `SYNC` (bumping `play_epoch`) and auto-advances queue leases.
- **Pause & Drain on host loss**: host disconnect (`IceFailed` /
  `ConsentExpired` / `BYE`) freezes `r(t)` extrapolation, drains verified
  buffered segments up to the frontier, pauses cleanly (`HostLost`), and lets
  the room resume via a fresh vote (`DEMOCRATIC`) or next `QueueClaim`
  (`COLLABORATIVE`).
- **Option B kicks**: verified `KickCertificate` permanently blocks future
  `SignalEnvelope` and `AUTH` from the kicked key.
- **Data plane, credits, `NOT_HAVE` & storage**: `(req_id, sched_gen)` request
  lifecycle with receiver credit caps and `NOT_HAVE` fast re-scheduling;
  strict blame bans immediately ONLY on bad `BLOCK` Merkle proof or wrong exact
  length for a known immutable `(stream, seg, block)` while dropping stale,
  unsolicited, or cancelled blocks with zero strikes; verified blocks are
  servable from RAM immediately, persisted leaf hashes serve Merkle proofs with
  a single 32 KiB read, and crash-recovery tests verify atomic native
  `seg_<id>.bin` + `.leaves` (`write → fsync → rename`) never expose partial
  segments.
- **Sync controller & player callbacks**: `play_epoch` resets the sliding-window
  filter deterministically; PI loop clamps `dt_s`, converges from ±2 s offset
  and ±0.1% clock skew without overshoot, hard-seeks above 2.0 s, stays clamped
  within ±5%, suspends during `AWAY` (single resync on tab return), freezes
  `r(t)` on Host `STALL_NOTICE`, and ignores stale `(player_gen, op_token)`
  player callbacks.

---

## 2. Golden vectors, snapshots, differential checks, media corpus & fuzzing

- **Type-level verification (`clippy` + typestates)**: `#![forbid(unsafe_code)]`,
  strict `clippy` lints on `pw-wire`/`pw-core` (`pedantic`, `unwrap_used`,
  `expect_used`, `indexing_slicing`, `panic`, `arithmetic_side_effects`), and
  compile-time typestate/newtype wrappers (`UnverifiedBlock`/`VerifiedBlock`,
  `UnauthenticatedConn`/`AuthenticatedPeer`, `MonotonicMs`/`UnixMs`).
- **Snapshots (`insta`) & differential testing**: checked-in `insta` snapshots
  pin canonical CBOR golden vectors (`peer_id`, genesis-pinned `room_id`,
  `room_channel`, `alias`, `RawSignedEnvelope`, `AUTH` transcript,
  `segment_root` / Merkle proofs, `manifest_hash`, `content_id`,
  `InviteEnvelope`), `UiSnapshot`/`UiDelta` schemas, and `pw-sim` traces.
  Differential checks verify native `x86_64` vs `wasm32` byte parity, `pw-core`
  against minimal reference oracles, and native `ffmpeg` vs browser `mp4box.js`
  over the shared golden media corpus.
- **Shared golden media corpus**: verifies both native `ffmpeg` (`pw-node`) and
  browser JS transmux (`mp4box.js`/`mediabunny`) against the shared normative
  fMP4/WebM output profile (`tfdt`, keyframe-first `moof`, `default_base_moof`,
  pinned SPS/PPS or explicit appended `INIT` across seek-restarts).
- **Fuzz targets** (`cargo-fuzz`) cover every untrusted parser with
  pre-allocation assertions: `pw-wire` canonical CBOR decoder &
  `RawSignedEnvelope`, `AVAILABILITY` bitmap/RLE, Merkle verifier, fMP4 box /
  WebM EBML segmenter ([protocol.md](../spec/protocol.md) §9.1),
  `SignalEnvelope`/`InviteEnvelope`, and `ffprobe` JSON, plus a **stateful
  `PeerCore` fuzzer** driving `PeerCore::handle` with arbitrary `Event`
  sequences and asserting continuous state-machine invariants.
- **Property-based & stateful testing (Hegel)**: `hegeltest` (Rust) and Hegel TS
  (`web/`) drive dependent input generation, `#[hegel::state_machine]` models on
  `PeerCore` and MSE adapters, `#[hegel::concurrent_state_machine]` on
  `pw-relay` and `pw-node` stores, and automatic failure-database replay
  (pinned in dev-dependencies; `proptest` fallback only if blocked).
- **Concurrency permutation testing (`shuttle`)**: explores async/lock
  interleavings strictly in `pw-relay` (shared channel maps/queues) and
  `pw-node` (RAM/disk store & task boundaries), paired with Hegel concurrent
  state machines (`loom` skipped since `unsafe`/custom atomics are forbidden).
- **Mutation testing (`cargo-mutants`)**: scoped to `pw-wire` and `pw-core`
  (`--in-diff` on PRs, full audit nightly on auth, governance, quorum, blame,
  manifest, and sync) to prove assertions kill real logic/security mutants.
- **Permanent regression corpus** (`tests/regressions/`): every counterexample
  or crash discovered by Hegel, `pw-sim` DST seeds, `shuttle`, Kani, TLC traces,
  `cargo-mutants`, fuzzing, or E2E tests is checked in as a named deterministic
  regression test.

---

## 3. Formal verification (Kani, TLA+ & Lean 4)

Formal methods verify real Rust bounds, distributed interleavings, and unbounded
mathematical invariants before or alongside implementation:

- **Bounded model checking (`kani`)**: `#[kani::proof]` harnesses directly on
  Rust code in `pw-wire` (bounded CBOR decoder, `RAW`/`RLE` bitmap codec, Merkle
  proof index arithmetic) and pure `pw-core` modules (manifest indexing, credit
  accounting, `sync.rs` rate clamping/math) prove zero panics, zero integer
  overflow, and zero OOB slices up to bounded input sizes—bridging Lean models
  to the real Rust implementation.
- **TLA+ model checking (`specs/tla/` + TLC)**:
  - `RoomGovernance.tla`: models CRDT membership, admitted-minus-`BYE` quorum,
    dual room modes, Option B kicks, `GovernanceFault`, and Pause & Drain under
    loss, reordering, duplication, partitions, host drops, and voter
    equivocation. Checks no dual active `HostLease` without `GovernanceFault`,
    no shrunken-roster forgery, permanent kick exclusion, monotonic `term`, and
    partition-heal convergence.
  - `TransferAndPlayer.tla`: models `(conn_id, attempt_id)` reconnects,
    `(req_id, sched_gen)` credits/`NOT_HAVE`/blame safety, aggregate SCTP
    `128 / 256 KiB` pacing, and `(player_gen, op_token)` MSE eviction progress.
    Checks zero deadlocks, bounded receiver queues, and zero false honest-peer
    bans on stale/cancelled frames.
- **Lean 4 machine-checked proofs (`specs/lean/`, zero `sorry` / custom axioms; sole deductive layer—no Verus/Creusot duplication)**:
  - `MerkleBitmap.lean`: odd-leaf-promotion Merkle proof completeness and
    collision-relative soundness for all `block_count >= 1`, plus `RAW`/`RLE`
    bitmap bijection (`decode(encode(bits)) == bits`).
  - `Governance.lean`: `RoomState` merge join-semilattice axioms (commutative,
    associative, idempotent) and strict-majority (`> N/2`) quorum intersection
    proving conflicting same-roster certificates require provable voter
    equivocation.

---

## 4. Transport, browser E2E, and chaos tests

- **M0/M1 `str0m` ↔ Browser E2E** (Playwright Chromium/Firefox/WebKit): invite
  join through `pw-relay` (+ forced-TURN via local `coturn` with
  `pw-relay`-minted `RelayTurnCredentials`), `(conn_id, attempt_id)` glare
  tie-break & DTLS-bound `AUTH`, 32 KiB block transfers, aggregate SCTP
  `bufferedAmount` pacing, shared MSE fMP4 + WebVTT playback (`Transferable`
  delivery, autoplay gate, `QuotaExceededError` recovery, Page Visibility
  `AWAY` resync), 64 MiB OPFS slab + leaf-hash persistence.
- **Native daemon E2E**: hardened local web UI server (`#token=` fragment →
  session cookie/header exchange, strict `Host`/`Origin`/CSP rejection, no
  permissive CORS, single active playback tab, `/ws/control` descriptor +
  authenticated `/media/` `fetch()`), `--player headless`, `peerwatch doctor`,
  `ffmpeg` remux & HW/SW transcode + `gen_id` `SeekSource` + dual time/byte
  throttle + clean subprocess kill on stop/drop.
- **Chaos & staged scale soak**: kill `pw-relay` mid-stream (mesh keeps
  playing), kill Host mid-film (Pause & Drain stops cleanly at frontier and
  room resumes with fresh vote / next queue item); validate **8-peer** mesh
  gate first (direct + forced-TURN with 2% packet loss and 150 ms RTT), then
  unlock and soak **16-peer** mesh envelope.

---

## 5. CI gates

1. `cargo fmt --check` and strict `cargo clippy --workspace --all-targets -- -D warnings`
2. `cargo test --workspace` (unit, `insta`, Hegel `hegeltest`, `shuttle`, regression corpus, and `pw-sim` DST)
3. `cargo check -p pw-wire -p pw-core -p pw-wasm --target wasm32-unknown-unknown` + native-vs-`wasm32` differential checks
4. `python3 scripts/lint_invariants.py` and `python3 scripts/gen_catalog.py --check`
5. Formal checks: `cargo kani` (`pw-wire`/`pw-core` harnesses), TLA+ (`tlc` on `specs/tla/`), and Lean 4 (`lake build` in `specs/lean/`)
6. `cargo deny check` + `cargo-mutants --in-diff` (full audit nightly) + short `fuzz-smoke` (parser + stateful) + Playwright E2E on release/PRs
