---
tier: normative
---

# Core API (normative)

`pw-core` is the entire protocol as a **synchronous, deterministic Sans-I/O
state machine** (building on `pw-wire` for canonical CBOR framing,
`RawSignedEnvelope`, wire schemas, and relay frames). Every shell — the native
daemon (`pw-node` / `pw-cli`), the browser Worker (`pw-wasm`), and the
deterministic simulator (`pw-sim`) — drives it through one uniform `Event` /
`Command` boundary.

Wire formats live in [protocol.md](protocol.md). This document defines the
in-process contract.

---

## 1. The loop

```rust
pub trait Core {
    fn handle(&mut self, event: Event) -> Vec<Command>;
    fn next_timeout(&self) -> Option<u64>; // monotonic ms
}
```

`handle` is pure: identical state + identical `Event` always yields identical
`Command`s.

### 1.1 Determinism rules

`pw-core` MUST NOT:

- read wall clocks or `Instant::now()` (time arrives via `Event::Tick { now_ms }`);
- read ambient OS randomness (entropy is injected via a seeded CSPRNG at startup
  or `Event::Entropy`);
- touch files, sockets, threads, or environment variables;
- iterate a `HashMap` where iteration order affects command output or hashes
  (use `BTreeMap` / `BTreeSet` or sort).

---

## 2. `Event` — inputs from shell to core

```rust
pub enum Event {
    // ---- lifecycle ------------------------------------------------------
    Start { config: CoreConfig, identity: Identity, now_ms: u64 },
    Shutdown,

    // ---- time and entropy ----------------------------------------------
    Tick { now_ms: u64 },
    Timer { id: TimerId, now_ms: u64 },
    Entropy { bytes: Vec<u8> },

    // ---- transport (str0m native / RTCPeerConnection browser) ----------
    // Keyed by (conn_id, attempt_id) until AUTH verifies PeerId; events from
    // superseded attempt_ids are silently dropped by pw-core.
    LocalSdpReady         { conn_id: ConnId, attempt_id: AttemptId, sdp: SdpDescription },
    LocalIceCandidate     { conn_id: ConnId, attempt_id: AttemptId, candidate: IceCandidate },
    PeerConnected         { conn_id: ConnId, attempt_id: AttemptId, dtls_fingerprint: [u8; 32] },
    PeerChannelOpen       { conn_id: ConnId, attempt_id: AttemptId, channel: Channel },
    PeerDisconnected      { conn_id: ConnId, attempt_id: AttemptId, reason: DisconnectReason },
    MessageReceived       { conn_id: ConnId, attempt_id: AttemptId, channel: Channel, bytes: Bytes },
    /// Aggregate SCTP buffered bytes across `data` + `bulk` channels.
    TransportBackpressure { conn_id: ConnId, attempt_id: AttemptId, aggregate_buffered_bytes: u32 },

    // ---- signaling (nonpersistent in-memory relay) ---------------------
    RelayConnected,
    RelayDisconnected     { reason: String },
    RelayTurnCredentials  { ice_servers: Vec<IceServer>, expires_at_ms: u64 },
    RelayRoster           { channel: ChannelId, aliases: Vec<Alias> },
    RelayEnvelope         { channel: ChannelId, from_alias: Alias, bytes: Bytes },

    // ---- store (segment-addressed, RAM + durable backend) --------------
    BlockLoaded        { stream: StreamId, seg: u32, block: u16, data: Bytes,
                         leaf_hashes: Option<Vec<Hash32>> },
    BlockMissing       { stream: StreamId, seg: u32, block: u16 },
    SegmentDurable     { stream: StreamId, seg: u32 },
    StoreError         { stream: StreamId, seg: u32, error: StoreError },
    StoreBudget        { budget: StoreBudget },
    EvictDone          { freed_bytes: u64 },
    ScrubResult        { stream: StreamId, seg: u32, ok: bool },

    // ---- player ---------------------------------------------------------
    Player(PlayerEvent),

    // ---- media pipeline (native ffmpeg or browser JS transmuxer) -------
    // Events tagged with stale gen_id != active_gen_id are silently dropped.
    MediaProbed        { stream: StreamId, info: MediaInfo },
    MediaSegment       { stream: StreamId, gen_id: u64, kind: SegmentKind,
                         t_start_ms: u64, t_end_ms: u64, bytes: Bytes },
    MediaProgress      { stream: StreamId, gen_id: u64, encoded_ms: u64, buffered_bytes: u64 },
    MediaError         { stream: StreamId, gen_id: u64, error: MediaError },
    MediaDone          { stream: StreamId, gen_id: u64, total_bytes: u64, duration_ms: u64 },

    // ---- UI / local control ---------------------------------------------
    Ui(UiCommand),
}
```

### 2.1 Connection identity, tie-break, and aggregate SCTP backpressure

```rust
pub struct ConnId(pub u64);
pub struct AttemptId(pub u64);
pub enum PeerRole { Offerer, Answerer }
pub enum Channel { Control, Bulk, Data }
```

- **Pre-`AUTH` connection keying**: before `HELLO` + `AUTH` completes, a remote
  endpoint has not proven its `PeerId`, and reconnects or glare can overlap.
  All transport `Event`s and `Command`s are therefore keyed by `(conn_id,
  attempt_id)`. Once `AUTH` verifies the remote key, `pw-core` binds
  `(conn_id, attempt_id) → PeerId` internally and silently drops late callbacks
  from superseded `attempt_id`s.
- **Deterministic offerer/answerer tie-break**: when connecting to a peer alias
  on `room_channel`, the peer with lexicographically smaller `alias` takes
  `PeerRole::Offerer` (initiator `I` in `AUTH`) and issues `CreateOffer`; the
  peer with larger `alias` takes `PeerRole::Answerer` (responder `R`) and waits
  for `SetRemoteSdp` before `CreateAnswer`.
- **Aggregate SCTP backpressure**: because `control`, `bulk`, and `data` share
  one SCTP congestion window ([protocol.md](protocol.md) §1.2), the shell
  reports **aggregate** `bufferedAmount` across `data` + `bulk` via
  `TransportBackpressure`:
  - Above **256 KiB** (high watermark): `pw-core` pauses emitting `Data` and
    `Bulk` sends on that connection.
  - Below **128 KiB** (low watermark): `pw-core` resumes issuing `Data`/`Bulk`
    sends.
  - `Control` sends (`SYNC`, `PING`, `VOTE`) remain unthrottled so sync latency
    stays low.

---

## 3. `Command` — outputs from core to shell

```rust
pub enum Command {
    // ---- transport (explicit WebRTC / ICE effects) ----------------------
    OpenPeerConnection { conn_id: ConnId, attempt_id: AttemptId, role: PeerRole,
                         ice_servers: Vec<IceServer> },
    CreateOffer        { conn_id: ConnId, attempt_id: AttemptId },
    CreateAnswer       { conn_id: ConnId, attempt_id: AttemptId },
    SetRemoteSdp       { conn_id: ConnId, attempt_id: AttemptId, sdp: SdpDescription },
    AddIceCandidate    { conn_id: ConnId, attempt_id: AttemptId, candidate: IceCandidate },
    Send               { conn_id: ConnId, attempt_id: AttemptId, channel: Channel,
                         bytes: Bytes, class: SendClass },
    CloseConnection    { conn_id: ConnId, attempt_id: AttemptId,
                         code: Option<ByeCode>, reason: String },

    // ---- signaling ------------------------------------------------------
    RelaySubscribe     { channel: ChannelId, alias: Alias },
    RelayUnsubscribe   { channel: ChannelId },
    RelaySend          { channel: ChannelId, to: Alias, bytes: Bytes },

    // ---- store ----------------------------------------------------------
    /// Persist an already-verified segment together with its BLAKE3 leaf hashes.
    PersistSegment     { stream: StreamId, seg: u32, bytes: Bytes, leaf_hashes: Vec<Hash32> },
    LoadBlock          { stream: StreamId, seg: u32, block: u16 },
    InvalidateSegment  { stream: StreamId, seg: u32 },
    FlushStore,
    Evict              { policy: EvictionPolicy },

    // ---- player ---------------------------------------------------------
    Player(PlayerCommand),

    // ---- media pipeline -------------------------------------------------
    Media(MediaCommand),

    // ---- timers ---------------------------------------------------------
    SetTimer           { id: TimerId, after_ms: u64 },
    CancelTimer        { id: TimerId },

    // ---- UI -------------------------------------------------------------
    EmitUi             { event: UiEvent },
}
```

### 3.1 Ordering and durability

- Commands are executed in order.
- **RAM-first serving, disk-safe resume**: `pw-core` verifies every incoming
  32 KiB block against `segment_root` in RAM and MAY serve verified blocks to
  peers immediately (via `AVAILABILITY.frontier` / `BLOCK`) without waiting for
  disk durability.
- **Persisted leaf hashes & atomic native files**: `PersistSegment` persists
  each verified segment together with its per-segment BLAKE3 leaf hashes (and
  caches hot leaf trees in RAM), enabling Merkle proof construction on disk or
  OPFS reads with a single 32 KiB read rather than re-hashing a full 4–10 MiB
  segment. On native (`pw-node`), each segment is written atomically via
  `write → fsync → rename` (`seg_<id>.bin` + leaf hashes) before emitting
  `SegmentDurable`; on browser (`pw-wasm`), segments and leaf hashes are
  flushed to OPFS pack slabs ([storage.md](../design/storage.md) §1–§3).

---

## 4. Player contract

`PlayerCommand` / `PlayerEvent` are defined in
[frontends.md](../design/frontends.md) §1, tagged uniformly with
`(player_gen, op_token)` (generalizing append tokens across all async player
operations) plus `writable_bytes()` backpressure.

| Core sends | Core guarantees | Core expects |
|---|---|---|
| `Load { player_gen, op_token, mime, init_segment, subtitles }` | every block of segment `0` verified | `State { player_gen, buffering: true }` |
| `AppendSegment { player_gen, op_token, seg, payload }` | every block of segment `seg` verified | one `AppendDone` or `AppendRejected` for `(player_gen, op_token)` |
| `Seek { player_gen, op_token, t_ms }` | resolved to segment start keyframe | `SeekComplete { player_gen, op_token, t_ms }` |
| `SetRate { player_gen, rate }` | clamped to `[0.95, 1.05]` | fire-and-forget |
| `Evict { player_gen, op_token, up_to_ms }` | none | `EvictDone { player_gen, op_token }` + updated `BufferedAhead` |

- **Stale callback rejection**: `pw-core` increments `player_gen` on every
  stream load or player reset and allocates a monotonic `op_token` per async
  command. Any `PlayerEvent` with `player_gen != active_player_gen` or a stale
  `op_token` is silently ignored.
- **Shared MSE delivery path**: both Hosted-Browser (`web/` + `pw-wasm`) and
  Native-Local (`peerwatch` + `web/`) run the exact same MSE append/evict/seek
  state machine in `web/`. Hosted-Browser transfers verified segment
  `ArrayBuffer`s zero-copy from the Worker (`Transferable`); Native-Local sends
  tiny `{ stream, seg, url, player_gen, op_token }` append descriptors over
  `/ws/control` and `fetch()`es segment bytes over authenticated
  `http://127.0.0.1:<port>/media/...` (never stuffing multi-MB segments into
  `/ws/control`).
- **Position feedback, autoplay & visibility**: MSE adapters MUST report
  `Position` at **≥ 10 Hz** (recommended 20 Hz via `timeupdate` + 50 ms timer),
  surface `L_PLAYER_AUTOPLAY_BLOCKED` ("Click to join / unmute") when unmuted
  `play()` is blocked, and emit `VisibilityChanged { hidden }` on Page
  Visibility transitions.

---

## 5. UI contract

The `web/` UI runs identically in pure Browser WASM mode and when served
locally by the native daemon.

```rust
pub enum UiCommand {
    CreateRoom { mode: RoomMode, invites: u32 },
    JoinRoom   { invite: String },
    LeaveRoom,
    MintInvite { max_uses: u32, ttl_s: u64 },

    ProposeFile { path: String, audio_stream: Option<u32>, sub_streams: Vec<u32> },
    ProposeBlob { name: String, size: u64 },
    CastVote    { proposal_id: Hash32, approve: bool },

    // Collaborative mode queue + room controls
    QueueAdd    { path_or_blob: String },
    QueueRemove { entry_id: Hash32 },
    RoomPlay, RoomPause, RoomSeek { t_ms: u64 }, RoomSetRate { rate: f32 },

    // Local controls (enter FreeRoam if following)
    LocalPause, LocalSeek { t_ms: u64 }, ReturnToLive,

    SendChat    { body: String },
    Kick        { peer: PeerId, reason: String },
    SetUploadPolicy { policy: UploadPolicy },
    RequestSnapshot,
}

pub enum UiEvent {
    RoomSnapshot   { room_id: RoomId, mode: RoomMode, roster: Vec<PeerView>, queue: Vec<QueueEntryView> },
    RosterChanged  { roster: Vec<PeerView> },
    HostChanged    { host: Option<PeerId>, term: u64, reason: HostChangeReason },
    QueueChanged   { queue: Vec<QueueEntryView> },

    ProposalOpened  { proposal: ProposalView },
    ProposalCompat  { proposal_id: Hash32, peer: PeerId, playable: bool },
    ProposalClosed  { proposal_id: Hash32, outcome: VoteOutcome },
    VoteProgress    { proposal_id: Hash32, approvals: u32, rejections: u32, needed: u32 },
    GovernanceFault { kind: GovernanceFaultKind, evidence: Vec<RawSignedEnvelope> },

    PlaybackState  { state: PlayState, t_media_ms: u64, rate: f32, host: Option<PeerId> },
    FreeRoam       { delta_ms: i64 },
    BufferHealth   { ahead_ms: u64, state: BufferState },
    SyncStats      { drift_ms: i64, applied_rate: f32 },

    StreamStarted  { stream: StreamView },
    StreamProgress { segments_have: u32, segments_total: u32, down_bps: u64, up_bps: u64 },
    StreamEnded    { stream: StreamId, reason: StreamEndReason },

    ChatMessage    { from: PeerId, body: String, ts_ms: u64, lamport: u64 },
    PeerStats      { stats: Vec<PeerStatRow> },
    Error          { code: ErrorCode, text: String },
}
```

- `UiEvent` is derived view state, never authority; `RequestSnapshot` rebuilds
  the full UI view at any time (e.g., on browser reload or new local web tab).
- `PeerStats` is batched once per second (never per block).

---

## 6. Media command contract

```rust
pub enum MediaCommand {
    Probe      { stream: StreamId, source: MediaSourceRef },
    Start      { stream: StreamId, gen_id: u64, source: MediaSourceRef, pipeline: Pipeline,
                 audio_stream: Option<u32>, sub_streams: Vec<u32>, start_ms: u64 },
    SeekSource { stream: StreamId, gen_id: u64, target_ms: u64 }, // seek-restart with new gen_id
    Throttle   { stream: StreamId, gen_id: u64,
                 max_encode_ahead_ms: u64, max_encode_ahead_bytes: u64 },
    Stop       { stream: StreamId, gen_id: u64 },
}

pub enum Pipeline {
    Remux,
    TranscodeAhead { encoder: VideoEncoder, crf: u8, maxrate: String },
    BrowserTransmux,
}

pub enum VideoEncoder { AutoHw, Vaapi, Nvenc, VideoToolbox, Qsv, LibX264 }
```

- **Generation tagging**: `pw-core` increments `gen_id` monotonically on every
  `Start` and `SeekSource`. Any `MediaSegment`, `MediaProgress`, `MediaError`,
  or `MediaDone` arriving with `gen_id != active_gen_id` is silently dropped.
- **Monotonic segment assignment**: `pw-core` assigns strictly monotonic,
  append-only, immutable `seg_index` values as accepted `MediaSegment`s arrive
  (never overwriting accepted segments or guessing sparse future indices), and
  indexes playback/seeks by `[t_start_ms, t_end_ms]`.
- **Dual throttle & subprocess containment**: native shells enforce BOTH
  `max_encode_ahead_ms` (default 120 s) AND `max_encode_ahead_bytes` (default
  128 MiB), drain `stderr` into a 64 KiB ring buffer, and cleanly kill and reap
  the `ffmpeg` subprocess on `Stop`, `SeekSource`, or runtime drop.

---

## 7. Timers and background tabs

- Shells MUST deliver monotonic `Event::Tick { now_ms }` at least every 100 ms
  while foregrounded (`std::time::Instant` on native, `performance.now()` in
  Worker, virtual clock in `pw-sim`).
- Hidden browser tabs throttle `setTimeout` to ≥ 1 s. `pw-core` clamps `dt_s`
  in the PI loop, marks the peer `AWAY` and suspends PI updates when Page
  Visibility hides the tab, tolerates tick gaps up to 60 s cleanly without
  striking peers, and executes one clean resync / hard-seek upon tab return.
- For deterministic debugging and simulator replay, `pw-core` exposes a
  canonical-CBOR `debug_snapshot()` covering identity, CRDT room state, active
  stream manifest, swarm availability, sync controller, and scheduler queues.
