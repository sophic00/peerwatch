---
tier: design
---

# Frontends — Browser App & Native Daemon

PeerWatch v1 ships **two frontends (Option A)** powered by one shared
`pw-wire` + `pw-core` engine and one shared `web/` UI.
Deferred to **v2**: external `mpv` playback (and its localhost HTTP range
server), CLI room/playback controls, `ratatui` TUI, and Tauri desktop
packaging.

---

## 1. The player boundary (shared MSE state machine)

`pw-core` drives playback via generation- and token-tagged commands and events
([core-api.md](../spec/core-api.md) §4):

```rust
pub enum PlayerCommand {
    Load          { player_gen: u64, op_token: u64, stream_id: StreamId,
                    mime: String, init_segment: SegmentPayload, subtitles: Vec<SubtitleTrack> },
    Play          { player_gen: u64 },
    Pause         { player_gen: u64 },
    Seek          { player_gen: u64, op_token: u64, t_ms: u64 },
    SetRate       { player_gen: u64, rate: f32 },
    AppendSegment { player_gen: u64, op_token: u64, seg: u32, payload: SegmentPayload },
    Flush         { player_gen: u64, op_token: u64 },
    Evict         { player_gen: u64, op_token: u64, up_to_ms: u64 },
}

pub enum SegmentPayload {
    /// Hosted-Browser mode: zero-copy Transferable ArrayBuffer from Worker.
    Inline(Bytes),
    /// Native-Local mode: authenticated local URL fetched over HTTP.
    Url(String),
}

pub enum PlayerEvent {
    Position          { player_gen: u64, t_ms: u64 },            // >= 10 Hz (20 Hz recommended)
    BufferedAhead     { player_gen: u64, ms: u64 },
    State             { player_gen: u64, playing: bool, buffering: bool, ended: bool },
    SeekComplete      { player_gen: u64, op_token: u64, t_ms: u64 },
    AppendDone        { player_gen: u64, op_token: u64 },
    AppendRejected    { player_gen: u64, op_token: u64, reason: AppendReject },
    EvictDone         { player_gen: u64, op_token: u64 },
    VisibilityChanged { hidden: bool },
    Error             { player_gen: u64, code: ErrorCode, message: String },
}
```

### 1.1 Shared MSE delivery path, backpressure, and browser gates

Both **Hosted-Browser** (`web/` + `pw-wasm`) and **Native-Local** (`peerwatch`
+ `web/`) execute the **exact same MSE append/evict/seek state machine** in
`web/`:

- **Zero-copy vs descriptor+`fetch()` delivery**:
  - **Hosted-Browser** passes verified segment `ArrayBuffer`s zero-copy from
    the Web Worker to the main thread (`postMessage(..., [buf])` `Transferable`).
  - **Native-Local** sends tiny `{ stream, seg, url, player_gen, op_token }`
    append descriptors over `/ws/control` and `fetch()`es segment bytes over
    authenticated `http://127.0.0.1:<port>/media/<stream>/<seg>` — never
    stuffing multi-MB segments into `/ws/control`.
- **Stale callback rejection**: `player_gen` increments on every stream load or
  player reset, and `op_token` identifies every async operation (`Load`,
  `AppendSegment`, `Seek`, `Flush`, `Evict`). Late browser callbacks from
  earlier seeks or streams are dropped cleanly.
- **MSE backpressure (`op_token` + `writable_bytes`)**: `SourceBuffer.appendBuffer()`
  is asynchronous (`updateend`) and throws `QuotaExceededError` when full.
  `pw-core` only issues `AppendSegment` while the adapter reports sufficient
  `writable_bytes()`, tracks one completion event per `(player_gen, op_token)`,
  and responds to `QuotaExceeded` by issuing `Evict { player_gen, op_token,
  up_to_ms }` and retrying once — never dropping the stream.
- **Autoplay & Page Visibility**: when the browser blocks unmuted
  `video.play()` (`L_PLAYER_AUTOPLAY_BLOCKED`), `web/` presents an explicit
  **"Click to join / unmute"** overlay gate and snaps to live on gesture. When
  Page Visibility hides the tab, `web/` emits `VisibilityChanged { hidden: true }`
  so `pw-core` marks `AWAY` and suspends PI updates, performing one clean
  resync/hard-seek when the tab returns.

---

## 2. Frontend 1: Browser App (`web/` + `pw-wasm`)

Zero-install peer running entirely inside a modern browser tab (Chrome, Edge,
Firefox, Safari):

```
Main thread:   web/ UI (DOM, <video>, MSE SourceBuffer, WebVTT <track>s)
               RTCPeerConnection + RTCDataChannel (aggregate bufferedAmount monitor)
               live MediaSource.isTypeSupported() codec probe
               JS transmux adapter (mp4box.js / mediabunny for browser-proposed MP4/WebM)
               autoplay gesture + Page Visibility (AWAY on background tab)

Web Worker:    pw-core + pw-wire (WASM via pw-wasm)
               Ed25519 / X25519 / BLAKE3 crypto + Merkle verification + Worker-only IndexedDB identity
               RAM hot tier + OPFS synchronous pack files (sliding-window partial seeder)

Bridge:        MessagePort with transferable ArrayBuffers (zero-copy block/segment passing)
```

Browser capabilities & limits:
- Downloads, verifies, plays via MSE, and uploads from RAM + OPFS.
- Proposes local `.mp4` / `.webm` files via JS transmuxing without ffmpeg.
- Handles `QuotaExceededError` and missing OPFS by degrading to RAM-only.

---

## 3. Frontend 2: Native Daemon (`pw-cli` + `pw-node`, Linux / macOS / Windows)

A single native binary (`peerwatch`) running native `pw-core` + `pw-wire`,
**`str0m`** WebRTC, native disk segment cache, and `ffmpeg` (remux +
HW-accelerated transcode-ahead + subtitle extraction).

In v1, the daemon runs in two modes:

### 3.1 Secure Local Web UI mode (default)

```
peerwatch daemon
  └─ binds 127.0.0.1:<ephemeral-port> (loopback only)
     opens http://127.0.0.1:<port>/#token=<random-256-bit-secret>
       ├─ POST /api/session  (exchanges one-time #token for short-lived session cookie/header)
       ├─ WebSocket /ws/control  (UiCommand / UiEvent + tiny { stream, seg, url, player_gen, op_token } append descriptors)
       └─ HTTP /media/<stream>/<seg>  (authenticated fetch() target for verified fMP4/WebM segments & WebVTT; never sent over WS)
```

Security invariants for the local web server:

1. **Fragment bootstrap only (`#token=...`, never `?token=...`)**: URL
   fragments are never transmitted in HTTP requests, `Referer` headers, or
   proxy logs. On page load, `web/` reads `location.hash`, immediately strips
   `#token=...` via `history.replaceState`, and exchanges it over
   `POST /api/session` for a short-lived `HttpOnly`, `SameSite=Strict` session
   cookie (or short-lived session header).
2. **Strict `Host` and `Origin` validation**: every request MUST carry
   `Host: 127.0.0.1:<port>` (stopping DNS rebinding), and mutating HTTP
   requests and WebSocket upgrades MUST carry
   `Origin: http://127.0.0.1:<port>` (stopping cross-site WebSocket hijacking).
3. **Restrictive CSP & no permissive CORS**: serves
   `Content-Security-Policy: default-src 'self'; script-src 'self'; connect-src 'self' ws://127.0.0.1:<port>; object-src 'none'; frame-ancestors 'none'`
   and NEVER emits `Access-Control-Allow-Origin: *`.
4. **One active playback tab**: the daemon enforces a single active playback
   controller tab at a time (handing off cleanly if the user opens a new tab)
   so duplicate MSE pipelines never send conflicting `PlayerEvent::Position`
   reports.

Why this is the v1 native experience:
- **Zero WebKitGTK / GStreamer codec headaches**: the user's existing Chrome,
  Firefox, or Safari browser already ships hardware-accelerated H.264/VP9/AV1
  MSE decoding on Linux, macOS, and Windows.
- **100% shared UI**: chat, votes, collaborative queue, subtitle selector,
  governance fault banners, and buffer diagnostics are written once in `web/`.
- **Native superpowers**: full 20 GiB disk cache, `str0m` WebRTC, and any local
  MKV/HEVC/AV1 file via `ffmpeg` remux or VA-API/NVENC/VideoToolbox/QSV
  transcode.

### 3.2 Headless seeder & diagnostics mode

For always-on seedboxes and environment checks:

```sh
peerwatch daemon --player headless
peerwatch doctor
```

- `--player headless` runs the full `pw-node` peer (WebRTC, disk cache,
  swarm uploading, CRDT participation) without launching a browser UI.
- `peerwatch doctor` verifies `ffmpeg`/`ffprobe` discovery, hardware encoder
  availability, relay connectivity, STUN/TURN reachability, and cache/config
  permissions.

---

## 4. Platform comparison & v2 deferrals

| Capability | Browser App (`pw-wasm`) | Native Daemon (`peerwatch`) |
|---|---|---|
| Install | None (URL) | Single binary |
| WebRTC | `RTCPeerConnection` (main thread) | `str0m` (Sans-I/O native) |
| Playback | Inline MSE | Real browser MSE via secure local Web UI (or `--player headless`) |
| Storage | RAM hot + 64 MiB OPFS pack slabs + leaf hashes (sliding window) | RAM hot + atomic per-segment files + leaf hashes (20 GiB LRU) |
| Local proposals | MP4 / WebM (JS transmux) | Any container/codec (`ffmpeg` remux / HW transcode + subtitles) |
| Platforms | Chrome, Firefox, Safari | Linux, macOS, Windows |

**Deferred to v2**: external `mpv` player integration (and localhost HTTP range
server), CLI room/playback control commands, `ratatui` TUI, and Tauri desktop
packaging.
