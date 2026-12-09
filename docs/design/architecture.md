---
tier: design
---

# Architecture Overview

PeerWatch v3 is a **serverless, peer-to-peer watch party**. A group of 5–16
people joins an ephemeral room, chooses videos democratically (or adds them to
a shared collaborative queue), and distributes the video BitTorrent-style over
encrypted WebRTC while playing back in lockstep. There is no media server, no
account database, and no persistent server state.

This document is the map of the system. Normative wire formats live in
[protocol.md](../spec/protocol.md).

---

## 1. Terminology

| Term | Meaning |
|------|---------|
| **Room** | An ephemeral watch party identified by a genesis-pinned `room_id` (`BLAKE3("pw-genesis-v3" \|\| canonical(RoomGenesisBody))[0..16]`) and a `room_secret`, configured in either `DEMOCRATIC` or `COLLABORATIVE` mode at genesis. |
| **Peer** | Any participant — a browser tab (`pw-wasm`) or a native daemon (`pw-cli` / `pw-node`). Both run the full protocol (download, verify, upload, vote). |
| **Host** | The peer holding the current `HostLease` for `(stream_id, term)`. It is the authoritative source for new manifest segments and the single playback clock authority. |
| **Host lease / term** | Signed proof (`VoteCertificate` or `QueueClaim`) authorizing one Host per monotonic `term`. |
| **Room state (CRDT)** | A join-semilattice (set union + max term) of raw signed envelopes (`RoomGenesis`, `MemberAdd`, `ByeRecord`, `KickCertificate`, `HostLease`, `QueueEvent`, `PeerSignalKey`). |
| **Stream** | One shared video identified by a random 128-bit `stream_id`. `content_id` is derived only on `MANIFEST_FINAL`. |
| **Signaling relay** | A nonpersistent in-memory WebSocket mailbox (`pw-relay`, depending on `pw-wire`) with bounded queues, rate limits, zero disk DB/history/media, and short-lived `coturn` TURN credential minting. |
| **Invite** | A signed, expiring, usage-capped capability (`pw3_<room_id>.<invite_id>.<secret>`). |

Two data granularity levels (aligned cleanly to media playback):

| Level | Size | Role |
|-------|------|------|
| **Segment** | ≈ 4 s (keyframe-aligned, variable byte length) | **Playback, integrity, and availability unit.** Segment `0` is the primary init segment (`ftyp+moov`); `1..=N` are strictly monotonic, append-only, immutable entries mapped via `[t_start_ms, t_end_ms]`, each with a BLAKE3 Merkle root (`segment_root`). |
| **Block** | ≤ 32 KiB | **Request, transfer, and Merkle leaf unit.** One block = one DataChannel message carrying its Merkle proof to `segment_root`. |

---

## 2. Core constraint: the browser is a full peer

Because a web page cannot open raw TCP or UDP sockets, **WebRTC is the sole
peer-to-peer transport everywhere**. Native peers speak WebRTC via **`str0m`**
(a pure-Rust, Sans-I/O WebRTC implementation), and browsers use their built-in
`RTCPeerConnection`.

Consequences:

1. **One Rust wire + protocol core (`pw-wire` + `pw-core`) for native and
   WASM.** `pw-wire` owns canonical CBOR framing, raw signed envelopes, wire
   schemas, relay frames, and pre-allocation limits; `pw-core` owns pure
   Sans-I/O state machines. Both compile to native machine code and
   `wasm32-unknown-unknown`.
2. **One shared normative wire format & MSE delivery path: fragmented MP4
   (H.264/AAC).** Both the Hosted-Browser App and the Native Daemon's local Web
   UI run the exact same MSE append/evict/seek state machine in `web/`:
   Hosted-Browser passes verified segment `ArrayBuffer`s zero-copy from the
   Worker (`Transferable`), while Native-Local sends tiny `{ stream, seg, url,
   player_gen, op_token }` descriptors over `/ws/control` and `fetch()`es
   segment bytes over authenticated `http://127.0.0.1/media/...`. WebM
   (VP9/Opus) is supported when every peer declares WebM support.
3. **Browser thread split.** `RTCPeerConnection`, MSE, and JS transmux live on
   the main thread; `pw-core` / `pw-wire` (WASM via `pw-wasm`), crypto, Merkle
   verification, and OPFS synchronous storage live in a Web Worker, bridged by
   transferable `ArrayBuffer`s.
4. **Two v1 frontends (Option A) sharing one `web/` UI.** Browser users run
   zero-install WASM; native users run the single `peerwatch` daemon, which
   serves the exact same `web/` UI locally over `127.0.0.1` (hardware-accelerated
   browser MSE with zero WebKitGTK codec issues) plus `--player headless` seeder
   mode and `doctor`. Deferred to **v2**: external `mpv` playback, CLI
   room/playback controls, TUI, and Tauri desktop packaging.

---

## 3. System diagram

```mermaid
flowchart TB
    subgraph Frontends["Two v1 frontends (Option A) — one shared web/ UI"]
        NAT["Native daemon (pw-cli + pw-node)<br/>str0m · ffmpeg · disk store<br/>secure local web UI (MSE) + headless seeder"]
        WEB["Browser app (web/ + pw-wasm)<br/>main-thread WebRTC/MSE/JS transmux<br/>Worker pw-core + pw-wire + OPFS"]
    end

    subgraph Core["pw-core + pw-wire — pure Sans-I/O (native + wasm32)"]
        WIRE["pw-wire<br/>canonical CBOR · RawSignedEnvelope · relay frames"]
        CRDT["CRDT Room State<br/>genesis · members · byes · bans · queue"]
        AUTH["Authority & Governance<br/>leases · votes · explicit faults"]
        SYNC["Sync Controller<br/>min-delay clock · PI loop · Pause & Drain"]
        SCHED["Scheduler<br/>window + rarest-first + frontier"]
        MAN["Manifest & Integrity<br/>monotonic segments · Merkle trees"]
    end

    SIG["pw-relay (uses pw-wire)<br/>nonpersistent in-memory mailbox + TURN minter"]
    STUN["STUN / optional coturn TURN"]

    NAT & WEB --- Core
    NAT <-->|"ICE/DTLS/SCTP — encrypted P2P (str0m <-> WebRTC)"| WEB
    NAT <-.->|"encrypted SignalEnvelope + ephemeral TURN creds"| SIG
    WEB <-.->|"encrypted SignalEnvelope + ephemeral TURN creds"| SIG
    NAT & WEB -.->|"NAT traversal"| STUN
```

---

## 4. Control plane and data plane

- **Control plane (`control`, reliable ordered)**: `HELLO`/`AUTH`,
  `STATE_DIGEST`, `HOST_LEASE`, `PEER_SIGNAL_KEY`, `PRESENCE`, `AVAILABILITY`,
  `SYNC`, `START_AT`, `CONTROL_REQ`, proposals, votes, queue events, chat.
- **Bulk plane (`bulk`, reliable ordered)**: `STATE_SYNC` batches (raw signed
  envelopes), `MANIFEST_HEAD`/`CHUNK`/`GET`/`APPEND`/`FINAL`, WebVTT subtitles.
- **Data plane (`data`, reliable unordered)**: `REQUEST`, `BLOCK`, `CANCEL`,
  `NOT_HAVE` (all tagged with `(req_id, sched_gen)`).

All three channels share one SCTP congestion window, so shells report
**aggregate** `bufferedAmount` across `data` + `bulk` and pause lower-priority
writes above 256 KiB (resuming below 128 KiB) so `SYNC` and `PING` stay
responsive.

---

## 5. Pure Sans-I/O core and state machines

`pw-core` performs **zero I/O**: no sockets, files, clocks, threads, or ambient
RNG. Every external interaction crosses `handle(&mut self, Event) ->
Vec<Command>` ([core-api.md](../spec/core-api.md)).

### 5.1 The five state machines

#### 5.1.1 Peer connection

Transport events and commands are keyed by `(conn_id, attempt_id)` until `AUTH`
verifies `PeerId`; superseded attempts are dropped silently.

```mermaid
stateDiagram-v2
    [*] --> Opening: PeerConnected(conn_id, attempt_id, dtls_fp)
    Opening --> HelloSent: send HELLO
    HelloSent --> AuthPending: recv HELLO, send AUTH
    AuthPending --> Established: auth_tag + auth_sig + membership + !banned (bind PeerId)
    AuthPending --> Rejected: auth fail or banned
    Opening --> Rejected: timeout 10 s
    HelloSent --> Rejected: timeout 10 s
    Established --> Draining: signed BYE received
    Established --> Closed: ICE/consent failure
    Draining --> Closed
    Rejected --> Closed
```

#### 5.1.2 Room

```mermaid
stateDiagram-v2
    [*] --> Genesis: create (Democratic or Collaborative)
    [*] --> Joining: JOIN_ACCEPT verified
    Genesis --> Idle: genesis ready (room_id pinned)
    Joining --> Idle: STATE_SYNC merged
    Idle --> Proposed: PROPOSAL(PLAY_VIDEO)
    Idle --> Leased: Collaborative QUEUE_CLAIM
    Proposed --> Idle: FAIL / expired
    Proposed --> Leased: VoteCertificate PASS -> HOST_LEASE
    Proposed --> Faulted: conflicting VoteCertificates
    Leased --> Playing: START_AT
    Leased --> Faulted: conflicting HostLeases for same term
    Playing --> Leased: host PAUSE
    Leased --> Draining: host connection lost (Pause & Drain)
    Playing --> Draining: host connection lost (Pause & Drain)
    Draining --> Idle: buffered frontier drained (HostLost)
    Playing --> Ended: MANIFEST_FINAL + ended
    Ended --> Leased: Collaborative next queue item
    Ended --> Proposed: Democratic next PROPOSAL
    Idle --> Proposed: Democratic fresh PROPOSAL
    Idle --> Leased: Collaborative next QueueClaim
```

#### 5.1.3 Stream

```mermaid
stateDiagram-v2
    [*] --> Proposed: stream_id fixed
    Proposed --> Headed: MANIFEST_HEAD verified (includes seg 0 init)
    Proposed --> Abandoned: vote fails
    Headed --> Buffering: START_AT
    Buffering --> Live: buffering gate passed
    Live --> Live: MANIFEST_APPEND (strictly monotonic append-only)
    Live --> Final: MANIFEST_FINAL (content_id assigned)
    Final --> Seeding: room moves on
    Live --> Draining: host lost (Pause & Drain)
    Draining --> Abandoned: stopped at verified frontier
```

#### 5.1.4 Segment store

```mermaid
stateDiagram-v2
    [*] --> Empty
    Empty --> Assembling: verified 32 KiB block in RAM (immediately servable)
    Assembling --> CompleteRam: all blocks of segment verified
    CompleteRam --> Durable: atomic seg_id.bin + .leaves (native) or OPFS slab + leaves (browser)
    Durable --> Scrubbing: periodic background scrub
    Scrubbing --> Durable: Merkle verify OK
    Scrubbing --> Empty: verify FAIL -> invalidate (unlink)
    Durable --> Evicted: LRU cache pressure (instant unlink on native)
    Evicted --> Empty
```

#### 5.1.5 Local playback

Every `PlayerCommand` and `PlayerEvent` carries `(player_gen, op_token)` so
stale browser callbacks are ignored cleanly.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Buffering: Load(player_gen, init) + START_AT(play_epoch)
    Buffering --> Following: buffered >= 4 s (autoplay gate cleared)
    Following --> Away: Page Visibility hidden (PI suspended)
    Away --> Following: tab visible (single clean resync / hard seek)
    Following --> FreeRoam: local pause/seek
    FreeRoam --> Following: Return to live (hard seek)
    Following --> Starving: buffered < 2 s
    Starving --> Following: buffered >= 4 s (hard seek if |e| > 2 s)
    Following --> Paused: host PAUSE (play_epoch++) or Host STALL_NOTICE (r(t) frozen)
    Paused --> Following: host PLAY (play_epoch++)
    Following --> Ended: playback ended or Pause & Drain frontier reached
```

---

## 6. Workspace layout (7 crates)

```
peerwatch/
├── Cargo.toml
├── crates/
│   ├── pw-wire/     # canonical CBOR framing, RawSignedEnvelope, wire schemas,
│   │                #   relay frames, pre-allocation limits (native + wasm32)
│   ├── pw-core/     # pure Sans-I/O protocol, crypto, CRDT state, governance/faults,
│   │                #   manifest/Merkle, scheduler, sync, errors (native + wasm32)
│   ├── pw-wasm/     # wasm-bindgen Worker bridge + OPFS pack store
│   ├── pw-node/     # native Tokio runtime: str0m WebRTC, disk store, ffmpeg,
│   │                #   secure local HTTP/WS web UI server, signaling client
│   ├── pw-cli/      # `peerwatch` binary: daemon + local web UI host + headless + doctor
│   ├── pw-relay/    # nonpersistent in-memory axum WebSocket mailbox + TURN minter (depends on pw-wire)
│   └── pw-sim/      # deterministic multi-peer simulator & property tests
├── web/             # shared UI (Browser WASM mode & Native Daemon local mode)
├── scripts/         # catalog generator & invariant linter
└── docs/            # v3 specification & guides
```

`pw-wire`, `pw-core`, and `pw-wasm` depend on zero native I/O crates (`tokio`,
`axum`, `str0m`, `std::process`, or filesystem APIs never enter the WASM
graph). `pw-relay` depends only on `pw-wire` (never on `pw-core`).

---

## 7. Room lifecycle end to end

1. **Create**: Creator picks `DEMOCRATIC` or `COLLABORATIVE` mode, signs
   `RoomGenesis` (`RawSignedEnvelope`), derives the genesis-pinned `room_id`,
   generates `room_secret`, and mints signed `InviteGrant`s (`pw3_...`).
2. **Join**: Invitee sends an encrypted `InviteEnvelope` (zero cleartext room
   metadata) over `invite_channel`, receives `JoinAccept` with `room_secret`
   and raw signed room records, verifies the genesis-pinned `room_id`,
   subscribes to `room_channel`, and embeds its raw signed `MemberAdd` +
   self-signed `signal_pub` inside its first `SignalEnvelope` so every peer can
   answer immediately without deadlock.
3. **Connect & Sync State**: Deterministic offerer/answerer tie-breaking
   (`alias_A < alias_B`) drives explicit SDP/ICE commands keyed by `(conn_id,
   attempt_id)` using ephemeral TURN credentials minted by `pw-relay`. Direct
   `str0m`/WebRTC links run single-signature DTLS-bound `AUTH`, bind `PeerId`,
   and reconcile CRDT raw signed records via `STATE_DIGEST` / `STATE_SYNC`.
4. **Select Media**: In `DEMOCRATIC` mode, a peer proposes a file, peers check
   live codec compatibility (`PROPOSAL_COMPAT`), vote against the
   admitted-minus-`BYE` quorum, and the winner mints `HOST_LEASE(term+1)`. In
   `COLLABORATIVE` mode, anyone adds items to the shared queue and the next
   owner claims `HOST_LEASE(term+1)`. Conflicting valid certificates or leases
   halt the round with an explicit governance fault.
5. **Watch**: Host plays and sends `SYNC` (1 Hz + events; forwarding member
   `CONTROL_REQ`s in `COLLABORATIVE` mode). Peers fetch 32 KiB blocks verified
   against `segment_root`, serve verified blocks from RAM immediately, play via
   browser MSE (Browser App or Native Daemon local Web UI), and track the clock
   via a retuned PI controller (±5% clamp, 2 s hard-seek).
6. **Host Loss / Kick**: On Host disconnect, peers use **Pause & Drain** —
   draining verified buffered segments, pausing cleanly at the frontier, and
   starting a fresh vote (`DEMOCRATIC`) or claiming the next queue item
   (`COLLABORATIVE`). A passed `KICK` vote adds a verified `KickCertificate` to
   the CRDT banlist; every peer disconnects and rejects the banned key
   permanently.
