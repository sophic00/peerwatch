---
tier: design
---

# Design Log

Why PeerWatch v3 looks the way it does, which foundational v2 decisions were
retained, and what was redesigned in v3 (along with rejected alternatives).

---

## Part A — Retained Foundational Decisions (D1–D20)

- **D1. Rust for the whole core (`native` + `wasm32`)**: one Sans-I/O protocol
  implementation (`pw-core`) serves both native daemons and browser Workers.
- **D2. WebRTC everywhere**: browsers can only make direct P2P links via
  WebRTC, so native peers speak WebRTC too.
- **D3. Browser main-thread / Worker split**: `RTCPeerConnection` and MSE live
  on the main thread; `pw-core` (WASM), crypto, and OPFS sync handles live in
  a Worker bridged by transferable `ArrayBuffer`s.
- **D4. Full mesh (staged 8-peer gate → 16-peer envelope)**: lowest latency and
  simplest topology at watch-party scale; validate 8-peer direct + forced-TURN
  mesh first before unlocking 16-peer ceiling; partial mesh deferred past v1.
- **D5. Shared normative fMP4 H.264/AAC default (+ unanimous WebM/VP9/Opus)**:
  broad browser MSE compatibility across both Browser App and Native Daemon
  local Web UI with zero dual distribution, verified against a shared golden
  corpus across native `ffmpeg` and browser JS transmux.
- **D6. Remux when possible, live transcode-ahead otherwise**: lossless copy
  when compatible; throttled live transcode otherwise.
- **D7. 32 KiB blocks & 4 s keyframe-aligned segments**: 32 KiB block + Merkle
  proof + CBOR framing stays safely inside 48–64 KiB DataChannel envelopes;
  4 s is the DASH/HLS seek sweet spot.
- **D8. Per-block Merkle proofs**: exact local blame against the sending peer
  before a segment finishes; prevents framing honest peers.
- **D9. Stable `stream_id`, append-only manifest, final `content_id`**: live
  transcoding grows the manifest without invalidating in-flight requests or
  storage keys.
- **D10. Deterministic CBOR**: canonical wire hashing across implementations
  with strict pre-allocation depth/size bounds.
- **D11. Separate `control`, `bulk`, `data` DataChannels**: keeps large
  manifests and state sync from stream-level head-of-line blocking `SYNC`.
- **D12. Capacity-proportional weighted-random peer selection**:
  `c_i = θ_i · max(0, 1 − u_i) · r_i` avoids `argmax` herding and distributes
  load proportionally to true capacity.
- **D13. BDP-adaptive `Q ∈ [4, 64]`**: prevents silently capping fast WAN
  links while bounding memory.
- **D14. Queue-only `CANCEL` on seek**: kills queued waste while storing
  already-in-flight valid blocks.
- **D15. Single clock authority per `(stream_id, term)`**: unambiguous
  reference clock; per-peer Free-Roam provides the local escape hatch.
- **D16. Continuous PI rate controller (no deadband)**: eliminates standing
  deadband error, audible step changes, and systematic hardware clock skew.
- **D17. Local monotonic receive anchor (no Host wall clock)**: immune to
  unsynchronized system clocks.
- **D18. Free-Roam as a sync state, not membership**: paused/rewound viewers
  stay in the swarm and keep uploading and voting.
- **D19. Signed, expiring, usage-capped invites**: prevents room-wide bearer
  token Sybil minting.
- **D20. Voice chat deferred to v2**: data-channel-first keeps v1 shippable;
  `str0m` and `RTCPeerConnection` cleanly add Opus media tracks later.

---

## Part B — v3 Architectural Redesign & Component 1–6 Decisions (D21–D38)

### D21. Collapse 3-level (`Segment / Piece / Block`) → 2-level (`Segment → Block`)

- **Chosen**: Segment (`0` = init, `1..=N` = ≈ 4 s keyframe-aligned media) IS
  the integrity and availability unit, with a per-segment BLAKE3 Merkle tree
  over 32 KiB blocks.
- **Rejected**: v2's unaligned 512 KiB pieces cutting across variable-length
  segments + Portable Roaring bitmaps.
- **Why**: unaligned pieces lacked byte offsets in `SegmentEntry` (breaking
  MSE segment slicing), coupled adjacent segments during seek/eviction, stalled
  live-transcode publishing on partial trailing pieces, ballooned 100 GB
  manifests to 6.4 MB / 400 chunks, and required a Roaring bitmap spec/crate.
  At ~1,800 segments per 2-hour movie, the manifest is ~100 KiB (~4 chunks),
  the raw bitmap is ≤ 226 B (8 B RLE when complete), and every segment has
  exact `[0..byte_len]` boundaries.

### D22. Decouple RAM block availability from disk `fdatasync`

- **Chosen**: verified 32 KiB blocks in RAM are advertised immediately via
  `AVAILABILITY.frontier` and served right away; disk durability (`fdatasync`
  data → `fdatasync` journal) gates only the persisted crash-recovery index.
- **Rejected**: blocking network piece advertising behind two `fdatasync`s.
- **Why**: putting disk fsync barriers in the live swarm fan-out path adds
  unnecessary latency without improving crash safety; crash recovery only reads
  the persisted on-disk index.

### D23. Replace monolithic host-signed `ROOM_STATE` with CRDT signed fact set

- **Chosen**: room state is the join-semilattice (union + max) of
  self-verifying signed records (`RoomGenesis`, `MemberAdd`, `KickCertificate`,
  `PeerSignalKey`, `HostLease`, `QueueAdd`/`QueueRemove`), synced via
  `STATE_DIGEST` / `STATE_SYNC`.
- **Rejected**: host-authored `ROOM_STATE` snapshots with `banlist_complete`,
  `banlist_root`, and two-peer omission cross-checks.
- **Why**: removes single-envelope size limits, eliminates `term=0`
  `state_version` races, makes banlist withholding impossible by construction,
  and makes partition healing a trivial set union.

### D24. Deadlock-free `SignalEnvelope` & zero-cleartext `InviteEnvelope`

- **Chosen**: peers self-sign `PEER_SIGNAL_KEY`, and a new joiner embeds its
  `MemberAdd` + `sender_signal_pub` inside its encrypted, signed initial
  `SignalEnvelope`. `InviteEnvelope` removes `room_id`/`invite_id` from the
  cleartext header and uses XChaCha20-Poly1305 AEAD.
- **Rejected**: requiring `signal_pub` from host-signed `ROOM_STATE` before
  answering an SDP offer; putting `room_id` in `InviteEnvelope`'s header.
- **Why**: v2 deadlocked on the very first join (existing peers couldn't reply
  until the joiner appeared in `ROOM_STATE`, which required connecting first),
  and cleartext `room_id` in `InviteEnvelope` defeated relay privacy.

### D25. Option B kicks — drop room-key rotation, epochs, and persistent relay lobby

- **Chosen**: one `room_secret` per room, nonpersistent in-memory relay (zero
  disk DB, zero lobby/history, zero media; bounded queues and rate limits),
  honest kick exclusion enforced by verified CRDT `KickCertificate` banlist at
  signaling and `AUTH`.
- **Rejected**: v2's derived `room_key(e+1) = HKDF(room_key(e), ...)` +
  `REKEY` + `rekey_grace` + stateful `LOBBY_BASIS`.
- **Why**: v2's own spec admitted a kicked peer holding `room_key(e)` could
  derive `room_key(e+1)` and the new channel from the public lobby, while
  ephemeral DTLS + ephemeral X25519 already provide forward secrecy for all
  data and signaling. Dropping it deletes ~15% of protocol state machines and
  keeps `pw-relay` strictly nonpersistent in-memory.

### D26. Single-signature `AUTH` and local-only block blame

- **Chosen**: `AUTH` carries only its transcript-bound `auth_sig` + `auth_tag`
  (no redundant outer envelope signature). Bad `BLOCK` Merkle proofs trigger an
  immediate local ban; transferable `BlockProof` / `BAN_REPORT` are removed.
- **Rejected**: double-signing `AUTH`; requiring `BlockProof.sender_sig` while
  keeping `BLOCK` unsigned.
- **Why**: an unsigned `BLOCK` made `BlockProof.sender_sig` impossible to
  construct in v2. Local blame is already exact and instant over authenticated
  DTLS; room-wide removal uses standard `KICK` proposals.

### D27. Dual room modes, admitted-minus-`BYE` quorum, and explicit governance faults

- **Chosen**: rooms select `DEMOCRATIC` (vote per video, Host-only controls) or
  `COLLABORATIVE` (shared CRDT queue + `CONTROL_REQ` forwarded through Host).
  Strict majority (`>50%`) for `PROPOSAL` and `KICK` votes is evaluated over
  `Admitted \ Banned \ Departed(signed BYE)` derived solely from CRDT signed
  records. Conflicting valid certificates/leases for the same round/term or
  voter equivocation halt that round with an explicit governance fault.
- **Rejected**: proposer-frozen connectivity snapshots (`roster_snapshot`) and
  silent arrival-order or smallest-hash tie-breaking on conflicting valid
  certificates/leases.
- **Why**: proposer-frozen snapshots let a partitioned or malicious proposer
  cherry-pick a tiny subset to fabricate a "majority", and silent tie-breaking
  hides equivocation or split-brain authority rather than exposing verifiable
  evidence to humans.

### D28. Host disconnect recovery via Pause & Drain (no automatic host takeover in v1)

- **Chosen**: **Pause & Drain** — when the Host disconnects, peers drain
  already-buffered verified segments up to the frontier, pause cleanly
  (`HostLost`), and resume by opening a fresh `PROPOSAL(PLAY_VIDEO)` vote
  (`DEMOCRATIC`) or advancing/claiming the next queue item (`COLLABORATIVE`).
  `HostLease` authority is strictly `VoteCertificate | QueueClaim`.
- **Rejected**: automatic 2-step host takeover (`TakeoverCertificate`,
  `TAKEOVER_CLAIM`, `TAKEOVER_ACK`, `CHALLENGE`, `CHALLENGE_RESPONSE`) and
  earlier pre-committed `challenge_commitment` schemes.
- **Why**: automatic mid-stream takeover cannot rescue an unfinished live
  transcode whose source file only existed on the lost Host, adds four wire
  message types plus challenge rate-limiting and split-brain edge cases, and
  rarely beats simply draining buffered segments and starting a fresh vote or
  queue item in a 5–16 friend watch party.

### D29. Switch native WebRTC from `webrtc-rs` to `str0m` + aggregate SCTP pacing

- **Chosen**: **`str0m`** (pure-Rust Sans-I/O WebRTC) + aggregate
  `bufferedAmount` watermarks (128 / 256 KiB across `data` + `bulk`).
- **Rejected**: `webrtc-rs` + per-channel-only backpressure.
- **Why**: `str0m` matches `pw-core`'s Sans-I/O model, shrinks dependencies,
  improves browser interop, and aggregate SCTP pacing prevents `data`/`bulk`
  from bufferbloating `SYNC`/`PING` on `control`.

### D30. Option A v1 frontends — Browser Web App + Native Daemon local Web UI & headless seeder

- **Chosen**: two v1 frontends sharing `web/` — Browser WASM App (`web/` +
  `pw-wasm`) and Native Daemon (`peerwatch`) serving `web/` locally over
  `127.0.0.1` plus `--player headless` seeder mode and `doctor`. External
  `mpv` playback (and its localhost HTTP range server), CLI room/playback
  controls, `ratatui` TUI, and Tauri desktop packaging all move to **v2**.
- **Rejected**: shipping Tauri/WebKitGTK, `mpv` IPC + HTTP range server, CLI
  room/playback controls, or `ratatui` TUI in v1.
- **Why**: eliminates Linux WebKitGTK MSE codec fragmentation and dual-player
  maintenance overhead while giving Linux, macOS, and Windows users full native
  disk/ffmpeg power with hardware-accelerated browser MSE decoding.

### D31. Media & sync refinements (HW transcode, subtitles, JS browser transmux, retuned PI)

- **Chosen**: dynamic `PROPOSAL_COMPAT` (`isTypeSupported`), HW-accelerated
  transcode-ahead (VA-API/NVENC/VideoToolbox/QSV + x264 fallback), seek-restart
  live transcode, WebVTT subtitles (`≤ 16` tracks) + audio track selection in
  v1, JS browser transmux adapter (`mp4box.js`/`mediabunny`), sliding-window
  min-delay `SYNC` filter, and retuned PI gains (`Kp = 0.30, Ki = 0.0225`, ±5%
  clamp, 2.0 s hard-seek, ~11.2 s 50% settling).
- **Rejected**: ≤ 16 verbatim codec strings, software-only x264, custom
  Rust/WASM transmuxer in v1, 42 s PI settling with audible ±10% clamp.
- **Why**: directly addresses real-world MKV watch-party usability and human
  sync perception.

### D32. 7-crate workspace — extract `pw-wire` from `pw-core`

- **Chosen**: 7 crates — `pw-wire`, `pw-core`, `pw-wasm`, `pw-node`, `pw-cli`,
  `pw-relay`, `pw-sim`. `pw-wire` holds canonical CBOR framing, raw signed
  envelopes, wire schemas, relay frames, and pre-allocation limits; `pw-relay`
  depends on `pw-wire` instead of `pw-core`. Prove `str0m` ↔ Browser
  DataChannel + MSE playback in M0.
- **Rejected**: 13 crates (too fragmented) and 6 crates where `pw-relay` had to
  depend on `pw-core` or duplicate relay CBOR types.
- **Why**: isolates wire framing cleanly for `pw-relay` and fuzzers while
  preserving 100% pure zero-I/O WASM compilation across `pw-wire`, `pw-core`,
  and `pw-wasm`.

### D33. Pre-`AUTH` `(conn_id, attempt_id)` keying, explicit SDP/ICE effects, and relay-minted TURN

- **Chosen**: key transport `Event`s and `Command`s by `(conn_id, attempt_id)`
  until `AUTH` verifies `PeerId`, use deterministic offerer/answerer tie-breaking
  (`alias_I < alias_R`), emit explicit SDP/ICE effect commands (`CreateOffer`,
  `CreateAnswer`, `SetRemoteSdp`, `AddIceCandidate`), and mint short-lived
  `coturn` `use-auth-secret` HMAC credentials inside `pw-relay`
  (`RelayTurnCredentials`).
- **Rejected**: keying pre-`AUTH` transport events by unverified `PeerId`,
  hiding SDP/ICE negotiation inside platform shells, or embedding the `coturn`
  master secret in client configs/bundles.
- **Why**: prevents identity confusion and glare races during concurrent
  reconnects, keeps negotiation testable inside `pw-sim`, and eliminates TURN
  master-secret leakage from client binaries and web apps.

### D34. Genesis-pinned `room_id` and `RawSignedEnvelope` verbatim gossip

- **Chosen**: `room_id = BLAKE3("pw-genesis-v3" || canonical(RoomGenesisBody))[0..16]`,
  and every signed CRDT/authority record travels and is gossiped as
  `RawSignedEnvelope { raw_body_bytes, signature }`.
- **Rejected**: independent random `room_id` decoupled from genesis, and
  decode → re-encode cycles on gossiped signed records.
- **Why**: pinning `room_id` to genesis makes room mode and creator immutable
  at the identifier level, and preserving `raw_body_bytes` guarantees signatures
  and `record_hash`es survive multi-hop gossip and minor optional field
  additions without re-encoding drift.

### D35. Generation-tagged monotonic segments, timeline mapping, and dual transcode throttling

- **Chosen**: tag `MediaCommand::Start`, `SeekSource`, and media events with
  monotonic `gen_id` (silently dropping stale output); keep `seg_index`
  strictly monotonic, append-only, and immutable (never overwriting segments or
  guessing sparse indices); map playback/seeks by `[t_start_ms, t_end_ms]`; pin
  SPS/PPS across seek-restarts (or emit explicit appended `INIT` segments);
  throttle live transcode-ahead by BOTH `120 s` AND a byte/RAM budget with
  clean subprocess kill; validate native `ffmpeg` and browser JS transmux
  against a shared golden corpus.
- **Rejected**: sparse guessed `seg_index` values after seek-restart, single
  time-only pipe throttling, and unverified divergence between native and
  browser muxers.
- **Why**: eliminates post-seek race conditions, MSE `DecodeError`s from
  mismatched parameter sets, sparse-index manifest corruption, and unbounded
  RAM growth on high-bitrate sources.

### D36. Hardened localhost Web UI bootstrap (`#token=` fragment)

- **Chosen**: open the native local Web UI with a URL fragment
  (`http://127.0.0.1:<port>/#token=...`), immediately strip the hash and
  exchange it via `POST /api/session` for a short-lived `HttpOnly`
  `SameSite=Strict` session cookie/header, validate strict `Host` and `Origin`
  headers, enforce restrictive CSP with zero permissive CORS, and allow one
  active playback tab.
- **Rejected**: query-string `?token=...` URLs and permissive localhost CORS.
- **Why**: query-string tokens leak via `Referer` headers, logs, and history,
  while strict `Host`/`Origin`/CSP checks close DNS-rebinding and cross-site
  WebSocket hijacking against `127.0.0.1`.

### D37. Tagged request lifecycle, `NOT_HAVE`, persisted leaf hashes, and atomic native files

- **Chosen**: tag `REQUEST`/`BLOCK`/`CANCEL`/`NOT_HAVE` with `(req_id,
  sched_gen)`; enforce receiver-side request queue/credit caps; send explicit
  `NOT_HAVE` on missing blocks for instant re-scheduling; apply instant local
  ban **only** on cryptographically invalid Merkle proof or wrong exact byte
  length for a known immutable `(stream, seg, block)` (dropping stale/cancelled
  frames without strikes); persist per-segment BLAKE3 leaf hashes alongside
  stored segments (and cache hot leaf trees in RAM) for single-32-KiB-read
  proof serving; use atomic per-segment native files (`seg_<id>.bin` +
  `seg_<id>.leaves` via `write → fsync → rename`) for zero-compaction crash
  safety and instant 20 GiB LRU reclamation while keeping 64 MiB OPFS pack
  slabs on browsers.
- **Rejected**: monolithic append-only native `segments.pack` + write-ahead
  journal compaction, re-hashing full 4–10 MiB segments to answer upload
  requests, waiting for `μ + 3σ` timeouts after eviction, and banning peers on
  stale/unsolicited `BLOCK` frames.
- **Why**: eliminates pack-file fragmentation/compaction complexity on native,
  cuts disk-upload read amplification by 100–300×, speeds up seek/eviction
  recovery, and prevents false-positive bans on harmless in-flight races.

### D38. `play_epoch`, unified `(player_gen, op_token)`, tab/stall safety, and shared MSE delivery

- **Chosen**: add monotonic `play_epoch` to `SYNC` and `START_AT` (incremented
  on every Host play/pause/seek/rate transition); tag every `PlayerCommand` and
  `PlayerEvent` with `(player_gen, op_token)`; clamp `dt_s` in the PI loop,
  suspend PI when Page Visibility marks the tab `AWAY` (one clean resync on
  return), display an explicit "Click to join / unmute" autoplay gate, and
  freeze `r(t)` extrapolation on Host `STALL_NOTICE` and Pause & Drain; run one
  shared MSE state machine in `web/` fed zero-copy `Transferable` `ArrayBuffer`s
  in Hosted-Browser mode vs tiny `/ws/control` descriptors + authenticated HTTP
  `fetch()` in Native-Local mode.
- **Rejected**: heuristic `> 500 ms` discontinuity guessing, untagged async MSE
  callbacks, sending multi-MB media segments over `/ws/control`, and allowing
  `r(t)` to run away during Host stalls or disconnects.
- **Why**: eliminates race conditions across rapid seeks and stream switches,
  keeps `/ws/control` responsive, and handles real browser autoplay and
  background-tab throttling cleanly without sync drift or integrator windup.
