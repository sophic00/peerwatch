---
tier: design
---

# Media Pipeline — Remux, Hardware Transcode-Ahead, Subtitles

PeerWatch shares one canonical segmented stream played identically through
browser MSE in both the Browser App and the Native Daemon's local Web UI.
Normative manifest structures, output profile rules, and parser limits live in
[protocol.md](../spec/protocol.md) §6 and §9.1.

---

## 1. Shared normative output profile

| Profile | Container | Video | Audio | When used |
|---|---|---|---|---|
| `FMP4` (default) | fragmented MP4 | H.264 (AVC) | AAC-LC | Default for all native proposals and MP4 browser sources |
| `WEBM` (secondary) | WebM (EBML clusters) | VP9 | Opus | Browser-proposed `.webm` only when every peer declares `WEBM` + `VP9` + `OPUS` in `Caps` |

Both native `ffmpeg` (`pw-node`) and browser JS transmux
(`mp4box.js`/`mediabunny`) MUST produce segments conforming to this shared
normative output profile, verified in CI against a **shared golden corpus**
(CFR, VFR, multi-audio, seek-restart, fMP4, and WebM):

- **Segment `0` (Primary `INIT`)**: `ftyp` + `moov` (`empty_moov`, no `mdat`,
  consistent track IDs and timescale) or WebM EBML Header + Segment Info +
  Tracks.
- **Segments `1..=N` (Monotonic append-only)**: strictly monotonic, immutable
  `seg_index` entries targeting **≈ 4 s** per media segment:
  - **fMP4 `MEDIA` segment**: self-contained single `moof` + `mdat` fragment
    starting on a keyframe (IDR), `default_base_moof` set, and explicit `tfdt`
    matching `[t_start_ms, t_end_ms]`.
  - **WebM `MEDIA` segment**: single keyframe-first EBML `Cluster` with
    explicit `Timecode` matching `[t_start_ms, t_end_ms]`.
  - **Consistent SPS/PPS across seek-restarts**: encoder parameters (profile,
    level, pixel format, resolution, timescale, track IDs, audio sample
    rate/channels) are pinned across seek-restarts so MSE never hits
    `DecodeError`; where parameter sets must change, the pipeline appends an
    explicit `INIT` segment referenced via `SegmentEntry.init_seg_index`.
- **Subtitles (optional, v1)**: up to 16 WebVTT sidecar tracks extracted at
  proposal time (typically 50–150 KiB each), hash-verified and delivered on
  `bulk` for native HTML5 `<track>` rendering.

---

## 2. Dynamic codec compatibility

Rather than forcing peers to list every H.264 profile/level string up front:

1. `HELLO` exchanges structured `Caps` (`containers`, `video_codecs`,
   `audio_codecs`, `max_h264_level`) so a proposer knows immediately whether
   remux or transcode is appropriate.
2. When `PROPOSAL(PLAY_VIDEO)` or `QUEUE_ADD` carries the exact emitted MIME
   string (`StreamParams.mime`, e.g. `video/mp4; codecs="avc1.640028,mp4a.40.2"`),
   each peer tests it live via `MediaSource.isTypeSupported(mime)` and reports
   `PROPOSAL_COMPAT { playable }` if incompatible.
3. If any peer cannot decode a remuxed profile (e.g. H.264 High 10-bit), the
   proposer can fall back to `TRANSCODE_AHEAD` targeting standard 8-bit
   H.264 High@L4.1 + AAC-LC.

---

## 3. Source pipelines

```mermaid
flowchart TD
    SRC["Local video file"] --> Q{Peer type?}
    Q -->|Native daemon| T["Select audio + subtitle tracks"]
    T --> C{Already H.264 8-bit + AAC?}
    C -->|Yes| REMUX["REMUX (-c copy, lossless)"]
    C -->|No| HW{HW encoder available?}
    HW -->|VA-API / NVENC / VideoToolbox / QSV| XCHW["HW TRANSCODE-AHEAD (<10% CPU)"]
    HW -->|None| XCSW["libx264 veryfast fallback"]
    Q -->|Browser| B{Container?}
    B -->|MP4 / WebM| JSTMX["Browser JS transmux adapter<br/>(mp4box.js / mediabunny)"]
    B -->|Unsupported| REJ["Reject before vote"]
    REMUX & XCHW & XCSW & JSTMX --> SEG["Segmenter -> 32 KiB blocks -> segment_root"]
```

### 3.1 Remux (lossless fast path)

When the selected video/audio streams are already browser-compatible H.264 +
AAC:

```sh
ffmpeg -i in.mkv -map 0:v:0 -map 0:a:<selected> -c copy \
  -movflags +frag_keyframe+empty_moov+default_base_moof -f mp4 pipe:1
```

Remux preserves source keyframes (if the source GOP is longer than 4 s, actual
segments follow the source keyframes; `target_segment_ms` is advisory).

### 3.2 Hardware-accelerated live transcode-ahead

When transcoding is required (HEVC, AV1, 10-bit H.264, AC3/DTS audio):

1. `pw-node` probes hardware encoders in priority order:
   - Linux: `h264_vaapi`, `h264_nvenc`, `h264_qsv`
   - macOS: `h264_videotoolbox`
   - Windows: `h264_nvenc`, `h264_qsv`, `h264_amf`
   - Fallback: `libx264 -preset veryfast -crf 23`
2. Keyframes are forced by timestamp (VFR-safe):
   `-force_key_frames "expr:gte(t,n_forced*4)"` with `-maxrate` / `-bufsize`
   capping bitrate spikes and explicit pinned profile/level/pixel format/audio
   parameters so SPS/PPS stays identical across seek-restarts.
3. **Dual time + byte throttle**: playback starts after a ~12–15 s head start;
   pipe reading pauses whenever **either** `encoded_ms - playhead_ms > 120 s`
   **or** the unconsumed read-ahead buffer exceeds `max_encode_ahead_bytes`
   (default 128 MiB). `stderr` is continuously drained into a 64 KiB ring
   buffer so `ffmpeg` can never deadlock.
4. **Generation-tagged seek-restart**: `MediaCommand::Start` and `SeekSource`
   carry a monotonic `gen_id`. If the Host seeks past the currently encoded
   frontier (e.g., jumping from `05:00` to `45:00`), `pw-core` increments
   `gen_id` and emits `MediaCommand::SeekSource { stream, gen_id, target_ms }`.
   `pw-node` cleanly kills and reaps the prior `ffmpeg` subprocess, restarts
   `ffmpeg` with `-ss <target_ms>` and `-output_ts_offset` (keeping `tfdt`
   timestamps and SPS/PPS aligned, or emitting an explicit `INIT` segment if
   parameters differ), and tags all emitted events with the new `gen_id`. Any
   in-flight output from a stale `gen_id` is silently dropped by `pw-core`.
5. **Monotonic append-only segments & timeline mapping**: post-seek segments
   never overwrite earlier `seg_index` values and never guess sparse future
   indices. Instead, `pw-core` appends them at the next contiguous `seg_index`
   via `MANIFEST_APPEND`, and playback/seeking resolves media time `t_ms` using
   each `SegmentEntry`'s `[t_start_ms, t_end_ms]` range.

### 3.3 Subtitle extraction

Selected text subtitle tracks (SRT, ASS/SSA, WebVTT) are extracted once at
proposal time with `ffmpeg -i in.mkv -map 0:s:<idx> -f webvtt pipe:1` (takes
< 1 s), hashed, and attached to `ManifestHead.subtitles` (`≤ 16` tracks).
Image-based subtitles (PGS/VobSub) are flagged as unsupported in v1.

### 3.4 Browser sources

Browser peers delegate MP4 re-fragmentation and WebM cluster slicing to a
proven JS library (`mp4box.js` / `mediabunny`) behind the browser shell adapter
rather than reimplementing a custom Rust/WASM muxer in v1. Both adapters emit
the same shared normative output profile (§1) and feed identical
`gen_id`-tagged `Event::MediaSegment` buffers into `pw-core`.

---

## 4. Segmenter & subprocess containment

1. Parse fMP4 boxes (`ftyp`/`moov` → `INIT`; each keyframe-first `moof`+`mdat`
   → `MEDIA`, reading `tfdt` for `t_start_ms` and enforcing `default_base_moof`)
   or WebM EBML clusters, enforcing every pre-allocation bound in
   [protocol.md](../spec/protocol.md) §9.1 **before** allocating buffers.
2. Slice each segment's exact byte range `[0..byte_len]` into 32 KiB blocks,
   hash every block (`pw-block-v3`), compute `segment_root`, assign the next
   strictly monotonic immutable `seg_index`, and immediately publish to the
   manifest and RAM store — zero waiting for a subsequent segment to fill an
   unaligned boundary.
3. **Subprocess containment**: always invoke `ffmpeg`/`ffprobe` via argument
   vectors (never a shell), treat all container metadata and `ffprobe` JSON as
   untrusted input, drain `stderr` into a 64 KiB ring buffer, and enforce clean
   subprocess kill and reap (`SIGTERM` → `SIGKILL` / `kill_on_drop`) on `Stop`,
   `SeekSource`, or runtime drop so orphan encoders can never leak CPU or RAM.
